#![cfg(feature = "webhooks")]

use apikit_rs::{
    axum::{
        body::Bytes,
        http::{HeaderMap, StatusCode},
        routing::post,
        Router,
    },
    core::{
        events::{Event, EventEnvelope},
        identity::{AuthenticationMethod, IssuerId, PrincipalId, SubjectId, TenantId},
        metrics::Metrics,
        resilience::{CircuitPolicy, DependencyPolicy, ResilienceManager, RetryPolicy},
        secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
        CancellationToken, OperationContext, Registry, Resource,
    },
    integrations::http::{Destination, ManagedHttpClient, OutboundPolicy, RetryOn},
    webhooks::{
        DeliveryStatus, InMemoryWebhookDedup, WebhookDelivery, WebhookError, WebhookPolicy,
        WebhookScope, WebhookSender, WebhookSigner, WebhookVerifier,
    },
    PrincipalContext,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{task::JoinHandle, time::Instant};

// Published Standard Webhooks conformance fixtures, never real credentials.
const CURRENT: &str = "whsec_C2FVsBQIhrscChlQIMV+b5sSYspob7oD";
const PREVIOUS: &str = "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw";

struct TestSecrets;

#[async_trait]
impl SecretProvider for TestSecrets {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        let value = match reference.key() {
            "current" => CURRENT,
            "previous" => PREVIOUS,
            "short" => "whsec_YQ==",
            _ => return Err(SecretError::Missing),
        };
        SecretValue::new(value.into())
    }
}

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}

fn keys(names: &[&str]) -> Vec<SecretRef> {
    names
        .iter()
        .map(|name| SecretRef::parse(&format!("fixture:{name}")).unwrap())
        .collect()
}

fn signer(names: &[&str]) -> WebhookSigner {
    WebhookSigner::new(Arc::new(TestSecrets), keys(names), WebhookPolicy::default()).unwrap()
}

fn verifier(names: &[&str], capacity: usize) -> WebhookVerifier {
    WebhookVerifier::new(
        WebhookScope::new("orders", "provider-key-ring").unwrap(),
        Arc::new(TestSecrets),
        keys(names),
        WebhookPolicy::default(),
        InMemoryWebhookDedup::new(capacity, Duration::from_secs(600)).unwrap(),
    )
    .unwrap()
}

#[derive(Serialize, Deserialize)]
struct OrderCreated {
    order_id: u64,
}

impl Event for OrderCreated {
    const NAME: &'static str = "orders.created";
    const VERSION: u32 = 1;
}

#[tokio::test]
async fn standard_vector_raw_bytes_timestamp_and_header_boundaries() {
    let signer = signer(&["current"]);
    let verifier = verifier(&["current"], 8);
    let now = UNIX_EPOCH + Duration::from_secs(1_649_367_553);
    let body = br#"{"email":"test@example.com","username":"test_user"}"#;
    let headers = signer
        .sign_at("msg_27UH4WbU6Z5A5EzD8u03UvzRbpk", body, now, &context())
        .await
        .unwrap();
    assert_eq!(
        headers["webhook-signature"],
        "v1,tZ1I4/hDygAJgO5TYxiSd6Sd0kDW6hPenDe+bTa3Kkw="
    );
    let verified = verifier
        .verify_at(&headers, body, now, &context())
        .await
        .unwrap();
    assert_eq!(verified.body(), body);
    drop(verified);
    assert_eq!(
        verifier
            .verify_at(&headers, b"{}", now, &context())
            .await
            .unwrap_err(),
        WebhookError::Signature
    );
    for clock in [
        now - Duration::from_secs(301),
        now + Duration::from_secs(301),
    ] {
        assert_eq!(
            verifier
                .verify_at(&headers, body, clock, &context())
                .await
                .unwrap_err(),
            WebhookError::Timestamp
        );
    }
    let mut duplicate_header = headers.clone();
    duplicate_header.append("webhook-id", "second-id".parse().unwrap());
    assert_eq!(
        verifier
            .verify_at(&duplicate_header, body, now, &context())
            .await
            .unwrap_err(),
        WebhookError::InvalidHeaders
    );
    assert_eq!(
        signer
            .sign("ambiguous.id", body, &context())
            .await
            .unwrap_err(),
        WebhookError::InvalidHeaders
    );
    assert!(!format!("{signer:?} {verifier:?}").contains(CURRENT));
}

#[tokio::test]
async fn rotation_atomic_claims_completion_and_conflict() {
    let signer = signer(&["current", "previous"]);
    let verifier = verifier(&["previous", "current"], 1);
    let body = b"{}";
    let headers = signer.sign("delivery-1", body, &context()).await.unwrap();
    assert_eq!(
        headers["webhook-signature"]
            .to_str()
            .unwrap()
            .split(' ')
            .count(),
        2
    );
    let first_context = context();
    let second_context = context();
    let (first, second) = tokio::join!(
        verifier.verify(&headers, body, &first_context),
        verifier.verify(&headers, body, &second_context)
    );
    let claim = match (first, second) {
        (Ok(claim), Err(WebhookError::InFlight)) | (Err(WebhookError::InFlight), Ok(claim)) => {
            claim
        }
        other => panic!("unexpected claims: {other:?}"),
    };
    let other_headers = signer.sign("delivery-2", body, &context()).await.unwrap();
    assert_eq!(
        verifier
            .verify(&other_headers, body, &context())
            .await
            .unwrap_err(),
        WebhookError::Capacity
    );
    // A failed handler/drop releases only its pending claim.
    drop(claim);
    let claim = verifier.verify(&headers, body, &context()).await.unwrap();
    claim.complete();
    assert_eq!(
        verifier
            .verify(&headers, body, &context())
            .await
            .unwrap_err(),
        WebhookError::Duplicate
    );
    let changed = b"{\"changed\":true}";
    let changed_headers = signer
        .sign("delivery-1", changed, &context())
        .await
        .unwrap();
    assert_eq!(
        verifier
            .verify(&changed_headers, changed, &context())
            .await
            .unwrap_err(),
        WebhookError::Conflict
    );
}

#[tokio::test(start_paused = true)]
async fn pending_is_not_evicted_completed_retention_is_bounded() {
    let signer = signer(&["current"]);
    let verifier = verifier(&["current"], 1);
    let now = SystemTime::now();
    let body = b"{}";
    let headers = signer
        .sign_at("pending", body, now, &context())
        .await
        .unwrap();
    let claim = verifier
        .verify_at(&headers, body, now, &context())
        .await
        .unwrap();
    tokio::time::advance(Duration::from_secs(601)).await;
    assert_eq!(
        verifier
            .verify_at(&headers, body, now, &context())
            .await
            .unwrap_err(),
        WebhookError::InFlight
    );
    claim.complete();
    tokio::time::advance(Duration::from_secs(601)).await;
    verifier
        .verify_at(&headers, body, now, &context())
        .await
        .unwrap();
}

#[tokio::test]
async fn typed_envelope_requires_matching_id_and_trusted_tenant_scope() {
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("fixture").unwrap(),
            SubjectId::new("operator").unwrap(),
        ),
        Some(TenantId::new("tenant-a").unwrap()),
        [],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap();
    let envelope = EventEnvelope::new("orders-api", OrderCreated { order_id: 42 })
        .unwrap()
        .with_principal(&principal)
        .unwrap();
    let delivery = WebhookDelivery::from_event(&envelope, 4096).unwrap();
    let signer = signer(&["current"]);
    let headers = signer
        .sign(delivery.id(), delivery.body(), &context())
        .await
        .unwrap();
    let scoped = WebhookVerifier::new(
        WebhookScope::new("orders", "provider-key-ring")
            .unwrap()
            .for_principal(&principal)
            .unwrap(),
        Arc::new(TestSecrets),
        keys(&["current"]),
        WebhookPolicy::default(),
        InMemoryWebhookDedup::new(4, Duration::from_secs(600)).unwrap(),
    )
    .unwrap();
    let verified = scoped
        .verify(&headers, delivery.body(), &context())
        .await
        .unwrap();
    let decoded = verified.event::<OrderCreated>().unwrap();
    assert_eq!(decoded.payload().order_id, 42);
    assert!(
        decoded.principal().is_none(),
        "wire claims cannot become authenticated principals"
    );
    verified.complete();
    let unscoped = verifier(&["current"], 4);
    let verified = unscoped
        .verify(&headers, delivery.body(), &context())
        .await
        .unwrap();
    assert_eq!(
        verified.event::<OrderCreated>().err(),
        Some(WebhookError::EventContract)
    );
    let wrong_id = signer
        .sign("different-id", delivery.body(), &context())
        .await
        .unwrap();
    let verified = scoped
        .verify(&wrong_id, delivery.body(), &context())
        .await
        .unwrap();
    assert_eq!(
        verified.event::<OrderCreated>().err(),
        Some(WebhookError::EventContract)
    );
}

#[tokio::test]
async fn weak_keys_limits_and_cancelled_secret_resolution_fail_closed() {
    assert_eq!(
        signer(&["short"])
            .sign("id", b"{}", &context())
            .await
            .unwrap_err(),
        WebhookError::Secret
    );
    assert_eq!(
        WebhookPolicy {
            max_body_bytes: 0,
            ..WebhookPolicy::default()
        }
        .validate(),
        Err(WebhookError::InvalidConfiguration)
    );
    let bounded = WebhookVerifier::new(
        WebhookScope::new("orders", "provider-key-ring").unwrap(),
        Arc::new(TestSecrets),
        keys(&["current"]),
        WebhookPolicy {
            max_body_bytes: 1,
            ..WebhookPolicy::default()
        },
        InMemoryWebhookDedup::new(1, Duration::from_secs(600)).unwrap(),
    )
    .unwrap();
    assert_eq!(
        bounded
            .verify(&HeaderMap::new(), b"{}", &context())
            .await
            .unwrap_err(),
        WebhookError::BodyTooLarge
    );
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let cancelled = OperationContext::new(Instant::now() + Duration::from_secs(1), cancellation);
    assert_eq!(
        signer(&["current"])
            .sign("id", b"{}", &cancelled)
            .await
            .unwrap_err(),
        WebhookError::Cancelled
    );
}

struct PendingSecrets;

#[async_trait]
impl SecretProvider for PendingSecrets {
    async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
        std::future::pending().await
    }
}

#[tokio::test(start_paused = true)]
async fn secret_provider_obeys_existing_deadline() {
    let signer = WebhookSigner::new(
        Arc::new(PendingSecrets),
        keys(&["current"]),
        WebhookPolicy::default(),
    )
    .unwrap();
    let context = OperationContext::new(
        Instant::now() + Duration::from_millis(10),
        CancellationToken::new(),
    );
    assert_eq!(
        signer.sign("deadline", b"{}", &context).await.unwrap_err(),
        WebhookError::Deadline
    );
}

struct Server {
    address: SocketAddr,
    stop: CancellationToken,
    task: Option<JoinHandle<std::io::Result<()>>>,
}

impl Server {
    async fn start(router: Router) -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let cancellation = stop.clone();
        let task = tokio::spawn(async move {
            apikit_rs::axum::serve(listener, router)
                .with_graceful_shutdown(cancellation.cancelled_owned())
                .await
        });
        Self {
            address,
            stop,
            task: Some(task),
        }
    }

    async fn shutdown(mut self) {
        self.stop.cancel();
        tokio::time::timeout(Duration::from_secs(2), self.task.take().unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

async fn sender(
    server: &Server,
    retry: bool,
) -> (
    WebhookSender,
    apikit_rs::integrations::http::OutboundClient,
    ResilienceManager,
) {
    let manager = ResilienceManager::new(BTreeMap::from([(
        "receiver".into(),
        DependencyPolicy {
            retry: RetryPolicy {
                max_attempts: 3,
                initial_backoff_ms: 1,
                max_backoff_ms: 2,
            },
            ..DependencyPolicy::default()
        },
    )]))
    .unwrap();
    let destination = Destination::private_service(
        "receiver",
        &format!("http://{}", server.address),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        4,
    )
    .unwrap()
    .resilience("receiver", RetryOn::TransportAndGateway)
    .unwrap();
    let client = ManagedHttpClient::new(OutboundPolicy::default(), vec![destination])
        .resilience(manager.clone())
        .start(&Registry::default())
        .await
        .unwrap();
    let sender = WebhookSender::new(
        "orders",
        client.clone(),
        signer(&["current"]),
        "receiver",
        "/hook",
    )
    .unwrap();
    (
        if retry {
            sender.repeatable_delivery()
        } else {
            sender
        },
        client,
        manager,
    )
}

#[tokio::test]
async fn real_http_retry_preserves_delivery_and_duplicate_does_not_repeat_effect() {
    let verifier = verifier(&["current"], 8);
    let effects = Arc::new(AtomicUsize::new(0));
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(Mutex::new(Vec::new()));
    let router = Router::new().route(
        "/hook",
        post({
            let effects = effects.clone();
            let attempts = attempts.clone();
            let observed = observed.clone();
            move |headers: HeaderMap, body: Bytes| {
                let verifier = verifier.clone();
                let effects = effects.clone();
                let attempts = attempts.clone();
                let observed = observed.clone();
                async move {
                    observed
                        .lock()
                        .unwrap()
                        .push((headers.clone(), body.to_vec()));
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    match verifier.verify(&headers, &body, &context()).await {
                        Ok(verified) => {
                            if attempt == 0 {
                                return StatusCode::SERVICE_UNAVAILABLE;
                            }
                            effects.fetch_add(1, Ordering::SeqCst);
                            verified.complete();
                            StatusCode::NO_CONTENT
                        }
                        Err(WebhookError::Duplicate) => StatusCode::NO_CONTENT,
                        Err(_) => StatusCode::UNAUTHORIZED,
                    }
                }
            }
        }),
    );
    let server = Server::start(router).await;
    let (sender, client, manager) = sender(&server, true).await;
    let metrics = Metrics::new(8).unwrap();
    let sender = sender.metrics(&metrics).unwrap();
    let delivery = WebhookDelivery::new("repeatable-id", b"{}".to_vec()).unwrap();
    assert_eq!(
        sender.send(&delivery, &context()).await.status,
        DeliveryStatus::Delivered
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    assert_eq!(
        sender.send(&delivery, &context()).await.status,
        DeliveryStatus::Delivered
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    {
        let observed = observed.lock().unwrap();
        assert_eq!(observed[0].1, observed[1].1);
        for key in ["webhook-id", "webhook-timestamp", "webhook-signature"] {
            assert_eq!(observed[0].0[key], observed[1].0[key]);
        }
    }
    assert_eq!(metrics.snapshot().operations.len(), 1);
    client.close_and_drain().await;
    manager.close();
    server.shutdown().await;
}

#[tokio::test]
async fn no_implicit_retry_and_authentication_rejection_is_terminal() {
    for (status, retry) in [
        (StatusCode::SERVICE_UNAVAILABLE, false),
        (StatusCode::UNAUTHORIZED, true),
    ] {
        let attempts = Arc::new(AtomicUsize::new(0));
        let server = Server::start(Router::new().route(
            "/hook",
            post({
                let attempts = attempts.clone();
                move || {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    async move { status }
                }
            }),
        ))
        .await;
        let (sender, client, manager) = sender(&server, retry).await;
        let delivery = WebhookDelivery::new("no-universal-retry", b"{}".to_vec()).unwrap();
        let result = sender.send(&delivery, &context()).await;
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        assert_ne!(result.status, DeliveryStatus::Delivered);
        if status == StatusCode::UNAUTHORIZED {
            assert_eq!(result.status, DeliveryStatus::Rejected);
            assert_eq!(result.http_status, Some(401));
        }
        client.close_and_drain().await;
        manager.close();
        server.shutdown().await;
    }
}

#[tokio::test]
async fn timeout_after_dispatch_is_unknown_not_a_negative_delivery_ack() {
    let server = Server::start(Router::new().route(
        "/hook",
        post(|| async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            StatusCode::NO_CONTENT
        }),
    ))
    .await;
    let (sender, client, manager) = sender(&server, false).await;
    let delivery = WebhookDelivery::new("unknown-id", b"{}".to_vec()).unwrap();
    let short = OperationContext::new(
        Instant::now() + Duration::from_millis(20),
        CancellationToken::new(),
    );
    let result = sender.send(&delivery, &short).await;
    assert_eq!(result.status, DeliveryStatus::Unknown);
    assert_eq!(result.error_code, Some("webhook_deadline"));
    client.close_and_drain().await;
    manager.close();
    server.shutdown().await;
}

#[tokio::test]
async fn circuit_open_between_retries_does_not_claim_no_delivery_attempt() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let server = Server::start(Router::new().route(
        "/hook",
        post({
            let attempts = attempts.clone();
            move || {
                attempts.fetch_add(1, Ordering::SeqCst);
                async { StatusCode::SERVICE_UNAVAILABLE }
            }
        }),
    ))
    .await;
    let manager = ResilienceManager::new(BTreeMap::from([(
        "receiver".into(),
        DependencyPolicy {
            retry: RetryPolicy {
                max_attempts: 3,
                initial_backoff_ms: 1,
                max_backoff_ms: 2,
            },
            circuit: Some(CircuitPolicy {
                failure_threshold: 1,
                cooldown_ms: 1000,
            }),
            ..DependencyPolicy::default()
        },
    )]))
    .unwrap();
    let destination = Destination::private_service(
        "receiver",
        &format!("http://{}", server.address),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        4,
    )
    .unwrap()
    .resilience("receiver", RetryOn::TransportAndGateway)
    .unwrap();
    let client = ManagedHttpClient::new(OutboundPolicy::default(), vec![destination])
        .resilience(manager.clone())
        .start(&Registry::default())
        .await
        .unwrap();
    let sender = WebhookSender::new(
        "orders",
        client.clone(),
        signer(&["current"]),
        "receiver",
        "/hook",
    )
    .unwrap()
    .repeatable_delivery();
    let delivery = WebhookDelivery::new("circuit-id", b"{}".to_vec()).unwrap();
    assert_eq!(
        sender.send(&delivery, &context()).await.status,
        DeliveryStatus::Unknown
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    client.close_and_drain().await;
    manager.close();
    server.shutdown().await;
}

#[tokio::test]
async fn sender_limit_covers_http_exchange_and_is_shared_by_clones() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let server = Server::start(Router::new().route(
        "/hook",
        post({
            let entered = entered.clone();
            let release = release.clone();
            move || {
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    entered.notify_one();
                    let _permit = release.acquire().await.unwrap();
                    StatusCode::NO_CONTENT
                }
            }
        }),
    ))
    .await;
    let destination = Destination::private_service(
        "receiver",
        &format!("http://{}", server.address),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        4,
    )
    .unwrap();
    let client = ManagedHttpClient::new(OutboundPolicy::default(), vec![destination])
        .start(&Registry::default())
        .await
        .unwrap();
    let signer = WebhookSigner::new(
        Arc::new(TestSecrets),
        keys(&["current"]),
        WebhookPolicy {
            max_in_flight: 1,
            ..WebhookPolicy::default()
        },
    )
    .unwrap();
    let sender =
        WebhookSender::new("bounded", client.clone(), signer, "receiver", "/hook").unwrap();
    let delivery = WebhookDelivery::new("admission-id", b"{}".to_vec()).unwrap();
    let first_context = context();
    let first = sender.send(&delivery, &first_context);
    tokio::pin!(first);
    tokio::select! {
        _ = entered.notified() => (),
        _ = &mut first => panic!("first delivery must remain in flight until released"),
    }
    let result = sender.clone().send(&delivery, &context()).await;
    assert_eq!(result.status, DeliveryStatus::NotSent);
    assert_eq!(result.error_code, Some("webhook_capacity"));
    release.add_permits(1);
    assert_eq!(first.await.status, DeliveryStatus::Delivered);
    client.close_and_drain().await;
    server.shutdown().await;
}
