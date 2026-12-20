//! Owned child-process failure boundaries, with the parent retaining schema cleanup.
//! These use real APIKit request/worker owners and native PostgreSQL transactions.
//! They do not simulate power loss, HA, an external receiver or exactly-once delivery.

use super::*;
use apikit_rs::{
    axum::{body::Body, http::Request},
    core::{events::EventMessage, Registry, Resource, ResourceError, ResourceKey},
    outbox::{
        postgres::PostgresOutboxResource, Outbox, OutboxDelivery, OutboxLease, OutboxPolicy,
        OutboxScope,
    },
    Access, Api, Config, Endpoint, HttpMethod,
};
use async_trait::async_trait;
use std::{
    future::pending,
    io::Write,
    net::IpAddr,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::OnceLock,
};
use tower::ServiceExt;

const CHILD_CONTROL: &str = "APIKIT_OUTBOX_DEATH_CHILD_CONTROL";
const SQL: ResourceKey<sqlx::PgPool> = ResourceKey::new("death-test-db");
const STORE: ResourceKey<PostgresOutbox> = ResourceKey::new("death-test-outbox");
const BOUND: Duration = Duration::from_secs(20);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    namespace: String,
    capacity: u32,
    event: String,
    mode: String,
    retry_unknown: bool,
}

impl Manifest {
    fn record(&self) -> OutboxRecord {
        OutboxRecord::from_message(
            "orders",
            EventMessage::from_json(self.event.as_bytes(), 1024 * 1024).unwrap(),
            OutboxRetry::new(3, Duration::from_millis(5), self.retry_unknown).unwrap(),
        )
        .unwrap()
    }
}

struct OwnedChild {
    child: Child,
    directory: PathBuf,
}

impl OwnedChild {
    async fn start(fixture: &Fixture, value: &OutboxRecord, mode: &str, test: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "apikit-outbox-child-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir(&directory).unwrap();
        let schema: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(fixture.pool.as_ref())
            .await
            .unwrap();
        let manifest = Manifest {
            schema,
            namespace: fixture.namespace.clone(),
            capacity: fixture.capacity,
            event: String::from_utf8(value.event().as_bytes().to_vec()).unwrap(),
            mode: mode.into(),
            retry_unknown: value.retry().retry_unknown(),
        };
        std::fs::write(
            directory.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let log = std::fs::File::create_new(directory.join("child.log")).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                test,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD_CONTROL, &directory)
            .env_remove("APIKIT_TEST_POSTGRES_RESTART")
            .env_remove("APIKIT_TEST_POSTGRES_RESTART_CONTROL")
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        Self { child, directory }
    }

    async fn ready(&mut self) {
        tokio::time::timeout(BOUND, async {
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    panic!(
                        "owned child exited before its failure boundary: {status}; {}",
                        self.log()
                    );
                }
                if self.directory.join("ready").is_file() {
                    assert_eq!(
                        std::fs::read_to_string(self.directory.join("ready")).unwrap(),
                        self.child.id().to_string()
                    );
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owned child must reach the exact failure boundary");
    }

    async fn kill_and_reap(&mut self) {
        assert!(self.child.try_wait().unwrap().is_none());
        self.child.kill().unwrap();
        let status = self.wait().await;
        assert!(!status.success());
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(
                status.signal(),
                Some(9),
                "death must bypass graceful cleanup"
            );
        }
    }

    async fn wait(&mut self) -> std::process::ExitStatus {
        tokio::time::timeout(BOUND, async {
            loop {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("owned child must exit and be reaped within the bound")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.directory.join("child.log")).unwrap()
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            loop {
                if self.child.try_wait().ok().flatten().is_some() {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    // A failed assertion must not hang the test process while
                    // reaping. Preserve the owned child's control/log directory
                    // when even forced teardown cannot be confirmed.
                    if std::thread::panicking() {
                        eprintln!(
                            "owned process cleanup exceeded its bound; retained {}",
                            self.directory.display()
                        );
                        return;
                    }
                    panic!(
                        "owned process cleanup exceeded its bound; retained {}",
                        self.directory.display()
                    );
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        // A failed assertion still owns child teardown and temporary control data.
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn signal_boundary(directory: &Path) {
    let temporary = directory.join("ready.tmp");
    let mut file = std::fs::File::create_new(&temporary).unwrap();
    write!(file, "{}", std::process::id()).unwrap();
    file.flush().unwrap();
    std::fs::rename(temporary, directory.join("ready")).unwrap();
}

struct ChildPool {
    schema: String,
    handle: Arc<OnceLock<Arc<sqlx::PgPool>>>,
}

#[async_trait]
impl Resource for ChildPool {
    type Handle = sqlx::PgPool;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        let options: sqlx::postgres::PgConnectOptions = std::env::var("APIKIT_TEST_POSTGRES_URL")
            .map_err(|_| ResourceError)?
            .parse()
            .map_err(|_| ResourceError)?;
        // Only a parent-owned disposable loopback schema can enter this helper.
        if !options
            .get_host()
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
            || !self.schema.starts_with("fixture_")
            || self.schema.len() != 40
            || !self.schema[8..]
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(ResourceError);
        }
        let search_path = format!("\"{}\",pg_catalog", self.schema);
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
            .connect_with(options)
            .await
            .map_err(|_| ResourceError)?;
        self.handle
            .set(Arc::new(pool.clone()))
            .map_err(|_| ResourceError)?;
        Ok(pool)
    }

    async fn stop(&self, pool: Arc<Self::Handle>) -> Result<(), ResourceError> {
        pool.close().await;
        Ok(())
    }
}

struct DurableInbox {
    pool: Arc<OnceLock<Arc<sqlx::PgPool>>>,
    pause: Option<PathBuf>,
}

#[async_trait]
impl OutboxDelivery for DurableInbox {
    async fn deliver(&self, operation: &OperationContext, value: &OutboxRecord) -> DeliveryOutcome {
        let pool = self.pool.get().unwrap();
        let receipt = operation
            .run(async {
                let mut tx = pool.begin().await.unwrap();
                let inserted = sqlx::query(
                    "INSERT INTO receiver_inbox(destination,event_id,envelope) VALUES ($1,$2,$3) \
                 ON CONFLICT (destination,event_id) DO NOTHING",
                )
                .bind(value.key().destination())
                .bind(value.key().event_id())
                .bind(std::str::from_utf8(value.event().as_bytes()).unwrap())
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected();
                let retained: String = sqlx::query_scalar(
                    "SELECT envelope FROM receiver_inbox WHERE destination=$1 AND event_id=$2",
                )
                .bind(value.key().destination())
                .bind(value.key().event_id())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
                assert_eq!(retained.as_bytes(), value.event().as_bytes());
                if inserted == 1 {
                    sqlx::query("INSERT INTO receiver_effects(event_id,effects) VALUES ($1,1)")
                        .bind(value.key().event_id())
                        .execute(&mut *tx)
                        .await
                        .unwrap();
                }
                // Receiver idempotency and its business effect are one native transaction.
                tx.commit().await.unwrap();
            })
            .await;
        if receipt.is_err() {
            return DeliveryOutcome::Unknown;
        }
        if let Some(directory) = &self.pause {
            signal_boundary(directory);
            pending::<()>().await; // Parent kills the process before acknowledgement.
        }
        DeliveryOutcome::Acknowledged(Acknowledgement::DurablyAccepted)
    }
}

async fn child_entry(directory: PathBuf) {
    assert!(directory.is_absolute() && directory.is_dir());
    assert!(directory
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("apikit-outbox-child-"));
    let manifest: Manifest =
        serde_json::from_slice(&std::fs::read(directory.join("manifest.json")).unwrap()).unwrap();
    let value = manifest.record();
    let pool = Arc::new(OnceLock::new());
    let mut api = Api::new("owned-process-death")
        .config(Config {
            request_timeout: Duration::from_secs(30),
            ..Config::default()
        })
        .resource(SQL.spec(ChildPool {
            schema: manifest.schema.clone(),
            handle: pool.clone(),
        }))
        .resource(
            STORE
                .spec(
                    PostgresOutboxResource::new(
                        SQL.clone(),
                        &manifest.namespace,
                        manifest.capacity,
                    )
                    .unwrap(),
                )
                .depends_on(SQL.name()),
        );
    if matches!(manifest.mode.as_str(), "uncommitted" | "committed") {
        let commit = manifest.mode == "committed";
        api = api.route(
            Endpoint::new(HttpMethod::Post, "/create", Access::Public, 204),
            move |apikit_rs::axum::extract::State(state): apikit_rs::axum::extract::State<
                apikit_rs::AppState,
            >| {
                let value = value.clone();
                let directory = directory.clone();
                async move {
                    let pool = state.require(&SQL).unwrap();
                    let store = state.require(&STORE).unwrap();
                    let mut tx = pool.begin().await.unwrap();
                    sqlx::query("INSERT INTO business_rows(id) VALUES (1)")
                        .execute(&mut *tx)
                        .await
                        .unwrap();
                    assert_eq!(
                        store.stage(&mut tx, &context(), &value).await.unwrap(),
                        StageReceipt::Staged
                    );
                    if commit {
                        tx.commit().await.unwrap();
                        signal_boundary(&directory);
                        pending::<()>().await;
                    } else {
                        signal_boundary(&directory);
                        pending::<()>().await;
                        // Keep the actual native guard in this request until process death.
                        tx.rollback().await.unwrap();
                    }
                    apikit_rs::axum::http::StatusCode::NO_CONTENT
                }
            },
        );
        let running = api.build().await.unwrap();
        let _ = running
            .router()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/create")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        panic!("the parent must kill the application before any response or shutdown");
    }
    assert!(matches!(manifest.mode.as_str(), "worker" | "resume"));
    let pause = (manifest.mode == "worker").then_some(directory);
    let running = api
        .outbox(
            Outbox::new(
                &STORE,
                OutboxPolicy {
                    workers: 1,
                    batch_size: 1,
                    lease_duration: Duration::from_secs(4),
                    delivery_timeout: Duration::from_secs(2),
                    storage_timeout: Duration::from_millis(500),
                    poll_interval: Duration::from_millis(10),
                },
            )
            .destination("orders", Arc::new(DurableInbox { pool, pause }))
            .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running.start_outbox().unwrap();
    if manifest.mode == "worker" {
        pending::<()>().await;
    } else {
        tokio::time::timeout(BOUND, async {
            loop {
                let status = running
                    .outbox()
                    .unwrap()
                    .get(&context(), value.key())
                    .await
                    .unwrap()
                    .unwrap();
                if status.state == OutboxState::Delivered {
                    assert_eq!(status.attempts, 2);
                    assert!(status.had_unknown_outcome);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("restarted worker must reconcile the durable inbox and settle");
        running.shutdown().await.unwrap();
    }
}

async fn child_or_parent() -> bool {
    if let Some(directory) = std::env::var_os(CHILD_CONTROL) {
        child_entry(PathBuf::from(directory)).await;
        true
    } else {
        false
    }
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_application_death_keeps_business_and_outbox_atomic() {
    if child_or_parent().await {
        return;
    }
    for committed in [false, true] {
        let fixture = Fixture::new(4).await;
        let value = record(1, retry(3));
        let mut child = OwnedChild::start(
            &fixture,
            &value,
            if committed {
                "committed"
            } else {
                "uncommitted"
            },
            "process_recovery::postgres_application_death_keeps_business_and_outbox_atomic",
        )
        .await;
        child.ready().await;
        child.kill_and_reap().await;
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM business_rows")
            .fetch_one(fixture.pool.as_ref())
            .await
            .unwrap();
        assert_eq!(rows, i64::from(committed));
        let reopened = fixture.reopen();
        let status = reopened.get(&context(), value.key()).await.unwrap();
        assert_eq!(status.is_some(), committed);
        if let Some(status) = status {
            assert_eq!(status.state, OutboxState::Pending);
            assert_eq!(status.attempts, 0);
        }
        // Reusing the original identity reconciles a lost application response;
        // it cannot duplicate either business data or the retained event.
        let mut tx = fixture.pool.begin().await.unwrap();
        let inserted =
            sqlx::query("INSERT INTO business_rows(id) VALUES (1) ON CONFLICT DO NOTHING")
                .execute(&mut *tx)
                .await
                .unwrap()
                .rows_affected();
        assert_eq!(inserted, u64::from(!committed));
        assert_eq!(
            reopened.stage(&mut tx, &context(), &value).await.unwrap(),
            if committed {
                StageReceipt::AlreadyStaged
            } else {
                StageReceipt::Staged
            }
        );
        tx.commit().await.unwrap();
        assert_eq!(reopened.list(&context(), 4).await.unwrap().len(), 1);
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM business_rows")
            .fetch_one(fixture.pool.as_ref())
            .await
            .unwrap();
        assert_eq!(rows, 1);
        drop(child);
        fixture.close().await;
    }
}

async fn worker_death(retry_unknown: bool, test: &str) {
    let fixture = Fixture::new(4).await;
    sqlx::raw_sql("CREATE TABLE receiver_inbox(destination TEXT NOT NULL, event_id TEXT NOT NULL, envelope TEXT NOT NULL, PRIMARY KEY(destination,event_id)); \
        CREATE TABLE receiver_effects(event_id TEXT PRIMARY KEY, effects INTEGER NOT NULL CHECK(effects=1))")
        .execute(fixture.pool.as_ref()).await.unwrap();
    let value = record(
        1,
        OutboxRetry::new(3, Duration::from_millis(5), retry_unknown).unwrap(),
    );
    let mut tx = fixture.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO business_rows(id) VALUES (1)")
        .execute(&mut *tx)
        .await
        .unwrap();
    fixture
        .store
        .stage(&mut tx, &context(), &value)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut child = OwnedChild::start(&fixture, &value, "worker", test).await;
    child.ready().await;
    let old_status = fixture
        .store
        .get(&context(), value.key())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old_status.state, OutboxState::Leased);
    assert_eq!(old_status.attempts, 1);
    let scope: String =
        sqlx::query_scalar("SELECT scope_id FROM apikit_outbox_namespaces_v1 WHERE namespace=$1")
            .bind(&fixture.namespace)
            .fetch_one(fixture.pool.as_ref())
            .await
            .unwrap();
    let stale = OutboxLease {
        storage_scope: OutboxScope::new(scope).unwrap(),
        record: value.clone(),
        fencing_token: old_status.last_fencing_token,
        attempt: old_status.attempts,
        expires_at_unix_ms: old_status.lease_expires_at_unix_ms.unwrap(),
    };
    child.kill_and_reap().await;
    drop(child);
    // Read authoritative receiver data before any restarted delivery. A missing
    // sender settlement cannot establish receiver failure or authorize redoing work.
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM business_rows), (SELECT COUNT(*) FROM receiver_inbox), (SELECT SUM(effects)::BIGINT FROM receiver_effects)",
    ).fetch_one(fixture.pool.as_ref()).await.unwrap();
    assert_eq!(counts, (1, 1, 1));
    if retry_unknown {
        let mut resumed = OwnedChild::start(&fixture, &value, "resume", test).await;
        let status = resumed.wait().await;
        assert!(status.success(), "{}", resumed.log());
        drop(resumed);
    } else {
        tokio::time::timeout(BOUND, async {
            loop {
                assert!(fixture
                    .reopen()
                    .claim(&context(), &claim_request(1, 1000))
                    .await
                    .unwrap()
                    .is_empty());
                if fixture
                    .reopen()
                    .get(&context(), value.key())
                    .await
                    .unwrap()
                    .unwrap()
                    .state
                    == OutboxState::Unknown
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("expired non-repeatable work must remain unknown");
        assert_eq!(
            fixture
                .reopen()
                .purge_delivered(&context(), Duration::from_millis(1), 4)
                .await
                .unwrap(),
            0
        );
    }
    let reopened = fixture.reopen();
    let status = reopened
        .get(&context(), value.key())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        status.state,
        if retry_unknown {
            OutboxState::Delivered
        } else {
            OutboxState::Unknown
        }
    );
    assert_eq!(status.attempts, if retry_unknown { 2 } else { 1 });
    assert!(status.had_unknown_outcome);
    if retry_unknown {
        assert!(status.last_fencing_token > stale.fencing_token);
    }
    assert_eq!(
        reopened
            .settle(
                &context(),
                &stale,
                DeliveryOutcome::Acknowledged(Acknowledgement::DurablyAccepted)
            )
            .await,
        Err(OutboxError::LeaseLost)
    );
    assert!(matches!(
        reopened
            .renew(&context(), &stale, Duration::from_secs(1))
            .await,
        Err(OutboxError::LeaseLost)
    ));
    let counts: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM business_rows), (SELECT COUNT(*) FROM receiver_inbox), (SELECT SUM(effects)::BIGINT FROM receiver_effects)",
    ).fetch_one(fixture.pool.as_ref()).await.unwrap();
    assert_eq!(counts, (1, 1, 1));
    let retained: String = sqlx::query_scalar("SELECT envelope FROM receiver_inbox")
        .fetch_one(fixture.pool.as_ref())
        .await
        .unwrap();
    assert_eq!(retained.as_bytes(), value.event().as_bytes());
    fixture.close().await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_worker_death_reconciles_receiver_inbox_before_fenced_settlement() {
    if child_or_parent().await {
        return;
    }
    worker_death(true, "process_recovery::postgres_worker_death_reconciles_receiver_inbox_before_fenced_settlement").await;
}

#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_worker_death_without_retry_preserves_unknown_and_receiver_evidence() {
    if child_or_parent().await {
        return;
    }
    worker_death(false, "process_recovery::postgres_worker_death_without_retry_preserves_unknown_and_receiver_evidence").await;
}
