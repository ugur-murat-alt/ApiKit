use crate::config::{require_loopback, valid_schema, Settings};
use apikit::{
    integrations::{
        cache::{CacheAside, FailurePolicy},
        layered::LayeredCache,
        memory::MemoryCache,
        redis::RedisCache,
    },
    metrics::{Metrics, OperationKind, OperationMetrics},
    prelude::*,
};
use async_trait::async_trait;
use sqlx::PgPool;
use std::sync::Arc;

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
    pub catalog: CacheAside,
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
        let pool = registry.get::<PgPool>("database").ok_or(ResourceError)?;
        let memory = registry
            .get::<MemoryCache>("catalog-local")
            .ok_or(ResourceError)?;
        let remote = registry.get::<RedisCache>("redis").ok_or(ResourceError)?;
        let catalog = CacheAside::new(
            Arc::new(LayeredCache::new(memory, remote).map_err(|_| ResourceError)?),
            FailurePolicy::Strict,
            16,
            64,
        )
        .map_err(|_| ResourceError)?
        .with_metrics(
            self.metrics
                .operation(OperationKind::Cache, "catalog")
                .map_err(|_| ResourceError)?,
        )
        .map_err(|_| ResourceError)?;
        let sql_metrics = self
            .metrics
            .operation(OperationKind::Sql, "orders-postgres")
            .map_err(|_| ResourceError)?;
        // Optional disposable setup is a declared dependency. Ordinary serving
        // still never creates, migrates or seeds a database.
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
