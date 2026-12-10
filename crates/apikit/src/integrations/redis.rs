//! Redis and Valkey (standalone RESP-compatible servers), using redis-rs.
use super::cache::{CacheError, CacheStore, CacheValue, ScopedKey};
use crate::core::{
    secrets::{resolve_secret, SecretProvider, SecretRef, SecretValue},
    CancellationToken, OperationContext, RecoveryOutcome, Registry, Resource, ResourceError,
};
use async_trait::async_trait;
use redis::{aio::MultiplexedConnection, AsyncConnectionConfig, Cmd, FromRedisValue};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Mutex;

#[derive(Clone, Debug)]
pub struct RedisCacheConfig {
    pub connections: usize,
    pub connect_timeout: Duration,
    pub command_timeout: Duration,
    pub ttl: Duration,
    pub max_key_bytes: usize,
    pub max_value_bytes: usize,
}

impl Default for RedisCacheConfig {
    fn default() -> Self {
        Self {
            connections: 4,
            connect_timeout: Duration::from_secs(3),
            command_timeout: Duration::from_secs(1),
            ttl: Duration::from_secs(60),
            max_key_bytes: 512,
            max_value_bytes: 256 * 1024,
        }
    }
}

impl RedisCacheConfig {
    fn validate(&self) -> Result<(), ResourceError> {
        if !(1..=64).contains(&self.connections)
            || self.connect_timeout.is_zero()
            || self.command_timeout.is_zero()
            || self.ttl.as_millis() == 0
            || self.ttl > Duration::from_secs(365 * 24 * 3600)
            || self.max_key_bytes == 0
            || self.max_value_bytes == 0
        {
            return Err(ResourceError);
        }
        Ok(())
    }
}

/// Environment-backed compatibility adapter. Its original auto-trait contracts
/// remain independent of user-supplied secret providers.
pub struct RedisCacheResource {
    env: String,
    config: RedisCacheConfig,
    allow_plain_test: bool,
}

/// Provider-backed Redis configuration. The native RedisCache handle and graph
/// lifecycle are shared with RedisCacheResource. Provider auto traits are not
/// asserted on behalf of an application-supplied implementation.
pub struct ConfiguredRedisCacheResource {
    reference: SecretRef,
    provider: Arc<dyn SecretProvider>,
    config: RedisCacheConfig,
    allow_plain_test: bool,
}

impl RedisCacheResource {
    /// Read the connection URL only during resource startup/recovery.
    ///
    /// TLS uses redis-rs/rustls provider selection. Applications enabling more
    /// than one rustls provider, or `custom-provider`, must install their chosen
    /// process default before starting resources. The adapter does not select
    /// a global provider while parsing connection configuration.
    pub fn from_env(name: impl Into<String>, config: RedisCacheConfig) -> Self {
        Self {
            env: name.into(),
            config,
            allow_plain_test: false,
        }
    }

    /// Resolve a connection URL through the shared provider at startup and
    /// explicit recovery. No credential is resolved, logged or cached here.
    /// The returned configured adapter keeps provider auto traits separate from
    /// the original environment-backed RedisCacheResource compatibility type.
    pub fn from_secret(
        reference: SecretRef,
        provider: Arc<dyn SecretProvider>,
        config: RedisCacheConfig,
    ) -> ConfiguredRedisCacheResource {
        ConfiguredRedisCacheResource {
            reference,
            provider,
            config,
            allow_plain_test: false,
        }
    }

    /// Isolated development/test services only.
    pub fn allow_unencrypted_test_connection(mut self) -> Self {
        self.allow_plain_test = true;
        self
    }

    fn client(&self, context: &OperationContext) -> Result<redis::Client, ResourceError> {
        context.check().map_err(|_| ResourceError)?;
        let url = SecretValue::new(std::env::var(&self.env).map_err(|_| ResourceError)?)
            .map_err(|_| ResourceError)?;
        context.check().map_err(|_| ResourceError)?;
        parse_client(url.expose(), self.allow_plain_test)
    }
}

impl ConfiguredRedisCacheResource {
    /// Isolated development/test services only. TLS remains required otherwise.
    pub fn allow_unencrypted_test_connection(mut self) -> Self {
        self.allow_plain_test = true;
        self
    }

    async fn client(&self, context: &OperationContext) -> Result<redis::Client, ResourceError> {
        let deadline = tokio::time::Instant::now()
            .checked_add(self.config.connect_timeout)
            .ok_or(ResourceError)?;
        let url = resolve_secret(
            self.provider.as_ref(),
            &self.reference,
            &context.child(deadline),
        )
        .await
        .map_err(|_| ResourceError)?;
        context.check().map_err(|_| ResourceError)?;
        parse_client(url.expose(), self.allow_plain_test)
    }
}

fn direct_context(config: &RedisCacheConfig) -> Result<OperationContext, ResourceError> {
    config.validate()?;
    let duration = config
        .connect_timeout
        .checked_mul(config.connections as u32 + 1)
        .ok_or(ResourceError)?;
    let deadline = tokio::time::Instant::now()
        .checked_add(duration)
        .ok_or(ResourceError)?;
    Ok(OperationContext::new(deadline, CancellationToken::new()))
}

fn parse_client(url: &str, allow_plain_test: bool) -> Result<redis::Client, ResourceError> {
    // Reject insecure TLS URL fragments even if another crate enables them.
    if url.contains('#')
        || !(url.starts_with("rediss://") || allow_plain_test && url.starts_with("redis://"))
    {
        return Err(ResourceError);
    }
    // The native driver respects an application-selected rustls provider. Merely
    // parsing a URL must not initialize or replace that process-wide choice.
    redis::Client::open(url).map_err(|_| ResourceError)
}

async fn connect(
    config: &RedisCacheConfig,
    client: &redis::Client,
) -> Result<MultiplexedConnection, ResourceError> {
    let options = AsyncConnectionConfig::new()
        .set_connection_timeout(config.connect_timeout)
        .set_response_timeout(config.command_timeout);
    tokio::time::timeout(
        config.connect_timeout,
        client.get_multiplexed_async_connection_with_config(&options),
    )
    .await
    .map_err(|_| ResourceError)?
    .map_err(|_| ResourceError)
}

pub struct RedisCache {
    config: RedisCacheConfig,
    slots: Vec<Mutex<Option<MultiplexedConnection>>>,
    closed: AtomicBool,
}

impl RedisCache {
    fn check_key(&self, key: &ScopedKey) -> Result<(), CacheError> {
        if key.as_str().len() > self.config.max_key_bytes {
            return Err(CacheError::Oversized);
        }
        Ok(())
    }

    pub(crate) async fn command<T: FromRedisValue>(&self, cmd: Cmd) -> Result<T, CacheError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        let mut busy = false;
        for slot in &self.slots {
            let Ok(mut guard) = slot.try_lock() else {
                busy = true;
                continue;
            };
            if self.closed.load(Ordering::Acquire) {
                return Err(CacheError::Closed);
            }
            let Some(mut connection) = guard.take() else {
                continue;
            };
            // No cloned connection escapes the slot. Cancellation/error drops
            // the connection instead of accumulating unobserved in-flight work.
            let result = tokio::time::timeout(
                self.config.command_timeout,
                cmd.query_async(&mut connection),
            )
            .await;
            match result {
                Ok(Ok(value)) => {
                    *guard = Some(connection);
                    return Ok(value);
                }
                _ => return Err(CacheError::Unavailable),
            }
        }
        Err(if busy {
            CacheError::Capacity
        } else {
            CacheError::Unavailable
        })
    }
}

#[async_trait]
impl CacheStore for RedisCache {
    fn ttl(&self) -> Duration {
        self.config.ttl
    }

    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        self.check_key(key)?;
        let mut cmd = redis::cmd("GET");
        cmd.arg(key.as_str());
        let value: Option<Vec<u8>> = self.command(cmd).await?;
        match value {
            Some(value) if value.len() > self.config.max_value_bytes => Err(CacheError::Oversized),
            Some(value) => Ok(Some(Arc::from(value))),
            None => Ok(None),
        }
    }

    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.check_key(key)?;
        if value.len() > self.config.max_value_bytes {
            return Err(CacheError::Oversized);
        }
        let mut cmd = redis::cmd("SET");
        cmd.arg(key.as_str())
            .arg(value.as_ref())
            .arg("PX")
            .arg(self.config.ttl.as_millis() as u64);
        self.command::<()>(cmd).await
    }

    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        self.check_key(key)?;
        let mut cmd = redis::cmd("DEL");
        cmd.arg(key.as_str());
        self.command::<u64>(cmd).await.map(|_| ())
    }
}

async fn start_cache(
    config: &RedisCacheConfig,
    client: &redis::Client,
    context: &OperationContext,
) -> Result<RedisCache, ResourceError> {
    let mut slots = Vec::with_capacity(config.connections);
    for _ in 0..config.connections {
        let connection = context
            .run(connect(config, client))
            .await
            .map_err(|_| ResourceError)??;
        slots.push(Mutex::new(Some(connection)));
    }
    // Transfer successful ownership directly to ResourceGraph, whose existing
    // coordinator retains same-poll successes for rollback at its cutoff.
    Ok(RedisCache {
        config: config.clone(),
        slots,
        closed: AtomicBool::new(false),
    })
}

async fn stop_cache(handle: Arc<RedisCache>) -> Result<(), ResourceError> {
    handle.closed.store(true, Ordering::Release);
    for slot in &handle.slots {
        slot.lock().await.take();
    }
    Ok(())
}

async fn health_cache(
    config: &RedisCacheConfig,
    handle: Arc<RedisCache>,
) -> Result<Option<()>, ResourceError> {
    if handle.closed.load(Ordering::Acquire) {
        return Err(ResourceError);
    }
    // Probe every slot; missing capacity is not reported as fully healthy.
    for slot in &handle.slots {
        let mut guard = slot.lock().await;
        let mut connection = guard.take().ok_or(ResourceError)?;
        let result = tokio::time::timeout(
            config.command_timeout,
            redis::cmd("PING").query_async::<String>(&mut connection),
        )
        .await;
        match result {
            Ok(Ok(value)) if value == "PONG" => *guard = Some(connection),
            _ => return Err(ResourceError),
        }
    }
    Ok(Some(()))
}

async fn recover_cache(
    config: &RedisCacheConfig,
    client: &redis::Client,
    handle: Arc<RedisCache>,
    context: &OperationContext,
) -> Result<RecoveryOutcome, ResourceError> {
    for slot in &handle.slots {
        let mut guard = context.run(slot.lock()).await.map_err(|_| ResourceError)?;
        if handle.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        // Replace every slot once, including sockets that failed after a probe.
        guard.take();
        let connection = context
            .run(connect(config, client))
            .await
            .map_err(|_| ResourceError)??;
        if handle.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        *guard = Some(connection);
    }
    Ok(RecoveryOutcome::Recovered)
}

#[async_trait]
impl Resource for RedisCacheResource {
    type Handle = RedisCache;

    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        self.start_with_context(registry, &direct_context(&self.config)?)
            .await
    }

    async fn start_with_context(
        &self,
        _: &Registry,
        context: &OperationContext,
    ) -> Result<Self::Handle, ResourceError> {
        self.config.validate()?;
        start_cache(&self.config, &self.client(context)?, context).await
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        stop_cache(handle).await
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        health_cache(&self.config, handle).await
    }

    async fn recover(&self, handle: Arc<Self::Handle>) -> Result<RecoveryOutcome, ResourceError> {
        self.recover_with_context(handle, &direct_context(&self.config)?)
            .await
    }

    async fn recover_with_context(
        &self,
        handle: Arc<Self::Handle>,
        context: &OperationContext,
    ) -> Result<RecoveryOutcome, ResourceError> {
        if handle.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        self.config.validate()?;
        recover_cache(&self.config, &self.client(context)?, handle, context).await
    }
}

#[async_trait]
impl Resource for ConfiguredRedisCacheResource {
    type Handle = RedisCache;

    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        self.start_with_context(registry, &direct_context(&self.config)?)
            .await
    }

    async fn start_with_context(
        &self,
        _: &Registry,
        context: &OperationContext,
    ) -> Result<Self::Handle, ResourceError> {
        self.config.validate()?;
        start_cache(&self.config, &self.client(context).await?, context).await
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        stop_cache(handle).await
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        health_cache(&self.config, handle).await
    }

    async fn recover(&self, handle: Arc<Self::Handle>) -> Result<RecoveryOutcome, ResourceError> {
        self.recover_with_context(handle, &direct_context(&self.config)?)
            .await
    }

    async fn recover_with_context(
        &self,
        handle: Arc<Self::Handle>,
        context: &OperationContext,
    ) -> Result<RecoveryOutcome, ResourceError> {
        if handle.closed.load(Ordering::Acquire) {
            return Err(ResourceError);
        }
        self.config.validate()?;
        recover_cache(&self.config, &self.client(context).await?, handle, context).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::secrets::{SecretError, SecretValue};
    use crate::integrations::{
        cache::{CacheAside, FailurePolicy},
        OperationBudget,
    };
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn environment_adapter_retains_its_original_auto_traits() {
        fn preserves<T: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
        preserves::<RedisCacheResource>();
    }

    struct CountingProvider {
        value: String,
        resolutions: AtomicUsize,
    }

    #[async_trait]
    impl SecretProvider for CountingProvider {
        async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
            self.resolutions.fetch_add(1, Ordering::SeqCst);
            SecretValue::new(self.value.clone())
        }
    }

    #[tokio::test]
    async fn provider_resolution_is_lazy_and_keeps_verified_tls_and_redaction() {
        for value in [
            "redis://private:credential@127.0.0.1:1/",
            "rediss://private:credential@127.0.0.1:1/#insecure",
            "invalid-private-credential",
        ] {
            let provider = Arc::new(CountingProvider {
                value: value.into(),
                resolutions: AtomicUsize::new(0),
            });
            let resource = RedisCacheResource::from_secret(
                SecretRef::parse("custom:redis").unwrap(),
                provider.clone(),
                RedisCacheConfig::default(),
            );
            assert_eq!(provider.resolutions.load(Ordering::SeqCst), 0);
            let error = resource
                .client(&direct_context(&resource.config).unwrap())
                .await
                .unwrap_err();
            assert_eq!(provider.resolutions.load(Ordering::SeqCst), 1);
            assert!(!format!("{error:?} {error}").contains("credential"));
        }
    }

    struct PendingProvider(Arc<AtomicBool>);

    struct Dropped(Arc<AtomicBool>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[async_trait]
    impl SecretProvider for PendingProvider {
        async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
            let _drop = Dropped(self.0.clone());
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn provider_uses_remaining_startup_deadline_and_cancellation() {
        let dropped = Arc::new(AtomicBool::new(false));
        let resource = RedisCacheResource::from_secret(
            SecretRef::parse("custom:redis").unwrap(),
            Arc::new(PendingProvider(dropped.clone())),
            RedisCacheConfig::default(),
        );
        let registry = Registry::default();
        let start = tokio::time::Instant::now();
        let context =
            OperationContext::new(start + Duration::from_millis(20), CancellationToken::new());
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert!(resource
            .start_with_context(&registry, &context)
            .await
            .is_err());
        assert_eq!(start.elapsed(), Duration::from_millis(20));
        assert!(dropped.load(Ordering::SeqCst));

        dropped.store(false, Ordering::SeqCst);
        let cancellation = CancellationToken::new();
        let context = OperationContext::new(
            tokio::time::Instant::now() + Duration::from_secs(1),
            cancellation.clone(),
        );
        let future = resource.start_with_context(&registry, &context);
        tokio::pin!(future);
        assert!(futures_util::poll!(&mut future).is_pending());
        cancellation.cancel();
        assert!(future.await.is_err());
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    #[ignore = "requires explicitly provisioned isolated Redis or Valkey service"]
    async fn redis_service_isolation_expiry_and_disconnect_recovery() {
        let provider = Arc::new(CountingProvider {
            value: std::env::var("APIKIT_TEST_REDIS_URL").unwrap(),
            resolutions: AtomicUsize::new(0),
        });
        let resource = RedisCacheResource::from_secret(
            SecretRef::parse("custom:redis").unwrap(),
            provider.clone(),
            RedisCacheConfig {
                connections: 1,
                ttl: Duration::from_millis(150),
                ..Default::default()
            },
        )
        .allow_unencrypted_test_connection();
        assert_eq!(provider.resolutions.load(Ordering::SeqCst), 0);
        let handle = Arc::new(resource.start(&Registry::default()).await.unwrap());
        assert_eq!(provider.resolutions.load(Ordering::SeqCst), 1);
        let cache = CacheAside::new(handle.clone(), FailurePolicy::Strict, 8, 4).unwrap();
        let namespace = uuid::Uuid::new_v4().to_string();
        let key = ScopedKey::principal(&namespace, "tenant-a", "user-a", "order").unwrap();
        let foreign = ScopedKey::principal(&namespace, "tenant-b", "user-a", "order").unwrap();
        let other_user = ScopedKey::principal(&namespace, "tenant-a", "user-b", "order").unwrap();
        let value: CacheValue = Arc::from(&b"hello"[..]);
        let b = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
        cache
            .get_or_load(&key, &b, async { Ok(value.clone()) })
            .await
            .unwrap();
        assert!(handle.get(&foreign).await.unwrap().is_none());
        assert!(handle.get(&other_user).await.unwrap().is_none());
        assert_eq!(handle.get(&key).await.unwrap(), Some(value.clone()));
        tokio::time::sleep(Duration::from_millis(220)).await;
        assert!(handle.get(&key).await.unwrap().is_none());
        handle.put(&key, value.clone()).await.unwrap();
        cache.invalidate(&key, &b).await.unwrap();
        assert!(handle.get(&key).await.unwrap().is_none());

        // Kill only this test's own connection on the isolated service.
        let mut id_cmd = redis::cmd("CLIENT");
        id_cmd.arg("ID");
        let id: u64 = handle.command(id_cmd).await.unwrap();
        let client = resource
            .client(&direct_context(&resource.config).unwrap())
            .await
            .unwrap();
        let mut control = connect(&resource.config, &client).await.unwrap();
        let killed: u64 = redis::cmd("CLIENT")
            .arg("KILL")
            .arg("ID")
            .arg(id)
            .query_async(&mut control)
            .await
            .unwrap();
        assert_eq!(killed, 1);
        assert!(matches!(
            handle.get(&key).await,
            Err(CacheError::Unavailable)
        ));
        assert!(resource.health(handle.clone()).await.is_err());
        let previous_resolutions = provider.resolutions.load(Ordering::SeqCst);
        assert!(matches!(
            resource.recover(handle.clone()).await.unwrap(),
            RecoveryOutcome::Recovered
        ));
        assert_eq!(
            provider.resolutions.load(Ordering::SeqCst),
            previous_resolutions + 1
        );
        assert_eq!(resource.health(handle.clone()).await.unwrap(), Some(()));
        handle.put(&key, value).await.unwrap();
        cache.invalidate(&key, &b).await.unwrap();
        resource.stop(handle.clone()).await.unwrap();
        assert!(matches!(handle.get(&key).await, Err(CacheError::Closed)));
    }

    #[cfg(all(feature = "cache-memory", feature = "cache-layered"))]
    #[tokio::test]
    #[ignore = "requires explicitly provisioned isolated Redis or Valkey service"]
    async fn redis_service_layered_cache_consistency() {
        use crate::integrations::{
            layered::LayeredCache,
            memory::{MemoryCacheConfig, MemoryCacheResource},
        };
        let resource =
            RedisCacheResource::from_env("APIKIT_TEST_REDIS_URL", RedisCacheConfig::default())
                .allow_unencrypted_test_connection();
        let remote = Arc::new(resource.start(&Registry::default()).await.unwrap());
        let local_resource = MemoryCacheResource(MemoryCacheConfig {
            ttl: Duration::from_secs(1),
            ..Default::default()
        });
        let local = Arc::new(local_resource.start(&Registry::default()).await.unwrap());
        let layered = LayeredCache::new(local.clone(), remote.clone()).unwrap();
        let key = ScopedKey::tenant(&uuid::Uuid::new_v4().to_string(), "a", "order").unwrap();
        let value: CacheValue = Arc::from(&b"old"[..]);
        layered.put(&key, value.clone()).await.unwrap();
        assert_eq!(layered.get(&key).await.unwrap(), Some(value));
        layered.invalidate(&key).await.unwrap();
        assert!(CacheStore::get(local.as_ref(), &key)
            .await
            .unwrap()
            .is_none());
        assert!(remote.get(&key).await.unwrap().is_none());
        remote.put(&key, Arc::from(&b"new"[..])).await.unwrap();
        assert_eq!(layered.get(&key).await.unwrap().unwrap().as_ref(), b"new");
        assert!(CacheStore::get(local.as_ref(), &key)
            .await
            .unwrap()
            .is_none());
        layered.invalidate(&key).await.unwrap();
        local_resource.stop(local).await.unwrap();
        resource.stop(remote).await.unwrap();
    }
}
