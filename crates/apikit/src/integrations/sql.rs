//! Native SQLx pools, managed by the resource graph. No automatic migrations.
use crate::core::{Registry, Resource, ResourceError};
use async_trait::async_trait;
pub use sqlx;
use std::{sync::Arc, time::Duration};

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
    fn validate(&self) -> Result<(), ResourceError> {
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

#[cfg(feature = "sqlite")]
pub struct Sqlite {
    options: sqlx::sqlite::SqliteConnectOptions,
    budget: PoolBudget,
}
#[cfg(feature = "sqlite")]
impl Sqlite {
    /// Explicit options including filename and create_if_missing policy.
    pub fn new(options: sqlx::sqlite::SqliteConnectOptions, budget: PoolBudget) -> Self {
        Self { options, budget }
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
            .idle_timeout(Some(self.budget.idle_timeout))
            // In-memory tests require a stable connection. The app may set other pool behavior later.
            .max_lifetime(None)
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
