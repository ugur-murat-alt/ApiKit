//! Native SQLx PostgreSQL adapter. It borrows the existing managed pool and
//! never closes it, starts workers, migrates at startup, or retries transactions.
//! PostgreSQL's clock owns leases; every mutation is parameterized and fenced.

use super::*;
use crate::{
    core::{Registry, Resource, ResourceError, ResourceKey},
    integrations::{
        sql::{transaction_postgres_typed, MigrationApproval, TransactionError, TransactionFuture},
        OperationBudget,
    },
};
use sqlx::{postgres::PgRow, PgConnection, PgPool, Postgres, Row, Transaction};
use std::sync::Arc;

pub const POSTGRES_MIGRATION_V1: &str = include_str!("postgres-v1.sql");

/// One trusted application/tenant namespace in the configured PostgreSQL schema.
/// SQLx pool options (including verified TLS/search_path) remain application
/// configuration. Namespace strings must never come from unverified wire claims.
#[derive(Clone)]
pub struct PostgresOutbox {
    pool: Arc<PgPool>,
    namespace: String,
    capacity: u32,
}

impl fmt::Debug for PostgresOutbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresOutbox")
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

impl PostgresOutbox {
    pub fn new(
        pool: Arc<PgPool>,
        namespace: impl Into<String>,
        capacity: u32,
    ) -> Result<Self, OutboxError> {
        let namespace = namespace.into();
        validate_namespace(&namespace, capacity)?;
        Ok(Self {
            pool,
            namespace,
            capacity,
        })
    }

    /// Explicit transactional DDL and namespace initialization. Repeating an
    /// unchanged installation is safe; changing a stored quota requires an
    /// operator-reviewed migration, not a silent resource-startup mutation.
    pub async fn install(
        &self,
        context: &OperationContext,
        _approval: MigrationApproval,
    ) -> Result<(), OutboxError> {
        context.check()?;
        let mut tx = context
            .run(self.pool.begin())
            .await?
            .map_err(|_| OutboxError::Storage)?;
        context.run(async {
            sqlx::raw_sql(POSTGRES_MIGRATION_V1).execute(&mut *tx).await.map_err(|_| OutboxError::Storage)?;
            sqlx::query("INSERT INTO apikit_outbox_namespaces_v1(namespace, max_records, scope_id) VALUES ($1, $2, $3) ON CONFLICT (namespace) DO NOTHING")
                .bind(&self.namespace).bind(i64::from(self.capacity)).bind(uuid::Uuid::new_v4().to_string()).execute(&mut *tx).await.map_err(|_| OutboxError::Storage)?;
            let stored: i64 = sqlx::query_scalar("SELECT max_records FROM apikit_outbox_namespaces_v1 WHERE namespace = $1")
                .bind(&self.namespace).fetch_one(&mut *tx).await.map_err(|_| OutboxError::Storage)?;
            if stored != i64::from(self.capacity) { return Err(OutboxError::Conflict); }
            Ok(())
        }).await??;
        commit(tx, context).await
    }

    /// Stage in the caller's actual SQLx transaction. This method never commits.
    /// On any error, roll back the complete business transaction. Deduplication
    /// compares the same destination/event ID and every immutable field.
    pub async fn stage(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        context: &OperationContext,
        record: &OutboxRecord,
    ) -> Result<StageReceipt, OutboxError> {
        self.stage_connection(transaction, context, record).await
    }

    async fn stage_connection(
        &self,
        connection: &mut PgConnection,
        context: &OperationContext,
        record: &OutboxRecord,
    ) -> Result<StageReceipt, OutboxError> {
        context.check()?;
        context.run(async {
            // A transaction-held namespace lock serializes quota accounting.
            // No new connection is acquired: the business and event share one tx.
            let quota = sqlx::query("SELECT max_records, retained_records, scope_id FROM apikit_outbox_namespaces_v1 WHERE namespace = $1 FOR UPDATE")
                .bind(&self.namespace).fetch_optional(&mut *connection).await.map_err(|_| OutboxError::Storage)?.ok_or(OutboxError::Invalid)?;
            if quota.try_get::<i64, _>("max_records").map_err(|_| OutboxError::Invalid)? != i64::from(self.capacity) { return Err(OutboxError::Conflict); }
            let existing = sqlx::query("SELECT envelope, max_attempts, retry_delay_ms, retry_unknown, format_version FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND event_id=$3")
                .bind(&self.namespace).bind(record.key().destination()).bind(record.key().event_id())
                .fetch_optional(&mut *connection).await.map_err(|_| OutboxError::Storage)?;
            if let Some(existing) = existing {
                let same = existing.try_get::<String, _>("envelope").map_err(|_| OutboxError::Invalid)?.as_bytes() == record.event().as_bytes()
                    && existing.try_get::<i64, _>("max_attempts").map_err(|_| OutboxError::Invalid)? == i64::from(record.retry().max_attempts())
                    && existing.try_get::<i64, _>("retry_delay_ms").map_err(|_| OutboxError::Invalid)? == duration_ms(record.retry().delay())?
                    && existing.try_get::<bool, _>("retry_unknown").map_err(|_| OutboxError::Invalid)? == record.retry().retry_unknown()
                    && existing.try_get::<i32, _>("format_version").map_err(|_| OutboxError::Invalid)? == OUTBOX_FORMAT_VERSION as i32;
                return if same { Ok(StageReceipt::AlreadyStaged) } else { Err(OutboxError::Conflict) };
            }
            if quota.try_get::<i64, _>("retained_records").map_err(|_| OutboxError::Invalid)? >= i64::from(self.capacity) { return Err(OutboxError::Capacity); }
            let body = std::str::from_utf8(record.event().as_bytes()).map_err(|_| OutboxError::Invalid)?;
            // The namespace lock and duplicate read stay in separate statements:
            // after a lock wait, READ COMMITTED must see the previous producer's
            // commit before deciding AlreadyStaged/Conflict/Capacity. Only the
            // new row and its quota increment share a statement, saving one
            // round trip without changing the caller's transaction owner.
            let inserted = sqlx::query("WITH inserted AS (INSERT INTO apikit_outbox_records_v1(namespace,destination,event_id,format_version,envelope,max_attempts,retry_delay_ms,retry_unknown,scope_id,state,next_attempt_ms,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,1,$4,$5,$6,$7,$8,'pending',(extract(epoch from clock_timestamp())*1000)::bigint,(extract(epoch from clock_timestamp())*1000)::bigint,(extract(epoch from clock_timestamp())*1000)::bigint) RETURNING namespace) UPDATE apikit_outbox_namespaces_v1 n SET retained_records=n.retained_records+1 FROM inserted i WHERE n.namespace=i.namespace")
                .bind(&self.namespace).bind(record.key().destination()).bind(record.key().event_id()).bind(body)
                .bind(i64::from(record.retry().max_attempts())).bind(duration_ms(record.retry().delay())?).bind(record.retry().retry_unknown())
                .bind(quota.try_get::<String, _>("scope_id").map_err(|_| OutboxError::Invalid)?)
                .execute(connection).await.map_err(|_| OutboxError::Storage)?;
            if inserted.rows_affected() != 1 { return Err(OutboxError::Invalid); }
            Ok(StageReceipt::Staged)
        }).await?
    }

    /// Ergonomic composition with APIKit's existing typed SQL transaction owner.
    /// The callback's native connection and `stage` always borrow the same tx.
    /// Existing CommitOutcomeUnknown/RollbackUnconfirmed precedence is retained.
    pub async fn transaction<T, E, F>(
        &self,
        budget: &OperationBudget,
        body: F,
    ) -> Result<T, TransactionError<E>>
    where
        T: Send,
        E: Send,
        F: for<'a> FnOnce(OutboxTransaction<'a>) -> TransactionFuture<'a, T, E> + Send,
    {
        let outbox = self.clone();
        let operation = budget.operation_context().clone();
        transaction_postgres_typed(self.pool.as_ref(), budget, move |connection| {
            body(OutboxTransaction {
                connection,
                outbox,
                operation,
            })
        })
        .await
    }

    /// Explicit bounded retention operation. Only delivered rows older than
    /// `min_age` are deleted; pending/dead/unknown rows are retained. Purging
    /// ends the producer deduplication window for those keys. No auto cleanup.
    pub async fn purge_delivered(
        &self,
        context: &OperationContext,
        min_age: Duration,
        limit: usize,
    ) -> Result<u64, OutboxError> {
        if !(1..=MAX_CLAIM_BATCH).contains(&limit) || min_age < Duration::from_millis(1) {
            return Err(OutboxError::Invalid);
        }
        let age_ms = duration_ms(min_age)?;
        context.check()?;
        let mut tx = context
            .run(self.pool.begin())
            .await?
            .map_err(|_| OutboxError::Storage)?;
        let count = context.run(async {
            sqlx::query("SELECT namespace FROM apikit_outbox_namespaces_v1 WHERE namespace=$1 FOR UPDATE")
                .bind(&self.namespace).fetch_one(&mut *tx).await.map_err(|_| OutboxError::Storage)?;
            let count: i64 = sqlx::query_scalar("WITH candidates AS (SELECT namespace,destination,event_id FROM apikit_outbox_records_v1 WHERE namespace=$1 AND state='delivered' AND updated_at_ms <= (extract(epoch from clock_timestamp())*1000)::bigint - $2 ORDER BY updated_at_ms,destination,event_id LIMIT $3 FOR UPDATE SKIP LOCKED), removed AS (DELETE FROM apikit_outbox_records_v1 r USING candidates c WHERE r.namespace=c.namespace AND r.destination=c.destination AND r.event_id=c.event_id RETURNING 1) SELECT count(*)::bigint FROM removed")
                .bind(&self.namespace).bind(age_ms).bind(limit as i64).fetch_one(&mut *tx).await.map_err(|_| OutboxError::Storage)?;
            sqlx::query("UPDATE apikit_outbox_namespaces_v1 SET retained_records=retained_records-$2 WHERE namespace=$1")
                .bind(&self.namespace).bind(count).execute(&mut *tx).await.map_err(|_| OutboxError::Storage)?;
            Ok::<_, OutboxError>(count as u64)
        }).await??;
        commit(tx, context).await?;
        Ok(count)
    }
}

pub struct OutboxTransaction<'a> {
    connection: &'a mut PgConnection,
    outbox: PostgresOutbox,
    operation: OperationContext,
}

impl OutboxTransaction<'_> {
    /// Native SQLx escape hatch for business SQL. Do not execute transaction
    /// control statements; the existing APIKit transaction helper owns commit.
    pub fn connection(&mut self) -> &mut PgConnection {
        self.connection
    }
    pub fn operation(&self) -> &OperationContext {
        &self.operation
    }
    pub async fn stage(&mut self, record: &OutboxRecord) -> Result<StageReceipt, OutboxError> {
        self.outbox
            .stage_connection(self.connection, &self.operation, record)
            .await
    }
}

#[async_trait]
impl<'tx> OutboxWriter<Transaction<'tx, Postgres>> for PostgresOutbox {
    async fn stage(
        &self,
        transaction: &mut Transaction<'tx, Postgres>,
        context: &OperationContext,
        record: &OutboxRecord,
    ) -> Result<StageReceipt, OutboxError> {
        PostgresOutbox::stage(self, transaction, context, record).await
    }
}

#[async_trait]
impl OutboxStore for PostgresOutbox {
    async fn claim(
        &self,
        context: &OperationContext,
        request: &ClaimRequest,
    ) -> Result<Vec<OutboxLease>, OutboxError> {
        request.validate()?;
        context.check()?;
        let mut tx = context
            .run(self.pool.begin())
            .await?
            .map_err(|_| OutboxError::Storage)?;
        let rows = context.run(sqlx::query(
            "WITH candidates AS (SELECT namespace,destination,event_id FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND ((state IN ('pending','retry') AND next_attempt_ms <= (extract(epoch from clock_timestamp())*1000)::bigint) OR (state='leased' AND lease_until_ms <= (extract(epoch from clock_timestamp())*1000)::bigint)) ORDER BY COALESCE(next_attempt_ms,lease_until_ms),created_at_ms,event_id LIMIT $3 FOR UPDATE SKIP LOCKED)
             UPDATE apikit_outbox_records_v1 r SET
             state=CASE WHEN r.state='leased' AND (NOT r.retry_unknown OR r.attempts>=r.max_attempts) THEN 'unknown' WHEN r.attempts>=r.max_attempts THEN CASE WHEN r.had_unknown THEN 'unknown' ELSE 'dead' END ELSE 'leased' END,
             had_unknown=r.had_unknown OR r.state='leased',
             last_outcome=CASE WHEN r.state='leased' THEN 'unknown' ELSE r.last_outcome END,
             attempts=r.attempts + CASE WHEN r.attempts<r.max_attempts AND (r.state<>'leased' OR r.retry_unknown) THEN 1 ELSE 0 END,
             fencing_token=r.fencing_token+1,
             lease_until_ms=CASE WHEN r.attempts<r.max_attempts AND (r.state<>'leased' OR r.retry_unknown) THEN (extract(epoch from clock_timestamp())*1000)::bigint + $4 ELSE NULL END,
             next_attempt_ms=NULL, updated_at_ms=(extract(epoch from clock_timestamp())*1000)::bigint
             FROM candidates c WHERE r.namespace=c.namespace AND r.destination=c.destination AND r.event_id=c.event_id RETURNING r.*"
        ).bind(&self.namespace).bind(&request.destination).bind(request.limit as i64).bind(duration_ms(request.lease_duration)?).fetch_all(&mut *tx))
            .await?.map_err(|_| OutboxError::Storage)?;
        let mut leases = Vec::with_capacity(rows.len());
        for row in rows {
            if row
                .try_get::<String, _>("state")
                .map_err(|_| OutboxError::Invalid)?
                == "leased"
            {
                leases.push(decode_lease(&row)?);
            }
        }
        commit(tx, context).await?;
        Ok(leases)
    }

    async fn settle(
        &self,
        context: &OperationContext,
        lease: &OutboxLease,
        outcome: DeliveryOutcome,
    ) -> Result<Settlement, OutboxError> {
        context.check()?;
        let mut tx = context
            .run(self.pool.begin())
            .await?
            .map_err(|_| OutboxError::Storage)?;
        // Lock first, then evaluate the database clock in a separate statement;
        // time spent waiting for another owner cannot revive an expired lease.
        lock_lease(&mut tx, context, &self.namespace, lease).await?;
        let (kind, acknowledgement) = encode_outcome(outcome);
        let row = context.run(sqlx::query(
            "UPDATE apikit_outbox_records_v1 SET
             state=CASE WHEN $6='acknowledged' THEN 'delivered'
                WHEN $6 IN ('retryable','unknown') AND attempts<max_attempts AND ($6<>'unknown' OR retry_unknown) THEN 'retry'
                WHEN $6='unknown' OR had_unknown THEN 'unknown' ELSE 'dead' END,
             next_attempt_ms=CASE WHEN $6 IN ('retryable','unknown') AND attempts<max_attempts AND ($6<>'unknown' OR retry_unknown) THEN (extract(epoch from clock_timestamp())*1000)::bigint+retry_delay_ms ELSE NULL END,
             lease_until_ms=NULL,last_outcome=$6,acknowledgement=$7,had_unknown=had_unknown OR $6='unknown',updated_at_ms=(extract(epoch from clock_timestamp())*1000)::bigint
             WHERE namespace=$1 AND destination=$2 AND event_id=$3 AND fencing_token=$4 AND attempts=$5 AND state='leased' AND lease_until_ms>(extract(epoch from clock_timestamp())*1000)::bigint RETURNING state"
        ).bind(&self.namespace).bind(lease.record.key().destination()).bind(lease.record.key().event_id())
            .bind(fence(lease)?).bind(i64::from(lease.attempt)).bind(kind).bind(acknowledgement).fetch_optional(&mut *tx))
            .await?.map_err(|_| OutboxError::Storage)?.ok_or(OutboxError::LeaseLost)?;
        let result = match row
            .try_get::<String, _>("state")
            .map_err(|_| OutboxError::Invalid)?
            .as_str()
        {
            "delivered" => Settlement::Delivered,
            "retry" => Settlement::RetryScheduled,
            "dead" => Settlement::Dead,
            "unknown" => Settlement::Unknown,
            _ => return Err(OutboxError::Invalid),
        };
        commit(tx, context).await?;
        Ok(result)
    }

    async fn renew(
        &self,
        context: &OperationContext,
        lease: &OutboxLease,
        duration: Duration,
    ) -> Result<OutboxLease, OutboxError> {
        ClaimRequest {
            destination: lease.record.key().destination().to_owned(),
            limit: 1,
            lease_duration: duration,
        }
        .validate()?;
        context.check()?;
        let mut tx = context
            .run(self.pool.begin())
            .await?
            .map_err(|_| OutboxError::Storage)?;
        lock_lease(&mut tx, context, &self.namespace, lease).await?;
        let row = context.run(sqlx::query("UPDATE apikit_outbox_records_v1 SET lease_until_ms=GREATEST(lease_until_ms,(extract(epoch from clock_timestamp())*1000)::bigint+$6),updated_at_ms=(extract(epoch from clock_timestamp())*1000)::bigint WHERE namespace=$1 AND destination=$2 AND event_id=$3 AND fencing_token=$4 AND attempts=$5 AND state='leased' AND lease_until_ms>(extract(epoch from clock_timestamp())*1000)::bigint RETURNING *")
            .bind(&self.namespace).bind(lease.record.key().destination()).bind(lease.record.key().event_id())
            .bind(fence(lease)?).bind(i64::from(lease.attempt)).bind(duration_ms(duration)?).fetch_optional(&mut *tx))
            .await?.map_err(|_| OutboxError::Storage)?.ok_or(OutboxError::LeaseLost)?;
        let renewed = decode_lease(&row)?;
        commit(tx, context).await?;
        Ok(renewed)
    }

    async fn get(
        &self,
        context: &OperationContext,
        key: &OutboxKey,
    ) -> Result<Option<OutboxStatus>, OutboxError> {
        let row = context.run(sqlx::query("SELECT destination,event_id,state,attempts,fencing_token,lease_until_ms,next_attempt_ms,last_outcome,acknowledgement,had_unknown,updated_at_ms FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND event_id=$3")
            .bind(&self.namespace).bind(key.destination()).bind(key.event_id()).fetch_optional(self.pool.as_ref()))
            .await?.map_err(|_| OutboxError::Storage)?;
        row.as_ref().map(decode_status).transpose()
    }

    async fn list(
        &self,
        context: &OperationContext,
        limit: usize,
    ) -> Result<Vec<OutboxStatus>, OutboxError> {
        if !(1..=MAX_CLAIM_BATCH).contains(&limit) {
            return Err(OutboxError::Invalid);
        }
        let rows = context.run(sqlx::query("SELECT destination,event_id,state,attempts,fencing_token,lease_until_ms,next_attempt_ms,last_outcome,acknowledgement,had_unknown,updated_at_ms FROM apikit_outbox_records_v1 WHERE namespace=$1 ORDER BY updated_at_ms DESC,destination,event_id LIMIT $2")
            .bind(&self.namespace).bind(limit as i64).fetch_all(self.pool.as_ref()))
            .await?.map_err(|_| OutboxError::Storage)?;
        rows.iter().map(decode_status).collect()
    }
}

async fn commit(
    tx: Transaction<'_, Postgres>,
    context: &OperationContext,
) -> Result<(), OutboxError> {
    context.check()?;
    match context.run(tx.commit()).await {
        Ok(Ok(())) => Ok(()),
        _ => Err(OutboxError::OutcomeUnknown),
    }
}

async fn lock_lease(
    tx: &mut Transaction<'_, Postgres>,
    context: &OperationContext,
    namespace: &str,
    lease: &OutboxLease,
) -> Result<(), OutboxError> {
    let row = context.run(sqlx::query("SELECT fencing_token,attempts,state,scope_id FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND event_id=$3 FOR UPDATE")
        .bind(namespace).bind(lease.record.key().destination()).bind(lease.record.key().event_id()).fetch_optional(&mut **tx))
        .await?.map_err(|_| OutboxError::Storage)?.ok_or(OutboxError::LeaseLost)?;
    if row
        .try_get::<String, _>("scope_id")
        .map_err(|_| OutboxError::Invalid)?
        != lease.storage_scope.as_str()
        || row
            .try_get::<i64, _>("fencing_token")
            .map_err(|_| OutboxError::Invalid)?
            != fence(lease)?
        || row
            .try_get::<i64, _>("attempts")
            .map_err(|_| OutboxError::Invalid)?
            != i64::from(lease.attempt)
        || row
            .try_get::<String, _>("state")
            .map_err(|_| OutboxError::Invalid)?
            != "leased"
    {
        return Err(OutboxError::LeaseLost);
    }
    Ok(())
}

fn duration_ms(duration: Duration) -> Result<i64, OutboxError> {
    duration
        .as_nanos()
        .div_ceil(1_000_000)
        .try_into()
        .map_err(|_| OutboxError::Invalid)
}

fn fence(lease: &OutboxLease) -> Result<i64, OutboxError> {
    if lease.fencing_token == 0 || lease.attempt == 0 {
        return Err(OutboxError::Invalid);
    }
    lease
        .fencing_token
        .try_into()
        .map_err(|_| OutboxError::Invalid)
}

fn decode_lease(row: &PgRow) -> Result<OutboxLease, OutboxError> {
    if row
        .try_get::<i32, _>("format_version")
        .map_err(|_| OutboxError::Invalid)?
        != OUTBOX_FORMAT_VERSION as i32
    {
        return Err(OutboxError::Invalid);
    }
    let retry = OutboxRetry::new(
        u32::try_from(
            row.try_get::<i64, _>("max_attempts")
                .map_err(|_| OutboxError::Invalid)?,
        )
        .map_err(|_| OutboxError::Invalid)?,
        Duration::from_millis(unsigned(row, "retry_delay_ms")?),
        row.try_get("retry_unknown")
            .map_err(|_| OutboxError::Invalid)?,
    )?;
    let envelope: String = row.try_get("envelope").map_err(|_| OutboxError::Invalid)?;
    let message = EventMessage::from_json(envelope.as_bytes(), MAX_RECORD_BYTES)?;
    let record = OutboxRecord::from_message(
        row.try_get::<String, _>("destination")
            .map_err(|_| OutboxError::Invalid)?,
        message,
        retry,
    )?;
    if record.key().event_id()
        != row
            .try_get::<String, _>("event_id")
            .map_err(|_| OutboxError::Invalid)?
    {
        return Err(OutboxError::Invalid);
    }
    let lease = OutboxLease {
        storage_scope: OutboxScope::new(
            row.try_get::<String, _>("scope_id")
                .map_err(|_| OutboxError::Invalid)?,
        )?,
        record,
        fencing_token: unsigned(row, "fencing_token")?,
        attempt: u32::try_from(unsigned(row, "attempts")?).map_err(|_| OutboxError::Invalid)?,
        expires_at_unix_ms: unsigned(row, "lease_until_ms")?,
    };
    fence(&lease)?;
    if lease.attempt > lease.record.retry().max_attempts() {
        return Err(OutboxError::Invalid);
    }
    Ok(lease)
}

fn unsigned(row: &PgRow, column: &str) -> Result<u64, OutboxError> {
    u64::try_from(
        row.try_get::<i64, _>(column)
            .map_err(|_| OutboxError::Invalid)?,
    )
    .map_err(|_| OutboxError::Invalid)
}

fn optional_unsigned(row: &PgRow, column: &str) -> Result<Option<u64>, OutboxError> {
    row.try_get::<Option<i64>, _>(column)
        .map_err(|_| OutboxError::Invalid)?
        .map(|v| u64::try_from(v).map_err(|_| OutboxError::Invalid))
        .transpose()
}

fn encode_outcome(outcome: DeliveryOutcome) -> (&'static str, Option<&'static str>) {
    match outcome {
        DeliveryOutcome::Acknowledged(ack) => (
            "acknowledged",
            Some(match ack {
                Acknowledgement::HandlerCompleted => "handler_completed",
                Acknowledgement::RemoteAcknowledged => "remote_acknowledged",
                Acknowledgement::DurablyAccepted => "durably_accepted",
            }),
        ),
        DeliveryOutcome::Retryable => ("retryable", None),
        DeliveryOutcome::Rejected => ("rejected", None),
        DeliveryOutcome::Unknown => ("unknown", None),
    }
}

fn decode_status(row: &PgRow) -> Result<OutboxStatus, OutboxError> {
    let state = match row
        .try_get::<String, _>("state")
        .map_err(|_| OutboxError::Invalid)?
        .as_str()
    {
        "pending" => OutboxState::Pending,
        "leased" => OutboxState::Leased,
        "retry" => OutboxState::Retry,
        "delivered" => OutboxState::Delivered,
        "dead" => OutboxState::Dead,
        "unknown" => OutboxState::Unknown,
        _ => return Err(OutboxError::Invalid),
    };
    let last_outcome = match row
        .try_get::<Option<String>, _>("last_outcome")
        .map_err(|_| OutboxError::Invalid)?
        .as_deref()
    {
        None => None,
        Some("retryable") => Some(DeliveryOutcome::Retryable),
        Some("rejected") => Some(DeliveryOutcome::Rejected),
        Some("unknown") => Some(DeliveryOutcome::Unknown),
        Some("acknowledged") => Some(DeliveryOutcome::Acknowledged(
            match row
                .try_get::<Option<String>, _>("acknowledgement")
                .map_err(|_| OutboxError::Invalid)?
                .as_deref()
            {
                Some("handler_completed") => Acknowledgement::HandlerCompleted,
                Some("remote_acknowledged") => Acknowledgement::RemoteAcknowledged,
                Some("durably_accepted") => Acknowledgement::DurablyAccepted,
                _ => return Err(OutboxError::Invalid),
            },
        )),
        _ => return Err(OutboxError::Invalid),
    };
    Ok(OutboxStatus {
        key: OutboxKey::new(
            row.try_get::<String, _>("destination")
                .map_err(|_| OutboxError::Invalid)?,
            row.try_get::<String, _>("event_id")
                .map_err(|_| OutboxError::Invalid)?,
        )?,
        state,
        attempts: u32::try_from(unsigned(row, "attempts")?).map_err(|_| OutboxError::Invalid)?,
        last_fencing_token: unsigned(row, "fencing_token")?,
        lease_expires_at_unix_ms: optional_unsigned(row, "lease_until_ms")?,
        next_attempt_unix_ms: optional_unsigned(row, "next_attempt_ms")?,
        last_outcome,
        had_unknown_outcome: row
            .try_get("had_unknown")
            .map_err(|_| OutboxError::Invalid)?,
        updated_at_unix_ms: unsigned(row, "updated_at_ms")?,
    })
}

fn validate_namespace(namespace: &str, capacity: u32) -> Result<(), OutboxError> {
    if !valid_event_name(namespace) || !(1..=1_000_000).contains(&capacity) {
        Err(OutboxError::Invalid)
    } else {
        Ok(())
    }
}

/// Ordinary dependent resource. Declare its pool ResourceKey as a graph
/// dependency; startup resolves it without DDL, enqueues or delivery work.
pub struct PostgresOutboxResource {
    pool: ResourceKey<PgPool>,
    namespace: String,
    capacity: u32,
}

impl PostgresOutboxResource {
    pub fn new(
        pool: ResourceKey<PgPool>,
        namespace: impl Into<String>,
        capacity: u32,
    ) -> Result<Self, OutboxError> {
        let namespace = namespace.into();
        validate_namespace(&namespace, capacity)?;
        Ok(Self {
            pool,
            namespace,
            capacity,
        })
    }
}

#[async_trait]
impl Resource for PostgresOutboxResource {
    type Handle = PostgresOutbox;
    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        let pool = self.pool.require(registry)?;
        PostgresOutbox::new(pool, self.namespace.clone(), self.capacity).map_err(|_| ResourceError)
    }
    async fn stop(&self, _handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        // The registered SQL resource remains the sole pool owner. Supervised
        // dispatch has already been joined before this dependent resource stops.
        Ok(())
    }
    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        let capacity: i64 = sqlx::query_scalar(
            "SELECT max_records FROM apikit_outbox_namespaces_v1 WHERE namespace=$1",
        )
        .bind(&handle.namespace)
        .fetch_one(handle.pool.as_ref())
        .await
        .map_err(|_| ResourceError)?;
        if capacity == i64::from(handle.capacity) {
            Ok(Some(()))
        } else {
            Err(ResourceError)
        }
    }
}
