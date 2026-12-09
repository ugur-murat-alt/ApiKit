//! Scoped application-data caching. Not an authorization or HTTP cache layer.
use super::{OperationBudget, OperationError};
use async_trait::async_trait;
use std::{
    collections::hash_map::RandomState, future::Future, hash::BuildHasher, sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, Semaphore};

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cache entry exceeds configured size")]
    Oversized,
    #[error("cache loader failed")]
    Load,
    #[error("invalid cache key")]
    InvalidKey,
    #[error("invalid cache configuration")]
    InvalidConfig,
    #[error("cache backend unavailable")]
    Unavailable,
    #[error("cache capacity exhausted")]
    Capacity,
    #[error("cache resource closed")]
    Closed,
    #[error(transparent)]
    Budget(#[from] OperationError),
}

/// Scope is explicit; construct only after app-owned authorization.
/// Length-prefixed components cannot collide across namespace/tenant/principal.
/// Never put credentials or sensitive raw user data in keys.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ScopedKey(String);

impl ScopedKey {
    pub fn public(namespace: &str, key: &str) -> Result<Self, CacheError> {
        Self::encode("public", &[namespace, key])
    }

    pub fn tenant(namespace: &str, tenant: &str, key: &str) -> Result<Self, CacheError> {
        Self::encode("tenant", &[namespace, tenant, key])
    }

    pub fn principal(
        namespace: &str,
        tenant: &str,
        principal: &str,
        key: &str,
    ) -> Result<Self, CacheError> {
        Self::encode("principal", &[namespace, tenant, principal, key])
    }

    fn encode(scope: &str, parts: &[&str]) -> Result<Self, CacheError> {
        use std::fmt::Write;
        let mut result = format!("apikit:v1:{scope}:");
        for part in parts {
            if part.is_empty() || part.len() > 256 || part.chars().any(char::is_control) {
                return Err(CacheError::InvalidKey);
            }
            write!(&mut result, "{}:{}", part.len(), part).map_err(|_| CacheError::InvalidKey)?;
        }
        Ok(Self(result))
    }

    /// Wire key for implementing an external store. Do not log it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

pub type CacheValue = Arc<[u8]>;

/// Backend TTL is configured at resource registration, never unbounded.
/// No implicit retries; every failed write/invalidation may have taken effect.
#[async_trait]
pub trait CacheStore: Send + Sync {
    fn ttl(&self) -> Duration;
    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError>;
    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError>;
    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailurePolicy {
    /// Propagate every cache failure.
    Strict,
    /// On backend unavailability/capacity only, read the origin without caching.
    /// Invalid input, cancellation, closed resources and invalidation errors are not bypassed.
    BypassUnavailable,
}

impl FailurePolicy {
    fn bypass(self, error: &CacheError) -> bool {
        self == Self::BypassUnavailable
            && matches!(error, CacheError::Unavailable | CacheError::Capacity)
    }
}

/// Own one shared instance per cache namespace/consistency boundary.
/// Fixed lock stripes + non-waiting admission bound synchronization state and
/// waiting callers; same-key loads/invalidation serialize inside this instance.
/// No distributed lock, detached loader, or guarantee across independent instances.
pub struct CacheAside {
    store: Arc<dyn CacheStore>,
    policy: FailurePolicy,
    stripes: Vec<Mutex<()>>,
    admission: Semaphore,
    hasher: RandomState,
}

impl CacheAside {
    pub fn new(
        store: Arc<dyn CacheStore>,
        policy: FailurePolicy,
        stripes: usize,
        max_inflight: usize,
    ) -> Result<Self, CacheError> {
        if !(1..=1024).contains(&stripes) || !(1..=65536).contains(&max_inflight) {
            return Err(CacheError::InvalidConfig);
        }
        Ok(Self {
            store,
            policy,
            stripes: (0..stripes).map(|_| Mutex::new(())).collect(),
            admission: Semaphore::new(max_inflight),
            hasher: RandomState::new(),
        })
    }

    fn stripe(&self, key: &ScopedKey) -> &Mutex<()> {
        &self.stripes[self.hasher.hash_one(key) as usize % self.stripes.len()]
    }

    /// Load an already authorized value. No loader retry; failures are not stored.
    pub async fn get_or_load<F>(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
        loader: F,
    ) -> Result<CacheValue, CacheError>
    where
        F: Future<Output = Result<CacheValue, CacheError>>,
    {
        budget.check()?;
        let _permit = self
            .admission
            .try_acquire()
            .map_err(|_| CacheError::Capacity)?;
        let _guard = budget.run(self.stripe(key).lock()).await?;
        match budget.run(self.store.get(key)).await? {
            Ok(Some(value)) => return Ok(value),
            Ok(None) => {}
            Err(error) if self.policy.bypass(&error) => return budget.run(loader).await?,
            Err(error) => return Err(error),
        }
        let value = budget.run(loader).await??;
        match budget.run(self.store.put(key, value.clone())).await? {
            Ok(()) => Ok(value),
            Err(error) if self.policy.bypass(&error) => Ok(value),
            Err(error) => Err(error),
        }
    }

    /// Call after successful origin mutation, through this same shared instance.
    /// An invalidation failure must be handled explicitly by the application.
    pub async fn invalidate(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
    ) -> Result<(), CacheError> {
        budget.check()?;
        let _permit = self
            .admission
            .try_acquire()
            .map_err(|_| CacheError::Capacity)?;
        let _guard = budget.run(self.stripe(key).lock()).await?;
        budget.run(self.store.invalidate(key)).await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_and_components_cannot_alias() {
        let public = ScopedKey::public("orders", "7").unwrap();
        let a = ScopedKey::tenant("orders", "a", "7").unwrap();
        let b = ScopedKey::tenant("orders", "b", "7").unwrap();
        let u1 = ScopedKey::principal("orders", "a", "u1", "7").unwrap();
        let u2 = ScopedKey::principal("orders", "a", "u2", "7").unwrap();
        let keys = [public, a, b, u1, u2];
        for (i, key) in keys.iter().enumerate() {
            assert!(!keys[..i].contains(key));
        }
        assert!(ScopedKey::tenant("orders", "", "7").is_err());
        assert!(
            ScopedKey::tenant("a:b", "c", "x").unwrap()
                != ScopedKey::tenant("a", "b:c", "x").unwrap()
        );
    }
}
