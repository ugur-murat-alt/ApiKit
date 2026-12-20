#![cfg(all(feature = "idempotency", feature = "cache-memory"))]

use apikit_rs::{
    axum::{
        http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
        response::IntoResponse,
    },
    core::{Registry, Resource},
    idempotency::{
        ClaimOutcome, Idempotency, IdempotencyClaim, IdempotencyError, IdempotencyPolicy,
        InspectionState, ReconciledOutcome, RequestFingerprint,
    },
    integrations::{
        cache::{CacheError, CacheStore, CacheValue, ScopedKey},
        coordination::{CompareExchange, CoordinationConfig, CoordinationStore, EntryExpiry},
        memory_coordination::{MemoryCoordinationResource, MemoryCoordinationStore},
        OperationBudget, OperationError,
    },
    RequestCancellation, RequestContext,
};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

fn budget() -> OperationBudget {
    OperationBudget::standalone(Duration::from_secs(5)).unwrap()
}

fn key(tenant: &str, principal: &str) -> ScopedKey {
    ScopedKey::principal("orders.create.v1", tenant, principal, "hashed-client-key").unwrap()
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

async fn engine(policy: IdempotencyPolicy, max_keys: usize) -> Arc<Idempotency> {
    Arc::new(Idempotency::new(store(max_keys).await, policy).unwrap())
}

fn fingerprint(engine: &Idempotency, body: &[u8]) -> RequestFingerprint {
    engine
        .fingerprint(
            &Method::POST,
            &Uri::from_static("/orders?mode=normal"),
            &HeaderMap::new(),
            body,
        )
        .unwrap()
}

async fn claim(engine: &Idempotency, key: &ScopedKey) -> IdempotencyClaim {
    match engine
        .begin(key, fingerprint(engine, b"request"), &budget())
        .await
        .unwrap()
    {
        ClaimOutcome::Claimed(claim) => claim,
        other => panic!("expected a fresh claim, got {other:?}"),
    }
}

#[tokio::test]
async fn concurrent_duplicates_across_engine_instances_execute_once_and_replay() {
    let shared = store(8).await;
    let first = Arc::new(Idempotency::new(shared.clone(), IdempotencyPolicy::default()).unwrap());
    let second = Arc::new(Idempotency::new(shared, IdempotencyPolicy::default()).unwrap());
    let mut tasks = tokio::task::JoinSet::new();
    for index in 0..32 {
        let engine = if index % 2 == 0 {
            first.clone()
        } else {
            second.clone()
        };
        tasks.spawn(async move {
            engine
                .begin(
                    &key("tenant-a", "user-a"),
                    fingerprint(&engine, b"request"),
                    &budget(),
                )
                .await
                .unwrap()
        });
    }
    let mut owner = None;
    let mut in_progress = 0;
    while let Some(result) = tasks.join_next().await {
        match result.unwrap() {
            ClaimOutcome::Claimed(claim) => {
                assert!(owner.replace(claim).is_none());
            }
            ClaimOutcome::InProgress => in_progress += 1,
            other => panic!("unexpected duplicate outcome: {other:?}"),
        }
    }
    assert_eq!(in_progress, 31);
    let effects = AtomicUsize::new(0);
    effects.fetch_add(1, Ordering::SeqCst);
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        "x-request-id",
        HeaderValue::from_static("original-occurrence"),
    );
    let response = first
        .capture_response(StatusCode::CREATED, &headers, br#"{"id":7}"#)
        .unwrap();
    first
        .complete(owner.unwrap(), response, &budget())
        .await
        .unwrap();
    let replay = second
        .begin(
            &key("tenant-a", "user-a"),
            fingerprint(&second, b"request"),
            &budget(),
        )
        .await
        .unwrap();
    match replay {
        ClaimOutcome::Replay(response) => {
            assert_eq!(response.status(), StatusCode::CREATED);
            assert_eq!(response.body(), br#"{"id":7}"#);
            assert!(!response.headers().contains_key("x-request-id"));
            let response = response.into_response();
            assert_eq!(response.headers()["idempotency-replayed"], "true");
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        }
        other => panic!("expected replay, got {other:?}"),
    }
    assert_eq!(effects.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn fingerprint_includes_exact_method_target_body_and_representation_headers() {
    let engine = engine(IdempotencyPolicy::default(), 4).await;
    let uri = Uri::from_static("/orders?mode=normal");
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let original = engine
        .fingerprint(&Method::POST, &uri, &headers, b"request")
        .unwrap();
    assert_ne!(
        original,
        engine
            .fingerprint(&Method::PUT, &uri, &headers, b"request")
            .unwrap()
    );
    assert_ne!(
        original,
        engine
            .fingerprint(
                &Method::POST,
                &Uri::from_static("/orders?mode=other"),
                &headers,
                b"request"
            )
            .unwrap()
    );
    assert_ne!(
        original,
        engine
            .fingerprint(&Method::POST, &uri, &headers, b"request ")
            .unwrap()
    );
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    assert_ne!(
        original,
        engine
            .fingerprint(&Method::POST, &uri, &headers, b"request")
            .unwrap()
    );
    let no_match = engine
        .fingerprint(&Method::POST, &uri, &headers, b"request")
        .unwrap();
    headers.append(header::IF_MATCH, HeaderValue::from_static("\"v1\""));
    let one_match = engine
        .fingerprint(&Method::POST, &uri, &headers, b"request")
        .unwrap();
    headers.append(header::IF_MATCH, HeaderValue::from_static("\"v2\""));
    assert_ne!(no_match, one_match);
    assert_ne!(
        one_match,
        engine
            .fingerprint(&Method::POST, &uri, &headers, b"request")
            .unwrap()
    );

    let key = key("tenant", "user");
    let _claim = claim(&engine, &key).await;
    assert!(matches!(
        engine
            .begin(&key, fingerprint(&engine, b"changed"), &budget())
            .await,
        Err(IdempotencyError::FingerprintConflict)
    ));
}

#[tokio::test]
async fn tenant_principal_and_operation_keys_do_not_alias() {
    let engine = engine(IdempotencyPolicy::default(), 8).await;
    let keys = [
        key("tenant-a", "user-a"),
        key("tenant-b", "user-a"),
        key("tenant-a", "user-b"),
        ScopedKey::principal(
            "orders.cancel.v1",
            "tenant-a",
            "user-a",
            "hashed-client-key",
        )
        .unwrap(),
    ];
    for key in keys {
        assert!(matches!(
            engine
                .begin(&key, fingerprint(&engine, b"request"), &budget())
                .await
                .unwrap(),
            ClaimOutcome::Claimed(_)
        ));
    }
}

#[tokio::test]
async fn abandoned_claim_becomes_unknown_without_expiring_or_evicting_at_capacity() {
    let engine = engine(
        IdempotencyPolicy {
            replay_ttl: Duration::from_millis(5),
            processing_timeout: Duration::from_millis(5),
            ..Default::default()
        },
        1,
    )
    .await;
    let first = key("tenant", "one");
    drop(claim(&engine, &first).await);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(matches!(
        engine
            .begin(&first, fingerprint(&engine, b"request"), &budget())
            .await
            .unwrap(),
        ClaimOutcome::OutcomeUnknown
    ));
    assert!(matches!(
        engine
            .begin(
                &key("tenant", "two"),
                fingerprint(&engine, b"request"),
                &budget()
            )
            .await,
        Err(IdempotencyError::Cache(CacheError::Capacity))
    ));
    assert_eq!(
        engine
            .inspect(&first, &budget())
            .await
            .unwrap()
            .unwrap()
            .state,
        InspectionState::OutcomeUnknown
    );
}

#[tokio::test]
async fn only_completed_replay_expires_after_the_configured_window() {
    let engine = engine(
        IdempotencyPolicy {
            replay_ttl: Duration::from_millis(30),
            ..Default::default()
        },
        2,
    )
    .await;
    let key = key("tenant", "user");
    let owner = claim(&engine, &key).await;
    let response = engine
        .capture_response(StatusCode::CREATED, &HeaderMap::new(), b"created")
        .unwrap();
    engine.complete(owner, response, &budget()).await.unwrap();
    assert!(matches!(
        engine
            .begin(&key, fingerprint(&engine, b"request"), &budget())
            .await
            .unwrap(),
        ClaimOutcome::Replay(_)
    ));
    tokio::time::sleep(Duration::from_millis(100)).await;
    // This is an explicit, finite deduplication window; no exactly-once claim.
    assert!(matches!(
        engine
            .begin(&key, fingerprint(&engine, b"request"), &budget())
            .await
            .unwrap(),
        ClaimOutcome::Claimed(_)
    ));
}

#[tokio::test]
async fn unknown_result_requires_explicit_fenced_reconciliation() {
    let engine = engine(IdempotencyPolicy::default(), 2).await;
    let key = key("tenant", "user");
    let owner = claim(&engine, &key).await;
    let inspection = engine.inspect(&key, &budget()).await.unwrap().unwrap();
    assert_eq!(inspection.state, InspectionState::InProgress);
    assert!(matches!(
        engine
            .reconcile(
                &key,
                &inspection.fence,
                ReconciledOutcome::NoEffectAndExecutionStopped,
                &budget()
            )
            .await,
        Err(IdempotencyError::ReconciliationRequired)
    ));
    engine.mark_unknown(owner, &budget()).await.unwrap();
    for _ in 0..4 {
        assert!(matches!(
            engine
                .begin(&key, fingerprint(&engine, b"request"), &budget())
                .await
                .unwrap(),
            ClaimOutcome::OutcomeUnknown
        ));
    }
    let response = engine
        .capture_response(
            StatusCode::CREATED,
            &HeaderMap::new(),
            b"verified in origin",
        )
        .unwrap();
    engine
        .reconcile(
            &key,
            &inspection.fence,
            ReconciledOutcome::Completed(response),
            &budget(),
        )
        .await
        .unwrap();
    assert_eq!(
        engine
            .inspect(&key, &budget())
            .await
            .unwrap()
            .unwrap()
            .state,
        InspectionState::Completed
    );
    assert!(matches!(
        engine
            .reconcile(
                &key,
                &inspection.fence,
                ReconciledOutcome::NoEffectAndExecutionStopped,
                &budget()
            )
            .await,
        Err(IdempotencyError::ReconciliationRequired)
    ));
}

#[tokio::test]
async fn stale_reconciliation_fence_cannot_release_a_new_owner() {
    let engine = engine(IdempotencyPolicy::default(), 2).await;
    let key = key("tenant", "user");
    let owner = claim(&engine, &key).await;
    engine.mark_unknown(owner, &budget()).await.unwrap();
    let first = engine.inspect(&key, &budget()).await.unwrap().unwrap();
    // The test origin has no effect and the old owner has stopped. In a real
    // application this assertion must come from authoritative reconciliation.
    engine
        .reconcile(
            &key,
            &first.fence,
            ReconciledOutcome::NoEffectAndExecutionStopped,
            &budget(),
        )
        .await
        .unwrap();
    let new_owner = claim(&engine, &key).await;
    engine.mark_unknown(new_owner, &budget()).await.unwrap();
    assert!(matches!(
        engine
            .reconcile(
                &key,
                &first.fence,
                ReconciledOutcome::NoEffectAndExecutionStopped,
                &budget()
            )
            .await,
        Err(IdempotencyError::ClaimLost)
    ));
    assert!(matches!(
        engine
            .begin(&key, fingerprint(&engine, b"request"), &budget())
            .await
            .unwrap(),
        ClaimOutcome::OutcomeUnknown
    ));
}

/// A storage reply can be lost before or after the atomic mutation. Neither
/// outcome permits another application execution.
struct LostCompletionReply {
    inner: Arc<MemoryCoordinationStore>,
    comparisons: AtomicUsize,
    applied_before_error: bool,
}

#[async_trait]
impl CacheStore for LostCompletionReply {
    fn ttl(&self) -> Duration {
        self.inner.ttl()
    }
    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        self.inner.get(key).await
    }
    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.inner.put(key, value).await
    }
    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        self.inner.invalidate(key).await
    }
}

#[async_trait]
impl CoordinationStore for LostCompletionReply {
    async fn compare_exchange(
        &self,
        key: &ScopedKey,
        expected: Option<CacheValue>,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<CompareExchange, CacheError> {
        let comparison = self.comparisons.fetch_add(1, Ordering::SeqCst);
        if comparison == 1 && !self.applied_before_error {
            return Err(CacheError::Unavailable);
        }
        let result = self
            .inner
            .compare_exchange(key, expected, replacement, expiry)
            .await?;
        if comparison == 1 {
            Err(CacheError::Unavailable)
        } else {
            Ok(result)
        }
    }
}

#[tokio::test]
async fn committed_side_effect_is_not_repeated_after_a_lost_completion_reply() {
    use apikit_rs::resilience::{
        AttemptError, DependencyPolicy, OperationMode, ResilienceError, ResilienceManager,
        RetryPolicy,
    };
    for applied_before_error in [false, true] {
        let backend = Arc::new(LostCompletionReply {
            inner: store(2).await,
            comparisons: AtomicUsize::new(0),
            applied_before_error,
        });
        let engine = Idempotency::new(backend.clone(), IdempotencyPolicy::default()).unwrap();
        let key = key("tenant", "user");
        let owner = claim(&engine, &key).await;
        let effects = AtomicUsize::new(0);
        let context = RequestContext {
            id: "idempotency-once".into(),
            deadline: Instant::now() + Duration::from_secs(5),
        }
        .operation_context(&RequestCancellation::new());
        let operation_budget = OperationBudget::from_context(&context);
        let manager = ResilienceManager::new(
            [(
                "orders".into(),
                DependencyPolicy {
                    retry: RetryPolicy {
                        max_attempts: 3,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )]
            .into(),
        )
        .unwrap();
        let mut owner = Some(owner);
        let result = manager
            .execute("orders", &context, OperationMode::Once, || {
                let owner = owner
                    .take()
                    .expect("Once must never invoke the effect twice");
                let engine = &engine;
                let effects = &effects;
                let operation_budget = &operation_budget;
                async move {
                    effects.fetch_add(1, Ordering::SeqCst);
                    let response = engine
                        .capture_response(StatusCode::CREATED, &HeaderMap::new(), b"committed")
                        .unwrap();
                    engine
                        .complete(owner, response, operation_budget)
                        .await
                        .map_err(|_| AttemptError::Transient)
                }
            })
            .await;
        assert_eq!(result, Err(ResilienceError::Transient));
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert_eq!(backend.comparisons.load(Ordering::SeqCst), 2);
        let duplicate = engine
            .begin(&key, fingerprint(&engine, b"request"), &budget())
            .await
            .unwrap();
        if applied_before_error {
            assert!(matches!(duplicate, ClaimOutcome::Replay(_)));
        } else {
            assert!(matches!(duplicate, ClaimOutcome::InProgress));
        }
    }
}

#[tokio::test]
async fn cancellation_and_deadline_do_not_create_a_new_claim_or_renew_the_budget() {
    let store = store(2).await;
    let engine = Idempotency::new(store.clone(), IdempotencyPolicy::default()).unwrap();
    let key = key("tenant", "user");
    let cancellation = RequestCancellation::new();
    let request = RequestContext {
        id: "cancelled".into(),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    let operation_budget = OperationBudget::from_request(&request, &cancellation);
    cancellation.cancel();
    assert!(matches!(
        engine
            .begin(&key, fingerprint(&engine, b"request"), &operation_budget)
            .await,
        Err(IdempotencyError::Budget(OperationError::Cancelled))
    ));
    assert!(store.get(&key).await.unwrap().is_none());
    assert!(matches!(
        engine
            .begin(
                &key,
                fingerprint(&engine, b"request"),
                &budget().tightened(Duration::ZERO)
            )
            .await,
        Err(IdempotencyError::Budget(OperationError::Deadline))
    ));
    let owner = claim(&engine, &key).await;
    let response = engine
        .capture_response(StatusCode::CREATED, &HeaderMap::new(), b"already-committed")
        .unwrap();
    assert!(matches!(
        engine.complete(owner, response, &operation_budget).await,
        Err(IdempotencyError::Budget(OperationError::Cancelled))
    ));
    assert!(matches!(
        engine
            .begin(&key, fingerprint(&engine, b"request"), &budget())
            .await
            .unwrap(),
        ClaimOutcome::InProgress
    ));
}

#[tokio::test]
async fn unsafe_response_capture_and_size_errors_leave_claims_blocked() {
    let engine = engine(
        IdempotencyPolicy {
            max_response_body_bytes: 4,
            ..Default::default()
        },
        2,
    )
    .await;
    let key = key("tenant", "user");
    let owner = claim(&engine, &key).await;
    assert!(matches!(
        engine.capture_response(StatusCode::CREATED, &HeaderMap::new(), b"large"),
        Err(IdempotencyError::ResponseTooLarge)
    ));
    assert!(matches!(
        engine.capture_response(StatusCode::INTERNAL_SERVER_ERROR, &HeaderMap::new(), b""),
        Err(IdempotencyError::ResponseNotReplayable)
    ));
    for header in [
        header::SET_COOKIE,
        header::CONTENT_ENCODING,
        header::CONNECTION,
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(header, HeaderValue::from_static("sensitive-or-framed"));
        assert!(matches!(
            engine.capture_response(StatusCode::OK, &headers, b"ok"),
            Err(IdempotencyError::ResponseNotReplayable)
        ));
    }
    engine.mark_unknown(owner, &budget()).await.unwrap();
    assert!(matches!(
        engine
            .begin(&key, fingerprint(&engine, b"request"), &budget())
            .await
            .unwrap(),
        ClaimOutcome::OutcomeUnknown
    ));
}

#[tokio::test]
async fn key_validation_and_debug_never_disclose_client_payloads() {
    let engine = engine(
        IdempotencyPolicy {
            max_key_bytes: 20,
            max_request_body_bytes: 8,
            ..Default::default()
        },
        2,
    )
    .await;
    for invalid in [
        "",
        "has space",
        "has\nnewline",
        "has\ttab",
        "é",
        "a-client-key-that-is-too-long",
    ] {
        assert!(matches!(
            engine.key_digest(invalid),
            Err(IdempotencyError::InvalidKey)
        ));
    }
    let digest = engine.key_digest("private-client-key").unwrap();
    assert_eq!(digest.len(), 64);
    assert!(!digest.contains("private-client-key"));
    assert!(matches!(
        engine.fingerprint(
            &Method::POST,
            &Uri::from_static("/"),
            &HeaderMap::new(),
            b"over-limit"
        ),
        Err(IdempotencyError::RequestTooLarge)
    ));
    let fp = fingerprint(&engine, b"secret");
    assert!(!format!("{fp:?}").contains("secret"));
    let replay = engine
        .capture_response(StatusCode::OK, &HeaderMap::new(), b"private response")
        .unwrap();
    assert!(!format!("{replay:?}").contains("private response"));
    for name in [
        header::AUTHORIZATION,
        header::SET_COOKIE,
        header::CONTENT_LENGTH,
    ] {
        let policy = IdempotencyPolicy {
            replay_headers: vec![name],
            ..Default::default()
        };
        assert!(matches!(
            policy.validate(),
            Err(IdempotencyError::InvalidPolicy)
        ));
    }
}
