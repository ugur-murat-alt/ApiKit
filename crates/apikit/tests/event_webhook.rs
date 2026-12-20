#![cfg(feature = "webhooks")]

use apikit_rs::{
    axum::{
        body::Bytes,
        http::{HeaderMap, StatusCode},
        routing::post,
        Router,
    },
    core::{CancellationToken, OperationContext, ResourceKey},
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, LocalEventBusBuilder,
    },
    integrations::http::{Destination, ManagedHttpClient, OutboundClient, OutboundPolicy},
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    webhooks::{
        DeliveryStatus, InMemoryWebhookDedup, WebhookDelivery, WebhookPolicy, WebhookScope,
        WebhookSender, WebhookSigner, WebhookVerifier,
    },
    Api,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{oneshot, Notify, Semaphore},
    task::JoinHandle,
    time::Instant,
};

const HTTP: ResourceKey<OutboundClient> = ResourceKey::new("event-webhook-http");

struct FixtureSecrets;

#[async_trait]
impl SecretProvider for FixtureSecrets {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.provider() != "fixture" || reference.key() != "webhook" {
            return Err(SecretError::Missing);
        }
        // Public Standard Webhooks test-vector material, never a live credential.
        SecretValue::new("whsec_C2FVsBQIhrscChlQIMV+b5sSYspob7oD".into())
    }
}

#[derive(Serialize, Deserialize)]
struct OrderCreated {
    number: u64,
}

impl Event for OrderCreated {
    const NAME: &'static str = "orders.created";
    const VERSION: u32 = 1;
}

fn operation() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}

/// A separately owned test peer: app shutdown must not stop its HTTP listener
/// before the application's accepted outgoing deliveries finish draining.
struct Receiver {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<std::io::Result<()>>>,
}

impl Receiver {
    async fn start(router: Router) -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, cancelled) = oneshot::channel();
        let task = tokio::spawn(async move {
            apikit_rs::axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = cancelled.await;
                })
                .await
        });
        Self {
            address,
            stop: Some(stop),
            task: Some(task),
        }
    }

    async fn shutdown(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(2), self.task.as_mut().unwrap())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        self.task.take();
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[tokio::test]
async fn accepted_event_delivers_signed_webhook_before_managed_http_resource_stops() {
    let provider: Arc<dyn SecretProvider> = Arc::new(FixtureSecrets);
    let references = vec![SecretRef::parse("fixture:webhook").unwrap()];
    let policy = WebhookPolicy {
        max_body_bytes: 4096,
        ..WebhookPolicy::default()
    };
    let signer = WebhookSigner::new(provider.clone(), references.clone(), policy.clone()).unwrap();
    let verifier = WebhookVerifier::new(
        WebhookScope::new("orders", "fixture-provider").unwrap(),
        provider,
        references,
        policy,
        InMemoryWebhookDedup::new(4, Duration::from_secs(600)).unwrap(),
    )
    .unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let receiver = Receiver::start(Router::new().route(
        "/orders",
        post({
            let effects = effects.clone();
            move |headers: HeaderMap, body: Bytes| {
                let verifier = verifier.clone();
                let effects = effects.clone();
                async move {
                    let verified = verifier
                        .verify(&headers, &body, &operation())
                        .await
                        .unwrap();
                    let event = verified.event::<OrderCreated>().unwrap();
                    assert_eq!(event.payload().number, 42);
                    assert!(event.principal().is_none());
                    effects.fetch_add(1, Ordering::SeqCst);
                    verified.complete();
                    StatusCode::NO_CONTENT
                }
            }
        }),
    ))
    .await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let retained_client = Arc::new(Mutex::new(None::<Arc<OutboundClient>>));
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<OrderCreated, _, _>(
            "deliver-order-webhook",
            EventHandlerPolicy::system().timeout(Duration::from_secs(5)),
            {
                let started = started.clone();
                let release = release.clone();
                let retained_client = retained_client.clone();
                move |event, context| {
                    let signer = signer.clone();
                    let started = started.clone();
                    let release = release.clone();
                    let retained_client = retained_client.clone();
                    async move {
                        let client = HTTP
                            .require(context.resources())
                            .map_err(|_| EventError::HandlerFailed)?;
                        *retained_client.lock().unwrap() = Some(client.clone());
                        started.notify_one();
                        let _permit = context
                            .operation()
                            .run(release.acquire())
                            .await?
                            .map_err(|_| EventError::HandlerFailed)?;
                        assert!(!client.snapshot().closed);
                        let sender = WebhookSender::new(
                            "orders",
                            client.as_ref().clone(),
                            signer,
                            "receiver",
                            "/orders",
                        )
                        .map_err(|_| EventError::HandlerFailed)?;
                        let delivery = WebhookDelivery::from_event(&event, 4096)
                            .map_err(|_| EventError::HandlerFailed)?;
                        let report = sender.send(&delivery, context.operation()).await;
                        if report.status != DeliveryStatus::Delivered {
                            return Err(EventError::HandlerFailed);
                        }
                        assert!(!client.snapshot().closed);
                        Ok(())
                    }
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let destination = Destination::private_service(
        "receiver",
        &format!("http://{}", receiver.address),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        4,
    )
    .unwrap();
    let running = Api::new("event to webhook integration")
        .resource_key(
            &HTTP,
            ManagedHttpClient::new(OutboundPolicy::default(), vec![destination]),
        )
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    let receipt = bus
        .publish(
            &operation(),
            EventEnvelope::new("fixture-orders", OrderCreated { number: 42 }).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(receipt.accepted_handlers, 1);
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .unwrap();
    // Admission is observable before processing; a receipt is not delivery proof.
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(bus.snapshot().pending, 1);
    let shutdown = running.shutdown();
    tokio::pin!(shutdown);
    tokio::select! {
        biased;
        result = &mut shutdown => panic!("shutdown completed before accepted delivery: {result:?}"),
        _ = tokio::task::yield_now() => (),
    }
    release.add_permits(1);
    tokio::time::timeout(Duration::from_secs(3), &mut shutdown)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    let snapshot = bus.snapshot();
    assert_eq!(snapshot.completed, 1);
    assert_eq!(snapshot.failed, 0);
    assert_eq!(snapshot.pending, 0);
    assert_eq!(snapshot.workers, 0);
    assert!(
        retained_client
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .snapshot()
            .closed
    );
    receiver.shutdown().await;
}
