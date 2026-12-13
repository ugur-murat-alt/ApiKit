//! Native SQLx pools, managed by the resource graph. No automatic migrations.
use super::{OperationBudget, OperationError};
use crate::core::{OperationContext, Registry, Resource, ResourceError};
use apikit_core::metrics::{OperationMetrics, OperationObservation, OperationOutcome, PoolSample};
#[cfg(any(feature = "postgres", feature = "mysql"))]
use apikit_core::secrets::{resolve_secret, SecretProvider, SecretRef};
use async_trait::async_trait;
pub use sqlx;
use sqlx::ConnectOptions;
use std::{fmt, future::Future, pin::Pin, sync::Arc, time::Duration};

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

// Sources retain references or native options, never an extra plaintext DSN.
// Provider resolution happens inside the existing resource startup operation.
#[cfg(any(feature = "postgres", feature = "mysql"))]
enum ConnectionSource<O> {
    Environment(String),
    Secret {
        reference: SecretRef,
        provider: Arc<dyn SecretProvider>,
    },
    Options(O),
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
impl<O: Clone + std::str::FromStr> ConnectionSource<O> {
    async fn resolve(&self, context: &OperationContext) -> Result<O, ResourceError> {
        context.check().map_err(|_| ResourceError)?;
        match self {
            Self::Environment(name) => std::env::var(name)
                .map_err(|_| ResourceError)?
                .parse()
                .map_err(|_| ResourceError),
            Self::Secret {
                reference,
                provider,
            } => resolve_secret(provider.as_ref(), reference, context)
                .await
                .map_err(|_| ResourceError)?
                .expose()
                .parse()
                .map_err(|_| ResourceError),
            Self::Options(options) => Ok(options.clone()),
        }
    }
}

type ConfigureOptions<O> = Box<dyn Fn(O) -> O + Send + Sync>;

fn direct_start_context(budget: &PoolBudget) -> Result<OperationContext, ResourceError> {
    budget.validate()?;
    let deadline = tokio::time::Instant::now()
        .checked_add(budget.acquire_timeout)
        .ok_or(ResourceError)?;
    Ok(OperationContext::new(
        deadline,
        tokio_util::sync::CancellationToken::new(),
    ))
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
macro_rules! network_resource {
    ($name:ident, $configured:ident, $pool:ty, $options:ty, $pool_options:ty, $tls:expr) => {
        /// Environment-backed native SQLx pool. Existing constructors and auto
        /// traits are preserved; opt-in providers/hooks use a configured resource.
        pub struct $name {
            env: String,
            budget: PoolBudget,
            verify_tls: bool,
        }

        impl $name {
            /// Store only the environment variable name; resolve at startup.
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

            /// Resolve a reference through the supplied provider at resource startup.
            /// The opt-in configured resource retains the same native pool handle.
            pub fn from_secret(
                reference: SecretRef,
                provider: Arc<dyn SecretProvider>,
                budget: PoolBudget,
            ) -> $configured {
                $configured::with_source(
                    ConnectionSource::Secret {
                        reference,
                        provider,
                    },
                    budget,
                )
            }

            /// Explicit trusted native options with verified TLS and disabled
            /// statement logging applied by the configured resource at startup.
            pub fn from_options(options: $options, budget: PoolBudget) -> $configured {
                $configured::with_source(ConnectionSource::Options(options), budget)
            }

            /// Opt in to native connection customization without changing the
            /// existing environment-backed resource's auto-trait guarantees.
            pub fn with_connect_options(
                self,
                configure: impl Fn($options) -> $options + Send + Sync + 'static,
            ) -> $configured {
                self.into_configured().with_connect_options(configure)
            }

            /// Opt in to native pool hooks; PoolBudget remains authoritative.
            pub fn with_pool_options(
                self,
                configure: impl Fn($pool_options) -> $pool_options + Send + Sync + 'static,
            ) -> $configured {
                self.into_configured().with_pool_options(configure)
            }

            fn into_configured(self) -> $configured {
                let mut resource =
                    $configured::with_source(ConnectionSource::Environment(self.env), self.budget);
                resource.verify_tls = self.verify_tls;
                resource
            }

            fn configured(&self) -> $configured {
                let mut resource = $configured::with_source(
                    ConnectionSource::Environment(self.env.clone()),
                    self.budget.clone(),
                );
                resource.verify_tls = self.verify_tls;
                resource
            }
        }

        #[async_trait]
        impl Resource for $name {
            type Handle = $pool;

            async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
                self.configured().start(registry).await
            }

            async fn start_with_context(
                &self,
                registry: &Registry,
                context: &OperationContext,
            ) -> Result<Self::Handle, ResourceError> {
                self.configured()
                    .start_with_context(registry, context)
                    .await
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

        /// Opt-in provider/native configuration over the same SQLx resource
        /// lifecycle. Arbitrary provider and hook code carries its own auto traits.
        pub struct $configured {
            source: ConnectionSource<$options>,
            budget: PoolBudget,
            verify_tls: bool,
            configure_connection: Option<ConfigureOptions<$options>>,
            configure_pool: Option<ConfigureOptions<$pool_options>>,
        }

        impl $configured {
            fn with_source(source: ConnectionSource<$options>, budget: PoolBudget) -> Self {
                Self {
                    source,
                    budget,
                    verify_tls: true,
                    configure_connection: None,
                    configure_pool: None,
                }
            }

            /// Customize trusted native options after resolving the source.
            /// APIKit reapplies verified TLS and disables statement logging after
            /// this hook. Never derive connection-global settings from a request.
            pub fn with_connect_options(
                mut self,
                configure: impl Fn($options) -> $options + Send + Sync + 'static,
            ) -> Self {
                self.configure_connection = Some(Box::new(configure));
                self
            }

            /// Install native pool hooks such as `after_connect`. PoolBudget is
            /// applied after this hook, so it cannot relax capacity or deadlines.
            /// Hooks are trusted, cooperative native callbacks, not background tasks.
            pub fn with_pool_options(
                mut self,
                configure: impl Fn($pool_options) -> $pool_options + Send + Sync + 'static,
            ) -> Self {
                self.configure_pool = Some(Box::new(configure));
                self
            }

            /// Explicit opt-out for isolated local test infrastructure only.
            pub fn allow_unencrypted_test_connection(mut self) -> Self {
                self.verify_tls = false;
                self
            }

            async fn connection_options(
                &self,
                context: &OperationContext,
            ) -> Result<$options, ResourceError> {
                let mut options = self.source.resolve(context).await?;
                if let Some(configure) = &self.configure_connection {
                    options = configure(options);
                }
                if self.verify_tls {
                    options = options.ssl_mode($tls);
                }
                context.check().map_err(|_| ResourceError)?;
                Ok(options.disable_statement_logging())
            }

            fn pool_options(&self) -> $pool_options {
                let mut options = <$pool_options>::new();
                if let Some(configure) = &self.configure_pool {
                    options = configure(options);
                }
                options
                    .max_connections(self.budget.max_connections)
                    .min_connections(self.budget.min_connections)
                    .acquire_timeout(self.budget.acquire_timeout)
                    .idle_timeout(Some(self.budget.idle_timeout))
            }
        }

        #[async_trait]
        impl Resource for $configured {
            type Handle = $pool;

            async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
                let context = direct_start_context(&self.budget)?;
                tokio::time::timeout_at(
                    context.deadline(),
                    self.start_with_context(registry, &context),
                )
                .await
                .map_err(|_| ResourceError)?
            }

            async fn start_with_context(
                &self,
                _: &Registry,
                context: &OperationContext,
            ) -> Result<Self::Handle, ResourceError> {
                self.budget.validate()?;
                let options = self.connection_options(context).await?;
                let pool = self.pool_options();
                context.check().map_err(|_| ResourceError)?;
                // ResourceGraph bounds the complete startup future. Do not
                // post-check and discard a successfully created handle: the
                // graph must receive it to retain rollback/shutdown ownership.
                pool.connect_with(options).await.map_err(|_| ResourceError)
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
    };
}

#[cfg(feature = "postgres")]
network_resource!(
    Postgres,
    ConfiguredPostgres,
    sqlx::PgPool,
    sqlx::postgres::PgConnectOptions,
    sqlx::postgres::PgPoolOptions,
    sqlx::postgres::PgSslMode::VerifyFull
);
#[cfg(feature = "mysql")]
network_resource!(
    Mysql,
    ConfiguredMysql,
    sqlx::MySqlPool,
    sqlx::mysql::MySqlConnectOptions,
    sqlx::mysql::MySqlPoolOptions,
    sqlx::mysql::MySqlSslMode::VerifyIdentity
);

#[cfg(feature = "sqlite")]
pub struct Sqlite {
    options: sqlx::sqlite::SqliteConnectOptions,
    budget: PoolBudget,
    keep_alive: bool,
    configure_pool: Option<ConfigureOptions<sqlx::sqlite::SqlitePoolOptions>>,
}
#[cfg(feature = "sqlite")]
impl Sqlite {
    /// Explicit options including filename and create_if_missing policy.
    pub fn new(options: sqlx::sqlite::SqliteConnectOptions, budget: PoolBudget) -> Self {
        Self {
            options,
            budget,
            keep_alive: false,
            configure_pool: None,
        }
    }

    /// Install trusted native hooks. PoolBudget and keep-alive invariants are
    /// reapplied after customization, and statement logging stays disabled.
    pub fn with_pool_options(
        mut self,
        configure: impl Fn(sqlx::sqlite::SqlitePoolOptions) -> sqlx::sqlite::SqlitePoolOptions
            + Send
            + Sync
            + 'static,
    ) -> Self {
        self.configure_pool = Some(Box::new(configure));
        self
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

    fn pool_options(&self) -> sqlx::sqlite::SqlitePoolOptions {
        let mut options = sqlx::sqlite::SqlitePoolOptions::new();
        if let Some(configure) = &self.configure_pool {
            options = configure(options);
        }
        if self.keep_alive {
            options = options.max_lifetime(None);
        }
        options
            .max_connections(self.budget.max_connections)
            .min_connections(self.budget.min_connections)
            .acquire_timeout(self.budget.acquire_timeout)
            .idle_timeout((!self.keep_alive).then_some(self.budget.idle_timeout))
    }
}
#[cfg(feature = "sqlite")]
#[async_trait]
impl Resource for Sqlite {
    type Handle = sqlx::SqlitePool;

    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        let context = direct_start_context(&self.budget)?;
        tokio::time::timeout_at(
            context.deadline(),
            self.start_with_context(registry, &context),
        )
        .await
        .map_err(|_| ResourceError)?
    }

    async fn start_with_context(
        &self,
        _: &Registry,
        context: &OperationContext,
    ) -> Result<Self::Handle, ResourceError> {
        self.budget.validate()?;
        let pool = self.pool_options();
        context.check().map_err(|_| ResourceError)?;
        // The graph owns the outer deadline and successful-handle handoff.
        pool.connect_with(self.options.clone().disable_statement_logging())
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

/// Safe HTTP categories for native SQL infrastructure failures. In particular,
/// an uncertain commit or rollback never becomes a domain rejection or an
/// instruction to retry. Applications may still provide a different explicit
/// mapping instead of using this conversion.
impl From<SqlError> for crate::ApiError {
    fn from(error: SqlError) -> Self {
        use axum::http::StatusCode;
        let (status, code, detail) = match error {
            SqlError::Budget(_) => (
                StatusCode::GATEWAY_TIMEOUT,
                "database_deadline",
                "Database operation exceeded its request budget.",
            ),
            SqlError::CommitOutcomeUnknown | SqlError::RollbackUnconfirmed => (
                StatusCode::SERVICE_UNAVAILABLE,
                "transaction_outcome_unknown",
                "The transaction outcome needs authoritative reconciliation; do not repeat the mutation with a new key.",
            ),
            #[cfg(feature = "sql-migrate")]
            SqlError::MigrationUnconfirmed => (
                StatusCode::SERVICE_UNAVAILABLE,
                "migration_outcome_unknown",
                "The migration outcome needs authoritative inspection of the migration ledger.",
            ),
            SqlError::Driver => (
                StatusCode::SERVICE_UNAVAILABLE,
                "dependency_unavailable",
                "A required dependency is unavailable.",
            ),
        };
        Self::new(status, code, detail)
    }
}

/// The body receives a native connection borrowed from the transaction.
/// Do not issue transaction-control SQL or implicit-commit DDL in the body.
pub type TransactionFuture<'a, T, E = SqlError> =
    Pin<Box<dyn Future<Output = Result<T, E>> + Send + 'a>>;

/// A body error is returned only after rollback has been confirmed. Framework
/// failures (including an uncertain commit/rollback) always take precedence.
/// Body details are deliberately omitted from Debug, Display and Error::source.
pub enum TransactionError<E> {
    Body(E),
    Sql(SqlError),
}

impl<E> TransactionError<E> {
    /// Apply the application's domain policy only to a confirmed body error.
    /// The typed transaction helper releases `Body` only after rollback was
    /// confirmed; infrastructure and uncertain outcomes retain their separate,
    /// safe HTTP categories. No formatting or trait bound on `E` is required.
    pub fn into_api_error(self, map_body: impl FnOnce(E) -> crate::ApiError) -> crate::ApiError {
        match self {
            Self::Body(error) => map_body(error),
            Self::Sql(error) => error.into(),
        }
    }
}

impl<E> fmt::Debug for TransactionError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Body(_) => formatter.write_str("TransactionError::Body([REDACTED])"),
            Self::Sql(error) => formatter
                .debug_tuple("TransactionError::Sql")
                .field(error)
                .finish(),
        }
    }
}

impl<E> fmt::Display for TransactionError<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Body(_) => formatter.write_str("transaction body failed; rollback confirmed"),
            Self::Sql(error) => fmt::Display::fmt(error, formatter),
        }
    }
}

impl<E> std::error::Error for TransactionError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Body(_) => None,
            Self::Sql(error) => Some(error),
        }
    }
}

impl<E> From<SqlError> for TransactionError<E> {
    fn from(error: SqlError) -> Self {
        Self::Sql(error)
    }
}

impl<E> From<OperationError> for TransactionError<E> {
    fn from(error: OperationError) -> Self {
        Self::Sql(error.into())
    }
}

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

    fn finish<T>(self, result: &Result<T, SqlError>) {
        self.finish_outcome(match result {
            Ok(_) => OperationOutcome::Success,
            Err(SqlError::Budget(OperationError::Deadline)) => OperationOutcome::Deadline,
            Err(SqlError::Budget(OperationError::Cancelled)) => OperationOutcome::Cancelled,
            Err(_) => OperationOutcome::Failure,
        });
    }

    fn finish_outcome(mut self, outcome: OperationOutcome) {
        if let Some(operation) = self.operation.take() {
            operation.finish(outcome);
        }
    }
}

impl<DB: sqlx::Database> Drop for SqlObservation<'_, DB> {
    fn drop(&mut self) {
        self.sample();
    }
}

macro_rules! native_helpers {
    ($acquire:ident, $transaction:ident, $typed:ident, $run:ident, $pool:ty, $db:ty, $connection:ty) => {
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
            $run(pool, budget, body, |error| match error {
                SqlError::Budget(OperationError::Deadline) => OperationOutcome::Deadline,
                SqlError::Budget(OperationError::Cancelled) => OperationOutcome::Cancelled,
                _ => OperationOutcome::Failure,
            })
            .await
            .map_err(|error| match error {
                TransactionError::Body(error) | TransactionError::Sql(error) => error,
            })
        }

        /// Preserve a typed callback error only after confirmed rollback.
        /// Begin, body and completion reuse the original absolute budget; no
        /// transaction is retried, and unknown outcomes override body errors.
        pub async fn $typed<T, E, F>(
            pool: &$pool,
            budget: &OperationBudget,
            body: F,
        ) -> Result<T, TransactionError<E>>
        where
            T: Send,
            E: Send,
            F: for<'a> FnOnce(&'a mut $connection) -> TransactionFuture<'a, T, E> + Send,
        {
            $run(pool, budget, body, |_| OperationOutcome::Failure).await
        }

        async fn $run<T, E, F>(
            pool: &$pool,
            budget: &OperationBudget,
            body: F,
            body_outcome: impl FnOnce(&E) -> OperationOutcome + Send,
        ) -> Result<T, TransactionError<E>>
        where
            T: Send,
            E: Send,
            F: for<'a> FnOnce(&'a mut $connection) -> TransactionFuture<'a, T, E> + Send,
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
                            _ => Err(SqlError::CommitOutcomeUnknown.into()),
                        }
                    }
                    outcome => {
                        let error = match outcome {
                            Ok(Err(error)) => TransactionError::Body(error),
                            Err(error) => error.into(),
                            Ok(Ok(_)) => unreachable!(),
                        };
                        match budget.run(tx.rollback()).await {
                            Ok(Ok(())) => Err(error),
                            _ => Err(SqlError::RollbackUnconfirmed.into()),
                        }
                    }
                }
            }
            .await;
            observation.finish_outcome(match &result {
                Ok(_) => OperationOutcome::Success,
                Err(TransactionError::Sql(SqlError::Budget(OperationError::Deadline))) => {
                    OperationOutcome::Deadline
                }
                Err(TransactionError::Sql(SqlError::Budget(OperationError::Cancelled))) => {
                    OperationOutcome::Cancelled
                }
                Err(TransactionError::Body(error)) => body_outcome(error),
                Err(_) => OperationOutcome::Failure,
            });
            result
        }
    };
}

#[cfg(feature = "postgres")]
native_helpers!(
    acquire_postgres,
    transaction_postgres,
    transaction_postgres_typed,
    run_postgres_transaction,
    sqlx::PgPool,
    sqlx::Postgres,
    sqlx::PgConnection
);
#[cfg(feature = "sqlite")]
native_helpers!(
    acquire_sqlite,
    transaction_sqlite,
    transaction_sqlite_typed,
    run_sqlite_transaction,
    sqlx::SqlitePool,
    sqlx::Sqlite,
    sqlx::SqliteConnection
);
#[cfg(feature = "mysql")]
native_helpers!(
    acquire_mysql,
    transaction_mysql,
    transaction_mysql_typed,
    run_mysql_transaction,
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

#[cfg(all(test, any(feature = "postgres", feature = "mysql")))]
mod native_configuration_tests {
    use super::*;
    use apikit_core::secrets::{SecretError, SecretValue};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn legacy_network_resources_keep_unwind_safety() {
        fn retains_auto_traits<T: std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
        #[cfg(feature = "postgres")]
        retains_auto_traits::<Postgres>();
        #[cfg(feature = "mysql")]
        retains_auto_traits::<Mysql>();
    }

    struct Provider {
        value: &'static str,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl SecretProvider for Provider {
        async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            SecretValue::new(self.value.to_owned())
        }
    }

    #[cfg(feature = "postgres")]
    #[tokio::test]
    async fn postgres_provider_and_native_options_keep_tls_and_budgets() {
        let provider = Arc::new(Provider {
            value: "postgres://user:private-credential@localhost/database?sslmode=disable",
            calls: AtomicUsize::new(0),
        });
        let resource = Postgres::from_secret(
            SecretRef::parse("test:database").unwrap(),
            provider.clone(),
            PoolBudget::default(),
        )
        .with_connect_options(|options| options.ssl_mode(sqlx::postgres::PgSslMode::Disable))
        .with_pool_options(|options| {
            options
                .max_connections(999)
                .acquire_timeout(Duration::from_secs(90))
        });
        assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
        let context = direct_start_context(&PoolBudget::default()).unwrap();
        let options = resource.connection_options(&context).await.unwrap();
        assert!(matches!(
            options.get_ssl_mode(),
            sqlx::postgres::PgSslMode::VerifyFull
        ));
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        assert_eq!(resource.pool_options().get_max_connections(), 8);
        assert_eq!(
            resource.pool_options().get_acquire_timeout(),
            Duration::from_secs(3)
        );
    }

    #[cfg(feature = "mysql")]
    #[tokio::test]
    async fn mysql_provider_and_native_options_keep_tls_and_budgets() {
        let provider = Arc::new(Provider {
            value: "mysql://user:private-credential@localhost/database?ssl-mode=disabled",
            calls: AtomicUsize::new(0),
        });
        let resource = Mysql::from_secret(
            SecretRef::parse("test:database").unwrap(),
            provider.clone(),
            PoolBudget::default(),
        )
        .with_connect_options(|options| options.ssl_mode(sqlx::mysql::MySqlSslMode::Disabled))
        .with_pool_options(|options| {
            options
                .max_connections(999)
                .acquire_timeout(Duration::from_secs(90))
        });
        assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
        let context = direct_start_context(&PoolBudget::default()).unwrap();
        let options = resource.connection_options(&context).await.unwrap();
        assert!(matches!(
            options.get_ssl_mode(),
            sqlx::mysql::MySqlSslMode::VerifyIdentity
        ));
        assert_eq!(provider.calls.load(Ordering::SeqCst), 1);
        assert_eq!(resource.pool_options().get_max_connections(), 8);
        assert_eq!(
            resource.pool_options().get_acquire_timeout(),
            Duration::from_secs(3)
        );
    }

    struct PendingProvider;

    #[async_trait]
    impl SecretProvider for PendingProvider {
        async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn provider_resolution_uses_caller_deadline_without_connecting() {
        let source = ConnectionSource::<String>::Secret {
            reference: SecretRef::parse("test:database").unwrap(),
            provider: Arc::new(PendingProvider),
        };
        let context = OperationContext::new(
            tokio::time::Instant::now() + Duration::from_millis(20),
            tokio_util::sync::CancellationToken::new(),
        );
        assert!(source.resolve(&context).await.is_err());
        assert!(context.check().is_err());
    }

    #[tokio::test]
    async fn precancelled_secret_resolution_never_calls_provider() {
        let provider = Arc::new(Provider {
            value: "private-credential",
            calls: AtomicUsize::new(0),
        });
        let source = ConnectionSource::<String>::Secret {
            reference: SecretRef::parse("test:database").unwrap(),
            provider: provider.clone(),
        };
        let cancellation = tokio_util::sync::CancellationToken::new();
        cancellation.cancel();
        let context = OperationContext::new(
            tokio::time::Instant::now() + Duration::from_secs(5),
            cancellation,
        );
        assert!(source.resolve(&context).await.is_err());
        assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    }
}
