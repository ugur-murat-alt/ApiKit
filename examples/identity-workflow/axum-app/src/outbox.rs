//! Direct SQLx reference: the same durable schema/limits and observable
//! at-least-once receipt, with native transaction and task ownership.
use crate::http::RequestContext;
use identity_domain::{PatchProfile, Profile};
use identity_session::{Error, Services};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;

const NAMESPACE: &str = "identity-profile";
const DESTINATION: &str = "profile-receiver";
const CAPACITY: i64 = 4096;

pub async fn check(pool: &PgPool) -> Result<(), Error> {
    let capacity: Option<i64> = sqlx::query_scalar(
        "SELECT max_records FROM apikit_outbox_namespaces_v1 WHERE namespace=$1",
    )
    .bind(NAMESPACE)
    .fetch_optional(pool)
    .await
    .map_err(|_| Error::Unavailable)?;
    if capacity != Some(CAPACITY) {
        return Err(Error::InvalidConfiguration);
    }
    Ok(())
}

pub async fn update_profile(
    service: &Services,
    context: &RequestContext,
    update: &PatchProfile,
) -> Result<Profile, Error> {
    let mut transaction = service
        .pool()
        .begin()
        .await
        .map_err(|_| Error::Unavailable)?;
    let changed = async {
        identity_domain::select_schema(&mut transaction, service.config().schema()).await?;
        service.authorize_connection(&mut transaction, &context.identity).await?;
        let (profile, payload) = identity_domain::update_profile(&mut transaction, &context.identity.scope(), update).await?;
        let event_id = uuid::Uuid::new_v4().to_string();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| Error::Unavailable)?.as_millis();
        let envelope = serde_json::to_string(&json!({
            "envelope_version":1,"id":event_id,"event_type":"identity.profile.changed",
            "version":1,"source":"identity-reference","occurred_at_ms":now,
            "traceparent":context.traceparent,"data":payload
        })).map_err(|_| Error::InvalidConfiguration)?;
        let quota = sqlx::query("SELECT max_records,retained_records,scope_id FROM apikit_outbox_namespaces_v1 WHERE namespace=$1 FOR UPDATE")
            .bind(NAMESPACE).fetch_one(&mut *transaction).await.map_err(|_| Error::Unavailable)?;
        let maximum: i64 = quota.try_get("max_records").map_err(|_| Error::Unavailable)?;
        let retained: i64 = quota.try_get("retained_records").map_err(|_| Error::Unavailable)?;
        if maximum != CAPACITY { return Err(Error::InvalidConfiguration); }
        if retained >= maximum { return Err(Error::Unavailable); }
        let scope: String = quota.try_get("scope_id").map_err(|_| Error::Unavailable)?;
        // The namespace lock and stage stay in the business transaction. No
        // side connection, post-commit publish or hidden operation retry.
        let inserted = sqlx::query("WITH inserted AS (INSERT INTO apikit_outbox_records_v1(namespace,scope_id,destination,event_id,format_version,envelope,max_attempts,retry_delay_ms,retry_unknown,state,next_attempt_ms,created_at_ms,updated_at_ms) VALUES($1,$2,$3,$4,1,$5,3,50,true,'pending',(extract(epoch from clock_timestamp())*1000)::bigint,(extract(epoch from clock_timestamp())*1000)::bigint,(extract(epoch from clock_timestamp())*1000)::bigint) RETURNING namespace) UPDATE apikit_outbox_namespaces_v1 n SET retained_records=n.retained_records+1 FROM inserted i WHERE n.namespace=i.namespace")
            .bind(NAMESPACE).bind(scope).bind(DESTINATION).bind(event_id).bind(envelope)
            .execute(&mut *transaction).await.map_err(|_| Error::Unavailable)?;
        if inserted.rows_affected() != 1 { return Err(Error::Unavailable); }
        Ok::<_, Error>(profile)
    }.await;
    match changed {
        Ok(profile) => {
            transaction
                .commit()
                .await
                .map_err(|_| Error::OutcomeUnknown)?;
            Ok(profile)
        }
        Err(error) => {
            transaction
                .rollback()
                .await
                .map_err(|_| Error::OutcomeUnknown)?;
            Err(error)
        }
    }
}

struct Lease {
    event_id: String,
    scope_id: String,
    fence: i64,
    envelope: String,
}

async fn claim(pool: &PgPool) -> Result<Vec<Lease>, Error> {
    let mut transaction = pool.begin().await.map_err(|_| Error::Unavailable)?;
    // A process death is uncertain delivery. The explicit per-record policy
    // permits redelivery to this event-ID-idempotent receiver, bounded at3.
    sqlx::query("WITH expired AS (SELECT namespace,destination,event_id FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND state='leased' AND lease_until_ms<=(extract(epoch from clock_timestamp())*1000)::bigint ORDER BY lease_until_ms LIMIT 4 FOR UPDATE SKIP LOCKED) UPDATE apikit_outbox_records_v1 r SET state=CASE WHEN attempts<max_attempts AND retry_unknown THEN 'retry' ELSE 'unknown' END,lease_until_ms=NULL,next_attempt_ms=CASE WHEN attempts<max_attempts AND retry_unknown THEN (extract(epoch from clock_timestamp())*1000)::bigint+retry_delay_ms ELSE NULL END,last_outcome='unknown',had_unknown=true,updated_at_ms=(extract(epoch from clock_timestamp())*1000)::bigint FROM expired e WHERE r.namespace=e.namespace AND r.destination=e.destination AND r.event_id=e.event_id")
        .bind(NAMESPACE).bind(DESTINATION).execute(&mut *transaction).await.map_err(|_| Error::Unavailable)?;
    let rows = sqlx::query("WITH ready AS (SELECT namespace,destination,event_id FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND state IN ('pending','retry') AND attempts<max_attempts AND next_attempt_ms<=(extract(epoch from clock_timestamp())*1000)::bigint ORDER BY created_at_ms,event_id LIMIT 4 FOR UPDATE SKIP LOCKED) UPDATE apikit_outbox_records_v1 r SET state='leased',attempts=attempts+1,fencing_token=fencing_token+1,lease_until_ms=(extract(epoch from clock_timestamp())*1000)::bigint+10000,next_attempt_ms=NULL,updated_at_ms=(extract(epoch from clock_timestamp())*1000)::bigint FROM ready q WHERE r.namespace=q.namespace AND r.destination=q.destination AND r.event_id=q.event_id RETURNING r.event_id,r.scope_id,r.fencing_token,r.envelope")
        .bind(NAMESPACE).bind(DESTINATION).fetch_all(&mut *transaction).await.map_err(|_| Error::Unavailable)?;
    let leases = rows
        .into_iter()
        .map(|row| {
            Ok(Lease {
                event_id: row.try_get("event_id").map_err(|_| Error::Unavailable)?,
                scope_id: row.try_get("scope_id").map_err(|_| Error::Unavailable)?,
                fence: row
                    .try_get("fencing_token")
                    .map_err(|_| Error::Unavailable)?,
                envelope: row.try_get("envelope").map_err(|_| Error::Unavailable)?,
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    transaction
        .commit()
        .await
        .map_err(|_| Error::OutcomeUnknown)?;
    Ok(leases)
}

async fn deliver(pool: &PgPool, lease: &Lease) -> Result<(), Error> {
    // Only a configured system receipt is executed. Serialized claims never
    // reconstruct a trusted principal or authorize arbitrary application work.
    let value: serde_json::Value =
        serde_json::from_str(&lease.envelope).map_err(|_| Error::Invalid)?;
    if value["envelope_version"] != 1
        || value["version"] != 1
        || value["event_type"] != "identity.profile.changed"
        || value["id"] != lease.event_id
    {
        return Err(Error::Invalid);
    }
    let payload: identity_domain::ProfileChanged =
        serde_json::from_value(value["data"].clone()).map_err(|_| Error::Invalid)?;
    sqlx::query("INSERT INTO identity_profile_receipts(event_id,user_id,tenant_id) VALUES($1,$2,$3) ON CONFLICT(event_id) DO NOTHING")
        .bind(&lease.event_id).bind(payload.user_id).bind(payload.tenant_id)
        .execute(pool).await.map_err(|_| Error::OutcomeUnknown)?;
    Ok(())
}

async fn acknowledge(pool: &PgPool, lease: &Lease, delivered: bool) -> Result<(), Error> {
    let mut transaction = pool.begin().await.map_err(|_| Error::Unavailable)?;
    let locked = sqlx::query("SELECT scope_id,fencing_token,state FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND event_id=$3 FOR UPDATE")
        .bind(NAMESPACE).bind(DESTINATION).bind(&lease.event_id)
        .fetch_optional(&mut *transaction).await.map_err(|_| Error::Unavailable)?
        .ok_or(Error::OutcomeUnknown)?;
    if locked
        .try_get::<String, _>("scope_id")
        .map_err(|_| Error::Unavailable)?
        != lease.scope_id
        || locked
            .try_get::<i64, _>("fencing_token")
            .map_err(|_| Error::Unavailable)?
            != lease.fence
        || locked
            .try_get::<String, _>("state")
            .map_err(|_| Error::Unavailable)?
            != "leased"
    {
        return Err(Error::OutcomeUnknown);
    }
    // Evaluate the database clock only after acquiring the row lock. A lock
    // wait must not preserve a pre-wait lease-validity decision.
    let changed = if delivered {
        sqlx::query("UPDATE apikit_outbox_records_v1 SET state='delivered',lease_until_ms=NULL,last_outcome='acknowledged',acknowledgement='handler_completed',updated_at_ms=(extract(epoch from clock_timestamp())*1000)::bigint WHERE namespace=$1 AND destination=$2 AND event_id=$3 AND scope_id=$4 AND fencing_token=$5 AND state='leased' AND lease_until_ms>(extract(epoch from clock_timestamp())*1000)::bigint")
            .bind(NAMESPACE).bind(DESTINATION).bind(&lease.event_id).bind(&lease.scope_id).bind(lease.fence)
            .execute(&mut *transaction).await
    } else {
        sqlx::query("UPDATE apikit_outbox_records_v1 SET state=CASE WHEN attempts<max_attempts AND retry_unknown THEN 'retry' ELSE 'unknown' END,lease_until_ms=NULL,next_attempt_ms=CASE WHEN attempts<max_attempts AND retry_unknown THEN (extract(epoch from clock_timestamp())*1000)::bigint+retry_delay_ms ELSE NULL END,last_outcome='unknown',had_unknown=true,updated_at_ms=(extract(epoch from clock_timestamp())*1000)::bigint WHERE namespace=$1 AND destination=$2 AND event_id=$3 AND scope_id=$4 AND fencing_token=$5 AND state='leased' AND lease_until_ms>(extract(epoch from clock_timestamp())*1000)::bigint")
            .bind(NAMESPACE).bind(DESTINATION).bind(&lease.event_id).bind(&lease.scope_id).bind(lease.fence)
            .execute(&mut *transaction).await
    }.map_err(|_| Error::OutcomeUnknown)?;
    if changed.rows_affected() != 1 {
        return Err(Error::OutcomeUnknown);
    }
    transaction
        .commit()
        .await
        .map_err(|_| Error::OutcomeUnknown)
}

pub async fn worker(service: Arc<Services>, stop: CancellationToken) -> Result<(), &'static str> {
    let mut ticks = tokio::time::interval(Duration::from_millis(50));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            _ = ticks.tick() => {}
        }
        let claim_started = tokio::time::Instant::now();
        let leases = match tokio::time::timeout(Duration::from_secs(2), claim(service.pool())).await
        {
            Ok(Ok(leases)) => leases,
            _ => continue, // storage outage: no claim of acknowledgement
        };
        // At most four borrowed futures, polled by this worker; no detached
        // children. Reserve the same two-second storage margin as APIKit.
        let deliveries = futures_util::future::join_all(leases.iter().map(|lease| async {
            let now = tokio::time::Instant::now();
            let deadline =
                (claim_started + Duration::from_secs(8)).min(now + Duration::from_secs(3));
            let delivered = now < deadline
                && matches!(
                    tokio::time::timeout_at(deadline, deliver(service.pool(), lease)).await,
                    Ok(Ok(()))
                );
            let settlement = (claim_started + Duration::from_secs(10))
                .min(tokio::time::Instant::now() + Duration::from_secs(2));
            let _ =
                tokio::time::timeout_at(settlement, acknowledge(service.pool(), lease, delivered))
                    .await;
        }));
        tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            _ = deliveries => {}
        }
    }
}

pub async fn retention(
    service: Arc<Services>,
    stop: CancellationToken,
) -> Result<(), &'static str> {
    let mut ticks = tokio::time::interval_at(
        tokio::time::Instant::now() + Duration::from_secs(30),
        Duration::from_secs(30),
    );
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => return Ok(()),
            _ = ticks.tick() => {}
        }
        // Unknown refresh/outbox outcomes are not deleted by this operation.
        let _ = tokio::time::timeout(Duration::from_secs(5), service.cleanup_expired(128)).await;
    }
}
