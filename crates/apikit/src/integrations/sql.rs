//! Native SQLx pools, managed by the resource graph. No automatic migrations.
use super::{OperationBudget, OperationError};
use crate::core::{Registry, Resource, ResourceError};
use apikit_core::metrics::{OperationMetrics, OperationObservation, OperationOutcome, PoolSample};
use async_trait::async_trait;
pub use sqlx;
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

// SQLx permits older SQLite FFI releases. The optional direct dependency and
// this floor keep fresh consumer resolutions on the RUSTSEC-2026-0459 fix.
#[cfg(feature = "sqlite")]
const _: () = assert!(
    libsqlite3_sys::SQLITE_VERSION_NUMBER >= 3_054_000,
    "APIKit requires SQLite 3.54.0 or newer"
);

#[derive(Clone, Debug)]
pub struct PoolBudget {
    pub max_connections: u32,
    pub min_connections: u32,
    pub acquire_timeout: Duration,
    pub idle_timeout: Duration,
}
impl Default for PoolBudget {
    fn default() -> Self {
        Self {
            max_connections: 8,
            min_connections: 0,
            acquire_timeout: Duration::from_secs(3),
            idle_timeout: Duration::from_secs(300),
        }
    }
}
impl PoolBudget {
    pub fn validate(&self) -> Result<(), ResourceError> {
        if self.max_connections == 0
            || self.min_connections > self.max_connections
            || self.acquire_timeout.is_zero()
            || self.idle_timeout.is_zero()
        {
            return Err(ResourceError);
        }
        Ok(())
    }
}

#[cfg(feature = "postgres")]
pub struct Postgres {
    env: String,
    budget: PoolBudget,
    verify_tls: bool,
}
#[cfg(feature = "postgres")]
impl Postgres {
    /// Store only the env variable name. Do not log the connection string.
    pub fn from_env(name: impl Into<String>, budget: PoolBudget) -> Self {
        Self {
            env: name.into(),
            budget,
            verify_tls: true,
        }
    }
    /// Explicit opt-out for isolated local test infrastructure only.
    pub fn allow_unencrypted_test_connection(mut self) -> Self {
        self.verify_tls = false;
        self
    }
}
#[cfg(feature = "postgres")]
#[async_trait]
impl Resource for Postgres {
    type Handle = sqlx::PgPool;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.budget.validate()?;
        let url = std::env::var(&self.env).map_err(|_| ResourceError)?;
        let options: sqlx::postgres::PgConnectOptions = url.parse().map_err(|_| ResourceError)?;
        let options = if self.verify_tls {
            options.ssl_mode(sqlx::postgres::PgSslMode::VerifyFull)
        } else {
            options
        };
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(self.budget.max_connections)
            .min_connections(self.budget.min_connections)
            .acquire_timeout(self.budget.acquire_timeout)
            .idle_timeout(Some(self.budget.idle_timeout))
            .connect_with(options)
            .await
            .map_err(|_| ResourceError)
    }
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.close().await;
        Ok(())
    }
    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        sqlx::query("SELECT 1")
            .fetch_one(handle.as_ref())
            .await
            .map_err(|_| ResourceError)?;
        Ok(Some(()))
    }
}

#[cfg(feature = "mysql")]
pub struct Mysql {
    env: String,
    budget: PoolBudget,
    verify_tls: bool,
}
#[cfg(feature = "mysql")]
impl Mysql {
    /// Store only the env variable name. Do not log the connection string.
    pub fn from_env(name: impl Into<String>, budget: PoolBudget) -> Self {
        Self {
            env: name.into(),
            budget,
            verify_tls: true,
        }
    }
    /// Explicit opt-out for isolated local test infrastructure only.
    pub fn allow_unencrypted_test_connection(mut self) -> Self {
        self.verify_tls = false;
        self
    }
}
#[cfg(feature = "mysql")]
#[async_trait]
impl Resource for Mysql {
    type Handle = sqlx::MySqlPool;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.budget.validate()?;
        let url = std::env::var(&self.env).map_err(|_| ResourceError)?;
        let options: sqlx::mysql::MySqlConnectOptions = url.parse().map_err(|_| ResourceError)?;
        let options = if self.verify_tls {
            options.ssl_mode(sqlx::mysql::MySqlSslMode::VerifyIdentity)
        } else {
            options
        };
        sqlx::mysql::MySqlPoolOptions::new()
            .max_connections(self.budget.max_connections)
            .min_connections(self.budget.min_connections)
            .acquire_timeout(self.budget.acquire_timeout)
            .idle_timeout(Some(self.budget.idle_timeout))
            .connect_with(options)
            .await
            .map_err(|_| ResourceError)
    }
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.close().await;
        Ok(())
    }
    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        sqlx::query("SELECT 1")
            .fetch_one(handle.as_ref())
            .await
            .map_err(|_| ResourceError)?;
        Ok(Some(()))
    }
}

#[cfg(feature = "sqlite")]
pub struct Sqlite {
    options: sqlx::sqlite::SqliteConnectOptions,
    budget: PoolBudget,
    keep_alive: bool,
}
#[cfg(feature = "sqlite")]
impl Sqlite {
    /// Explicit options including filename and create_if_missing policy.
    pub fn new(options: sqlx::sqlite::SqliteConnectOptions, budget: PoolBudget) -> Self {
        Self {
            options,
            budget,
            keep_alive: false,
        }
    }
    /// A single connection keeps the isolated in-memory DB alive; avoid idle eviction.
    pub fn in_memory() -> Self {
        Self::new(
            sqlx::sqlite::SqliteConnectOptions::new()
                .filename(":memory:")
                .in_memory(true),
            PoolBudget {
                max_connections: 1,
                min_connections: 1,
                ..PoolBudget::default()
            },
        )
        .keep_alive()
    }

    /// Disable idle/lifetime eviction; use for a private in-memory database.
    pub fn keep_alive(mut self) -> Self {
        self.keep_alive = true;
        self
    }
}
#[cfg(feature = "sqlite")]
#[async_trait]
impl Resource for Sqlite {
    type Handle = sqlx::SqlitePool;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.budget.validate()?;
        sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(self.budget.max_connections)
            .min_connections(self.budget.min_connections)
            .acquire_timeout(self.budget.acquire_timeout)
            .idle_timeout((!self.keep_alive).then_some(self.budget.idle_timeout))
            .max_lifetime(if self.keep_alive {
                None
            } else {
                Some(Duration::from_secs(1800))
            })
            .connect_with(self.options.clone())
            .await
            .map_err(|_| ResourceError)
    }
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.close().await;
        Ok(())
    }
    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        sqlx::query("SELECT 1")
            .fetch_one(handle.as_ref())
            .await
            .map_err(|_| ResourceError)?;
        Ok(Some(()))
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use crate::core::{ProbeStatus, ResourceGraph, ResourceSpec};
    #[tokio::test]
    async fn managed_sqlite_pool_is_ready_and_closes() {
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("db", Sqlite::in_memory()));
        let running = graph.start().await.unwrap();
        let pool = running.registry().get::<sqlx::SqlitePool>("db").unwrap();
        // Check the library actually linked into the isolated runtime as well
        // as the compile-time headers; no untrusted database or WAL is opened.
        let version: String = sqlx::query_scalar("SELECT sqlite_version()")
            .fetch_one(pool.as_ref())
            .await
            .unwrap();
        let version: Vec<u32> = version
            .split('.')
            .map(|component| component.parse().unwrap())
            .collect();
        assert_eq!(version.len(), 3);
        assert!(version.as_slice() >= [3, 54, 0].as_slice());
        sqlx::query("CREATE TABLE sample (id INTEGER NOT NULL)")
            .execute(pool.as_ref())
            .await
            .unwrap();
        sqlx::query("INSERT INTO sample VALUES (7)")
            .execute(pool.as_ref())
            .await
            .unwrap();
        let value: i64 = sqlx::query_scalar("SELECT id FROM sample")
            .fetch_one(pool.as_ref())
            .await
            .unwrap();
        assert_eq!(value, 7);
        assert_eq!(
            running.health_view().probe().await.unwrap()[0].status,
            ProbeStatus::Healthy
        );
        assert!(running.shutdown().await.is_empty());
        assert!(pool.is_closed());
    }
}

#[cfg(all(test, feature = "postgres"))]
#[tokio::test]
#[ignore = "requires explicitly provisioned isolated PostgreSQL service"]
async fn postgres_service_smoke() {
    use crate::core::{ProbeStatus, ResourceGraph, ResourceSpec};
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new(
        "db",
        Postgres::from_env("APIKIT_TEST_POSTGRES_URL", PoolBudget::default())
            .allow_unencrypted_test_connection(),
    ));
    let running = graph.start().await.unwrap();
    let pool = running.registry().get::<sqlx::PgPool>("db").unwrap();
    assert_eq!(
        running.health_view().probe().await.unwrap()[0].status,
        ProbeStatus::Healthy
    );
    assert!(running.shutdown().await.is_empty());
    assert!(pool.is_closed());
}

/// Validate the configured sum of named pools against one application-owned
/// connection allowance. This is planning/admission validation, not a process-
/// or cluster-wide runtime quota; include every replica and separately managed pool.
pub fn validate_connection_budget(limit: u32, pools: &[PoolBudget]) -> Result<(), ResourceError> {
    if limit == 0 {
        return Err(ResourceError);
    }
    let mut total = 0u32;
    for pool in pools {
        pool.validate()?;
        total = total
            .checked_add(pool.max_connections)
            .ok_or(ResourceError)?;
    }
    if total > limit {
        return Err(ResourceError);
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum SqlError {
    #[error(transparent)]
    Budget(#[from] OperationError),
    #[error("database operation failed")]
    Driver,
    #[error("transaction body failed; rollback was not confirmed")]
    RollbackUnconfirmed,
    #[error("commit outcome is unknown; do not retry blindly")]
    CommitOutcomeUnknown,
    #[cfg(feature = "sql-migrate")]
    #[error("migration failed or was interrupted; inspect the migration ledger")]
    MigrationUnconfirmed,
}

/// The body receives a native connection borrowed from the transaction.
/// Do not issue transaction-control SQL or implicit-commit DDL in the body.
pub type TransactionFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SqlError>> + Send + 'a>>;

/// Native pool counters are point-in-time observations; SQLx does not expose
/// waiting callers. Concurrent pool changes may make a sample inconsistent,
/// in which case it is omitted instead of inventing a corrected measurement.
struct SqlObservation<'a, DB: sqlx::Database> {
    pool: &'a sqlx::Pool<DB>,
    metrics: Option<&'a OperationMetrics>,
    operation: Option<OperationObservation>,
}

impl<'a, DB: sqlx::Database> SqlObservation<'a, DB> {
    fn new(pool: &'a sqlx::Pool<DB>, budget: &'a OperationBudget) -> Self {
        let metrics = budget.sql_metrics();
        let observation = Self {
            pool,
            metrics,
            operation: metrics.map(OperationMetrics::start),
        };
        observation.sample();
        observation
    }

    fn sample(&self) {
        if let Some(metrics) = self.metrics {
            let _ = metrics.record_pool(PoolSample {
                capacity: self.pool.options().get_max_connections().into(),
                connections: self.pool.size().into(),
                idle: self.pool.num_idle() as u64,
                waiting: None,
            });
        }
    }

    fn finish<T>(mut self, result: &Result<T, SqlError>) {
        if let Some(operation) = self.operation.take() {
            operation.finish(match result {
                Ok(_) => OperationOutcome::Success,
                Err(SqlError::Budget(OperationError::Deadline)) => OperationOutcome::Deadline,
                Err(SqlError::Budget(OperationError::Cancelled)) => OperationOutcome::Cancelled,
                Err(_) => OperationOutcome::Failure,
            });
        }
    }
}

impl<DB: sqlx::Database> Drop for SqlObservation<'_, DB> {
    fn drop(&mut self) {
        self.sample();
    }
}

macro_rules! native_helpers {
    ($acquire:ident, $transaction:ident, $pool:ty, $db:ty, $connection:ty) => {
        /// Bound acquisition by both the native pool budget and the request deadline.
        pub async fn $acquire(
            pool: &$pool,
            budget: &OperationBudget,
        ) -> Result<sqlx::pool::PoolConnection<$db>, SqlError> {
            let observation = SqlObservation::new(pool, budget);
            let result = budget
                .run(pool.acquire())
                .await
                .map_err(SqlError::from)
                .and_then(|result| result.map_err(|_| SqlError::Driver));
            observation.finish(&result);
            result
        }

        /// Begin, execute, rollback/commit under one absolute deadline.
        /// Driver rollback-on-drop remains the fallback if cleanup is interrupted.
        /// Commit failures are conservatively classified as unknown outcomes.
        pub async fn $transaction<T, F>(
            pool: &$pool,
            budget: &OperationBudget,
            body: F,
        ) -> Result<T, SqlError>
        where
            T: Send,
            F: for<'a> FnOnce(&'a mut $connection) -> TransactionFuture<'a, T> + Send,
        {
            let observation = SqlObservation::new(pool, budget);
            let result = async {
                let mut tx = budget
                    .run(pool.begin())
                    .await?
                    .map_err(|_| SqlError::Driver)?;
                match budget.run(body(&mut *tx)).await {
                    Ok(Ok(value)) => {
                        // If commit has not started, dropping the transaction rolls it back.
                        budget.check()?;
                        match budget.run(tx.commit()).await {
                            Ok(Ok(())) => Ok(value),
                            _ => Err(SqlError::CommitOutcomeUnknown),
                        }
                    }
                    outcome => {
                        let error = match outcome {
                            Ok(Err(error)) => error,
                            Err(error) => error.into(),
                            Ok(Ok(_)) => unreachable!(),
                        };
                        match budget.run(tx.rollback()).await {
                            Ok(Ok(())) => Err(error),
                            _ => Err(SqlError::RollbackUnconfirmed),
                        }
                    }
                }
            }
            .await;
            observation.finish(&result);
            result
        }
    };
}

#[cfg(feature = "postgres")]
native_helpers!(
    acquire_postgres,
    transaction_postgres,
    sqlx::PgPool,
    sqlx::Postgres,
    sqlx::PgConnection
);
#[cfg(feature = "sqlite")]
native_helpers!(
    acquire_sqlite,
    transaction_sqlite,
    sqlx::SqlitePool,
    sqlx::Sqlite,
    sqlx::SqliteConnection
);
#[cfg(feature = "mysql")]
native_helpers!(
    acquire_mysql,
    transaction_mysql,
    sqlx::MySqlPool,
    sqlx::MySql,
    sqlx::MySqlConnection
);

/// Explicitly invoked from a deployment/admin process, never resource startup.
/// Caller must verify the target, review the migration source and coordinate
/// deploys; this acknowledgement is not an authorization mechanism.
#[cfg(feature = "sql-migrate")]
pub struct MigrationApproval(());

#[cfg(feature = "sql-migrate")]
impl MigrationApproval {
    pub fn reviewed_target_and_migrations() -> Self {
        Self(())
    }
}

#[cfg(feature = "sql-migrate")]
macro_rules! migrate_native {
    ($name:ident, $pool:ty, $close:expr) => {
        pub async fn $name(
            pool: &$pool,
            migrator: &sqlx::migrate::Migrator,
            _approval: MigrationApproval,
            budget: &OperationBudget,
        ) -> Result<(), SqlError> {
            let mut connection = budget
                .run(pool.acquire())
                .await?
                .map_err(|_| SqlError::Driver)?;
            // PostgreSQL/MySQL migration locks are session-scoped. Never return
            // a possibly locked session to the application pool on cancellation.
            if $close {
                connection.close_on_drop();
            }
            match budget.run(migrator.run(&mut *connection)).await {
                Ok(Ok(())) => Ok(()),
                _ => Err(SqlError::MigrationUnconfirmed),
            }
        }
    };
}
#[cfg(all(feature = "sql-migrate", feature = "postgres"))]
migrate_native!(migrate_postgres, sqlx::PgPool, true);
#[cfg(all(feature = "sql-migrate", feature = "sqlite"))]
migrate_native!(migrate_sqlite, sqlx::SqlitePool, false);
#[cfg(all(feature = "sql-migrate", feature = "mysql"))]
migrate_native!(migrate_mysql, sqlx::MySqlPool, true);
