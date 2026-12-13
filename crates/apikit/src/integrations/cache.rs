//! Scoped application-data caching. Not an authorization or HTTP cache layer.
use super::{OperationBudget, OperationError};
use apikit_core::metrics::{
    CacheEvent, MetricsError, OperationKind, OperationMetrics, OperationObservation,
    OperationOutcome,
};
use async_trait::async_trait;
use std::{
    collections::hash_map::RandomState, future::Future, hash::BuildHasher, sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, Semaphore, SemaphorePermit, TryAcquireError};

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

/// A loader's typed failure is distinct from cache infrastructure failure.
/// Loader errors are never stored or retried. Formatting deliberately hides the
/// application payload; explicitly match `Loader` to inspect or map it.
pub enum CacheLoadError<E> {
    Cache(CacheError),
    Loader(E),
}

impl<E> std::fmt::Debug for CacheLoadError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cache(error) => f.debug_tuple("Cache").field(error).finish(),
            Self::Loader(_) => f.write_str("Loader([REDACTED])"),
        }
    }
}

impl<E> std::fmt::Display for CacheLoadError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cache(error) => std::fmt::Display::fmt(error, f),
            Self::Loader(_) => f.write_str("cache loader failed"),
        }
    }
}

impl<E> std::error::Error for CacheLoadError<E> {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Cache(error) => Some(error),
            Self::Loader(_) => None,
        }
    }
}

impl<E> From<CacheError> for CacheLoadError<E> {
    fn from(error: CacheError) -> Self {
        Self::Cache(error)
    }
}

impl<E> From<OperationError> for CacheLoadError<E> {
    fn from(error: OperationError) -> Self {
        Self::Cache(CacheError::Budget(error))
    }
}

impl CacheLoadError<CacheError> {
    fn into_legacy(self) -> CacheError {
        match self {
            Self::Cache(error) | Self::Loader(error) => error,
        }
    }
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
        // Validate all components before allocating. The existing wire format
        // counts UTF-8 bytes and remains stable for persisted external keys.
        let mut capacity = "apikit:v1:".len() + scope.len() + 1;
        for part in parts {
            if part.is_empty() || part.len() > 256 || part.chars().any(char::is_control) {
                return Err(CacheError::InvalidKey);
            }
            let digits = part.len().ilog10() as usize + 1;
            capacity += part.len() + 1 + digits;
        }
        let mut result = String::with_capacity(capacity);
        result.push_str("apikit:v1:");
        result.push_str(scope);
        result.push(':');
        for part in parts {
            write!(&mut result, "{}:", part.len()).expect("writing into a String cannot fail");
            result.push_str(part);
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
    metrics: Option<OperationMetrics>,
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
            metrics: None,
        })
    }

    /// Attach a finite, deployment-time cache series. Keys and identities never
    /// become labels; observation does not alter caching or deadline policy.
    pub fn with_metrics(mut self, metrics: OperationMetrics) -> Result<Self, MetricsError> {
        if metrics.kind() != OperationKind::Cache {
            return Err(MetricsError::WrongKind);
        }
        self.metrics = Some(metrics);
        Ok(self)
    }

    /// Stop admission through this shared owner. Already executing loaders keep
    /// their caller-owned deadline/cancellation; the application lifecycle must
    /// drain accepted work before stopping the underlying cache resource.
    pub fn close(&self) {
        self.admission.close();
    }

    fn admit(&self) -> Result<SemaphorePermit<'_>, CacheError> {
        self.admission.try_acquire().map_err(|error| match error {
            TryAcquireError::Closed => CacheError::Closed,
            TryAcquireError::NoPermits => CacheError::Capacity,
        })
    }

    fn check_open(&self) -> Result<(), CacheError> {
        if self.admission.is_closed() {
            Err(CacheError::Closed)
        } else {
            Ok(())
        }
    }

    fn record(&self, event: CacheEvent) {
        if let Some(metrics) = &self.metrics {
            let _ = metrics.record_cache(event);
        }
    }

    fn finish<T>(&self, observation: Option<OperationObservation>, result: &Result<T, CacheError>) {
        if let Some(observation) = observation {
            let outcome = match result {
                Ok(_) => OperationOutcome::Success,
                Err(error) => self.cache_outcome(error),
            };
            observation.finish(outcome);
        }
    }

    fn cache_outcome(&self, error: &CacheError) -> OperationOutcome {
        match error {
            CacheError::Budget(OperationError::Cancelled) => OperationOutcome::Cancelled,
            CacheError::Budget(OperationError::Deadline) => OperationOutcome::Deadline,
            CacheError::Capacity => {
                self.record(CacheEvent::CapacityRejected);
                OperationOutcome::Rejected
            }
            _ => OperationOutcome::Failure,
        }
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
        // The public loader always returns a value. Internal HTTP policy can
        // decline storage without pretending a successful bypass is a failure.
        self.get_or_load_optional(key, budget, async { loader.await.map(Some) })
            .await?
            .ok_or(CacheError::Load)
    }

    /// Load an already authorized value while preserving an application error.
    /// A cache hit does not poll the loader. Cache reads/writes, synchronization
    /// and the loader share the original budget; cancellation/deadline wins over
    /// a loader result observed after interruption. Strict cache failures remain
    /// `Cache`, even if a loader succeeded before a failed write.
    pub async fn get_or_try_load<F, E>(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
        loader: F,
    ) -> Result<CacheValue, CacheLoadError<E>>
    where
        F: Future<Output = Result<CacheValue, E>>,
    {
        let observation = self.metrics.as_ref().map(OperationMetrics::start);
        let result = self
            .get_or_load_inner(key, budget, async { loader.await.map(Some) })
            .await
            .and_then(|value| value.ok_or_else(|| CacheError::Load.into()));
        if let Some(observation) = observation {
            let outcome = match &result {
                Ok(_) => OperationOutcome::Success,
                Err(CacheLoadError::Cache(error)) => self.cache_outcome(error),
                Err(CacheLoadError::Loader(_)) => OperationOutcome::Failure,
            };
            observation.finish(outcome);
        }
        result
    }

    pub(crate) async fn get_or_load_optional<F>(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
        loader: F,
    ) -> Result<Option<CacheValue>, CacheError>
    where
        F: Future<Output = Result<Option<CacheValue>, CacheError>>,
    {
        let observation = self.metrics.as_ref().map(OperationMetrics::start);
        let result = self
            .get_or_load_inner(key, budget, loader)
            .await
            .map_err(CacheLoadError::into_legacy);
        self.finish(observation, &result);
        result
    }

    async fn get_or_load_inner<F, E>(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
        loader: F,
    ) -> Result<Option<CacheValue>, CacheLoadError<E>>
    where
        F: Future<Output = Result<Option<CacheValue>, E>>,
    {
        budget.check()?;
        let _permit = self.admit()?;
        let _guard = budget.run(self.stripe(key).lock()).await?;
        self.check_open()?;
        let cache_value = match budget.run(self.store.get(key)).await? {
            Ok(Some(value)) => {
                self.record(CacheEvent::Hit);
                return Ok(Some(value));
            }
            Ok(None) => {
                self.record(CacheEvent::Miss);
                true
            }
            Err(error) if self.policy.bypass(&error) => false,
            Err(error) => return Err(error.into()),
        };
        let value = {
            // Own the loader once. Nested budget futures only borrow its
            // pinned state, avoiding amplification of a large SQL future.
            // This scope drops it before storage or admission release.
            let loader = std::pin::pin!(loader);
            self.load(budget, loader).await?
        };
        if !cache_value {
            return Ok(value);
        }
        let Some(value) = value else {
            return Ok(None);
        };
        match budget.run(self.store.put(key, value.clone())).await? {
            Ok(()) => {
                self.record(CacheEvent::Stored);
                Ok(Some(value))
            }
            Err(error) if self.policy.bypass(&error) => Ok(Some(value)),
            Err(error) => Err(error.into()),
        }
    }

    async fn load<F, E>(
        &self,
        budget: &OperationBudget,
        loader: F,
    ) -> Result<Option<CacheValue>, CacheLoadError<E>>
    where
        F: Future<Output = Result<Option<CacheValue>, E>>,
    {
        let result = match budget.run(loader).await {
            Ok(result) => result.map_err(CacheLoadError::Loader),
            Err(error) => Err(error.into()),
        };
        if result.is_err() {
            self.record(CacheEvent::LoadFailure);
        }
        result
    }

    /// Call after successful origin mutation, through this same shared instance.
    /// An invalidation failure must be handled explicitly by the application.
    pub async fn invalidate(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
    ) -> Result<(), CacheError> {
        let observation = self.metrics.as_ref().map(OperationMetrics::start);
        let result = async {
            budget.check()?;
            let _permit = self.admit()?;
            let _guard = budget.run(self.stripe(key).lock()).await?;
            self.check_open()?;
            budget.run(self.store.invalidate(key)).await??;
            self.record(CacheEvent::Invalidated);
            Ok(())
        }
        .await;
        self.finish(observation, &result);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        marker::PhantomPinned,
        pin::Pin,
        sync::atomic::{AtomicBool, AtomicUsize, Ordering},
        task::{Context, Poll},
        time::Instant,
    };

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

    #[test]
    fn scoped_key_wire_format_and_byte_limits_remain_compatible() {
        assert_eq!(
            ScopedKey::public("caf\u{e9}", "a:b").unwrap().as_str(),
            "apikit:v1:public:5:caf\u{e9}3:a:b"
        );
        assert_eq!(
            ScopedKey::tenant("a:b", "c", "x").unwrap().as_str(),
            "apikit:v1:tenant:3:a:b1:c1:x"
        );
        assert_eq!(
            ScopedKey::principal("orders", "a", "u1", "7")
                .unwrap()
                .as_str(),
            "apikit:v1:principal:6:orders1:a2:u11:7"
        );
        for valid in ["a".repeat(256), "\u{e9}".repeat(128)] {
            assert!(ScopedKey::public("orders", &valid).is_ok());
            assert!(ScopedKey::tenant("orders", &valid, "7").is_ok());
            assert!(ScopedKey::principal("orders", "a", &valid, "7").is_ok());
        }
        for invalid in [
            String::new(),
            "a".repeat(257),
            "\u{e9}".repeat(129),
            "a\u{85}".into(),
        ] {
            assert!(matches!(
                ScopedKey::public("orders", &invalid),
                Err(CacheError::InvalidKey)
            ));
            assert!(matches!(
                ScopedKey::tenant("orders", &invalid, "7"),
                Err(CacheError::InvalidKey)
            ));
            assert!(matches!(
                ScopedKey::principal("orders", "a", &invalid, "7"),
                Err(CacheError::InvalidKey)
            ));
        }
    }

    struct DropOrderStore {
        unavailable: bool,
        loader_dropped_while_locked: Arc<AtomicBool>,
        puts: AtomicUsize,
    }

    #[async_trait]
    impl CacheStore for DropOrderStore {
        fn ttl(&self) -> Duration {
            Duration::from_secs(60)
        }

        async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
            if self.unavailable {
                Err(CacheError::Unavailable)
            } else {
                Ok(None)
            }
        }

        async fn put(&self, _: &ScopedKey, _: CacheValue) -> Result<(), CacheError> {
            assert!(self.loader_dropped_while_locked.load(Ordering::SeqCst));
            self.puts.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }

        async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
            Ok(())
        }
    }

    // A custom future retains its resources even after returning Ready.
    // It is deliberately !Unpin and carries inline state without a heap box.
    struct DropOrderLoader {
        cache: Arc<CacheAside>,
        key: ScopedKey,
        dropped_while_locked: Arc<AtomicBool>,
        pending: bool,
        payload: [u8; 16 * 1024],
        _pin: PhantomPinned,
    }

    impl Future for DropOrderLoader {
        type Output = Result<Option<CacheValue>, CacheError>;

        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            if self.pending {
                Poll::Pending
            } else {
                Poll::Ready(Ok(Some(Arc::from(&self.payload[..1]))))
            }
        }
    }

    impl Drop for DropOrderLoader {
        fn drop(&mut self) {
            self.dropped_while_locked.store(
                self.cache.admission.available_permits() == 0
                    && self.cache.stripe(&self.key).try_lock().is_err(),
                Ordering::SeqCst,
            );
        }
    }

    struct TypedDropOrderLoader(DropOrderLoader);

    impl Future for TypedDropOrderLoader {
        type Output = Result<CacheValue, ()>;

        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            if self.0.pending {
                Poll::Pending
            } else {
                Poll::Ready(Ok(Arc::from(&self.0.payload[..1])))
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn typed_loader_drops_before_store_and_serialization_release() {
        tokio::spawn(async {
            for (unavailable, pending) in [(false, false), (true, false), (false, true)] {
                let dropped = Arc::new(AtomicBool::new(false));
                let store = Arc::new(DropOrderStore {
                    unavailable,
                    loader_dropped_while_locked: dropped.clone(),
                    puts: AtomicUsize::new(0),
                });
                let cache = Arc::new(
                    CacheAside::new(store.clone(), FailurePolicy::BypassUnavailable, 1, 1).unwrap(),
                );
                let key = ScopedKey::public("typed-drop-order", "value").unwrap();
                let cancellation = crate::RequestCancellation::new();
                let budget = OperationBudget::new(
                    Instant::now() + Duration::from_secs(5),
                    cancellation.clone(),
                );
                let loader = TypedDropOrderLoader(DropOrderLoader {
                    cache: cache.clone(),
                    key: key.clone(),
                    dropped_while_locked: dropped.clone(),
                    pending,
                    payload: [7; 16 * 1024],
                    _pin: PhantomPinned,
                });
                let request = cache.get_or_try_load(&key, &budget, loader);
                tokio::pin!(request);
                if pending {
                    assert!(futures_util::poll!(&mut request).is_pending());
                    cancellation.cancel();
                }
                let result = request.await;
                if pending {
                    assert!(matches!(
                        result,
                        Err(CacheLoadError::Cache(CacheError::Budget(
                            OperationError::Cancelled
                        )))
                    ));
                } else {
                    assert_eq!(&*result.unwrap(), &[7]);
                }
                assert!(dropped.load(Ordering::SeqCst));
                assert_eq!(
                    store.puts.load(Ordering::SeqCst),
                    usize::from(!unavailable && !pending)
                );
                cache
                    .invalidate(
                        &key,
                        &OperationBudget::standalone(Duration::from_secs(5)).unwrap(),
                    )
                    .await
                    .unwrap();
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn loader_drops_before_store_and_serialization_release() {
        // Run on an ordinary Tokio worker, without increasing its stack size.
        tokio::spawn(async {
            for (unavailable, pending) in [(false, false), (true, false), (false, true)] {
                let dropped = Arc::new(AtomicBool::new(false));
                let store = Arc::new(DropOrderStore {
                    unavailable,
                    loader_dropped_while_locked: dropped.clone(),
                    puts: AtomicUsize::new(0),
                });
                let cache = Arc::new(
                    CacheAside::new(store.clone(), FailurePolicy::BypassUnavailable, 1, 1).unwrap(),
                );
                let key = ScopedKey::public("drop-order", "value").unwrap();
                let cancellation = crate::RequestCancellation::new();
                let budget = OperationBudget::new(
                    Instant::now() + Duration::from_secs(5),
                    cancellation.clone(),
                );
                let loader = DropOrderLoader {
                    cache: cache.clone(),
                    key: key.clone(),
                    dropped_while_locked: dropped.clone(),
                    pending,
                    payload: [7; 16 * 1024],
                    _pin: PhantomPinned,
                };
                let request = cache.get_or_load_optional(&key, &budget, loader);
                tokio::pin!(request);
                if pending {
                    assert!(futures_util::poll!(&mut request).is_pending());
                    cancellation.cancel();
                }
                let result = request.await;
                if pending {
                    assert!(matches!(
                        result,
                        Err(CacheError::Budget(OperationError::Cancelled))
                    ));
                } else {
                    assert_eq!(&*result.unwrap().unwrap(), &[7]);
                }
                assert!(dropped.load(Ordering::SeqCst));
                assert_eq!(
                    store.puts.load(Ordering::SeqCst),
                    usize::from(!unavailable && !pending)
                );
                // Cancellation/bypass release the same-key lock and admission.
                cache
                    .invalidate(
                        &key,
                        &OperationBudget::standalone(Duration::from_secs(5)).unwrap(),
                    )
                    .await
                    .unwrap();
            }
        })
        .await
        .unwrap();
    }
}
