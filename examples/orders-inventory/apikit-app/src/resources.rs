use crate::config::{require_loopback, valid_schema, Settings};
use apikit::{
    integrations::{
        cache::CacheAside, layered::LayeredCache, memory::MemoryCache, redis::RedisCache,
        redis_coordination::RedisCoordinationStore,
    },
    metrics::{Metrics, OperationKind, OperationMetrics},
    prelude::*,
};
use async_trait::async_trait;
use sqlx::{Executor, PgPool};
use std::sync::Arc;

pub const TARGET: ResourceKey<()> = ResourceKey::new("target-guard");
pub const DATABASE: ResourceKey<PgPool> = ResourceKey::new("database");
pub const CLEANUP: ResourceKey<PgPool> = ResourceKey::new("fixture-cleanup");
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

/// Own the disposable schema before the resource that creates it begins.
/// PostgreSQL's transaction lock also fences cleanup against a COMMIT whose
/// client waiter was cancelled before observing the reply.
pub struct FixtureCleanup {
    pub schema: String,
    pub enabled: bool,
}

#[async_trait]
impl Resource for FixtureCleanup {
    type Handle = PgPool;

    async fn start(&self, registry: &Registry) -> Result<PgPool, ResourceError> {
        Ok(DATABASE.require(registry)?.as_ref().clone())
    }

    async fn stop(&self, pool: Arc<PgPool>) -> Result<(), ResourceError> {
        if self.enabled {
            if !valid_schema(&self.schema) {
                return Err(ResourceError);
            }
            let mut tx = pool.begin().await.map_err(|_| ResourceError)?;
            fixture_fence(&mut tx, &self.schema)
                .await
                .map_err(|_| ResourceError)?;
            // SQLx 0.9 requires an explicit assertion for a dynamic identifier.
            // The bounded identifier guard above excludes SQL punctuation.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DROP SCHEMA IF EXISTS \"{}\" CASCADE",
                self.schema
            )))
            .execute(&mut *tx)
            .await
            .map_err(|_| ResourceError)?;
            tx.commit().await.map_err(|_| ResourceError)?;
        }
        Ok(())
    }

    async fn health(&self, pool: Arc<PgPool>) -> Result<Option<()>, ResourceError> {
        sqlx::query("SELECT 1")
            .execute(pool.as_ref())
            .await
            .map_err(|_| ResourceError)?;
        Ok(Some(()))
    }
}

async fn fixture_fence(
    connection: &mut sqlx::PgConnection,
    schema: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(schema)
        .execute(connection)
        .await?;
    Ok(())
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
        if self.settings.isolated {
            // Fixture setup only: the schema, DDL and historical seed commit together.
            // SQLx handles precommit rollback; the already-started FixtureCleanup
            // resource owns both confirmed and uncertain commit cleanup.
            let mut tx = pool.begin().await.map_err(|_| ResourceError)?;
            fixture_fence(&mut tx, &self.settings.schema)
                .await
                .map_err(|_| ResourceError)?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "CREATE SCHEMA \"{}\"",
                self.settings.schema
            )))
            .execute(&mut *tx)
            .await
            .map_err(|_| ResourceError)?;
            select_schema(&mut tx, &self.settings.schema)
                .await
                .map_err(|_| ResourceError)?;
            // Keep the native boxed Send executor for the static migration batch;
            // no dynamic SQL assertion is needed for include_str!.
            (&mut *tx)
                .execute(include_str!("../../migrations/0001_orders.sql"))
                .await
                .map_err(|_| ResourceError)?;
            orders_domain::seed(&mut tx)
                .await
                .map_err(|_| ResourceError)?;
            tx.commit().await.map_err(|_| ResourceError)?;
        } else {
            // Ordinary serve/check does not create, migrate or seed a database.
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT id FROM \"{}\".products LIMIT 0",
                self.settings.schema
            )))
            .execute(pool.as_ref())
            .await
            .map_err(|_| ResourceError)?;
        }
        Ok(Services {
            pool,
            settings: self.settings.clone(),
            catalog,
            metrics: self.metrics.clone(),
            sql_metrics,
        })
    }

    async fn stop(&self, _: Arc<Services>) -> Result<(), ResourceError> {
        // FixtureCleanup is a dependency: reverse shutdown drops its schema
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
