#![cfg(feature = "outbox-postgres")]

//! Real PostgreSQL acceptance. These tests never silently pass without a service:
//! use an explicitly provisioned disposable loopback database and `--ignored`.

use apikit_rs::{
    core::{
        events::{Event, EventEnvelope, EventError},
        CancellationToken, OperationContext, ResourceGraph, ResourceSpec, RunningResources,
    },
    integrations::{
        fixtures::{DisposableScope, PostgresFixture},
        sql::{sqlx, MigrationApproval, PoolBudget, Postgres, SqlError, TransactionError},
        OperationBudget,
    },
    outbox::{
        postgres::PostgresOutbox, Acknowledgement, ClaimRequest, DeliveryOutcome, OutboxError,
        OutboxRecord, OutboxRetry, OutboxState, OutboxStore, OutboxWriter, Settlement,
        StageReceipt,
    },
};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::time::Instant;

#[path = "support/outbox_process_recovery.rs"]
mod process_recovery;

#[derive(Serialize, Deserialize)]
struct Created {
    value: u64,
    private_value: String,
}

impl Event for Created {
    const NAME: &'static str = "outbox-test.created";
    const VERSION: u32 = 1;
}

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(10),
        CancellationToken::new(),
    )
}

fn record(value: u64, retry: OutboxRetry) -> OutboxRecord {
    OutboxRecord::new(
        "orders",
        &EventEnvelope::new(
            "outbox-tests",
            Created {
                value,
                private_value: "payload-must-never-appear-in-status".into(),
            },
        )
        .unwrap(),
        retry,
    )
    .unwrap()
}

fn retry(attempts: u32) -> OutboxRetry {
    OutboxRetry::at_least_once(attempts, Duration::from_millis(5)).unwrap()
}

fn claim_request(limit: usize, lease_ms: u64) -> ClaimRequest {
    ClaimRequest {
        destination: "orders".into(),
        limit,
        lease_duration: Duration::from_millis(lease_ms),
    }
}

struct Fixture {
    resources: RunningResources,
    pool: Arc<sqlx::PgPool>,
    store: PostgresOutbox,
    namespace: String,
    capacity: u32,
}

impl Fixture {
    async fn new(capacity: u32) -> Self {
        let scope = DisposableScope::new();
        let search_path = format!("\"{}\",pg_catalog", scope.name());
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new(
            "db",
            Postgres::from_env(
                "APIKIT_TEST_POSTGRES_URL",
                PoolBudget {
                    max_connections: 2,
                    ..PoolBudget::default()
                },
            )
            .allow_unencrypted_test_connection(),
        ));
        // This existing fixture checks the actual host is literal loopback and
        // owns cleanup before creating its unique, non-adoptable schema.
        let (owner, setup) = PostgresFixture::new("db", scope)
            .acknowledge_disposable_database()
            .setup_sql("CREATE TABLE business_rows (id BIGINT PRIMARY KEY)")
            .resources("outbox-owner", "outbox-ready");
        graph.add(owner);
        graph.add(setup);
        let resources = graph.start().await.expect("isolated PostgreSQL required");
        let parent = resources.registry().get::<sqlx::PgPool>("db").unwrap();
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(5))
            .after_connect(move |connection, _| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query("SELECT pg_catalog.set_config('search_path', $1, false)")
                        .bind(search_path)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(parent.connect_options().as_ref().clone())
            .await
            .unwrap();
        let pool = Arc::new(pool);
        let namespace = format!("test-{}", uuid::Uuid::new_v4().simple());
        let store = PostgresOutbox::new(pool.clone(), &namespace, capacity).unwrap();
        store
            .install(
                &context(),
                MigrationApproval::reviewed_target_and_migrations(),
            )
            .await
            .unwrap();
        Self {
            resources,
            pool,
            store,
            namespace,
            capacity,
        }
    }

    fn reopen(&self) -> PostgresOutbox {
        PostgresOutbox::new(self.pool.clone(), &self.namespace, self.capacity).unwrap()
    }

    async fn insert(&self, value: &OutboxRecord) {
        let mut transaction = self.pool.begin().await.unwrap();
        assert_eq!(
            OutboxWriter::stage(&self.store, &mut transaction, &context(), value)
                .await
                .unwrap(),
            StageReceipt::Staged
        );
        transaction.commit().await.unwrap();
    }

    async fn database_wait(&self, millis: u32) {
        // PostgreSQL wall time, not a paused Tokio clock, owns lease expiry.
        sqlx::query("SELECT pg_sleep($1)")
            .bind(f64::from(millis) / 1000.0)
            .execute(self.pool.as_ref())
            .await
            .unwrap();
    }

    async fn close(self) {
        self.pool.close().await;
        assert!(self.resources.shutdown().await.is_empty());
    }
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_business_and_event_share_commit_and_rollback() {
    let fixture = Fixture::new(4).await;
    let value = record(7, retry(3));
    for commit in [false, true] {
        let mut transaction = fixture.pool.begin().await.unwrap();
        sqlx::query("INSERT INTO business_rows VALUES (7)")
            .execute(&mut *transaction)
            .await
            .unwrap();
        assert_eq!(
            OutboxWriter::stage(&fixture.store, &mut transaction, &context(), &value)
                .await
                .unwrap(),
            StageReceipt::Staged
        );
        // Another connection cannot observe either half before COMMIT.
        assert!(fixture
            .store
            .get(&context(), value.key())
            .await
            .unwrap()
            .is_none());
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM business_rows")
            .fetch_one(fixture.pool.as_ref())
            .await
            .unwrap();
        assert_eq!(count, 0);
        if commit {
            transaction.commit().await.unwrap();
        } else {
            transaction.rollback().await.unwrap();
        }
        let persisted = fixture.store.get(&context(), value.key()).await.unwrap();
        assert_eq!(persisted.is_some(), commit);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM business_rows")
            .fetch_one(fixture.pool.as_ref())
            .await
            .unwrap();
        assert_eq!(count, i64::from(commit));
    }
    let restored = fixture.reopen();
    assert_eq!(
        restored
            .get(&context(), value.key())
            .await
            .unwrap()
            .unwrap()
            .state,
        OutboxState::Pending
    );
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_duplicate_is_immutable_and_capacity_is_transactional() {
    let fixture = Fixture::new(1).await;
    let value = record(1, retry(3));
    let mut rolled_back = fixture.pool.begin().await.unwrap();
    OutboxWriter::stage(&fixture.store, &mut rolled_back, &context(), &value)
        .await
        .unwrap();
    rolled_back.rollback().await.unwrap();
    fixture.insert(&value).await; // Rolled-back quota did not leak.
    let mut transaction = fixture.pool.begin().await.unwrap();
    assert_eq!(
        OutboxWriter::stage(&fixture.store, &mut transaction, &context(), &value)
            .await
            .unwrap(),
        StageReceipt::AlreadyStaged
    );
    transaction.commit().await.unwrap();

    let mut altered: serde_json::Value = serde_json::from_slice(value.event().as_bytes()).unwrap();
    altered["data"]["value"] = serde_json::json!(99);
    let envelope =
        EventEnvelope::<Created>::from_json(&serde_json::to_vec(&altered).unwrap(), 4096).unwrap();
    let conflict = OutboxRecord::new("orders", &envelope, retry(3)).unwrap();
    let mut transaction = fixture.pool.begin().await.unwrap();
    assert_eq!(
        OutboxWriter::stage(&fixture.store, &mut transaction, &context(), &conflict).await,
        Err(OutboxError::Conflict)
    );
    transaction.rollback().await.unwrap();
    let mut transaction = fixture.pool.begin().await.unwrap();
    assert_eq!(
        OutboxWriter::stage(
            &fixture.store,
            &mut transaction,
            &context(),
            &record(2, retry(3))
        )
        .await,
        Err(OutboxError::Capacity)
    );
    transaction.rollback().await.unwrap();
    assert_eq!(fixture.store.list(&context(), 8).await.unwrap().len(), 1);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_invalid_envelopes_do_not_commit_claims() {
    let fixture = Fixture::new(1).await;
    let value = record(1, retry(3));
    fixture.insert(&value).await;
    let original: serde_json::Value = serde_json::from_slice(value.event().as_bytes()).unwrap();
    let mut different_id = value.key().event_id().to_owned();
    different_id.replace_range(
        ..1,
        if different_id.starts_with('a') {
            "b"
        } else {
            "a"
        },
    );
    let invalid = OutboxError::Event(EventError::InvalidEnvelope);
    let mut corrupt = vec![("{".to_owned(), invalid)];
    for (field, replacement, error) in [
        ("envelope_version", serde_json::json!(2), invalid),
        ("version", serde_json::json!(0), invalid),
        ("traceparent", serde_json::json!("untrusted"), invalid),
        (
            "id",
            serde_json::json!("00000000-0000-0000-0000-000000000000"),
            invalid,
        ),
        (
            "id",
            serde_json::json!("AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA"),
            invalid,
        ),
        // Canonical but different from the persisted record identity.
        ("id", serde_json::json!(different_id), OutboxError::Invalid),
    ] {
        let mut changed = original.clone();
        changed[field] = replacement;
        corrupt.push((serde_json::to_string(&changed).unwrap(), error));
    }
    for (envelope, expected) in corrupt {
        sqlx::query("UPDATE apikit_outbox_records_v1 SET envelope=$2 WHERE namespace=$1")
            .bind(&fixture.namespace)
            .bind(envelope)
            .execute(fixture.pool.as_ref())
            .await
            .unwrap();
        assert_eq!(
            fixture
                .store
                .claim(&context(), &claim_request(1, 5000))
                .await
                .unwrap_err(),
            expected
        );
        let status = fixture
            .store
            .get(&context(), value.key())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status.state, OutboxState::Pending);
        assert_eq!(status.attempts, 0);
        assert_eq!(status.last_fencing_token, 0);
        assert!(status.lease_expires_at_unix_ms.is_none());
    }
    sqlx::query("UPDATE apikit_outbox_records_v1 SET envelope=$2 WHERE namespace=$1")
        .bind(&fixture.namespace)
        .bind(std::str::from_utf8(value.event().as_bytes()).unwrap())
        .execute(fixture.pool.as_ref())
        .await
        .unwrap();
    let lease = fixture
        .store
        .claim(&context(), &claim_request(1, 5000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(lease.record.event().as_bytes(), value.event().as_bytes());
    assert_eq!(lease.record.key(), value.key());
    assert_eq!((lease.attempt, lease.fencing_token), (1, 1));
    assert!(lease.record.event().principal().is_none());
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_waiting_producer_observes_commit_rollback_and_quota() {
    for (commit_first, duplicate, expected) in [
        (true, true, Ok(StageReceipt::AlreadyStaged)),
        (false, true, Ok(StageReceipt::Staged)),
        (true, false, Err(OutboxError::Capacity)),
    ] {
        let fixture = Fixture::new(1).await;
        let value = record(1, retry(3));
        let mut first = fixture.pool.begin().await.unwrap();
        let first_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *first)
            .await
            .unwrap();
        assert_eq!(
            fixture
                .store
                .stage(&mut first, &context(), &value)
                .await
                .unwrap(),
            StageReceipt::Staged
        );

        let mut second = fixture.pool.begin().await.unwrap();
        let second_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(&mut *second)
            .await
            .unwrap();
        let second_value = if duplicate {
            value.clone()
        } else {
            record(2, retry(3))
        };
        let second_store = fixture.reopen();
        let waiter = tokio::spawn(async move {
            let result = second_store
                .stage(&mut second, &context(), &second_value)
                .await;
            if result.is_ok() {
                second.commit().await.unwrap();
            } else {
                second.rollback().await.unwrap();
            }
            result
        });
        // Observe the actual database lock wait before resolving the first
        // transaction; a sleep alone would not exercise post-wait visibility.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let blocked: bool =
                    sqlx::query_scalar("SELECT $2 = ANY(pg_catalog.pg_blocking_pids($1))")
                        .bind(second_pid)
                        .bind(first_pid)
                        .fetch_one(fixture.pool.as_ref())
                        .await
                        .unwrap();
                if blocked {
                    break;
                }
                assert!(
                    !waiter.is_finished(),
                    "staging must wait for the namespace lock"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("second producer must reach the owned namespace lock");
        if commit_first {
            first.commit().await.unwrap();
        } else {
            first.rollback().await.unwrap();
        }
        assert_eq!(waiter.await.unwrap(), expected);
        let counts: (i64, i64) = sqlx::query_as(
            "SELECT retained_records, (SELECT count(*) FROM apikit_outbox_records_v1 WHERE namespace=$1) FROM apikit_outbox_namespaces_v1 WHERE namespace=$1",
        )
        .bind(&fixture.namespace)
        .fetch_one(fixture.pool.as_ref())
        .await
        .unwrap();
        assert_eq!(counts, (1, 1));
        assert!(fixture
            .store
            .get(&context(), value.key())
            .await
            .unwrap()
            .is_some());
        fixture.close().await;
    }
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_quota_write_failure_rolls_back_business_and_event() {
    let fixture = Fixture::new(1).await;
    // Fail the quota half of the combined write in this owned schema only.
    sqlx::raw_sql(
        "CREATE FUNCTION reject_outbox_quota() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'owned quota failure'; END $$;
         CREATE TRIGGER reject_outbox_quota BEFORE UPDATE OF retained_records ON apikit_outbox_namespaces_v1 FOR EACH ROW EXECUTE FUNCTION reject_outbox_quota()",
    )
    .execute(fixture.pool.as_ref())
    .await
    .unwrap();
    let value = record(1, retry(3));
    let mut transaction = fixture.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO business_rows VALUES (1)")
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert_eq!(
        fixture
            .store
            .stage(&mut transaction, &context(), &value)
            .await,
        Err(OutboxError::Storage)
    );
    transaction.rollback().await.unwrap();
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT retained_records, (SELECT count(*) FROM apikit_outbox_records_v1 WHERE namespace=$1), (SELECT count(*) FROM business_rows) FROM apikit_outbox_namespaces_v1 WHERE namespace=$1",
    )
    .bind(&fixture.namespace)
    .fetch_one(fixture.pool.as_ref())
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0));
    sqlx::query("DROP TRIGGER reject_outbox_quota ON apikit_outbox_namespaces_v1")
        .execute(fixture.pool.as_ref())
        .await
        .unwrap();
    fixture.insert(&value).await;
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT retained_records, (SELECT count(*) FROM apikit_outbox_records_v1 WHERE namespace=$1) FROM apikit_outbox_namespaces_v1 WHERE namespace=$1",
    )
    .bind(&fixture.namespace)
    .fetch_one(fixture.pool.as_ref())
    .await
    .unwrap();
    assert_eq!(counts, (1, 1));
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_concurrent_claims_are_disjoint_and_bounded() {
    let fixture = Fixture::new(8).await;
    for index in 0..4 {
        fixture.insert(&record(index, retry(3))).await;
    }
    let first_context = context();
    let second_context = context();
    let request = claim_request(2, 5000);
    let independent = fixture.reopen();
    let (first, second) = tokio::join!(
        fixture.store.claim(&first_context, &request),
        independent.claim(&second_context, &request),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 2);
    let keys: BTreeSet<_> = first
        .iter()
        .chain(&second)
        .map(|lease| lease.record.key())
        .collect();
    assert_eq!(keys.len(), 4);
    assert!(fixture
        .store
        .claim(&context(), &request)
        .await
        .unwrap()
        .is_empty());
    for lease in first.iter().chain(&second) {
        assert_eq!(lease.attempt, 1);
        assert_eq!(
            independent
                .settle(
                    &context(),
                    lease,
                    DeliveryOutcome::Acknowledged(Acknowledgement::HandlerCompleted)
                )
                .await
                .unwrap(),
            Settlement::Delivered
        );
    }
    assert!(fixture
        .store
        .list(&context(), 8)
        .await
        .unwrap()
        .iter()
        .all(|status| { status.state == OutboxState::Delivered && status.attempts == 1 }));
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_restart_recovers_expired_lease_and_fences_old_owner() {
    let fixture = Fixture::new(4).await;
    // The normal service gate reconstructs the adapter and pool. An explicitly
    // opted-in parent fixture can additionally restart its own PostgreSQL process;
    // this test never executes pg_ctl or accepts a process/data-directory target.
    let restart_control =
        std::env::var_os("APIKIT_TEST_POSTGRES_RESTART_CONTROL").map(std::path::PathBuf::from);
    let restart_opt_in = std::env::var("APIKIT_TEST_POSTGRES_RESTART").ok();
    assert!(
        restart_opt_in.as_deref().is_none_or(|value| value == "1"),
        "the process restart opt-in must be exactly 1 when present"
    );
    assert_eq!(
        restart_control.is_some(),
        restart_opt_in.as_deref() == Some("1"),
        "process restart requires both explicit opt-in and a parent-owned control directory"
    );
    if let Some(control) = &restart_control {
        assert!(control.is_absolute() && control.is_dir());
        assert!(!control.join("ready").exists());
        assert!(!control.join("restarted").exists());
        let durability: (String, String) = sqlx::query_as(
            "SELECT current_setting('fsync'), current_setting('synchronous_commit')",
        )
        .fetch_one(fixture.pool.as_ref())
        .await
        .unwrap();
        assert_eq!(durability, ("on".into(), "on".into()));
    }
    let original_server_start: String =
        sqlx::query_scalar("SELECT pg_postmaster_start_time()::text")
            .fetch_one(fixture.pool.as_ref())
            .await
            .unwrap();
    let value = record(1, retry(3));
    let mut transaction = fixture.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO business_rows VALUES (1)")
        .execute(&mut *transaction)
        .await
        .unwrap();
    assert_eq!(
        OutboxWriter::stage(&fixture.store, &mut transaction, &context(), &value)
            .await
            .unwrap(),
        StageReceipt::Staged
    );
    transaction.commit().await.unwrap();
    let original = fixture.reopen();
    let old = original
        .claim(&context(), &claim_request(1, 250))
        .await
        .unwrap()
        .remove(0);
    let renewed = original
        .renew(&context(), &old, Duration::from_millis(500))
        .await
        .unwrap();
    assert_eq!(renewed.fencing_token, old.fencing_token);
    assert!(renewed.expires_at_unix_ms >= old.expires_at_unix_ms);
    fixture.database_wait(650).await;
    assert_eq!(
        original
            .settle(
                &context(),
                &old,
                DeliveryOutcome::Acknowledged(Acknowledgement::RemoteAcknowledged)
            )
            .await,
        Err(OutboxError::LeaseLost)
    );
    assert!(matches!(
        original
            .renew(&context(), &old, Duration::from_secs(1))
            .await,
        Err(OutboxError::LeaseLost)
    ));
    let schema: String = sqlx::query_scalar("SELECT current_schema()")
        .fetch_one(fixture.pool.as_ref())
        .await
        .unwrap();
    let connection_options = fixture.pool.connect_options().as_ref().clone();
    drop(original);
    // Close every connection owned by the original adapter before reconnecting.
    // Only the separate fixture cleanup owner remains; no adapter/pool state is
    // transferred to the newly established SQLx pool.
    fixture.pool.close().await;
    if let Some(control) = &restart_control {
        use std::io::Write;
        std::fs::File::create_new(control.join("ready"))
            .unwrap()
            .write_all(original_server_start.as_bytes())
            .unwrap();
        tokio::time::timeout(Duration::from_secs(30), async {
            while !control.join("restarted").exists() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("the parent fixture must restart its owned database within the bound");
    }
    let search_path = format!("\"{schema}\",pg_catalog");
    let reopened_pool = Arc::new(
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(5))
            .after_connect(move |connection, _| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query("SELECT pg_catalog.set_config('search_path', $1, false)")
                        .bind(search_path)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(connection_options)
            .await
            .unwrap(),
    );
    let current_server_start: String =
        sqlx::query_scalar("SELECT pg_postmaster_start_time()::text")
            .fetch_one(reopened_pool.as_ref())
            .await
            .unwrap();
    if restart_control.is_some() {
        assert_ne!(original_server_start, current_server_start);
        eprintln!("outbox recovery mode: actual PostgreSQL process restart verified");
    } else {
        assert_eq!(original_server_start, current_server_start);
        eprintln!("outbox recovery mode: pool reconstruction only; process restart unverified");
    }
    let business_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM business_rows WHERE id=1")
        .fetch_one(reopened_pool.as_ref())
        .await
        .unwrap();
    assert_eq!(business_rows, 1);
    let restarted =
        PostgresOutbox::new(reopened_pool.clone(), &fixture.namespace, fixture.capacity).unwrap();
    let new = restarted
        .claim(&context(), &claim_request(1, 5000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(new.record.key(), value.key());
    assert_eq!(new.record.event().as_bytes(), value.event().as_bytes());
    assert_eq!(new.attempt, 2);
    assert!(new.fencing_token > old.fencing_token);
    assert_eq!(
        restarted
            .settle(&context(), &old, DeliveryOutcome::Rejected)
            .await,
        Err(OutboxError::LeaseLost)
    );
    assert_eq!(
        restarted
            .settle(
                &context(),
                &new,
                DeliveryOutcome::Acknowledged(Acknowledgement::DurablyAccepted)
            )
            .await
            .unwrap(),
        Settlement::Delivered
    );
    let status = restarted
        .get(&context(), value.key())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.state, OutboxState::Delivered);
    assert_eq!(status.attempts, 2);
    assert!(status.had_unknown_outcome);
    // A repeated acknowledgement cannot count a second successful settlement.
    assert_eq!(
        restarted
            .settle(
                &context(),
                &new,
                DeliveryOutcome::Acknowledged(Acknowledgement::DurablyAccepted)
            )
            .await,
        Err(OutboxError::LeaseLost)
    );
    assert_eq!(restarted.list(&context(), 4).await.unwrap().len(), 1);
    drop(restarted);
    reopened_pool.close().await;
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_unknown_requires_opt_in_and_exhaustion_preserves_ambiguity() {
    let fixture = Fixture::new(4).await;
    let once = record(1, OutboxRetry::once());
    fixture.insert(&once).await;
    let abandoned = fixture
        .store
        .claim(&context(), &claim_request(1, 30))
        .await
        .unwrap()
        .remove(0);
    fixture.database_wait(80).await;
    assert!(fixture
        .reopen()
        .claim(&context(), &claim_request(1, 1000))
        .await
        .unwrap()
        .is_empty());
    let status = fixture
        .store
        .get(&context(), once.key())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.state, OutboxState::Unknown);
    assert!(status.had_unknown_outcome);
    assert_eq!(status.attempts, 1);
    assert_eq!(
        fixture
            .store
            .settle(&context(), &abandoned, DeliveryOutcome::Rejected)
            .await,
        Err(OutboxError::LeaseLost)
    );

    let retryable = record(2, retry(2));
    fixture.insert(&retryable).await;
    let first = fixture
        .store
        .claim(&context(), &claim_request(1, 1000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        fixture
            .store
            .settle(&context(), &first, DeliveryOutcome::Unknown)
            .await
            .unwrap(),
        Settlement::RetryScheduled
    );
    fixture.database_wait(20).await;
    let second = fixture
        .store
        .claim(&context(), &claim_request(1, 1000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(second.record.key(), retryable.key());
    assert_eq!(second.attempt, 2);
    // A later definite rejection cannot erase possible first-attempt effects.
    assert_eq!(
        fixture
            .store
            .settle(&context(), &second, DeliveryOutcome::Rejected)
            .await
            .unwrap(),
        Settlement::Unknown
    );
    let status = fixture
        .reopen()
        .get(&context(), retryable.key())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.state, OutboxState::Unknown);
    assert!(status.had_unknown_outcome);
    assert!(fixture
        .store
        .claim(&context(), &claim_request(4, 1000))
        .await
        .unwrap()
        .is_empty());
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_retry_delay_and_attempt_exhaustion_are_persisted() {
    let fixture = Fixture::new(4).await;
    let value = record(
        1,
        OutboxRetry::at_least_once(2, Duration::from_millis(100)).unwrap(),
    );
    fixture.insert(&value).await;
    let first = fixture
        .store
        .claim(&context(), &claim_request(1, 1000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(
        fixture
            .store
            .settle(&context(), &first, DeliveryOutcome::Retryable)
            .await
            .unwrap(),
        Settlement::RetryScheduled
    );
    assert!(fixture
        .reopen()
        .claim(&context(), &claim_request(1, 1000))
        .await
        .unwrap()
        .is_empty());
    fixture.database_wait(140).await;
    let second = fixture
        .reopen()
        .claim(&context(), &claim_request(1, 1000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(second.attempt, 2);
    assert_eq!(
        fixture
            .store
            .settle(&context(), &second, DeliveryOutcome::Retryable)
            .await
            .unwrap(),
        Settlement::Dead
    );
    let status = fixture
        .store
        .get(&context(), value.key())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.state, OutboxState::Dead);
    assert!(!status.had_unknown_outcome);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_namespace_isolation_and_payload_free_observation() {
    let fixture = Fixture::new(4).await;
    let other = PostgresOutbox::new(fixture.pool.clone(), "other-namespace", 4).unwrap();
    other
        .install(
            &context(),
            MigrationApproval::reviewed_target_and_migrations(),
        )
        .await
        .unwrap();
    let value = record(1, retry(3));
    fixture.insert(&value).await;
    assert!(other.get(&context(), value.key()).await.unwrap().is_none());
    assert!(other
        .claim(&context(), &claim_request(1, 1000))
        .await
        .unwrap()
        .is_empty());
    let mut transaction = fixture.pool.begin().await.unwrap();
    assert_eq!(
        OutboxWriter::stage(&other, &mut transaction, &context(), &value)
            .await
            .unwrap(),
        StageReceipt::Staged
    );
    transaction.commit().await.unwrap();
    let first = fixture
        .store
        .claim(&context(), &claim_request(1, 5000))
        .await
        .unwrap()
        .remove(0);
    let second = other
        .claim(&context(), &claim_request(1, 5000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(first.record.key(), second.record.key());
    assert_eq!(first.fencing_token, second.fencing_token);
    assert_eq!(first.attempt, second.attempt);
    // Event ID + numeric fence alone are insufficient: independently valid
    // leases for two namespaces must never authorize each other's updates.
    assert_eq!(
        other
            .settle(
                &context(),
                &first,
                DeliveryOutcome::Acknowledged(Acknowledgement::HandlerCompleted)
            )
            .await,
        Err(OutboxError::LeaseLost)
    );
    assert!(matches!(
        other
            .renew(&context(), &first, Duration::from_secs(1))
            .await,
        Err(OutboxError::LeaseLost)
    ));
    assert_eq!(
        fixture
            .store
            .settle(&context(), &second, DeliveryOutcome::Rejected)
            .await,
        Err(OutboxError::LeaseLost)
    );
    assert!(matches!(
        fixture
            .store
            .renew(&context(), &second, Duration::from_secs(1))
            .await,
        Err(OutboxError::LeaseLost)
    ));
    assert_eq!(
        other
            .get(&context(), value.key())
            .await
            .unwrap()
            .unwrap()
            .state,
        OutboxState::Leased
    );
    let status = fixture
        .store
        .get(&context(), value.key())
        .await
        .unwrap()
        .unwrap();
    let observation = serde_json::to_string(&status).unwrap();
    assert!(!observation.contains("payload-must-never-appear-in-status"));
    assert!(!observation.contains("private_value"));
    assert!(!format!("{value:?}").contains("payload-must-never-appear-in-status"));
    for (store, lease) in [(&fixture.store, &first), (&other, &second)] {
        assert_eq!(
            store
                .settle(
                    &context(),
                    lease,
                    DeliveryOutcome::Acknowledged(Acknowledgement::HandlerCompleted)
                )
                .await
                .unwrap(),
            Settlement::Delivered
        );
    }
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_cancelled_operations_do_not_claim_or_stage_work() {
    let fixture = Fixture::new(4).await;
    let value = record(1, retry(3));
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let cancelled = OperationContext::new(Instant::now() + Duration::from_secs(5), cancellation);
    let mut transaction = fixture.pool.begin().await.unwrap();
    assert!(
        OutboxWriter::stage(&fixture.store, &mut transaction, &cancelled, &value)
            .await
            .is_err()
    );
    transaction.rollback().await.unwrap();
    assert!(fixture
        .store
        .get(&context(), value.key())
        .await
        .unwrap()
        .is_none());
    fixture.insert(&value).await;
    assert!(fixture
        .store
        .claim(&cancelled, &claim_request(1, 1000))
        .await
        .is_err());
    assert_eq!(
        fixture
            .store
            .get(&context(), value.key())
            .await
            .unwrap()
            .unwrap()
            .attempts,
        0
    );
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_existing_transaction_owner_preserves_domain_and_unknown_commit_errors() {
    let fixture = Fixture::new(4).await;
    let value = record(1, retry(3));
    let staged = value.clone();
    let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
    let domain: Result<(), TransactionError<OutboxError>> = fixture
        .store
        .transaction(&budget, move |mut transaction| {
            Box::pin(async move {
                sqlx::query("INSERT INTO business_rows VALUES (1)")
                    .execute(transaction.connection())
                    .await
                    .map_err(|_| OutboxError::Storage)?;
                transaction.stage(&staged).await?;
                Err(OutboxError::Conflict)
            })
        })
        .await;
    assert!(matches!(
        domain,
        Err(TransactionError::Body(OutboxError::Conflict))
    ));
    assert!(fixture
        .store
        .get(&context(), value.key())
        .await
        .unwrap()
        .is_none());

    sqlx::query("CREATE TABLE commit_failure (business_id BIGINT REFERENCES business_rows(id) DEFERRABLE INITIALLY DEFERRED)")
        .execute(fixture.pool.as_ref()).await.unwrap();
    let staged = value.clone();
    let commit_failure: Result<(), TransactionError<OutboxError>> = fixture
        .store
        .transaction(&budget, move |mut transaction| {
            Box::pin(async move {
                sqlx::query("INSERT INTO business_rows VALUES (1)")
                    .execute(transaction.connection())
                    .await
                    .map_err(|_| OutboxError::Storage)?;
                transaction.stage(&staged).await?;
                // PostgreSQL accepts the body and rejects the deferred constraint
                // at COMMIT. The existing transaction owner conservatively reports
                // unknown commit; the outbox must not swallow it or retry the body.
                sqlx::query("INSERT INTO commit_failure VALUES (999)")
                    .execute(transaction.connection())
                    .await
                    .map_err(|_| OutboxError::Storage)?;
                Ok(())
            })
        })
        .await;
    assert!(matches!(
        commit_failure,
        Err(TransactionError::Sql(SqlError::CommitOutcomeUnknown))
    ));
    assert!(fixture
        .store
        .get(&context(), value.key())
        .await
        .unwrap()
        .is_none());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM business_rows")
        .fetch_one(fixture.pool.as_ref())
        .await
        .unwrap();
    assert_eq!(count, 0);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_retention_is_explicit_bounded_and_keeps_unresolved_records() {
    let fixture = Fixture::new(2).await;
    let delivered = record(1, retry(3));
    let pending = record(2, retry(3));
    fixture.insert(&delivered).await;
    let lease = fixture
        .store
        .claim(&context(), &claim_request(1, 5000))
        .await
        .unwrap()
        .remove(0);
    fixture
        .store
        .settle(
            &context(),
            &lease,
            DeliveryOutcome::Acknowledged(Acknowledgement::HandlerCompleted),
        )
        .await
        .unwrap();
    fixture.insert(&pending).await;
    assert_eq!(
        fixture
            .store
            .purge_delivered(&context(), Duration::from_nanos(1), 1)
            .await,
        Err(OutboxError::Invalid)
    );
    assert_eq!(
        fixture
            .store
            .purge_delivered(&context(), Duration::from_secs(3600), 1)
            .await
            .unwrap(),
        0
    );
    fixture.database_wait(20).await;
    assert_eq!(
        fixture
            .store
            .purge_delivered(&context(), Duration::from_millis(1), 1)
            .await
            .unwrap(),
        1
    );
    assert!(fixture
        .store
        .get(&context(), delivered.key())
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        fixture
            .store
            .get(&context(), pending.key())
            .await
            .unwrap()
            .unwrap()
            .state,
        OutboxState::Pending
    );
    // Purging frees capacity AND deliberately ends deduplication for that key.
    fixture.insert(&delivered).await;
    assert_eq!(fixture.store.list(&context(), 8).await.unwrap().len(), 2);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_expiry_while_waiting_for_row_lock_cannot_renew_or_settle() {
    for renew in [false, true] {
        // A failed mutation drops its SQLx transaction, which queues rollback.
        // Reusing that row immediately could make SKIP LOCKED truthfully return
        // no lease before rollback is flushed. Keep the two lock-expiry cases
        // independent; neither case depends on asynchronous cleanup of the other.
        let fixture = Fixture::new(4).await;
        let value = record(1, retry(4));
        fixture.insert(&value).await;
        let lease = fixture
            .store
            .claim(&context(), &claim_request(1, 150))
            .await
            .unwrap()
            .remove(0);
        let mut holder = fixture.pool.begin().await.unwrap();
        sqlx::query("SELECT event_id FROM apikit_outbox_records_v1 WHERE namespace=$1 AND destination=$2 AND event_id=$3 FOR UPDATE")
            .bind(&fixture.namespace).bind(value.key().destination()).bind(value.key().event_id())
            .fetch_one(&mut *holder).await.unwrap();
        {
            let context = context();
            let mutation = async {
                if renew {
                    fixture
                        .store
                        .renew(&context, &lease, Duration::from_secs(1))
                        .await
                        .map(|_| ())
                } else {
                    fixture
                        .store
                        .settle(
                            &context,
                            &lease,
                            DeliveryOutcome::Acknowledged(Acknowledgement::RemoteAcknowledged),
                        )
                        .await
                        .map(|_| ())
                }
            };
            tokio::pin!(mutation);
            // Poll the real query while another transaction owns the row lock.
            // Keeping the pinned future preserves the same pending SQL operation.
            assert!(
                tokio::time::timeout(Duration::from_millis(25), &mut mutation)
                    .await
                    .is_err()
            );
            fixture.database_wait(220).await;
            holder.rollback().await.unwrap();
            assert_eq!(mutation.await, Err(OutboxError::LeaseLost));
        }
        fixture.close().await;
    }
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_concurrent_staging_cannot_overrun_namespace_quota() {
    let fixture = Fixture::new(1).await;
    let first = record(1, retry(3));
    let second = record(2, retry(3));
    let insert = |value: OutboxRecord| {
        let pool = fixture.pool.clone();
        let store = fixture.reopen();
        async move {
            let mut transaction = pool.begin().await.unwrap();
            let result = store.stage(&mut transaction, &context(), &value).await;
            if result.is_ok() {
                transaction.commit().await.unwrap();
            } else {
                transaction.rollback().await.unwrap();
            }
            result
        }
    };
    let (first, second) = tokio::join!(insert(first), insert(second));
    assert!(matches!(
        (first, second),
        (Ok(StageReceipt::Staged), Err(OutboxError::Capacity))
            | (Err(OutboxError::Capacity), Ok(StageReceipt::Staged))
    ));
    assert_eq!(fixture.store.list(&context(), 8).await.unwrap().len(), 1);
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_outbox_same_namespace_in_separate_schemas_has_distinct_lease_authority() {
    let first = Fixture::new(4).await;
    let second = Fixture::new(4).await;
    let other = PostgresOutbox::new(second.pool.clone(), &first.namespace, 4).unwrap();
    other
        .install(
            &context(),
            MigrationApproval::reviewed_target_and_migrations(),
        )
        .await
        .unwrap();
    let value = record(1, retry(3));
    first.insert(&value).await;
    let mut transaction = second.pool.begin().await.unwrap();
    other
        .stage(&mut transaction, &context(), &value)
        .await
        .unwrap();
    transaction.commit().await.unwrap();
    let lease = first
        .store
        .claim(&context(), &claim_request(1, 5000))
        .await
        .unwrap()
        .remove(0);
    let counterpart = other
        .claim(&context(), &claim_request(1, 5000))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(lease.record.key(), counterpart.record.key());
    assert_eq!(lease.fencing_token, counterpart.fencing_token);
    assert_eq!(lease.attempt, counterpart.attempt);
    assert_eq!(
        other
            .settle(
                &context(),
                &lease,
                DeliveryOutcome::Acknowledged(Acknowledgement::HandlerCompleted)
            )
            .await,
        Err(OutboxError::LeaseLost)
    );
    assert!(matches!(
        other
            .renew(&context(), &lease, Duration::from_secs(1))
            .await,
        Err(OutboxError::LeaseLost)
    ));
    // Correctly scoped evidence still works after the rejected cross-scope attempts.
    assert_eq!(
        other
            .settle(
                &context(),
                &counterpart,
                DeliveryOutcome::Acknowledged(Acknowledgement::HandlerCompleted)
            )
            .await
            .unwrap(),
        Settlement::Delivered
    );
    assert_eq!(
        first
            .store
            .get(&context(), value.key())
            .await
            .unwrap()
            .unwrap()
            .state,
        OutboxState::Leased
    );
    second.close().await;
    first.close().await;
}
