//! A disposable loopback fixture demonstrating signed delivery and deduplication.
//! Run: cargo run -p quickstart --example webhook_delivery --features events-webhooks
//! The published fixture key and pinned HTTP loopback are for this isolated
//! demonstration only. Production uses SecretProvider + Destination::https.

use apikit::{
    axum::{
        body::Bytes,
        http::{HeaderMap, StatusCode},
        routing::post,
        Router,
    },
    core::{
        events::{Event, EventEnvelope},
        resilience::{DependencyPolicy, ResilienceManager, RetryPolicy},
        secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
        CancellationToken, OperationContext, Registry, Resource, TaskFailure,
    },
    integrations::http::{Destination, ManagedHttpClient, OutboundPolicy, RetryOn},
    webhooks::{
        DeliveryStatus, InMemoryWebhookDedup, WebhookContract, WebhookDelivery, WebhookError,
        WebhookPolicy, WebhookScope, WebhookSender, WebhookSigner, WebhookVerifier,
    },
    Api,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::time::Instant;

struct FixtureSecrets;

#[async_trait]
impl SecretProvider for FixtureSecrets {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.provider() != "fixture" || reference.key() != "webhook" {
            return Err(SecretError::Missing);
        }
        // Public upstream conformance material. This example never contacts a
        // real receiver, reads production data or installs a persistent key.
        SecretValue::new("whsec_C2FVsBQIhrscChlQIMV+b5sSYspob7oD".into())
    }
}

#[derive(Serialize, Deserialize)]
struct OrderCreated {
    order_id: u64,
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

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let secrets: Arc<dyn SecretProvider> = Arc::new(FixtureSecrets);
    let policy = WebhookPolicy::default();
    let references = vec![SecretRef::parse("fixture:webhook")?];
    let signer = WebhookSigner::new(secrets.clone(), references.clone(), policy.clone())?;
    let verifier = WebhookVerifier::new(
        WebhookScope::new("orders-receiver", "fixture-provider")?,
        secrets,
        references,
        policy.clone(),
        InMemoryWebhookDedup::new(16, Duration::from_secs(600))?,
    )?;
    let api = Api::new("Disposable signed webhook fixture")
        .isolated_test_environment(true)
        .webhook(verifier.contract())
        .webhook(WebhookContract::outbound("orders-sender", &policy, true)?);
    let running = api.build().await?;
    let attempts = Arc::new(AtomicUsize::new(0));
    let effects = Arc::new(AtomicUsize::new(0));
    let receiver = Router::new().route(
        "/hooks/orders",
        post({
            let attempts = attempts.clone();
            let effects = effects.clone();
            move |headers: HeaderMap, body: Bytes| {
                let verifier = verifier.clone();
                let attempts = attempts.clone();
                let effects = effects.clone();
                async move {
                    let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                    match verifier.verify(&headers, &body, &operation()).await {
                        Ok(verified) => {
                            let Ok(event) = verified.event::<OrderCreated>() else {
                                return StatusCode::BAD_REQUEST;
                            };
                            if event.payload().order_id != 42 {
                                return StatusCode::BAD_REQUEST;
                            }
                            // Deliberately fail before the business effect, once.
                            if attempt == 0 {
                                return StatusCode::SERVICE_UNAVAILABLE;
                            }
                            effects.fetch_add(1, Ordering::SeqCst);
                            verified.complete();
                            StatusCode::NO_CONTENT
                        }
                        Err(WebhookError::Duplicate) => StatusCode::NO_CONTENT,
                        Err(WebhookError::InFlight) => StatusCode::CONFLICT,
                        Err(_) => StatusCode::UNAUTHORIZED,
                    }
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let address = listener.local_addr()?;
    running
        .tasks()
        .spawn_named("webhook.fixture.receiver", |cancellation| async move {
            apikit::axum::serve(listener, receiver)
                .with_graceful_shutdown(cancellation.cancelled_owned())
                .await
                .map_err(|_| TaskFailure)
        })?;
    let manager = ResilienceManager::new(BTreeMap::from([(
        "orders-receiver".into(),
        DependencyPolicy {
            retry: RetryPolicy {
                max_attempts: 3,
                initial_backoff_ms: 5,
                max_backoff_ms: 10,
            },
            ..DependencyPolicy::default()
        },
    )]))?;
    let destination = Destination::private_service(
        "orders-receiver",
        &format!("http://{address}"),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        4,
    )?
    .resilience("orders-receiver", RetryOn::TransportAndGateway)?;
    let resource = ManagedHttpClient::new(OutboundPolicy::default(), vec![destination])
        .resilience(manager.clone());
    let client = resource.start(&Registry::default()).await?;
    let sender = WebhookSender::new(
        "orders-sender",
        client.clone(),
        signer,
        "orders-receiver",
        "/hooks/orders",
    )?
    .repeatable_delivery();
    let event = EventEnvelope::new("fixture-orders", OrderCreated { order_id: 42 })?;
    let delivery = WebhookDelivery::from_event(&event, policy.max_body_bytes)?;
    let first = sender.send(&delivery, &operation()).await;
    let duplicate = sender.send(&delivery, &operation()).await;
    // Explicitly join the existing app supervisor before stopping dependencies.
    let shutdown = running.shutdown().await;
    client.close_and_drain().await;
    manager.close();
    shutdown?;
    let effect_count = effects.load(Ordering::SeqCst);
    let attempt_count = attempts.load(Ordering::SeqCst);
    let ok = first.status == DeliveryStatus::Delivered
        && duplicate.status == DeliveryStatus::Delivered
        && effect_count == 1
        && attempt_count == 3;
    println!(
        "{}",
        serde_json::json!({
            "ok": ok, "first": first, "duplicate": duplicate,
            "receiver_attempts": attempt_count, "business_effects": effect_count,
            "deduplication": "process-local", "durable_delivery": false
        })
    );
    if !ok {
        return Err(std::io::Error::other("webhook fixture acceptance failed").into());
    }
    Ok(())
}
