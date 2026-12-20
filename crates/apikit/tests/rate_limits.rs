#![cfg(all(feature = "rate-limit", feature = "cache-memory"))]

use apikit_rs::{
    core::{Registry, Resource},
    integrations::{
        cache::{CacheError, CacheStore, CacheValue, ScopedKey},
        coordination::{CompareExchange, CoordinationConfig, CoordinationStore, EntryExpiry},
        memory_coordination::{MemoryCoordinationResource, MemoryCoordinationStore},
        OperationBudget,
    },
    rate_limit::{RateDecision, RateLimiter, RatePolicy},
    RequestCancellation,
};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{sync::Barrier, task::JoinSet};

fn key(name: &str) -> ScopedKey {
    ScopedKey::principal("traffic-test", "tenant-a", "user-a", name).unwrap()
}

fn bytes(value: &'static [u8]) -> CacheValue {
    Arc::from(value)
}

fn budget() -> OperationBudget {
    OperationBudget::standalone(Duration::from_secs(5)).unwrap()
}

async fn store(max_keys: usize) -> Arc<MemoryCoordinationStore> {
    Arc::new(
        MemoryCoordinationResource(CoordinationConfig {
            max_keys,
            ..Default::default()
        })
        .start(&Registry::default())
        .await
        .unwrap(),
    )
}

#[tokio::test]
async fn one_atomic_claim_survives_duplicate_contenders_and_full_capacity() {
    let store = store(1).await;
    let barrier = Arc::new(Barrier::new(32));
    let mut tasks = JoinSet::new();
    for _ in 0..32 {
        let store = store.clone();
        let barrier = barrier.clone();
        tasks.spawn(async move {
            barrier.wait().await;
            store
                .compare_exchange(
                    &key("claim"),
                    None,
                    Some(bytes(b"pending")),
                    EntryExpiry::Persistent,
                )
                .await
                .unwrap()
        });
    }
    let mut winners = 0;
    while let Some(result) = tasks.join_next().await {
        match result.unwrap() {
            CompareExchange::Applied => winners += 1,
            CompareExchange::Conflict(Some(value)) => assert_eq!(&*value, b"pending"),
            _ => panic!("a live claim disappeared"),
        }
    }
    assert_eq!(winners, 1);
    assert!(matches!(
        store
            .compare_exchange(
                &key("new"),
                None,
                Some(bytes(b"new")),
                EntryExpiry::Persistent
            )
            .await,
        Err(CacheError::Capacity)
    ));
    assert_eq!(
        store.get(&key("claim")).await.unwrap().unwrap().as_ref(),
        b"pending"
    );
    let wrong = store
        .compare_exchange(
            &key("claim"),
            Some(bytes(b"other")),
            None,
            EntryExpiry::Persistent,
        )
        .await
        .unwrap();
    assert!(matches!(wrong, CompareExchange::Conflict(Some(_))));
    assert!(matches!(
        store
            .compare_exchange(
                &key("claim"),
                Some(bytes(b"pending")),
                Some(bytes(b"complete")),
                EntryExpiry::After(Duration::from_secs(1))
            )
            .await
            .unwrap(),
        CompareExchange::Applied
    ));
}

#[tokio::test]
async fn expiry_releases_slots_but_conflicts_and_keep_do_not_renew_windows() {
    let store = store(2).await;
    let k = key("expiry");
    store
        .compare_exchange(
            &k,
            None,
            Some(bytes(b"one")),
            EntryExpiry::After(Duration::from_millis(100)),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(55)).await;
    assert!(matches!(
        store
            .compare_exchange(
                &k,
                Some(bytes(b"wrong")),
                Some(bytes(b"never")),
                EntryExpiry::Persistent
            )
            .await
            .unwrap(),
        CompareExchange::Conflict(Some(_))
    ));
    store
        .compare_exchange(
            &k,
            Some(bytes(b"one")),
            Some(bytes(b"two")),
            EntryExpiry::Keep,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(70)).await;
    assert!(store.get(&k).await.unwrap().is_none());
    assert!(matches!(
        store
            .compare_exchange(&k, None, Some(bytes(b"new")), EntryExpiry::Keep)
            .await,
        Err(CacheError::InvalidConfig)
    ));
    store
        .compare_exchange(&k, None, Some(bytes(b"three")), EntryExpiry::Persistent)
        .await
        .unwrap();
}

#[tokio::test]
async fn rate_limit_never_over_admits_concurrent_requests() {
    let limiter = Arc::new(
        RateLimiter::new(
            store(4).await,
            RatePolicy::new(8, Duration::from_secs(30)).unwrap(),
            64,
        )
        .unwrap(),
    );
    let barrier = Arc::new(Barrier::new(64));
    let mut tasks = JoinSet::new();
    for _ in 0..64 {
        let limiter = limiter.clone();
        let barrier = barrier.clone();
        tasks.spawn(async move {
            barrier.wait().await;
            limiter.check(&key("quota"), &budget()).await.unwrap()
        });
    }
    let mut allowed = 0;
    let mut limited = 0;
    while let Some(result) = tasks.join_next().await {
        match result.unwrap() {
            RateDecision::Allowed { .. } => allowed += 1,
            RateDecision::Limited { retry_after } => {
                limited += 1;
                assert_eq!(retry_after, Duration::from_secs(30));
            }
        }
    }
    assert_eq!(allowed, 8);
    assert_eq!(limited, 56);
}

#[tokio::test]
async fn principal_and_tenant_keys_isolate_quota_and_expiry_refills() {
    let limiter = RateLimiter::new(
        store(8).await,
        RatePolicy::new(1, Duration::from_millis(25)).unwrap(),
        8,
    )
    .unwrap();
    let a = ScopedKey::principal("quota", "a", "u1", "route").unwrap();
    let b = ScopedKey::principal("quota", "b", "u1", "route").unwrap();
    let c = ScopedKey::principal("quota", "a", "u2", "route").unwrap();
    for key in [&a, &b, &c] {
        assert!(matches!(
            limiter.check(key, &budget()).await.unwrap(),
            RateDecision::Allowed { remaining: 0 }
        ));
        let decision = limiter.check(key, &budget()).await.unwrap();
        assert_eq!(decision.retry_after_seconds(), Some(1));
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(matches!(
        limiter.check(&a, &budget()).await.unwrap(),
        RateDecision::Allowed { .. }
    ));
}

#[tokio::test]
async fn quota_capacity_errors_do_not_evict_other_active_windows() {
    let limiter = RateLimiter::new(
        store(1).await,
        RatePolicy::new(1, Duration::from_secs(30)).unwrap(),
        8,
    )
    .unwrap();
    assert!(matches!(
        limiter.check(&key("a"), &budget()).await.unwrap(),
        RateDecision::Allowed { .. }
    ));
    assert!(matches!(
        limiter.check(&key("b"), &budget()).await,
        Err(CacheError::Capacity)
    ));
    assert!(matches!(
        limiter.check(&key("a"), &budget()).await.unwrap(),
        RateDecision::Limited { .. }
    ));
}

#[tokio::test]
async fn cancellation_and_resource_close_fail_before_new_claims() {
    let store = store(4).await;
    let limiter = RateLimiter::new(
        store.clone(),
        RatePolicy::new(1, Duration::from_secs(1)).unwrap(),
        8,
    )
    .unwrap();
    let cancellation = RequestCancellation::new();
    cancellation.cancel();
    let b = OperationBudget::new(Instant::now() + Duration::from_secs(1), cancellation);
    assert!(matches!(
        limiter.check(&key("a"), &b).await,
        Err(CacheError::Budget(_))
    ));
    assert!(store.get(&key("a")).await.unwrap().is_none());
    MemoryCoordinationResource(CoordinationConfig::default())
        .stop(store)
        .await
        .unwrap();
    assert!(matches!(
        limiter.check(&key("a"), &budget()).await,
        Err(CacheError::Closed)
    ));
}

struct AmbiguousStore(AtomicUsize);

#[async_trait]
impl CacheStore for AmbiguousStore {
    fn ttl(&self) -> Duration {
        Duration::from_secs(30)
    }
    async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        Ok(None)
    }
    async fn put(&self, _: &ScopedKey, _: CacheValue) -> Result<(), CacheError> {
        unreachable!()
    }
    async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
        unreachable!()
    }
}

#[async_trait]
impl CoordinationStore for AmbiguousStore {
    async fn compare_exchange(
        &self,
        _: &ScopedKey,
        _: Option<CacheValue>,
        _: Option<CacheValue>,
        _: EntryExpiry,
    ) -> Result<CompareExchange, CacheError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(CacheError::Unavailable)
    }
}

#[tokio::test]
async fn ambiguous_quota_write_is_never_retried() {
    let store = Arc::new(AmbiguousStore(AtomicUsize::new(0)));
    let limiter = RateLimiter::new(
        store.clone(),
        RatePolicy::new(1, Duration::from_secs(1)).unwrap(),
        1,
    )
    .unwrap();
    assert!(matches!(
        limiter.check(&key("a"), &budget()).await,
        Err(CacheError::Unavailable)
    ));
    assert_eq!(store.0.load(Ordering::SeqCst), 1);
}

struct CancelAfterCharge {
    inner: Arc<MemoryCoordinationStore>,
    cancellation: RequestCancellation,
    writes: AtomicUsize,
}

#[async_trait]
impl CacheStore for CancelAfterCharge {
    fn ttl(&self) -> Duration {
        self.inner.ttl()
    }
    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        self.inner.get(key).await
    }
    async fn put(&self, _: &ScopedKey, _: CacheValue) -> Result<(), CacheError> {
        unreachable!()
    }
    async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
        unreachable!()
    }
}

#[async_trait]
impl CoordinationStore for CancelAfterCharge {
    async fn compare_exchange(
        &self,
        key: &ScopedKey,
        expected: Option<CacheValue>,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<CompareExchange, CacheError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        let outcome = self
            .inner
            .compare_exchange(key, expected, replacement, expiry)
            .await?;
        self.cancellation.cancel();
        Ok(outcome)
    }
}

#[tokio::test]
async fn cancellation_after_applied_charge_never_refunds_or_replays_it() {
    let inner = store(4).await;
    let cancellation = RequestCancellation::new();
    let uncertain = Arc::new(CancelAfterCharge {
        inner: inner.clone(),
        cancellation: cancellation.clone(),
        writes: AtomicUsize::new(0),
    });
    let policy = RatePolicy::new(1, Duration::from_secs(30)).unwrap();
    let limiter = RateLimiter::new(uncertain.clone(), policy, 1).unwrap();
    let cancelled = OperationBudget::new(Instant::now() + Duration::from_secs(5), cancellation);
    assert!(matches!(
        limiter.check(&key("applied"), &cancelled).await,
        Err(CacheError::Budget(_))
    ));
    assert_eq!(uncertain.writes.load(Ordering::SeqCst), 1);
    let following = RateLimiter::new(inner, policy, 1).unwrap();
    assert!(matches!(
        following.check(&key("applied"), &budget()).await.unwrap(),
        RateDecision::Limited { .. }
    ));
}

#[test]
fn invalid_quota_and_coordination_bounds_are_rejected() {
    assert!(RatePolicy::new(0, Duration::from_secs(1)).is_err());
    assert!(RatePolicy::new(1, Duration::ZERO).is_err());
    assert!(CoordinationConfig {
        max_keys: 0,
        ..Default::default()
    }
    .validate()
    .is_err());
    assert_eq!(
        RateDecision::Limited {
            retry_after: Duration::from_millis(1001)
        }
        .retry_after_seconds(),
        Some(2)
    );
    let output = format!(
        "{:?}",
        CompareExchange::Conflict(Some(bytes(b"private-secret")))
    );
    assert!(!output.contains("private-secret"));
}
