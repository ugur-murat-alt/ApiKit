#![cfg(feature = "cache")]

use apikit_rs::{
    core::{
        metrics::{CacheEvent, Metrics, OperationKind, OperationOutcome},
        CancellationToken, OperationContext,
    },
    integrations::{
        cache::{
            CacheAside, CacheError, CacheLoadError, CacheStore, CacheValue, FailurePolicy,
            ScopedKey,
        },
        OperationBudget, OperationError,
    },
};
use async_trait::async_trait;
use futures_util::poll;
use std::{
    future::pending,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

#[derive(Default)]
struct Store {
    value: Mutex<Option<CacheValue>>,
    read_unavailable: bool,
    write_unavailable: bool,
    puts: AtomicUsize,
}

#[async_trait]
impl CacheStore for Store {
    fn ttl(&self) -> Duration {
        Duration::from_secs(30)
    }

    async fn get(&self, _: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        if self.read_unavailable {
            Err(CacheError::Unavailable)
        } else {
            Ok(self.value.lock().unwrap().clone())
        }
    }

    async fn put(&self, _: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.puts.fetch_add(1, Ordering::SeqCst);
        if self.write_unavailable {
            Err(CacheError::Unavailable)
        } else {
            *self.value.lock().unwrap() = Some(value);
            Ok(())
        }
    }

    async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
        *self.value.lock().unwrap() = None;
        Ok(())
    }
}

// No Error, Debug, Clone or 'static bound is imposed on application errors.
struct Missing<'a>(&'a str);

#[tokio::test]
async fn typed_loader_failure_preserves_payload_without_caching_or_logging_it() {
    let store = Arc::new(Store::default());
    let metrics = Metrics::new(1).unwrap();
    let observed = metrics.operation(OperationKind::Cache, "catalog").unwrap();
    let cache = CacheAside::new(store.clone(), FailurePolicy::Strict, 1, 2)
        .unwrap()
        .with_metrics(observed.clone())
        .unwrap();
    let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
    let key = ScopedKey::tenant("catalog", "a", "missing").unwrap();
    let sensitive = String::from("private domain payload");
    for _ in 0..2 {
        let error = cache
            .get_or_try_load(&key, &budget, async { Err(Missing(&sensitive)) })
            .await
            .unwrap_err();
        assert!(!format!("{error:?} {error}").contains(&sensitive));
        assert!(std::error::Error::source(&error).is_none());
        match error {
            CacheLoadError::Loader(Missing(value)) => assert_eq!(value, sensitive),
            CacheLoadError::Cache(_) => panic!("domain error was erased"),
        }
    }
    assert_eq!(store.puts.load(Ordering::SeqCst), 0);
    assert!(store.value.lock().unwrap().is_none());
    let snapshot = observed.snapshot();
    assert_eq!(snapshot.started, 2);
    assert_eq!(snapshot.completed, 2);
    assert_eq!(snapshot.active, 0);
    assert_eq!(snapshot.cache_events[CacheEvent::LoadFailure as usize], 2);
    assert_eq!(snapshot.outcomes[OperationOutcome::Failure as usize], 2);
}

#[tokio::test]
async fn strict_cache_errors_and_explicit_bypass_keep_their_original_boundary() {
    let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
    let key = ScopedKey::public("catalog", "1").unwrap();
    let store = Arc::new(Store {
        read_unavailable: true,
        ..Store::default()
    });
    let strict = CacheAside::new(store.clone(), FailurePolicy::Strict, 1, 1).unwrap();
    assert!(matches!(
        strict
            .get_or_try_load::<_, Missing<'_>>(&key, &budget, async {
                panic!("strict backend failure cannot run origin")
            })
            .await,
        Err(CacheLoadError::Cache(CacheError::Unavailable))
    ));
    let bypass = CacheAside::new(store.clone(), FailurePolicy::BypassUnavailable, 1, 1).unwrap();
    assert!(matches!(
        bypass
            .get_or_try_load(&key, &budget, async { Err(Missing("not found")) })
            .await,
        Err(CacheLoadError::Loader(Missing("not found")))
    ));
    assert_eq!(store.puts.load(Ordering::SeqCst), 0);
    let store = Arc::new(Store {
        write_unavailable: true,
        ..Store::default()
    });
    let strict = CacheAside::new(store, FailurePolicy::Strict, 1, 1).unwrap();
    assert!(matches!(
        strict
            .get_or_try_load(&key, &budget, async {
                Ok::<_, Missing<'_>>(Arc::from(&b"value"[..]))
            })
            .await,
        Err(CacheLoadError::Cache(CacheError::Unavailable))
    ));
}

#[tokio::test]
async fn same_key_waiter_uses_the_cached_result_without_polling_its_loader() {
    let cache = CacheAside::new(Arc::new(Store::default()), FailurePolicy::Strict, 1, 2).unwrap();
    let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
    let key = ScopedKey::public("catalog", "1").unwrap();
    let (send, receive) = tokio::sync::oneshot::channel();
    let mut first = Box::pin(cache.get_or_try_load(&key, &budget, async {
        receive.await.unwrap();
        Ok::<_, Missing<'_>>(Arc::from(&b"loaded-once"[..]))
    }));
    assert!(poll!(&mut first).is_pending());
    let mut waiter = Box::pin(
        cache.get_or_try_load::<_, Missing<'_>>(&key, &budget, async {
            panic!("same-key cache hit must not poll another loader")
        }),
    );
    assert!(poll!(&mut waiter).is_pending());
    assert!(matches!(
        cache
            .get_or_try_load::<_, Missing<'_>>(&key, &budget, async { panic!("no admission") })
            .await,
        Err(CacheLoadError::Cache(CacheError::Capacity))
    ));
    send.send(()).unwrap();
    assert_eq!(first.await.unwrap().as_ref(), b"loaded-once");
    assert_eq!(waiter.await.unwrap().as_ref(), b"loaded-once");
}

#[tokio::test(start_paused = true)]
async fn typed_loader_cancellation_and_parent_deadline_take_precedence() {
    let store = Arc::new(Store::default());
    let cache = CacheAside::new(store.clone(), FailurePolicy::Strict, 1, 1).unwrap();
    let key = ScopedKey::public("catalog", "1").unwrap();
    let token = CancellationToken::new();
    let context = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(1),
        token.clone(),
    );
    let budget = OperationBudget::from_context(&context);
    assert!(matches!(
        cache
            .get_or_try_load(&key, &budget, async {
                token.cancel();
                Err(Missing("cancelled domain decision"))
            })
            .await,
        Err(CacheLoadError::Cache(CacheError::Budget(
            OperationError::Cancelled
        )))
    ));
    let start = tokio::time::Instant::now();
    let context =
        OperationContext::new(start + Duration::from_millis(20), CancellationToken::new());
    tokio::time::sleep(Duration::from_millis(10)).await;
    let budget = OperationBudget::from_context(&context).tightened(Duration::from_secs(60));
    assert!(matches!(
        cache
            .get_or_try_load(&key, &budget, pending::<Result<CacheValue, Missing<'_>>>())
            .await,
        Err(CacheLoadError::Cache(CacheError::Budget(
            OperationError::Deadline
        )))
    ));
    assert_eq!(start.elapsed(), Duration::from_millis(20));
    assert_eq!(store.puts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn closing_cache_rejects_new_and_queued_loaders_without_bypass() {
    let cache = CacheAside::new(
        Arc::new(Store::default()),
        FailurePolicy::BypassUnavailable,
        1,
        2,
    )
    .unwrap();
    let budget = OperationBudget::standalone(Duration::from_secs(5)).unwrap();
    let key = ScopedKey::public("catalog", "1").unwrap();
    let mut first = Box::pin(cache.get_or_try_load(
        &key,
        &budget,
        pending::<Result<CacheValue, Missing<'_>>>(),
    ));
    assert!(poll!(&mut first).is_pending());
    let mut queued = Box::pin(
        cache.get_or_try_load::<_, Missing<'_>>(&key, &budget, async {
            panic!("closed owner's queued loader must not run")
        }),
    );
    assert!(poll!(&mut queued).is_pending());
    cache.close();
    drop(first);
    assert!(matches!(
        queued.await,
        Err(CacheLoadError::Cache(CacheError::Closed))
    ));
    assert!(matches!(
        cache
            .get_or_load(&key, &budget, async { panic!("closed") })
            .await,
        Err(CacheError::Closed)
    ));
    assert!(matches!(
        cache.invalidate(&key, &budget).await,
        Err(CacheError::Closed)
    ));
}
