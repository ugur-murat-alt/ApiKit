//! Explicit disposable PostgreSQL fixtures using the existing resource lifecycle.
//!
//! Register both resources returned by [`PostgresFixture::resources`], and make
//! the application resource depend on the setup resource. A fresh
//! [`DisposableScope`] is required for every factory case. These helpers never
//! adopt an existing schema, relax the pool's TLS policy, or clear Redis claims.
//! The operator still owns and disposes the isolated database/cache services.
//!
//! ```no_run
//! use apikit_rs::core::{ResourceGraph, ResourceSpec};
//! use apikit_rs::integrations::{
//!     fixtures::{DisposableScope, PostgresFixture, PostgresFixtureHandle},
//!     sql::{sqlx, PoolBudget, Postgres},
//! };
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let mut graph = ResourceGraph::default();
//! graph.add(ResourceSpec::new("db", Postgres::from_env(
//!     "APIKIT_FIXTURE_DATABASE_URL", PoolBudget::default(),
//! )));
//! let (owner, setup) = PostgresFixture::new("db", DisposableScope::new())
//!     .acknowledge_disposable_database()
//!     .setup_sql("CREATE TABLE items (id INTEGER PRIMARY KEY)")
//!     .setup_sql("INSERT INTO items VALUES (7)")
//!     .resources("fixture-owner", "fixture-ready");
//! graph.add(owner);
//! graph.add(setup);
//! let running = graph.start().await?;
//! let pool = running.registry().get::<sqlx::PgPool>("db").unwrap();
//! let fixture = running.registry()
//!     .get::<PostgresFixtureHandle>("fixture-ready").unwrap();
//! let mut transaction = pool.begin().await?;
//! fixture.select(&mut transaction).await?;
//! let id: i32 = sqlx::query_scalar("SELECT id FROM items")
//!     .fetch_one(&mut *transaction).await?;
//! assert_eq!(id, 7);
//! transaction.commit().await?;
//! assert!(running.shutdown().await.is_empty());
//! # Ok(())
//! # }
//! ```

use crate::core::{Registry, Resource, ResourceError, ResourceSpec};
use async_trait::async_trait;
use sqlx::{Executor, PgConnection, PgPool};
use std::{
    net::IpAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const MAX_SETUP_SCRIPTS: usize = 32;
const MAX_SETUP_BYTES: usize = 2 * 1024 * 1024;

/// A fresh, non-adoptable schema/namespace identity for one disposable case.
/// Clones refer to the same one-shot identity; they do not create another scope.
#[derive(Clone, Debug)]
pub struct DisposableScope {
    identity: Arc<ScopeIdentity>,
}

#[derive(Debug)]
struct ScopeIdentity {
    name: String,
    marker: String,
    claimed: AtomicBool,
}

impl Default for DisposableScope {
    fn default() -> Self {
        Self::new()
    }
}

impl DisposableScope {
    /// Generate an identifier offline. This does not authorize external writes.
    pub fn new() -> Self {
        Self {
            identity: Arc::new(ScopeIdentity {
                name: format!("fixture_{}", uuid::Uuid::new_v4().simple()),
                marker: format!("apikit-disposable:{}", uuid::Uuid::new_v4().simple()),
                claimed: AtomicBool::new(false),
            }),
        }
    }

    /// A bounded SQL identifier, also usable as an isolated cache namespace.
    /// There is intentionally no constructor from a caller-supplied name.
    pub fn name(&self) -> &str {
        &self.identity.name
    }
}

/// Reviewed schema/seed scripts for an explicitly disposable loopback database.
/// Scripts execute in one transaction in the new schema's local search path.
/// They must not contain transaction-control statements or address other
/// schemas. This is a lifecycle helper for trusted test code, not a SQL sandbox
/// or a replacement for the native migration ledger.
pub struct PostgresFixture {
    database: String,
    scope: DisposableScope,
    acknowledged: bool,
    scripts: Vec<&'static str>,
}

impl PostgresFixture {
    pub fn new(database_resource: impl Into<String>, scope: DisposableScope) -> Self {
        Self {
            database: database_resource.into(),
            scope,
            acknowledged: false,
            scripts: Vec::new(),
        }
    }

    /// Explicitly attest that this database is owned disposable infrastructure.
    /// Startup also checks the actual native pool's host is literal loopback or
    /// localhost. A local production database is not made safe by this flag.
    pub fn acknowledge_disposable_database(mut self) -> Self {
        self.acknowledged = true;
        self
    }

    /// Add a reviewed static migration/seed batch. Bounds are checked before
    /// creating a schema: at most 32 scripts and 2 MiB in total.
    pub fn setup_sql(mut self, sql: &'static str) -> Self {
        self.scripts.push(sql);
        self
    }

    /// Return (cleanup owner, setup) with their dependencies already connected.
    /// The owner starts before any schema mutation. Core reverse shutdown and
    /// rollback therefore retain cleanup even if setup fails, is cancelled, or
    /// its COMMIT reply is lost. ResourceSpec's normal lifecycle budgets apply.
    /// Register both specs; depend on `setup_name` before using the fixture.
    pub fn resources(
        self,
        owner_name: impl Into<String>,
        setup_name: impl Into<String>,
    ) -> (ResourceSpec, ResourceSpec) {
        let owner_name = owner_name.into();
        let owner = ResourceSpec::new(
            owner_name.clone(),
            FixtureOwner {
                database: self.database.clone(),
                scope: self.scope,
                acknowledged: self.acknowledged,
            },
        )
        .depends_on_key(&crate::core::ResourceKey::<PgPool>::named(self.database));
        let setup = ResourceSpec::new(
            setup_name,
            FixtureSetup {
                owner: owner_name.clone(),
                scripts: self.scripts,
            },
        )
        .depends_on_key(&crate::core::ResourceKey::<PostgresFixtureHandle>::named(
            owner_name,
        ));
        (owner, setup)
    }
}

/// Handle published by both fixture resources. The pool remains owned by the
/// registered native adapter, and closes after the fixture owner stops.
#[derive(Clone)]
pub struct PostgresFixtureHandle {
    pool: Arc<PgPool>,
    scope: DisposableScope,
    armed: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
}

impl PostgresFixtureHandle {
    pub fn schema(&self) -> &str {
        self.scope.name()
    }

    /// Select this schema only for the caller's current native transaction.
    /// The typed transaction argument prevents a local setting from being used
    /// on an implicit one-statement transaction where it would have no effect.
    /// The selection never persists across transactions or pooled connections.
    pub async fn select(
        &self,
        transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    ) -> Result<(), ResourceError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        sqlx::query("SELECT pg_catalog.set_config('search_path', $1, true)")
            .bind(format!("\"{}\",pg_catalog", self.schema()))
            .execute(&mut **transaction)
            .await
            .map_err(|_| ResourceError)?;
        Ok(())
    }
}

struct FixtureOwner {
    database: String,
    scope: DisposableScope,
    acknowledged: bool,
}

fn loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[async_trait]
impl Resource for FixtureOwner {
    type Handle = PostgresFixtureHandle;

    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        if !self.acknowledged {
            return Err(ResourceError);
        }
        let pool = registry
            .get::<PgPool>(&self.database)
            .ok_or(ResourceError)?;
        if !loopback_host(pool.connect_options().get_host()) {
            return Err(ResourceError);
        }
        // A clone cannot activate the same identity in two independent graphs,
        // including sequential reuse after shutdown. Each case needs a new scope.
        self.scope
            .identity
            .claimed
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ResourceError)?;
        Ok(PostgresFixtureHandle {
            pool,
            scope: self.scope.clone(),
            armed: Arc::new(AtomicBool::new(false)),
            closed: Arc::new(AtomicBool::new(false)),
        })
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.closed.store(true, Ordering::Release);
        if !handle.armed.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut transaction = handle.pool.begin().await.map_err(|_| ResourceError)?;
        fence(&mut transaction, handle.schema()).await?;
        let marker = schema_marker(&mut transaction, handle.schema()).await?;
        match marker {
            None => {} // Setup rolled back before its commit.
            Some(Some(marker)) if marker == handle.scope.identity.marker => {
                // The schema identifier is internally generated, never adopted.
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    "DROP SCHEMA \"{}\" CASCADE",
                    handle.schema()
                )))
                .execute(&mut *transaction)
                .await
                .map_err(|_| ResourceError)?;
            }
            // Preserve an unowned/replaced schema and report failed cleanup.
            Some(_) => return Err(ResourceError),
        }
        transaction.commit().await.map_err(|_| ResourceError)
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        sqlx::query("SELECT 1")
            .execute(handle.pool.as_ref())
            .await
            .map_err(|_| ResourceError)?;
        Ok(Some(()))
    }
}

struct FixtureSetup {
    owner: String,
    scripts: Vec<&'static str>,
}

#[async_trait]
impl Resource for FixtureSetup {
    type Handle = PostgresFixtureHandle;

    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        if self.scripts.len() > MAX_SETUP_SCRIPTS
            || self.scripts.iter().any(|sql| sql.trim().is_empty())
            || self
                .scripts
                .iter()
                .try_fold(0_usize, |sum, sql| sum.checked_add(sql.len()))
                .is_none_or(|bytes| bytes > MAX_SETUP_BYTES)
        {
            return Err(ResourceError);
        }
        let handle = registry
            .get::<PostgresFixtureHandle>(&self.owner)
            .ok_or(ResourceError)?;
        let mut transaction = handle.pool.begin().await.map_err(|_| ResourceError)?;
        fence(&mut transaction, handle.schema()).await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA \"{}\"",
            handle.schema()
        )))
        .execute(&mut *transaction)
        .await
        .map_err(|_| ResourceError)?;
        // Armed only after CREATE succeeds: a pre-existing schema is never ours.
        // There is no await between that result and publishing cleanup ownership.
        handle.armed.store(true, Ordering::Release);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "COMMENT ON SCHEMA \"{}\" IS '{}'",
            handle.schema(),
            handle.scope.identity.marker
        )))
        .execute(&mut *transaction)
        .await
        .map_err(|_| ResourceError)?;
        handle.select(&mut transaction).await?;
        for sql in &self.scripts {
            (&mut *transaction)
                .execute(*sql)
                .await
                .map_err(|_| ResourceError)?;
        }
        transaction.commit().await.map_err(|_| ResourceError)?;
        Ok(handle.as_ref().clone())
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        // The earlier owner remains registered until all dependents have stopped.
        Ok(())
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        let mut connection = handle.pool.acquire().await.map_err(|_| ResourceError)?;
        if schema_marker(&mut connection, handle.schema()).await?
            == Some(Some(handle.scope.identity.marker.clone()))
        {
            Ok(Some(()))
        } else {
            Err(ResourceError)
        }
    }
}

async fn fence(connection: &mut PgConnection, schema: &str) -> Result<(), ResourceError> {
    // Cleanup cannot overtake an unobserved setup COMMIT holding this same lock.
    sqlx::query("SELECT pg_catalog.pg_advisory_xact_lock(pg_catalog.hashtextextended($1, 0))")
        .bind(schema)
        .execute(connection)
        .await
        .map_err(|_| ResourceError)?;
    Ok(())
}

async fn schema_marker(
    connection: &mut PgConnection,
    schema: &str,
) -> Result<Option<Option<String>>, ResourceError> {
    sqlx::query_scalar(
        "SELECT pg_catalog.obj_description(oid, 'pg_namespace') FROM pg_catalog.pg_namespace WHERE nspname = $1",
    )
    .bind(schema)
    .fetch_optional(connection)
    .await
    .map_err(|_| ResourceError)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_scopes_are_bounded_and_distinct() {
        let first = DisposableScope::new();
        let second = DisposableScope::new();
        assert_ne!(first.name(), second.name());
        assert_eq!(first.name(), first.clone().name());
        assert_eq!(first.name().len(), 40);
        assert!(first
            .name()
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'));
    }

    #[test]
    fn disposable_targets_require_literal_loopback_or_localhost() {
        for host in ["localhost", "LOCALHOST", "127.0.0.1", "127.0.0.2", "::1"] {
            assert!(loopback_host(host));
        }
        for host in [
            "db.example",
            "localhost.example",
            "192.168.1.2",
            "0.0.0.0",
            "/tmp",
        ] {
            assert!(!loopback_host(host));
        }
    }
}
