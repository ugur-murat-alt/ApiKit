//! One real application: verified RPC -> bounded job -> event -> signed HTTP.
#![cfg(all(feature = "grpc", feature = "jobs", feature = "events-webhooks"))]

use apikit::{
    auth::{AuthorizationPolicy, Permission, TenantId},
    axum::{
        body::Bytes,
        http::{HeaderMap, StatusCode},
        routing::post,
        Router,
    },
    core::{
        CancellationToken, HealthPollingPolicy, OperationContext, Registry, Resource,
        ResourceError, ResourceKey,
    },
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, LocalEventBusBuilder,
    },
    grpc::{GrpcContext, GrpcStream},
    integrations::http::{Destination, ManagedHttpClient, OutboundClient, OutboundPolicy},
    jobs::{Job, JobConfig, JobFailure, JobPolicy, JobState, Jobs},
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    webhooks::{
        DeliveryStatus, InMemoryWebhookDedup, WebhookContract, WebhookDelivery, WebhookPolicy,
        WebhookScope, WebhookSender, WebhookSigner, WebhookVerifier,
    },
    Api, AppState, LifecycleConfig, PrincipalContext,
};
use async_trait::async_trait;
use quickstart::grpc_example::{
    authenticator, grpc_policy,
    proto::{
        pricing_client::PricingClient,
        pricing_server::{Pricing, PricingServer},
        ListQuotesRequest, QuoteReply, QuoteRequest, QuoteTotal,
    },
    PriceBookResource, PricingService, Quote, FILE_DESCRIPTOR_SET, PRICE_BOOK,
};
use serde::{Deserialize, Serialize};
use std::{
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{sync::Notify, sync::Semaphore, task::JoinHandle, time::Instant};
use tonic::{Code, Request, Response, Status, Streaming};

const WAIT: Duration = Duration::from_secs(5);
const TEST_KEY: &str = "disposable-composition-key-at-least-32-bytes";
const HTTP: ResourceKey<OutboundClient> = ResourceKey::new("composition-http");
const RECORDS: ResourceKey<AuthorizedRecords> = ResourceKey::new("authorized-quotes");
const NOTIFY_QUOTE: Job<u64, u64> = Job::new("quotes.notify");

struct FixtureSecrets;

#[async_trait]
impl SecretProvider for FixtureSecrets {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        match (reference.provider(), reference.key()) {
            ("env", "APIKIT_GRPC_KEY") => SecretValue::new(TEST_KEY.into()),
            // Public upstream test material; this owned peer has no live keys.
            ("fixture", "webhook") => {
                SecretValue::new("whsec_C2FVsBQIhrscChlQIMV+b5sSYspob7oD".into())
            }
            _ => Err(SecretError::Missing),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct QuoteCreated {
    total_minor: u64,
}

impl Event for QuoteCreated {
    const NAME: &'static str = "quotes.created";
    const VERSION: u32 = 1;
}

struct AuthorizedQuote {
    principal: PrincipalContext,
    quote: Quote,
}

/// One bounded authoritative application record. The job carries only its key,
/// never serialized grants or an identity reconstructed from user input.
#[derive(Clone, Default)]
struct AuthorizedRecords {
    pending: Arc<Mutex<Option<AuthorizedQuote>>>,
    admitted: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
}

#[async_trait]
impl Resource for AuthorizedRecords {
    type Handle = Self;

    async fn start(&self, _: &Registry) -> Result<Self, ResourceError> {
        Ok(self.clone())
    }

    async fn stop(&self, _: Arc<Self>) -> Result<(), ResourceError> {
        self.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn health(&self, _: Arc<Self>) -> Result<Option<()>, ResourceError> {
        Ok(Some(()))
    }
}

#[derive(Clone)]
struct ComposedPricing;

#[tonic::async_trait]
impl Pricing for ComposedPricing {
    async fn get_quote(
        &self,
        request: Request<QuoteRequest>,
    ) -> Result<Response<QuoteReply>, Status> {
        let context = GrpcContext::from_request(&request)?;
        let principal = context
            .principal()
            .cloned()
            .ok_or_else(|| Status::unauthenticated("authentication_required"))?;
        let book = PRICE_BOOK
            .require(context.state().resources())
            .map_err(|_| Status::unavailable("price_book_unavailable"))?;
        let request = request.into_inner();
        // Authoritative tenant/object authorization precedes every side effect.
        let quote = book.quote(&principal, &request.product_id, request.quantity)?;
        let records = RECORDS
            .require(context.state().resources())
            .map_err(|_| Status::unavailable("records_unavailable"))?;
        {
            let mut pending = records.pending.lock().unwrap();
            if pending.is_some() {
                return Err(Status::resource_exhausted("record_capacity"));
            }
            *pending = Some(AuthorizedQuote {
                principal,
                quote: quote.clone(),
            });
        }
        let queue = context
            .state()
            .jobs()
            .ok_or_else(|| Status::unavailable("jobs_unavailable"))?;
        let handle = match queue.submit(NOTIFY_QUOTE, 1) {
            Ok(handle) => handle,
            Err(_) => {
                let _ = records.pending.lock().unwrap().take();
                return Err(Status::resource_exhausted("job_admission"));
            }
        };
        records.admitted.fetch_add(1, Ordering::SeqCst);
        let snapshot = context
            .run(async {
                handle
                    .wait(WAIT)
                    .await
                    .map_err(|_| Status::deadline_exceeded("job_observer_timeout"))
            })
            .await?;
        if snapshot.state != JobState::Succeeded {
            return Err(Status::aborted("notification_job_incomplete"));
        }
        Ok(Response::new(quote.into()))
    }

    type ListQuotesStream = GrpcStream<QuoteReply>;

    async fn list_quotes(
        &self,
        request: Request<ListQuotesRequest>,
    ) -> Result<Response<Self::ListQuotesStream>, Status> {
        PricingService.list_quotes(request).await
    }

    async fn sum_quotes(
        &self,
        request: Request<Streaming<QuoteRequest>>,
    ) -> Result<Response<QuoteTotal>, Status> {
        PricingService.sum_quotes(request).await
    }

    type ExchangeQuotesStream = GrpcStream<QuoteReply>;

    async fn exchange_quotes(
        &self,
        request: Request<Streaming<QuoteRequest>>,
    ) -> Result<Response<Self::ExchangeQuotesStream>, Status> {
        PricingService.exchange_quotes(request).await
    }
}

fn operation() -> OperationContext {
    OperationContext::new(Instant::now() + WAIT, CancellationToken::new())
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .expect("owned composition fixture exceeded its deadline")
}

fn authenticated<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request
        .metadata_mut()
        .insert("x-api-key", TEST_KEY.parse().unwrap());
    request
}

fn quote(product: &str) -> QuoteRequest {
    QuoteRequest {
        product_id: product.into(),
        quantity: 2,
    }
}

/// An independently owned test peer, not an extra application lifecycle.
struct Receiver {
    address: SocketAddr,
    stop: CancellationToken,
    task: Option<JoinHandle<std::io::Result<()>>>,
}

impl Receiver {
    async fn start(router: Router) -> Self {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let signal = stop.clone();
        let task = tokio::spawn(async move {
            apikit::axum::serve(listener, router)
                .with_graceful_shutdown(signal.cancelled_owned())
                .await
        });
        Self {
            address,
            stop,
            task: Some(task),
        }
    }

    async fn close(mut self) {
        self.stop.cancel();
        within(self.task.take().unwrap()).await.unwrap().unwrap();
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[tokio::test]
async fn verified_grpc_job_event_webhook_share_capacity_identity_and_shutdown() {
    let tenant = TenantId::new("tenant-a").unwrap();
    let provider: Arc<dyn SecretProvider> = Arc::new(FixtureSecrets);
    let references = vec![SecretRef::parse("fixture:webhook").unwrap()];
    let webhook_policy = WebhookPolicy {
        max_body_bytes: 4096,
        ..WebhookPolicy::default()
    };
    let webhook_contract = WebhookContract::outbound("quotes", &webhook_policy, false).unwrap();
    let signer =
        WebhookSigner::new(provider.clone(), references.clone(), webhook_policy.clone()).unwrap();
    let verifier = WebhookVerifier::new(
        WebhookScope::new("quotes", "fixture-key-namespace")
            .unwrap()
            .tenant(tenant.clone()),
        provider.clone(),
        references,
        webhook_policy,
        InMemoryWebhookDedup::new(4, Duration::from_secs(600)).unwrap(),
    )
    .unwrap();
    let effects = Arc::new(AtomicUsize::new(0));
    let receiver = Receiver::start(Router::new().route(
        "/quotes",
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
                    let event = verified.event::<QuoteCreated>().unwrap();
                    assert_eq!(event.payload().total_minor, 2500);
                    assert_eq!(event.tenant(), Some("tenant-a"));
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
    let other_tenant = Arc::new(AtomicUsize::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<QuoteCreated, _, _>(
            "deliver-quote",
            EventHandlerPolicy::default()
                .timeout(WAIT)
                .authenticated(
                    AuthorizationPolicy::authenticated()
                        .require_permission(Permission::new("quotes:read").unwrap()),
                )
                .tenant(tenant),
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
                        assert_eq!(
                            context.principal().unwrap().tenant().unwrap().as_str(),
                            "tenant-a"
                        );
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
                            "quotes",
                            client.as_ref().clone(),
                            signer,
                            "receiver",
                            "/quotes",
                        )
                        .map_err(|_| EventError::HandlerFailed)?;
                        let delivery = WebhookDelivery::from_event(&event, 4096)
                            .map_err(|_| EventError::HandlerFailed)?;
                        let result = sender.send(&delivery, context.operation()).await;
                        if result.status != DeliveryStatus::Delivered {
                            return Err(EventError::HandlerFailed);
                        }
                        assert!(!client.snapshot().closed);
                        Ok(())
                    }
                }
            },
        )
        .unwrap()
        .subscribe::<QuoteCreated, _, _>(
            "other-tenant",
            EventHandlerPolicy::default().tenant(TenantId::new("tenant-b").unwrap()),
            {
                let other_tenant = other_tenant.clone();
                move |_, _| {
                    other_tenant.fetch_add(1, Ordering::SeqCst);
                    async { Ok(()) }
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let jobs = Jobs::new(JobConfig {
        workers: 1,
        queue_capacity: 1,
        ..JobConfig::default()
    })
    .register(NOTIFY_QUOTE, JobPolicy::default(), {
        let bus = bus.clone();
        move |context, key| {
            let bus = bus.clone();
            async move {
                if key != 1 {
                    return Err(JobFailure::Permanent);
                }
                let records = RECORDS
                    .require(context.resources())
                    .map_err(|_| JobFailure::Permanent)?;
                let record = records
                    .pending
                    .lock()
                    .unwrap()
                    .take()
                    .ok_or(JobFailure::Permanent)?;
                // Reload domain policy from the authoritative resource. A job
                // input key alone never authenticates or grants tenant access.
                let book = PRICE_BOOK
                    .require(context.resources())
                    .map_err(|_| JobFailure::Permanent)?;
                let quote = book
                    .quote(
                        &record.principal,
                        &record.quote.product_id,
                        record.quote.quantity,
                    )
                    .map_err(|_| JobFailure::Permanent)?;
                let event = EventEnvelope::new(
                    "verified-quote",
                    QuoteCreated {
                        total_minor: quote.total_minor,
                    },
                )
                .and_then(|event| event.with_principal(&record.principal))
                .map_err(|_| JobFailure::Permanent)?;
                let accepted = bus
                    .publish(context.operation(), event)
                    .await
                    .map_err(|_| JobFailure::Permanent)?;
                if accepted.accepted_handlers != 1 {
                    return Err(JobFailure::Permanent);
                }
                Ok(quote.total_minor)
            }
        }
    });
    let records = AuthorizedRecords::default();
    let destination = Destination::private_service(
        "receiver",
        &format!("http://{}", receiver.address),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        2,
    )
    .unwrap();
    let api = Api::new("composed-capabilities")
        .lifecycle(LifecycleConfig {
            // One job worker + two event consumers + the existing health task.
            max_background_tasks: 4,
            ..LifecycleConfig::default()
        })
        .health_polling(HealthPollingPolicy::default())
        .authenticator(authenticator(provider))
        .resource_key(&PRICE_BOOK, PriceBookResource)
        .resource_key(&RECORDS, records.clone())
        .resource_key(
            &HTTP,
            ManagedHttpClient::new(OutboundPolicy::default(), vec![destination]),
        )
        .jobs(jobs)
        .events(bus.clone())
        .webhook(webhook_contract)
        .grpc_service(apikit::grpc_service!(
            FILE_DESCRIPTOR_SET,
            grpc_policy(),
            |_state: AppState| PricingServer::new(ComposedPricing)
        ))
        .unwrap();
    let inventory = api.inventory().unwrap();
    assert_eq!(inventory["jobs"][0]["name"], "quotes.notify");
    assert!(inventory["events"].is_object());
    assert_eq!(inventory["webhooks"][0]["name"], "quotes");
    assert_eq!(inventory["executed"], false);
    assert_eq!(records.admitted.load(Ordering::SeqCst), 0);
    let running = api.build().await.unwrap();
    let queue = running.jobs().unwrap().clone();
    let tasks = running.tasks().clone();
    assert_eq!(tasks.report().unfinished, 4);
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(running.serve_listener_with_shutdown(listener, shutdown.clone()));
    let mut client = within(PricingClient::connect(format!("http://{address}")))
        .await
        .unwrap();
    assert_eq!(
        within(client.get_quote(Request::new(quote("coffee"))))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let mut cross_tenant = authenticated(quote("private"));
    cross_tenant
        .metadata_mut()
        .insert("x-tenant-id", "tenant-b".parse().unwrap());
    assert_eq!(
        within(client.get_quote(cross_tenant))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(queue.snapshot().accepted, 0);
    assert_eq!(records.admitted.load(Ordering::SeqCst), 0);
    assert_eq!(
        within(client.list_quotes(authenticated(ListQuotesRequest { quantity: 1 })))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted,
        "native producers must use the same full supervisor"
    );
    let response = within(client.get_quote(authenticated(quote("coffee"))))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(response.total_minor, 2500);
    within(started.notified()).await;
    assert_eq!(queue.snapshot().completed, 1);
    assert_eq!(bus.snapshot().pending, 1);
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(other_tenant.load(Ordering::SeqCst), 0);
    drop(client);
    shutdown.cancel();
    within(async {
        while !queue.snapshot().closed {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(!records.stopped.load(Ordering::SeqCst));
    release.add_permits(1);
    within(server).await.unwrap().unwrap();
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    assert_eq!(bus.snapshot().completed, 1);
    assert_eq!(bus.snapshot().pending, 0);
    assert_eq!(bus.snapshot().failed, 0);
    assert_eq!(bus.snapshot().cancelled, 0);
    assert_eq!(other_tenant.load(Ordering::SeqCst), 0);
    assert_eq!(tasks.report().unfinished, 0);
    assert!(records.stopped.load(Ordering::SeqCst));
    assert!(
        retained_client
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .snapshot()
            .closed
    );
    receiver.close().await;
}
