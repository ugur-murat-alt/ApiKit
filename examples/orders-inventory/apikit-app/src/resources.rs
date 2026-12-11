use crate::config::{require_loopback, valid_schema, Settings};
use apikit::{
    integrations::{
        cache::CacheAside, fixtures::PostgresFixtureHandle, layered::LayeredCache,
        memory::MemoryCache, redis::RedisCache,
        redis_coordination::RedisCoordinationStore,
    },
    metrics::{Metrics, OperationKind, OperationMetrics},
    prelude::*,
};
use async_trait::async_trait;
use sqlx::PgPool;
use std::sync::Arc;

pub const TARGET: ResourceKey<()> = ResourceKey::new("target-guard");
pub const DATABASE: ResourceKey<PgPool> = ResourceKey::new("database");
pub const FIXTURE_OWNER: ResourceKey<PostgresFixtureHandle> = ResourceKey::new("fixture-owner");
pub const FIXTURE_READY: ResourceKey<PostgresFixtureHandle> = ResourceKey::new("fixture-ready");
pub const REDIS: ResourceKey<RedisCache> = ResourceKey::new("redis");
pub const LOCAL: ResourceKey<MemoryCache> = ResourceKey::new("catalog-local");
pub const LAYERED: ResourceKey<LayeredCache> = ResourceKey::new("catalog-layers");
pub const CATALOG: ResourceKey<CacheAside> = ResourceKey::new("catalog");
pub const QUOTA: ResourceKey<RedisCoordinationStore> = ResourceKey::new("quota");
pub const IDEMPOTENCY: ResourceKey<RedisCoordinationStore> = ResourceKey::new("idempotency");
pub const APPLICATION: ResourceKey<Services> = ResourceKey::new("application");

pub struct TargetGuard(pub bool);

#[async_trait]
impl Resource for TargetGuard {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        if self.0 {
            require_loopback("ORDER_DATABASE_URL")?;
            require_loopback("ORDER_REDIS_URL")?;
        }
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
    async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
        Ok(Some(()))
    }
}

pub struct Services {
    pub pool: Arc<PgPool>,
    pub settings: Settings,
    pub catalog: Arc<CacheAside>,
    pub metrics: Metrics,
    pub sql_metrics: OperationMetrics,
}

pub struct ApplicationResource {
    pub settings: Settings,
    pub metrics: Metrics,
}

#[async_trait]
impl Resource for ApplicationResource {
    type Handle = Services;

    async fn start(&self, registry: &Registry) -> Result<Services, ResourceError> {
        if !valid_schema(&self.settings.schema) {
            return Err(ResourceError);
        }
        let pool = DATABASE.require(registry)?;
        let catalog = CATALOG.require(registry)?;
        let sql_metrics = self
            .metrics
            .operation(OperationKind::Sql, "orders-postgres")
            .map_err(|_| ResourceError)?;
        // The fixture setup dependency owns isolated schema creation and cleanup.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM \"{}\".products LIMIT 0",
            self.settings.schema
        )))
        .execute(pool.as_ref())
        .await
        .map_err(|_| ResourceError)?;
        Ok(Services {
            pool,
            settings: self.settings.clone(),
            catalog,
            metrics: self.metrics.clone(),
            sql_metrics,
        })
    }

    async fn stop(&self, _: Arc<Services>) -> Result<(), ResourceError> {
        // The fixture owner is a dependency: reverse shutdown drops its schema
        // after application requests stop, and before PostgreSQL is closed.
        Ok(())
    }

    async fn health(&self, services: Arc<Services>) -> Result<Option<()>, ResourceError> {
        if !valid_schema(&self.settings.schema) {
            return Err(ResourceError);
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM \"{}\".products LIMIT 0",
            self.settings.schema
        )))
        .execute(services.pool.as_ref())
        .await
        .map_err(|_| ResourceError)?;
        Ok(Some(()))
    }
}

pub async fn select_schema(
    connection: &mut sqlx::PgConnection,
    schema: &str,
) -> Result<(), sqlx::Error> {
    // Schema is validated operator configuration; even its value is parameterized.
    sqlx::query("SELECT set_config('search_path', $1, true)")
        .bind(format!("\"{schema}\",pg_catalog"))
        .execute(connection)
        .await?;
    Ok(())
}
