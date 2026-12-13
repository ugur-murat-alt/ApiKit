//! Native HTTP/2 acceptance against owned loopback listeners and real generated clients.
#![cfg(feature = "grpc")]

use apikit::{
    axum::{
        body::{to_bytes, Body},
        http::Request as HttpRequest,
        Router,
    },
    core::{
        metrics::{Metrics, OperationOutcome},
        CancellationToken, Registry, Resource, ResourceError, ResourceKey,
    },
    grpc::{GrpcContext, GrpcSender, GrpcServicePolicy, GrpcStream},
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Access, Api, AppError, AppState, AppTasks, Config, LifecycleConfig, RoutePolicy, TraceContext,
};
use async_trait::async_trait;
use futures_util::{stream, Stream};
use quickstart::grpc_example::{
    authenticator, factory_with_auth, grpc_policy,
    proto::{
        pricing_client::PricingClient,
        pricing_server::{Pricing, PricingServer},
        ListQuotesRequest, QuoteReply, QuoteRequest, QuoteTotal,
    },
    PricingService, FILE_DESCRIPTOR_SET,
};
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{mpsc, Notify},
    task::JoinHandle,
};
use tonic::{
    transport::{Channel, Endpoint},
    Code, Request, Response, Status, Streaming,
};
use tower::ServiceExt;

#[cfg(unix)]
#[path = "../../../crates/apikit/tests/support/tls_proxy.rs"]
mod tls_proxy;

const TEST_KEY: &str = "disposable-grpc-test-key-at-least-32-bytes";

struct TestSecrets;

#[async_trait]
impl SecretProvider for TestSecrets {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.provider() != "env" || reference.key() != "APIKIT_GRPC_KEY" {
            return Err(SecretError::Missing);
        }
        SecretValue::new(TEST_KEY.to_owned())
    }
}

fn api() -> Api {
    factory_with_auth(authenticator(Arc::new(TestSecrets)), grpc_policy())
}

#[test]
fn discovery_keeps_http_and_grpc_distinct_and_resolves_shared_named_policy() {
    let path = "/apikit.examples.pricing.v1.Pricing/GetQuote";
    let api = factory_with_auth(
        authenticator(Arc::new(TestSecrets)),
        grpc_policy().profile("rpc"),
    )
    .policy(
        "rpc",
        apikit::PolicyProfile::new(
            Access::Permission("quotes:read".into()),
            Duration::from_secs(2),
            4,
        ),
    )
    .route(
        apikit::Endpoint::new(apikit::HttpMethod::Get, path, Access::Public, 200),
        || async { "REST" },
    );
    let inventory = api.inventory().unwrap();
    let endpoints = inventory["endpoints"].as_array().unwrap();
    let http = endpoints
        .iter()
        .find(|e| e["path"] == path && e["method"] == "GET")
        .unwrap();
    let rpc = endpoints
        .iter()
        .find(|e| e["path"] == path && e["method"] == "POST")
        .unwrap();
    assert!(http.get("transport").is_none());
    assert_eq!(rpc["transport"], "grpc");
    assert!(inventory["openapi"]["paths"][path].get("get").is_some());
    assert!(inventory["openapi"]["paths"][path].get("post").is_none());
    let policies = inventory["policies"]["endpoints"].as_array().unwrap();
    let policy = policies
        .iter()
        .find(|p| p["path"] == path && p["method"] == "POST")
        .unwrap();
    assert_eq!(policy["profile"], "rpc");
    assert_eq!(policy["capacity"]["profile"], 4);
    assert_eq!(policy["timeout_ms"], 2000);
    assert_eq!(policy["max_body_bytes"], serde_json::Value::Null);
    assert_eq!(policy["max_decoding_message_bytes"], 64 * 1024);
}

fn quote_request(product_id: &str, quantity: u32) -> QuoteRequest {
    QuoteRequest {
        product_id: product_id.into(),
        quantity,
    }
}

fn request<T>(message: T) -> Request<T> {
    let mut request = Request::new(message);
    request
        .metadata_mut()
        .insert("x-api-key", TEST_KEY.parse().unwrap());
    request
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), future)
        .await
        .expect("owned gRPC fixture must complete within its test budget")
}

fn channel_stream<T: Send + 'static>(
    receiver: mpsc::Receiver<T>,
) -> impl Stream<Item = T> + Send + 'static {
    stream::unfold(receiver, |mut receiver| async move {
        receiver.recv().await.map(|item| (item, receiver))
    })
}

struct Server {
    #[cfg(unix)]
    address: std::net::SocketAddr,
    router: Router,
    tasks: AppTasks,
    shutdown: CancellationToken,
    task: JoinHandle<Result<(), AppError>>,
}

impl Server {
    async fn start(api: Api) -> (PricingClient<Channel>, Self) {
        Self::start_with_client_timeout(api, None).await
    }

    async fn start_with_client_timeout(
        api: Api,
        timeout: Option<Duration>,
    ) -> (PricingClient<Channel>, Self) {
        let running = api.build().await.unwrap();
        let router = running.router();
        let tasks = running.tasks().clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let signal = shutdown.clone();
        let task = tokio::spawn(running.serve_listener_with_shutdown(listener, signal));
        let mut endpoint = Endpoint::from_shared(format!("http://{address}"))
            .unwrap()
            .connect_timeout(Duration::from_secs(2));
        if let Some(timeout) = timeout {
            endpoint = endpoint.timeout(timeout);
        }
        let channel = within(endpoint.connect()).await.unwrap();
        (
            PricingClient::new(channel),
            Self {
                #[cfg(unix)]
                address,
                router,
                tasks,
                shutdown,
                task,
            },
        )
    }

    async fn close(self) {
        drop(self.router);
        self.shutdown.cancel();
        within(self.task).await.unwrap().unwrap();
        assert_eq!(self.tasks.report().unfinished, 0);
    }
}

#[tokio::test]
async fn all_four_native_rpc_shapes_and_rest_use_the_same_pricing_resource() {
    let (mut client, server) = Server::start(api()).await;
    let quote = within(client.get_quote(request(quote_request("coffee", 2))))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        (quote.quantity, quote.unit_price_minor, quote.total_minor),
        (2, 1250, 2500)
    );

    let rest = server
        .router
        .clone()
        .oneshot(
            HttpRequest::builder()
                .uri("/v1/quotes/coffee?quantity=2")
                .header("x-api-key", TEST_KEY)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rest.status(), 200);
    let rest: quickstart::grpc_example::Quote =
        serde_json::from_slice(&to_bytes(rest.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(QuoteReply::from(rest), quote);

    let mut listed = within(client.list_quotes(request(ListQuotesRequest { quantity: 2 })))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(within(listed.message()).await.unwrap().unwrap(), quote);
    let tea = within(listed.message()).await.unwrap().unwrap();
    assert_eq!((tea.product_id.as_str(), tea.total_minor), ("tea", 1400));
    assert!(within(listed.message()).await.unwrap().is_none());

    let total = within(client.sum_quotes(request(stream::iter([
        quote_request("coffee", 2),
        quote_request("tea", 3),
    ]))))
    .await
    .unwrap()
    .into_inner();
    assert_eq!(
        total,
        QuoteTotal {
            count: 2,
            total_minor: 4600
        }
    );

    // An answer is observable before half-closing input: this is bidirectional,
    // not a buffered client-streaming implementation wearing a streaming type.
    let (sender, receiver) = mpsc::channel(1);
    sender.send(quote_request("coffee", 2)).await.unwrap();
    let mut exchange = within(client.exchange_quotes(request(channel_stream(receiver))))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(within(exchange.message()).await.unwrap().unwrap(), quote);
    sender.send(quote_request("tea", 3)).await.unwrap();
    assert_eq!(
        within(exchange.message())
            .await
            .unwrap()
            .unwrap()
            .total_minor,
        2100
    );
    drop(sender);
    assert!(within(exchange.message()).await.unwrap().is_none());
    drop((listed, exchange, client));
    server.close().await;
}

#[tokio::test]
async fn metadata_authentication_and_domain_tenant_policy_fail_closed() {
    let (mut client, server) = Server::start(api()).await;
    assert_eq!(
        within(client.get_quote(quote_request("coffee", 1)))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    let mut repeated = request(quote_request("coffee", 1));
    repeated
        .metadata_mut()
        .append("x-api-key", TEST_KEY.parse().unwrap());
    assert_eq!(
        within(client.get_quote(repeated)).await.unwrap_err().code(),
        Code::Unauthenticated
    );

    let mut forged_tenant = request(quote_request("private", 1));
    forged_tenant
        .metadata_mut()
        .insert("x-tenant-id", "tenant-b".parse().unwrap());
    let denied = within(client.get_quote(forged_tenant)).await.unwrap_err();
    assert_eq!(denied.code(), Code::PermissionDenied);
    assert!(!denied.message().contains(TEST_KEY));
    assert!(!denied.message().contains("tenant-b"));

    let invalid = within(client.get_quote(request(quote_request("coffee", 0))))
        .await
        .unwrap_err();
    assert_eq!(invalid.code(), Code::InvalidArgument);
    assert_eq!(
        within(client.get_quote(request(quote_request("missing", 1))))
            .await
            .unwrap_err()
            .code(),
        Code::NotFound
    );

    let denied_sum = within(client.sum_quotes(request(stream::iter([
        quote_request("coffee", 1),
        quote_request("private", 1),
    ]))))
    .await
    .unwrap_err();
    assert_eq!(denied_sum.code(), Code::PermissionDenied);

    let mut exchange = within(client.exchange_quotes(request(stream::iter([
        quote_request("coffee", 1),
        quote_request("private", 1),
    ]))))
    .await
    .unwrap()
    .into_inner();
    assert_eq!(
        within(exchange.message())
            .await
            .unwrap()
            .unwrap()
            .total_minor,
        1250
    );
    assert_eq!(
        within(exchange.message()).await.unwrap_err().code(),
        Code::PermissionDenied
    );
    drop((exchange, client));
    server.close().await;
}

#[tokio::test]
async fn native_client_timeout_cancels_pending_input_and_releases_request_capacity() {
    let metrics = Metrics::new(64).unwrap();
    let (mut client, server) = Server::start_with_client_timeout(
        api().metrics(metrics.clone()).config(Config {
            max_concurrent_requests: 1,
            ..Config::default()
        }),
        Some(Duration::from_millis(60)),
    )
    .await;
    // Endpoint::timeout is strictly client-local and does not send grpc-timeout.
    // Tonic maps its TimeoutExpired to Cancelled. Request::set_timeout instead
    // starts both client and server timers, whose race cannot prove a server
    // DeadlineExceeded result. The separate server deadline tests retain that
    // exact assertion, including the post-headers streaming deadline path.
    let pending = request(stream::pending::<QuoteRequest>());
    assert_eq!(
        within(client.sum_quotes(pending)).await.unwrap_err().code(),
        Code::Cancelled
    );
    wait_for_inactive(&metrics).await;
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 1))))
            .await
            .unwrap()
            .into_inner()
            .total_minor,
        1250
    );
    drop(client);
    server.close().await;
}

/// A test-only lifetime restriction applied after real API-key verification.
/// Starting the short lifetime at verification keeps server setup time out of
/// the fixture's expiration budget; each active RPC retains its original value.
struct ExpiringAuthenticator(apikit::auth::api_key::ApiKeyAuthenticator);

#[async_trait]
impl apikit::Authenticator for ExpiringAuthenticator {
    async fn authenticate(
        &self,
        headers: &apikit::axum::http::HeaderMap,
        context: &apikit::core::OperationContext,
    ) -> Result<apikit::PrincipalContext, apikit::AuthenticationError> {
        let principal = apikit::Authenticator::authenticate(&self.0, headers, context).await?;
        apikit::PrincipalContext::from_verified(
            principal.identity().clone(),
            principal.tenant().cloned(),
            principal.roles().iter().cloned(),
            principal.permissions().iter().cloned(),
            principal.authentication_method(),
            Some(std::time::SystemTime::now() + Duration::from_millis(250)),
        )
        .map_err(|_| apikit::AuthenticationError::InvalidConfiguration)
    }

    fn security_scheme(&self) -> apikit::SecurityScheme {
        apikit::Authenticator::security_scheme(&self.0)
    }

    fn check(&self) -> Result<(), AppError> {
        apikit::Authenticator::check(&self.0)
    }
}

#[tokio::test]
async fn credential_expiry_ends_pending_rpc_and_open_stream_without_renewing_identity() {
    let metrics = Metrics::new(64).unwrap();
    let api = factory_with_auth(
        ExpiringAuthenticator(authenticator(Arc::new(TestSecrets))),
        grpc_policy(),
    )
    .config(Config {
        max_concurrent_requests: 1,
        ..Config::default()
    })
    .metrics(metrics.clone());
    let (mut client, server) = Server::start(api).await;

    // Expiration before response headers must interrupt an awaiting handler.
    assert_eq!(
        within(client.sum_quotes(request(stream::pending::<QuoteRequest>())))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    wait_for_inactive(&metrics).await;

    // Expiration after response headers must become a native trailing status,
    // cancel the supervised producer and release the same global request slot.
    let (sender, receiver) = mpsc::channel(1);
    sender.send(quote_request("coffee", 1)).await.unwrap();
    let mut held = within(client.exchange_quotes(request(channel_stream(receiver))))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        within(held.message()).await.unwrap().unwrap().total_minor,
        1250
    );
    assert_eq!(
        within(held.message()).await.unwrap_err().code(),
        Code::Unauthenticated
    );
    drop((sender, held));
    within(async {
        while server.tasks.report().unfinished != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    wait_for_inactive(&metrics).await;
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 1))))
            .await
            .unwrap()
            .into_inner()
            .total_minor,
        1250
    );
    drop(client);
    server.close().await;
}

#[tokio::test]
async fn a_client_cannot_extend_the_application_deadline() {
    let (mut client, server) = Server::start(api().config(Config {
        request_timeout: Duration::from_millis(60),
        ..Config::default()
    }))
    .await;
    let mut pending = request(stream::pending::<QuoteRequest>());
    pending.set_timeout(Duration::from_secs(20));
    assert_eq!(
        within(client.sum_quotes(pending)).await.unwrap_err().code(),
        Code::DeadlineExceeded
    );
    drop(client);
    server.close().await;
}

#[tokio::test]
async fn streaming_deadline_is_native_and_the_owned_producer_settles() {
    let (mut client, server) = Server::start(api()).await;
    let mut pending = request(stream::pending::<QuoteRequest>());
    pending.set_timeout(Duration::from_millis(80));
    let mut stream = within(client.exchange_quotes(pending))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        within(stream.message()).await.unwrap_err().code(),
        Code::DeadlineExceeded
    );
    within(async {
        while server.tasks.report().unfinished != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let report = server.tasks.report();
    assert_eq!(
        report.timed_out + report.cancelled + report.failed + report.panicked,
        0
    );
    drop((stream, client));
    server.close().await;
}

async fn wait_for_inactive(metrics: &Metrics) {
    within(async {
        while metrics
            .snapshot()
            .operations
            .iter()
            .any(|operation| operation.active != 0)
        {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

#[tokio::test]
async fn streaming_holds_shared_capacity_and_disconnect_releases_it_and_its_producer() {
    let metrics = Metrics::new(64).unwrap();
    let (mut client, server) = Server::start(api().metrics(metrics.clone()).config(Config {
        max_concurrent_requests: 1,
        ..Config::default()
    }))
    .await;
    let (sender, receiver) = mpsc::channel(1);
    sender.send(quote_request("coffee", 1)).await.unwrap();
    let mut held = within(client.exchange_quotes(request(channel_stream(receiver))))
        .await
        .unwrap()
        .into_inner();
    assert!(within(held.message()).await.unwrap().is_some());
    assert_eq!(server.tasks.report().unfinished, 1);
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 1))))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    drop(held);
    drop(sender);
    within(async {
        while server.tasks.report().unfinished != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    wait_for_inactive(&metrics).await;
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 1))))
            .await
            .unwrap()
            .into_inner()
            .total_minor,
        1250
    );
    drop(client);
    server.close().await;
}

#[tokio::test]
async fn exhausted_application_task_capacity_rejects_streaming_and_remains_reusable() {
    let (mut client, server) = Server::start(api().lifecycle(LifecycleConfig {
        max_background_tasks: 1,
        ..LifecycleConfig::default()
    }))
    .await;
    let (release, wait) = tokio::sync::oneshot::channel();
    server
        .tasks
        .spawn_named("grpc-fixture-capacity", |_| async move {
            wait.await.unwrap();
            Ok(())
        })
        .unwrap();
    assert_eq!(
        within(client.list_quotes(request(ListQuotesRequest { quantity: 1 })))
            .await
            .unwrap_err()
            .code(),
        Code::ResourceExhausted
    );
    release.send(()).unwrap();
    within(async {
        while server.tasks.report().unfinished != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let mut stream = within(client.list_quotes(request(ListQuotesRequest { quantity: 1 })))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        within(stream.message()).await.unwrap().unwrap().total_minor,
        1250
    );
    assert_eq!(
        within(stream.message()).await.unwrap().unwrap().total_minor,
        700
    );
    assert!(within(stream.message()).await.unwrap().is_none());
    drop((stream, client));
    server.close().await;
}

#[tokio::test]
async fn generated_server_enforces_native_inbound_and_outbound_message_limits() {
    let policy = grpc_policy().message_limits(128, 128);
    let (mut client, server) = Server::start(factory_with_auth(
        authenticator(Arc::new(TestSecrets)),
        policy,
    ))
    .await;
    let oversized = quote_request(&"x".repeat(256), 1);
    // Tonic's native protobuf-size contract is OutOfRange (not HTTP 413).
    assert_eq!(
        within(client.get_quote(request(oversized)))
            .await
            .unwrap_err()
            .code(),
        Code::OutOfRange
    );
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 1))))
            .await
            .unwrap()
            .into_inner()
            .total_minor,
        1250
    );
    drop(client);
    server.close().await;

    let policy = grpc_policy().message_limits(128, 8);
    let (mut client, server) = Server::start(factory_with_auth(
        authenticator(Arc::new(TestSecrets)),
        policy,
    ))
    .await;
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 1))))
            .await
            .unwrap_err()
            .code(),
        Code::OutOfRange
    );
    drop(client);
    server.close().await;
}

#[tokio::test]
async fn native_status_and_validated_trace_metadata_drive_bounded_observability() {
    let metrics = Metrics::new(64).unwrap();
    let (mut client, server) = Server::start(api().metrics(metrics.clone())).await;
    let parent = TraceContext::parse(
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        None,
    )
    .unwrap();
    let mut traced = request(quote_request("coffee", 1));
    traced
        .metadata_mut()
        .insert("traceparent", parent.traceparent().parse().unwrap());
    traced.metadata_mut().insert(
        "x-request-id",
        "untrusted-private-correlation".parse().unwrap(),
    );
    let response = within(client.get_quote(traced)).await.unwrap();
    let emitted = TraceContext::parse(
        response
            .metadata()
            .get("traceparent")
            .unwrap()
            .to_str()
            .unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(emitted.trace_id(), parent.trace_id());
    assert_ne!(emitted.span_id(), parent.span_id());
    assert_ne!(
        response
            .metadata()
            .get("x-request-id")
            .unwrap()
            .to_str()
            .unwrap(),
        "untrusted-private-correlation"
    );
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 0))))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    wait_for_inactive(&metrics).await;
    let snapshot = metrics.snapshot();
    let unary = snapshot
        .operations
        .iter()
        .find(|operation| operation.name.contains("/GetQuote"))
        .unwrap();
    assert_eq!(unary.outcome_count(OperationOutcome::Success), 1);
    assert_eq!(unary.outcome_count(OperationOutcome::ClientError), 1);
    let serialized = serde_json::to_string(&snapshot).unwrap();
    for secret in [
        TEST_KEY,
        "untrusted-private-correlation",
        "coffee",
        "tenant-a",
    ] {
        assert!(!serialized.contains(secret));
    }
    drop(client);
    server.close().await;
}

#[test]
fn descriptor_and_policy_failures_are_static_and_cannot_publish_a_partial_service() {
    let invalid = Api::new("invalid descriptor").grpc_service(apikit::grpc_service!(
        b"not a protobuf descriptor",
        GrpcServicePolicy::new(Access::Public),
        |_: AppState| PricingServer::new(PricingService)
    ));
    assert!(invalid.is_err());
    let invalid = Api::new("invalid size").grpc_service(apikit::grpc_service!(
        FILE_DESCRIPTOR_SET,
        GrpcServicePolicy::new(Access::Public).message_limits(0, 1024),
        |_: AppState| PricingServer::new(PricingService)
    ));
    assert!(invalid.is_err());
    let invalid = Api::new("unknown method").grpc_service(apikit::grpc_service!(
        FILE_DESCRIPTOR_SET,
        GrpcServicePolicy::new(Access::Public).method(
            "MissingMethod",
            Access::Public,
            RoutePolicy::new()
        ),
        |_: AppState| PricingServer::new(PricingService)
    ));
    assert!(invalid.is_err());
}

#[derive(Default)]
struct Probe {
    entered: Notify,
    release: Notify,
    second_started: Notify,
    accepted: AtomicUsize,
    events: Mutex<Vec<&'static str>>,
    panic_on_stream: AtomicBool,
    escaped_sender: Mutex<Option<GrpcSender<QuoteReply>>>,
}

struct ProbeResource(Arc<Probe>);
const PROBE: ResourceKey<ProbeHandle> = ResourceKey::new("grpc-probe");
struct ProbeHandle(Arc<Probe>);
struct HandlerDrop(Arc<ProbeHandle>);

impl Drop for HandlerDrop {
    fn drop(&mut self) {
        self.0 .0.events.lock().unwrap().push("handler_dropped");
    }
}

#[async_trait]
impl Resource for ProbeResource {
    type Handle = ProbeHandle;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        Ok(ProbeHandle(self.0.clone()))
    }
    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        self.0.events.lock().unwrap().push("resource_stopped");
        Ok(())
    }
}

#[derive(Clone)]
struct ProbePricing(Arc<Probe>);

#[tonic::async_trait]
impl Pricing for ProbePricing {
    async fn get_quote(
        &self,
        request: Request<QuoteRequest>,
    ) -> Result<Response<QuoteReply>, Status> {
        let context = GrpcContext::from_request(&request)?;
        let handle = PROBE.get(context.state().resources()).unwrap();
        let _guard = HandlerDrop(handle);
        self.0.entered.notify_one();
        self.0.release.notified().await;
        Ok(Response::new(QuoteReply::default()))
    }
    type ListQuotesStream = GrpcStream<QuoteReply>;
    async fn list_quotes(
        &self,
        request: Request<ListQuotesRequest>,
    ) -> Result<Response<Self::ListQuotesStream>, Status> {
        let context = GrpcContext::from_request(&request)?;
        let handle = PROBE.get(context.state().resources()).unwrap();
        let probe = self.0.clone();
        if probe.panic_on_stream.load(Ordering::SeqCst) {
            let stream = context.spawn_stream(1, move |sender| async move {
                let _guard = HandlerDrop(handle);
                *probe.escaped_sender.lock().unwrap() = Some(sender);
                probe.entered.notify_one();
                panic!("intentional gRPC producer fixture panic");
            })?;
            return Ok(Response::new(stream));
        }
        let stream = context.spawn_stream(1, move |sender| async move {
            let _guard = HandlerDrop(handle);
            sender.send(QuoteReply::default()).await?;
            probe.accepted.fetch_add(1, Ordering::SeqCst);
            probe.entered.notify_one();
            probe.second_started.notify_one();
            sender.send(QuoteReply::default()).await?;
            probe.accepted.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })?;
        // The response body cannot be polled before this gate. It makes queue
        // backpressure observable without depending on the OS TCP buffer size.
        self.0.release.notified().await;
        Ok(Response::new(stream))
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

fn probe_api(probe: Arc<Probe>) -> Api {
    let service = probe.clone();
    Api::new("gRPC ownership fixture")
        .lifecycle(LifecycleConfig {
            drain_timeout: Duration::from_secs(2),
            abort_timeout: Duration::from_millis(250),
            task_grace_timeout: Duration::from_millis(250),
            task_abort_timeout: Duration::from_millis(250),
            ..LifecycleConfig::default()
        })
        .resource(PROBE.spec(ProbeResource(probe)))
        .grpc_service(apikit::grpc_service!(
            FILE_DESCRIPTOR_SET,
            GrpcServicePolicy::new(Access::Public),
            move |_: AppState| PricingServer::new(ProbePricing(service.clone()))
        ))
        .unwrap()
}

#[tokio::test]
async fn bounded_producer_waits_for_response_consumption_and_uses_the_existing_supervisor() {
    let probe = Arc::new(Probe::default());
    let (mut client, server) = Server::start(probe_api(probe.clone())).await;
    let pending =
        tokio::spawn(async move { client.list_quotes(ListQuotesRequest { quantity: 1 }).await });
    within(probe.entered.notified()).await;
    within(probe.second_started.notified()).await;
    assert_eq!(probe.accepted.load(Ordering::SeqCst), 1);
    assert_eq!(server.tasks.report().unfinished, 1);
    // Give the already-started second send a chance to poll; no queue slot is
    // free because the handler has not returned its response stream.
    tokio::task::yield_now().await;
    assert_eq!(probe.accepted.load(Ordering::SeqCst), 1);
    probe.release.notify_one();
    let mut stream = within(pending).await.unwrap().unwrap().into_inner();
    assert!(within(stream.message()).await.unwrap().is_some());
    assert!(within(stream.message()).await.unwrap().is_some());
    assert!(within(stream.message()).await.unwrap().is_none());
    assert_eq!(probe.accepted.load(Ordering::SeqCst), 2);
    drop(stream);
    server.close().await;
    assert_eq!(
        *probe.events.lock().unwrap(),
        ["handler_dropped", "resource_stopped"]
    );
}

#[tokio::test]
async fn graceful_shutdown_finishes_accepted_rpc_before_stopping_its_resource() {
    let probe = Arc::new(Probe::default());
    let (mut client, server) = Server::start(probe_api(probe.clone())).await;
    let pending = tokio::spawn(async move { client.get_quote(QuoteRequest::default()).await });
    within(probe.entered.notified()).await;
    server.shutdown.cancel();
    probe.release.notify_one();
    within(pending).await.unwrap().unwrap();
    server.close().await;
    assert_eq!(
        *probe.events.lock().unwrap(),
        ["handler_dropped", "resource_stopped"]
    );
}

#[tokio::test]
async fn forced_shutdown_reports_failure_and_drops_owned_producer_before_resource_stop() {
    let probe = Arc::new(Probe::default());
    let (mut client, server) = Server::start(probe_api(probe.clone()).lifecycle(LifecycleConfig {
        drain_timeout: Duration::from_millis(80),
        abort_timeout: Duration::from_millis(250),
        task_grace_timeout: Duration::from_millis(250),
        task_abort_timeout: Duration::from_millis(250),
        ..LifecycleConfig::default()
    }))
    .await;
    let pending =
        tokio::spawn(async move { client.list_quotes(ListQuotesRequest { quantity: 1 }).await });
    within(probe.entered.notified()).await;
    assert_eq!(server.tasks.report().unfinished, 1);
    drop(server.router);
    server.shutdown.cancel();
    let result = within(server.task).await.unwrap();
    assert!(
        matches!(result, Err(AppError::DrainTimeout { .. })),
        "{result:?}"
    );
    assert!(within(pending).await.unwrap().is_err());
    assert_eq!(server.tasks.report().unfinished, 0);
    assert_eq!(
        *probe.events.lock().unwrap(),
        ["handler_dropped", "resource_stopped"]
    );
}

#[tokio::test]
async fn producer_panic_ends_native_stream_and_cancels_escaped_sender() {
    let probe = Arc::new(Probe::default());
    probe.panic_on_stream.store(true, Ordering::SeqCst);
    let (mut client, server) = Server::start(probe_api(probe.clone())).await;
    let mut stream = within(client.list_quotes(ListQuotesRequest { quantity: 1 }))
        .await
        .unwrap()
        .into_inner();
    within(probe.entered.notified()).await;
    assert_eq!(
        within(stream.message()).await.unwrap_err().code(),
        Code::Internal
    );
    let sender = probe.escaped_sender.lock().unwrap().take().unwrap();
    assert_eq!(
        within(sender.send(QuoteReply::default()))
            .await
            .unwrap_err()
            .code(),
        Code::Cancelled
    );
    drop((stream, client, sender, server.router));
    server.shutdown.cancel();
    let result = within(server.task).await.unwrap();
    let Err(AppError::TaskShutdown(report)) = result else {
        panic!("supervised producer panic must remain visible: {result:?}");
    };
    assert_eq!(report.panicked, 1);
    assert_eq!(report.unfinished, 0);
    assert_eq!(
        *probe.events.lock().unwrap(),
        ["handler_dropped", "resource_stopped"]
    );
}

mod cli {
    use super::{api, quote_request, within, TestSecrets, TEST_KEY};
    use apikit::core::{Registry, Resource, ResourceError, ResourceSpec};
    use apikit_cli::{
        run_suite_with_services, run_suite_with_services_detailed, CaseResult, GrpcExchange,
        HeaderSource, RequestSpec, RunOptions, RunnerServices, TestFixture, TestSuite,
    };
    use async_trait::async_trait;
    use quickstart::grpc_example::{
        proto::{ListQuotesRequest, QuoteReply, QuoteTotal},
        SERVICE_NAME,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tonic::Code;

    fn options() -> RunOptions {
        RunOptions {
            local: true,
            allow_write: true,
            include_smoke: false,
            timeout_ms: 2_000,
            ..Default::default()
        }
    }

    fn case(id: &str, method: &str, authenticated: bool) -> TestFixture {
        let mut request = RequestSpec::new("POST", format!("/{SERVICE_NAME}/{method}"));
        if authenticated {
            request.headers.insert(
                "x-api-key".into(),
                HeaderSource::Env {
                    env: "APIKIT_GRPC_KEY".into(),
                },
            );
        }
        TestFixture::new(id, request, 200)
    }

    fn services() -> RunnerServices {
        RunnerServices::new().with_secret_provider(Arc::new(TestSecrets))
    }

    fn quote() -> QuoteReply {
        QuoteReply {
            product_id: "coffee".into(),
            quantity: 2,
            unit_price_minor: 1250,
            total_minor: 2500,
        }
    }

    #[tokio::test]
    async fn real_cli_runner_executes_all_rpc_shapes_and_authentication_assertions() {
        let mut rest = case("rest", "GetQuote", true);
        rest.request.method = "GET".into();
        rest.request.path = "/v1/quotes/coffee?quantity=2".into();
        let suite = TestSuite::new()
            .case(case("unary", "GetQuote", true))
            .case(case("server", "ListQuotes", true))
            .case(case("client", "SumQuotes", true))
            .case(case("bidi", "ExchangeQuotes", true))
            .case(case("denied", "GetQuote", false))
            .case(rest);
        let services = services()
            .with_grpc_exchange(
                "unary",
                GrpcExchange::unary(quote_request("coffee", 2), quote()).unwrap(),
            )
            .unwrap()
            .with_grpc_exchange(
                "server",
                GrpcExchange::server_streaming(
                    ListQuotesRequest { quantity: 2 },
                    vec![
                        quote(),
                        QuoteReply {
                            product_id: "tea".into(),
                            quantity: 2,
                            unit_price_minor: 700,
                            total_minor: 1400,
                        },
                    ],
                )
                .unwrap(),
            )
            .unwrap()
            .with_grpc_exchange(
                "client",
                GrpcExchange::client_streaming(
                    vec![quote_request("coffee", 2)],
                    QuoteTotal {
                        count: 1,
                        total_minor: 2500,
                    },
                )
                .unwrap(),
            )
            .unwrap()
            .with_grpc_exchange(
                "bidi",
                GrpcExchange::bidirectional(vec![quote_request("coffee", 2)], vec![quote()])
                    .unwrap(),
            )
            .unwrap()
            .with_grpc_exchange(
                "denied",
                GrpcExchange::unary(quote_request("coffee", 2), QuoteReply::default())
                    .unwrap()
                    .expect_code(Code::Unauthenticated),
            )
            .unwrap();
        let report = within(run_suite_with_services_detailed(
            api,
            suite,
            options(),
            services,
        ))
        .await
        .unwrap();
        assert_eq!(
            (
                report.exit_code,
                report.passed,
                report.failed,
                report.skipped,
                report.runtime_errors
            ),
            (0, 6, 0, 0, 0)
        );
        assert_eq!(report.isolation, "per_case");
        let wire = serde_json::to_value(&report).unwrap();
        let human = report.human_summary();
        for (id, kind, code, response_messages) in [
            ("unary", "unary", Code::Ok, 1),
            ("server", "server_streaming", Code::Ok, 2),
            ("client", "client_streaming", Code::Ok, 1),
            ("bidi", "bidirectional", Code::Ok, 1),
            ("denied", "unary", Code::Unauthenticated, 0),
        ] {
            let case = report.cases.iter().find(|case| case.id == id).unwrap();
            assert_eq!(case.result, CaseResult::Passed);
            assert_eq!(
                case.actual, None,
                "HTTP success must not be inferred from a native gRPC code"
            );
            let grpc = report.grpc(id).unwrap();
            assert_eq!(grpc.kind, kind);
            assert_eq!(grpc.expected_code, code as i32);
            assert_eq!(grpc.actual_code, Some(code as i32));
            assert_eq!(grpc.request_messages, 1);
            assert_eq!(grpc.response_messages, response_messages);
            let case_wire = wire["cases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| case["id"] == id)
                .unwrap();
            assert_eq!(
                case_wire["grpc"],
                serde_json::json!({
                    "kind": kind,
                    "expected_code": code as i32,
                    "actual_code": code as i32,
                    "request_messages": 1,
                    "response_messages": response_messages,
                })
            );
            assert!(case_wire["actual"].is_null());
            assert!(human.contains(&format!(
                "gRPC {kind} expected_code={} actual_code={} response_messages={response_messages}",
                code as i32, code as i32
            )));
        }
        let rest = wire["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["id"] == "rest")
            .unwrap();
        assert_eq!(rest["actual"], 200);
        assert!(rest.get("grpc").is_none());
        assert!(report.grpc("rest").is_none());
        assert!(report.grpc("missing").is_none());
        // The detailed view adds only cases[].grpc; every existing v1 field
        // retains the legacy report's serialization and omission behavior.
        let mut without_grpc = wire.clone();
        for case in without_grpc["cases"].as_array_mut().unwrap() {
            case.as_object_mut().unwrap().remove("grpc");
        }
        assert_eq!(without_grpc, serde_json::to_value(report.report()).unwrap());
        assert!(!wire.to_string().contains(TEST_KEY));
        assert!(!wire.to_string().contains("coffee"));
        assert!(!human.contains(TEST_KEY));
        assert!(!human.contains("coffee"));
    }

    #[tokio::test]
    async fn wrong_cli_payload_or_native_code_is_a_failed_test_not_a_transport_success() {
        let mut reports = Vec::new();
        for wrong_code in [false, true] {
            let expected = if wrong_code {
                quote()
            } else {
                QuoteReply {
                    total_minor: 1,
                    ..quote()
                }
            };
            let mut exchange = GrpcExchange::unary(quote_request("coffee", 2), expected).unwrap();
            if wrong_code {
                exchange = exchange.expect_code(Code::NotFound);
            }
            let report = within(run_suite_with_services_detailed(
                api,
                TestSuite::new().case(case("wrong", "GetQuote", true)),
                options(),
                services().with_grpc_exchange("wrong", exchange).unwrap(),
            ))
            .await
            .unwrap();
            assert_eq!(report.exit_code, 1);
            assert_eq!(report.failed, 1);
            assert_eq!(report.assertion_failed, 1);
            assert_eq!(report.runtime_errors, 0);
            assert_eq!(report.cases[0].result, CaseResult::Failed);
            assert_eq!(report.cases[0].error_code, Some("assertion_failed"));
            assert_eq!(report.cases[0].actual, None);
            let expected_code = if wrong_code { Code::NotFound } else { Code::Ok } as i32;
            let grpc = report.grpc("wrong").unwrap();
            assert_eq!(grpc.expected_code, expected_code);
            assert_eq!(grpc.actual_code, Some(Code::Ok as i32));
            let wire = serde_json::to_value(&report).unwrap();
            assert_eq!(
                wire["cases"][0]["grpc"],
                serde_json::json!({
                    "kind": "unary",
                    "expected_code": expected_code,
                    "actual_code": 0,
                    "request_messages": 1,
                    "response_messages": 1,
                })
            );
            assert!(!wire["cases"][0]["failures"].as_array().unwrap().is_empty());
            assert!(report.cases[0].failures[0].contains(if wrong_code {
                "gRPC code"
            } else {
                "typed response messages"
            }));
            let serialized = wire.to_string();
            assert!(!serialized.contains(TEST_KEY));
            assert!(!serialized.contains("coffee"));
            let human = report.human_summary();
            assert!(human.contains(&format!("expected_code={expected_code} actual_code=0")));
            assert!(!human.contains(TEST_KEY));
            assert!(!human.contains("coffee"));
            reports.push((report, wire));
        }
        // Both executions use the same fixture ID. The second execution must
        // not overwrite the native evidence owned by the first returned report.
        assert_eq!(reports[0].0.grpc("wrong").unwrap().expected_code, 0);
        assert_eq!(reports[1].0.grpc("wrong").unwrap().expected_code, 5);
        for (report, original_wire) in reports {
            assert_eq!(serde_json::to_value(&report).unwrap(), original_wire);
        }
    }

    struct Starts(Arc<AtomicUsize>);
    #[async_trait]
    impl Resource for Starts {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn grpc_cli_requires_owned_loopback_before_starting_any_resources() {
        let starts = Arc::new(AtomicUsize::new(0));
        let result = within(run_suite_with_services(
            || api().resource(ResourceSpec::new("starts", Starts(starts.clone()))),
            TestSuite::new().case(case("unary", "GetQuote", true)),
            RunOptions {
                local: false,
                ..options()
            },
            services()
                .with_grpc_exchange(
                    "unary",
                    GrpcExchange::unary(quote_request("coffee", 2), quote()).unwrap(),
                )
                .unwrap(),
        ))
        .await;
        assert_eq!(result.unwrap_err().exit_code, 2);
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn grpc_cli_keeps_write_and_disposable_factory_gates_visible() {
        for (isolated, allow_write) in [(true, false), (false, true)] {
            let starts = Arc::new(AtomicUsize::new(0));
            let report = within(run_suite_with_services(
                || {
                    api()
                        .isolated_test_environment(isolated)
                        .resource(ResourceSpec::new("starts", Starts(starts.clone())))
                },
                TestSuite::new().case(case("unary", "GetQuote", true)),
                RunOptions {
                    allow_write,
                    ..options()
                },
                services()
                    .with_grpc_exchange(
                        "unary",
                        GrpcExchange::unary(quote_request("coffee", 2), quote()).unwrap(),
                    )
                    .unwrap(),
            ))
            .await
            .unwrap();
            assert_eq!((report.exit_code, report.skipped, report.passed), (2, 1, 0));
            assert_eq!(report.cases[0].result, CaseResult::Skipped);
            assert_eq!(starts.load(Ordering::SeqCst), 0);
        }
    }
}

#[cfg(unix)]
fn tls_fixture(server: &Server) -> tls_proxy::TlsProxy {
    tls_proxy::TlsProxy::start(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/transport_tls_fixture.py"),
        server.address,
        "h2",
    )
}

#[cfg(unix)]
async fn tls_client(proxy: &tls_proxy::TlsProxy) -> PricingClient<Channel> {
    PricingClient::new(
        within(
            Endpoint::from_shared(format!("http://{}", proxy.address))
                .unwrap()
                .connect_timeout(Duration::from_secs(2))
                .connect(),
        )
        .await
        .unwrap(),
    )
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "native Python/OpenSSL TLS acceptance; run explicitly with --ignored tls_proxy"]
async fn tls_proxy_preserves_four_rpc_shapes_and_verified_access() {
    let metrics = Metrics::new(64).unwrap();
    let (plain, server) = Server::start(api().metrics(metrics.clone())).await;
    drop(plain);
    let proxy = tls_fixture(&server);
    let mut client = tls_client(&proxy).await;
    let quote = within(client.get_quote(request(quote_request("coffee", 2))))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(quote.total_minor, 2500);
    let mut listed = within(client.list_quotes(request(ListQuotesRequest { quantity: 2 })))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(within(listed.message()).await.unwrap().unwrap(), quote);
    assert_eq!(
        within(listed.message()).await.unwrap().unwrap().total_minor,
        1400
    );
    assert!(within(listed.message()).await.unwrap().is_none());
    let sum = within(client.sum_quotes(request(stream::iter([
        quote_request("coffee", 2),
        quote_request("tea", 3),
    ]))))
    .await
    .unwrap()
    .into_inner();
    assert_eq!((sum.count, sum.total_minor), (2, 4600));
    let (sender, receiver) = mpsc::channel(1);
    sender.send(quote_request("coffee", 2)).await.unwrap();
    let mut exchange = within(client.exchange_quotes(request(channel_stream(receiver))))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(within(exchange.message()).await.unwrap().unwrap(), quote);
    sender.send(quote_request("tea", 3)).await.unwrap();
    assert_eq!(
        within(exchange.message())
            .await
            .unwrap()
            .unwrap()
            .total_minor,
        2100
    );
    drop(sender);
    assert!(within(exchange.message()).await.unwrap().is_none());
    assert_eq!(
        within(client.get_quote(quote_request("coffee", 1)))
            .await
            .unwrap_err()
            .code(),
        Code::Unauthenticated
    );
    assert_eq!(
        within(client.get_quote(request(quote_request("private", 1))))
            .await
            .unwrap_err()
            .code(),
        Code::PermissionDenied
    );
    assert_eq!(
        within(client.get_quote(request(quote_request("coffee", 0))))
            .await
            .unwrap_err()
            .code(),
        Code::InvalidArgument
    );
    drop((listed, exchange, client));
    wait_for_inactive(&metrics).await;
    server.close().await;
    proxy.close();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "native Python/OpenSSL TLS acceptance; run explicitly with --ignored tls_proxy"]
async fn tls_proxy_loss_releases_pending_rpc_before_same_server_recovery() {
    let probe = Arc::new(Probe::default());
    let metrics = Metrics::new(64).unwrap();
    let (plain, server) = Server::start(probe_api(probe.clone()).metrics(metrics.clone()).config(
        Config {
            max_concurrent_requests: 1,
            request_timeout: Duration::from_secs(10),
            ..Config::default()
        },
    ))
    .await;
    drop(plain);
    let proxy = tls_fixture(&server);
    let mut client = tls_client(&proxy).await;
    let pending = tokio::spawn(async move { client.get_quote(QuoteRequest::default()).await });
    within(probe.entered.notified()).await;
    // Abrupt transport loss, not merely dropping a response future.
    proxy.close();
    assert!(within(pending).await.unwrap().is_err());
    wait_for_inactive(&metrics).await;
    assert_eq!(*probe.events.lock().unwrap(), ["handler_dropped"]);
    let recovery_proxy = tls_fixture(&server);
    let mut recovered = tls_client(&recovery_proxy).await;
    let pending = tokio::spawn(async move { recovered.get_quote(QuoteRequest::default()).await });
    within(probe.entered.notified()).await;
    probe.release.notify_one();
    within(pending).await.unwrap().unwrap();
    wait_for_inactive(&metrics).await;
    server.close().await;
    recovery_proxy.close();
    assert_eq!(
        *probe.events.lock().unwrap(),
        ["handler_dropped", "handler_dropped", "resource_stopped"]
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "native Python/OpenSSL TLS acceptance; run explicitly with --ignored tls_proxy"]
async fn tls_proxy_backpressure_and_graceful_drain_keep_resource_order() {
    let probe = Arc::new(Probe::default());
    let (plain, server) = Server::start(probe_api(probe.clone())).await;
    drop(plain);
    let proxy = tls_fixture(&server);
    let mut client = tls_client(&proxy).await;
    let pending =
        tokio::spawn(async move { client.list_quotes(ListQuotesRequest { quantity: 1 }).await });
    within(probe.entered.notified()).await;
    within(probe.second_started.notified()).await;
    assert_eq!(probe.accepted.load(Ordering::SeqCst), 1);
    assert_eq!(server.tasks.report().unfinished, 1);
    tokio::task::yield_now().await;
    assert_eq!(probe.accepted.load(Ordering::SeqCst), 1);
    server.shutdown.cancel();
    probe.release.notify_one();
    let mut stream = within(pending).await.unwrap().unwrap().into_inner();
    assert!(within(stream.message()).await.unwrap().is_some());
    assert!(within(stream.message()).await.unwrap().is_some());
    assert!(within(stream.message()).await.unwrap().is_none());
    assert_eq!(probe.accepted.load(Ordering::SeqCst), 2);
    drop(stream);
    server.close().await;
    proxy.close();
    assert_eq!(
        *probe.events.lock().unwrap(),
        ["handler_dropped", "resource_stopped"]
    );
}
