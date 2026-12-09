//! Explicit TTL-bounded L1/L2 composition; not distributed coherence.
use super::cache::{CacheError, CacheStore, CacheValue, ScopedKey};
use async_trait::async_trait;
use std::{sync::Arc, time::Duration};

pub struct LayeredCache {
    l1: Arc<dyn CacheStore>,
    l2: Arc<dyn CacheStore>,
}

impl LayeredCache {
    /// L1 cannot have a longer configured TTL than L2. Both layers must
    /// represent the same namespace, privacy policy and value format.
    pub fn new(l1: Arc<dyn CacheStore>, l2: Arc<dyn CacheStore>) -> Result<Self, CacheError> {
        if Arc::ptr_eq(&l1, &l2) || l1.ttl().is_zero() || l1.ttl() > l2.ttl() {
            return Err(CacheError::InvalidConfig);
        }
        Ok(Self { l1, l2 })
    }
}

#[async_trait]
impl CacheStore for LayeredCache {
    fn ttl(&self) -> Duration {
        self.l1.ttl()
    }

    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        match self.l1.get(key).await? {
            Some(value) => Ok(Some(value)),
            // Do not promote an L2 hit: its remaining TTL may be nearly zero.
            None => self.l2.get(key).await,
        }
    }

    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.l1.invalidate(key).await?;
        self.l2.put(key, value.clone()).await?;
        self.l1.put(key, value).await
    }

    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        // Attempt both even if local invalidation fails. No success is reported
        // unless both operations were confirmed.
        let local = self.l1.invalidate(key).await;
        let remote = self.l2.invalidate(key).await;
        local.and(remote)
    }
}
