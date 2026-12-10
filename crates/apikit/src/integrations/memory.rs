//! Explicit application-data cache, not automatic HTTP response caching.
pub use super::cache::CacheError;
use super::cache::{CacheStore, CacheValue, ScopedKey};
use crate::core::{Registry, Resource, ResourceError};
use async_trait::async_trait;
use moka::future::Cache;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

#[derive(Clone, Debug)]
pub struct MemoryCacheConfig {
    pub capacity_bytes: u64,
    pub max_key_bytes: usize,
    pub max_value_bytes: usize,
    pub ttl: Duration,
    pub tti: Option<Duration>,
}
impl Default for MemoryCacheConfig {
    fn default() -> Self {
        Self {
            capacity_bytes: 16 * 1024 * 1024,
            max_key_bytes: 512,
            max_value_bytes: 256 * 1024,
            ttl: Duration::from_secs(60),
            tti: None,
        }
    }
}
impl MemoryCacheConfig {
    fn validate(&self) -> Result<(), ResourceError> {
        let valid_ttl = |d: Duration| !d.is_zero() && d <= Duration::from_secs(365 * 24 * 3600);
        if self.capacity_bytes == 0
            || self.max_key_bytes == 0
            || self.max_value_bytes == 0
            || self.max_key_bytes.saturating_add(self.max_value_bytes) > u32::MAX as usize
            || !valid_ttl(self.ttl)
            || self.tti.is_some_and(|d| !valid_ttl(d))
        {
            return Err(ResourceError);
        }
        Ok(())
    }
}

pub struct MemoryCacheResource(pub MemoryCacheConfig);
pub struct MemoryCache {
    inner: Cache<String, Arc<[u8]>>,
    config: MemoryCacheConfig,
    closed: AtomicBool,
}
impl MemoryCache {
    fn key_ok(&self, key: &str) -> bool {
        !key.is_empty() && key.len() <= self.config.max_key_bytes
    }
    fn value_ok(&self, key: &str, value: &[u8]) -> bool {
        value.len() <= self.config.max_value_bytes
            && (key.len().saturating_add(value.len()) as u64) <= self.config.capacity_bytes
    }
    pub async fn get(&self, key: &str) -> Option<Arc<[u8]>> {
        if self.closed.load(Ordering::Acquire) || !self.key_ok(key) {
            return None;
        }
        self.inner.get(key).await
    }
    pub async fn insert(&self, key: String, value: Arc<[u8]>) -> Result<(), CacheError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        if !self.key_ok(&key) || !self.value_ok(&key, &value) {
            return Err(CacheError::Oversized);
        }
        self.inner.insert(key, value).await;
        Ok(())
    }
    /// Moka coalesces concurrent misses for the same key. Loader failures are not cached.
    /// Caller is responsible for tenant/principal-aware keys and deadline-safe loading.
    pub async fn get_or_load<F>(&self, key: String, loader: F) -> Result<Arc<[u8]>, Arc<CacheError>>
    where
        F: Future<Output = Result<Arc<[u8]>, CacheError>>,
    {
        if self.closed.load(Ordering::Acquire) {
            return Err(Arc::new(CacheError::Closed));
        }
        if !self.key_ok(&key) {
            return Err(Arc::new(CacheError::Oversized));
        }
        let lookup = key.clone();
        self.inner
            .try_get_with(key, async {
                let value = loader.await?;
                if !self.value_ok(&lookup, &value) {
                    return Err(CacheError::Oversized);
                }
                Ok(value)
            })
            .await
    }
    pub async fn invalidate(&self, key: &str) {
        self.inner.invalidate(key).await;
    }
    /// Logical weight, approximate; excludes allocator, metadata and Arc clones.
    pub async fn weighted_size(&self) -> u64 {
        self.inner.run_pending_tasks().await;
        self.inner.weighted_size()
    }
}
#[async_trait]
impl Resource for MemoryCacheResource {
    type Handle = MemoryCache;
    async fn start(&self, _: &Registry) -> Result<MemoryCache, ResourceError> {
        self.0.validate()?;
        let mut builder = Cache::<String, Arc<[u8]>>::builder()
            .max_capacity(self.0.capacity_bytes)
            .time_to_live(self.0.ttl)
            .weigher(|key, value| {
                u32::try_from(key.len().saturating_add(value.len())).unwrap_or(u32::MAX)
            });
        if let Some(tti) = self.0.tti {
            builder = builder.time_to_idle(tti);
        }
        Ok(MemoryCache {
            inner: builder.build(),
            config: self.0.clone(),
            closed: AtomicBool::new(false),
        })
    }
    async fn stop(&self, handle: Arc<MemoryCache>) -> Result<(), ResourceError> {
        handle.closed.store(true, Ordering::Release);
        handle.inner.invalidate_all();
        handle.inner.run_pending_tasks().await;
        Ok(())
    }
}

#[async_trait]
impl CacheStore for MemoryCache {
    fn ttl(&self) -> Duration {
        self.config.ttl
    }

    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        if !self.key_ok(key.as_str()) {
            return Err(CacheError::Oversized);
        }
        Ok(MemoryCache::get(self, key.as_str()).await)
    }

    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.insert(key.as_str().to_owned(), value).await
    }

    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        if !self.key_ok(key.as_str()) {
            return Err(CacheError::Oversized);
        }
        MemoryCache::invalidate(self, key.as_str()).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cache_load_hit_and_invalidation() {
        let cache = MemoryCacheResource(MemoryCacheConfig::default())
            .start(&Registry::default())
            .await
            .unwrap();
        let value = cache
            .get_or_load("public:1".into(), async { Ok(Arc::from(&b"data"[..])) })
            .await
            .unwrap();
        let cached = cache
            .get_or_load("public:1".into(), async { Err(CacheError::Load) })
            .await
            .unwrap();
        assert_eq!(value, cached);
        cache.invalidate("public:1").await;
        assert!(cache.get("public:1").await.is_none());
        assert!(cache.insert("".into(), value).await.is_err());
    }
}
