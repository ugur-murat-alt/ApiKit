//! Build-time composition over the existing facade and resource graph.
//! This context shares providers and observation configuration. It starts no
//! I/O, owns no runtime tasks, and does not infer access, retries or tenancy.

use crate::{
    core::{
        metrics::{Metrics, OperationKind, OperationMetrics},
        resilience::{DependencyPolicy, ResilienceResource},
        secrets::SecretProvider,
    },
    Api, AppError,
};
use std::{collections::BTreeMap, sync::Arc};

/// Shared, explicit infrastructure configuration for one application.
/// Optional adapters retain their native types and original lifecycle owner.
#[derive(Clone)]
pub struct Infrastructure {
    secrets: Arc<dyn SecretProvider>,
    metrics: Option<Metrics>,
}

impl Infrastructure {
    pub fn new(secrets: Arc<dyn SecretProvider>) -> Self {
        Self {
            secrets,
            metrics: None,
        }
    }

    pub fn with_metrics(mut self, metrics: Metrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    pub fn secret_provider(&self) -> Arc<dyn SecretProvider> {
        self.secrets.clone()
    }

    pub fn metrics(&self) -> Option<&Metrics> {
        self.metrics.as_ref()
    }

    /// Use the same observation catalog for inbound and adapter operations.
    pub fn api(&self, name: impl Into<String>) -> Api {
        self.configure(Api::new(name))
    }

    pub fn configure(&self, api: Api) -> Api {
        match &self.metrics {
            Some(metrics) => api.metrics(metrics.clone()),
            None => api,
        }
    }

    /// Reserve a finite deployment-time series; never supply request values.
    /// Disabled observation does not allocate or register a metric handle.
    pub fn operation_metrics(
        &self,
        kind: OperationKind,
        name: &str,
    ) -> Result<Option<OperationMetrics>, AppError> {
        self.metrics
            .as_ref()
            .map(|metrics| {
                metrics
                    .operation(kind, name)
                    .map_err(|_| AppError::Invalid("invalid infrastructure metric binding".into()))
            })
            .transpose()
    }

    pub fn resilience(
        &self,
        policies: BTreeMap<String, DependencyPolicy>,
    ) -> Result<ResilienceResource, AppError> {
        let resource = ResilienceResource::new(policies)
            .map_err(|_| AppError::Invalid("invalid dependency resilience configuration".into()))?;
        match &self.metrics {
            Some(metrics) => resource
                .with_metrics(metrics)
                .map_err(|_| AppError::Invalid("invalid resilience metric binding".into())),
            None => Ok(resource),
        }
    }

    #[cfg(feature = "auth-api-key")]
    pub fn api_keys(
        &self,
        header: impl AsRef<str>,
        credentials: Vec<crate::auth::api_key::ApiKeyCredential>,
    ) -> Result<crate::auth::api_key::ApiKeyAuthenticator, AppError> {
        crate::auth::api_key::ApiKeyAuthenticator::new(header, self.secrets.clone(), credentials)
    }

    #[cfg(feature = "postgres")]
    pub fn postgres(
        &self,
        reference: crate::secrets::SecretRef,
        budget: crate::integrations::sql::PoolBudget,
    ) -> crate::integrations::sql::ConfiguredPostgres {
        crate::integrations::sql::Postgres::from_secret(reference, self.secrets.clone(), budget)
    }

    #[cfg(feature = "mysql")]
    pub fn mysql(
        &self,
        reference: crate::secrets::SecretRef,
        budget: crate::integrations::sql::PoolBudget,
    ) -> crate::integrations::sql::ConfiguredMysql {
        crate::integrations::sql::Mysql::from_secret(reference, self.secrets.clone(), budget)
    }

    #[cfg(feature = "cache-redis")]
    pub fn redis(
        &self,
        reference: crate::secrets::SecretRef,
        config: crate::integrations::redis::RedisCacheConfig,
    ) -> crate::integrations::redis::ConfiguredRedisCacheResource {
        crate::integrations::redis::RedisCacheResource::from_secret(
            reference,
            self.secrets.clone(),
            config,
        )
    }

    /// Bind the native managed HTTP resource to the shared metrics catalog and
    /// an optional typed resilience dependency. Both resources retain their
    /// existing lifecycle; destinations still select retry policies explicitly.
    #[cfg(feature = "http-client")]
    pub fn managed_http(
        &self,
        key: &crate::core::ResourceKey<crate::integrations::http::OutboundClient>,
        policy: crate::integrations::http::OutboundPolicy,
        destinations: Vec<crate::integrations::http::Destination>,
        resilience: Option<&crate::core::ResourceKey<crate::core::resilience::ResilienceManager>>,
    ) -> crate::core::ResourceSpec {
        let mut resource = crate::integrations::http::ManagedHttpClient::new(policy, destinations);
        if let Some(metrics) = &self.metrics {
            resource = resource.metrics(metrics.clone());
        }
        match resilience {
            Some(manager) => key
                .spec(resource.resilience_resource(manager.name()))
                .depends_on_key(manager),
            None => key.spec(resource),
        }
    }

    /// Register the existing PostgreSQL outbox store with its typed pool
    /// dependency. This neither applies a migration nor activates dispatch.
    #[cfg(feature = "outbox-postgres")]
    pub fn postgres_outbox(
        &self,
        key: &crate::core::ResourceKey<crate::outbox::postgres::PostgresOutbox>,
        pool: &crate::core::ResourceKey<crate::integrations::sql::sqlx::PgPool>,
        namespace: impl Into<String>,
        capacity: u32,
    ) -> Result<crate::core::ResourceSpec, crate::outbox::OutboxError> {
        let resource = crate::outbox::postgres::PostgresOutboxResource::new(
            pool.clone(),
            namespace,
            capacity,
        )?;
        Ok(key.spec(resource).depends_on_key(pool))
    }

    /// Use the same explicit SecretProvider and optional metrics for native S3.
    /// The typed resource name is the static metric name. Credentials resolve
    /// only during resource startup; tenant and transfer policies remain explicit.
    #[cfg(feature = "object-storage-s3")]
    pub fn s3(
        &self,
        key: &crate::core::ResourceKey<crate::object_storage::ObjectStorage>,
        config: crate::object_storage::s3::S3Config,
        credentials: crate::object_storage::s3::S3Credentials,
        policy: crate::object_storage::StoragePolicy,
    ) -> Result<crate::core::ResourceSpec, AppError> {
        let mut resource = crate::object_storage::s3::S3Resource::new(
            config,
            credentials,
            self.secret_provider(),
            policy,
        );
        if let Some(metrics) = self.operation_metrics(OperationKind::Outbound, key.name())? {
            resource = resource.with_metrics(metrics);
        }
        Ok(key.spec(resource))
    }

    /// Bind one CacheAside instance to a typed store and the shared catalog.
    /// Its existing resource dependency determines start/stop order.
    #[cfg(feature = "cache")]
    pub fn cache_aside<S: crate::integrations::cache::CacheStore + 'static>(
        &self,
        key: &crate::core::ResourceKey<crate::integrations::cache::CacheAside>,
        store: &crate::core::ResourceKey<S>,
        config: CacheAsideConfig,
    ) -> Result<crate::core::ResourceSpec, AppError> {
        config.validate()?;
        let metrics = self.operation_metrics(OperationKind::Cache, key.name())?;
        Ok(key
            .spec(CacheResource {
                store: store.clone(),
                config,
                metrics,
            })
            .depends_on_key(store))
    }

    /// Compose existing stores; native resources retain their own cleanup.
    /// The original LayeredCache TTL and identical-store checks still apply.
    #[cfg(feature = "cache-layered")]
    pub fn layered_cache<L1, L2>(
        &self,
        key: &crate::core::ResourceKey<crate::integrations::layered::LayeredCache>,
        l1: &crate::core::ResourceKey<L1>,
        l2: &crate::core::ResourceKey<L2>,
    ) -> crate::core::ResourceSpec
    where
        L1: crate::integrations::cache::CacheStore + 'static,
        L2: crate::integrations::cache::CacheStore + 'static,
    {
        key.spec(LayeredResource {
            l1: l1.clone(),
            l2: l2.clone(),
        })
        .depends_on_key(l1)
        .depends_on_key(l2)
    }
}

#[cfg(feature = "cache")]
#[derive(Clone, Debug)]
pub struct CacheAsideConfig {
    pub failure_policy: crate::integrations::cache::FailurePolicy,
    pub lock_stripes: usize,
    pub max_inflight: usize,
}

#[cfg(feature = "cache")]
impl Default for CacheAsideConfig {
    fn default() -> Self {
        Self {
            failure_policy: crate::integrations::cache::FailurePolicy::Strict,
            lock_stripes: 16,
            max_inflight: 64,
        }
    }
}

#[cfg(feature = "cache")]
impl CacheAsideConfig {
    fn validate(&self) -> Result<(), AppError> {
        if !(1..=1024).contains(&self.lock_stripes) || !(1..=65536).contains(&self.max_inflight) {
            return Err(AppError::Invalid(
                "invalid cache coordination limits".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(feature = "cache")]
struct CacheResource<S> {
    store: crate::core::ResourceKey<S>,
    config: CacheAsideConfig,
    metrics: Option<OperationMetrics>,
}

#[cfg(feature = "cache")]
#[async_trait::async_trait]
impl<S: crate::integrations::cache::CacheStore + 'static> crate::core::Resource
    for CacheResource<S>
{
    type Handle = crate::integrations::cache::CacheAside;

    async fn start(
        &self,
        registry: &crate::core::Registry,
    ) -> Result<Self::Handle, crate::core::ResourceError> {
        let cache = Self::Handle::new(
            self.store.require(registry)?,
            self.config.failure_policy,
            self.config.lock_stripes,
            self.config.max_inflight,
        )
        .map_err(|_| crate::core::ResourceError)?;
        match &self.metrics {
            Some(metrics) => cache
                .with_metrics(metrics.clone())
                .map_err(|_| crate::core::ResourceError),
            None => Ok(cache),
        }
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), crate::core::ResourceError> {
        handle.close();
        Ok(())
    }
}

#[cfg(feature = "cache-layered")]
struct LayeredResource<L1, L2> {
    l1: crate::core::ResourceKey<L1>,
    l2: crate::core::ResourceKey<L2>,
}

#[cfg(feature = "cache-layered")]
#[async_trait::async_trait]
impl<L1, L2> crate::core::Resource for LayeredResource<L1, L2>
where
    L1: crate::integrations::cache::CacheStore + 'static,
    L2: crate::integrations::cache::CacheStore + 'static,
{
    type Handle = crate::integrations::layered::LayeredCache;

    async fn start(
        &self,
        registry: &crate::core::Registry,
    ) -> Result<Self::Handle, crate::core::ResourceError> {
        Self::Handle::new(self.l1.require(registry)?, self.l2.require(registry)?)
            .map_err(|_| crate::core::ResourceError)
    }

    async fn stop(&self, _handle: Arc<Self::Handle>) -> Result<(), crate::core::ResourceError> {
        Ok(())
    }
}
