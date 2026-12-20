use apikit_rs::{
    axum::{
        body::{to_bytes, Body, Bytes},
        http::{HeaderMap, Request, StatusCode},
        response::{IntoResponse, Response},
        Router,
    },
    Access, Api, ApiError, ApiResult, Authorizer, Config, Endpoint, FromScope, HttpMethod,
    PolicyProfile, RequestCancellation, RequestContext, RequestLimits, TraceCapture,
};
use async_trait::async_trait;
use serde_json::Value;
use std::{
    future::{pending, Future},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tower::ServiceExt;

const WAIT: Duration = Duration::from_secs(2);

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .expect("request coordination must complete within its test deadline")
}

fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

async fn send(router: &Router, request: Request<Body>) -> Response {
    within(router.clone().oneshot(request)).await.unwrap()
}

async fn assert_problem(response: Response, status: StatusCode, code: &str) {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let problem: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(problem["status"], status.as_u16());
    assert_eq!(problem["code"], code);
}

struct Deny;

#[async_trait]
impl Authorizer for Deny {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication is required.",
        ))
    }
}

#[tokio::test]
async fn nested_get_and_head_keep_protection_while_post_remains_public() {
    let private_calls = Arc::new(AtomicUsize::new(0));
    let running = Api::new("nested")
        .authorizer(Deny)
        .route(
            Endpoint::new(HttpMethod::Get, "/items", Access::Authenticated, 200),
            {
                let calls = private_calls.clone();
                move || {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        "private"
                    }
                }
            },
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/items", Access::Public, 201),
            || async { StatusCode::CREATED },
        )
        .build()
        .await
        .unwrap();
    let router = Router::new().nest("/api", running.router());
    assert_problem(
        send(&router, request("GET", "/api/items")).await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    let head = send(&router, request("HEAD", "/api/items")).await;
    assert_eq!(head.status(), StatusCode::UNAUTHORIZED);
    assert!(head.headers().contains_key("x-request-id"));
    assert!(to_bytes(head.into_body(), 4096).await.unwrap().is_empty());
    assert_eq!(
        send(&router, request("POST", "/api/items")).await.status(),
        StatusCode::CREATED
    );
    assert_eq!(private_calls.load(Ordering::SeqCst), 0);
    drop(router);
    running.shutdown().await.unwrap();
}

struct PendingFirstAuthorizer {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Authorizer for PendingFirstAuthorizer {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            pending::<()>().await;
        }
        Ok(())
    }
}

#[tokio::test]
async fn endpoint_deadline_includes_authorization_and_releases_every_capacity() {
    let calls = Arc::new(AtomicUsize::new(0));
    let running = Api::new("authorization")
        .config(Config {
            request_timeout: Duration::from_secs(1),
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .authorizer(PendingFirstAuthorizer {
            calls: calls.clone(),
        })
        .policy(
            "private",
            PolicyProfile::new(Access::Authenticated, Duration::from_millis(500), 1),
        )
        .route_with_limits(
            Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200)
                .policy("private"),
            RequestLimits::new()
                .timeout(Duration::from_millis(100))
                .concurrency(1),
            || async { "authorized" },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    assert_problem(
        send(&router, request("GET", "/private")).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "endpoint_deadline_exceeded",
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        send(&router, request("GET", "/private")).await.status(),
        StatusCode::OK,
        "deadline must release global, profile and endpoint permits"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn aborting_request_signals_handler_cancellation_and_releases_every_capacity() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (sender, mut receiver) = mpsc::channel(1);
    let running = Api::new("abort")
        .config(Config {
            request_timeout: Duration::from_secs(5),
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .policy(
            "shared",
            PolicyProfile::new(Access::Public, Duration::from_secs(4), 1),
        )
        .route_with_limits(
            Endpoint::new(HttpMethod::Get, "/work", Access::Public, 200).policy("shared"),
            RequestLimits::new()
                .timeout(Duration::from_secs(3))
                .concurrency(1),
            {
                let calls = calls.clone();
                move |FromScope(cancellation): FromScope<RequestCancellation>| {
                    let calls = calls.clone();
                    let sender = sender.clone();
                    async move {
                        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            sender.send(cancellation).await.unwrap();
                            pending::<()>().await;
                        }
                        StatusCode::OK
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let trace = TraceCapture::default();
    let mut first = request("GET", "/work");
    first.extensions_mut().insert(trace.clone());
    let active = tokio::spawn(router.clone().oneshot(first));
    let cancellation = within(receiver.recv()).await.unwrap();
    assert!(!cancellation.is_cancelled());
    active.abort();
    assert!(within(active).await.unwrap_err().is_cancelled());
    within(cancellation.cancelled()).await;
    assert_eq!(
        send(&router, request("GET", "/work")).await.status(),
        StatusCode::OK,
        "aborting the service future must release every held permit"
    );
    let terminal: Vec<_> = trace
        .events()
        .into_iter()
        .filter(|event| event.stage == "request" && event.outcome != "received")
        .collect();
    assert_eq!(terminal.len(), 1);
    assert_eq!(terminal[0].outcome, "dropped");
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn parent_cancellation_stops_work_and_success_does_not_cancel_parent() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (sender, mut receiver) = mpsc::channel(1);
    let running = Api::new("parent")
        .config(Config {
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/work", Access::Public, 200),
            move |FromScope(cancellation): FromScope<RequestCancellation>| {
                let calls = calls.clone();
                let sender = sender.clone();
                async move {
                    sender.send(cancellation).await.unwrap();
                    if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                        pending::<()>().await;
                    }
                    StatusCode::OK
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let parent = RequestCancellation::new();
    let mut first = request("GET", "/work");
    first.extensions_mut().insert(parent.clone());
    let active = tokio::spawn(router.clone().oneshot(first));
    let first_child = within(receiver.recv()).await.unwrap();
    parent.cancel();
    assert_problem(
        within(active).await.unwrap().unwrap(),
        StatusCode::SERVICE_UNAVAILABLE,
        "request_cancelled",
    )
    .await;
    assert!(first_child.is_cancelled());

    let other_parent = RequestCancellation::new();
    let mut second = request("GET", "/work");
    second.extensions_mut().insert(other_parent.clone());
    assert_eq!(send(&router, second).await.status(), StatusCode::OK);
    let second_child = within(receiver.recv()).await.unwrap();
    assert!(
        second_child.is_cancelled(),
        "bodyless response completion ends request work"
    );
    assert!(
        !other_parent.is_cancelled(),
        "request completion must not cancel its parent"
    );
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn incoming_deadline_is_inherited_but_request_id_is_generated_locally() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (sender, mut receiver) = mpsc::channel(1);
    let running = Api::new("deadline")
        .route(
            Endpoint::new(HttpMethod::Get, "/work", Access::Public, 200),
            {
                let calls = calls.clone();
                move |FromScope(context): FromScope<RequestContext>| {
                    let calls = calls.clone();
                    let sender = sender.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        sender.send(context).await.unwrap();
                        pending::<StatusCode>().await
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let inherited_deadline = Instant::now() + Duration::from_millis(100);
    let trace = TraceCapture::default();
    let mut first = request("GET", "/work");
    first.extensions_mut().insert(RequestContext {
        id: "parent-request-id".into(),
        deadline: inherited_deadline,
    });
    first.extensions_mut().insert(trace.clone());
    let response = send(&router, first).await;
    let response_id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(response_id, "parent-request-id");
    assert_problem(
        response,
        StatusCode::SERVICE_UNAVAILABLE,
        "request_deadline_exceeded",
    )
    .await;
    let inherited = within(receiver.recv()).await.unwrap();
    assert_eq!(inherited.deadline, inherited_deadline);
    assert_eq!(inherited.id, response_id);
    assert!(trace
        .events()
        .iter()
        .any(|event| { event.stage == "upstream_deadline" && event.outcome == "exceeded" }));

    let mut expired = request("GET", "/work");
    expired.extensions_mut().insert(RequestContext {
        id: "expired-parent-id".into(),
        deadline: Instant::now(),
    });
    assert_problem(
        send(&router, expired).await,
        StatusCode::SERVICE_UNAVAILABLE,
        "request_deadline_exceeded",
    )
    .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "expired work must not dispatch"
    );
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn dependency_helper_stops_cancelled_expired_and_pending_operations() {
    let polls = AtomicUsize::new(0);
    let expired = RequestContext {
        id: "expired".into(),
        deadline: Instant::now(),
    };
    let signal = RequestCancellation::new();
    let error = within(expired.run(&signal, async {
        polls.fetch_add(1, Ordering::SeqCst);
        Ok::<(), ApiError>(())
    }))
    .await
    .unwrap_err();
    assert_problem(
        error.into_response(),
        StatusCode::SERVICE_UNAVAILABLE,
        "request_deadline_exceeded",
    )
    .await;
    assert_eq!(polls.load(Ordering::SeqCst), 0);

    let context = RequestContext {
        id: "cancelled".into(),
        deadline: Instant::now() + Duration::from_secs(5),
    };
    signal.cancel();
    let error = within(context.run(&signal, async {
        polls.fetch_add(1, Ordering::SeqCst);
        Ok::<(), ApiError>(())
    }))
    .await
    .unwrap_err();
    assert_problem(
        error.into_response(),
        StatusCode::SERVICE_UNAVAILABLE,
        "request_cancelled",
    )
    .await;
    assert_eq!(polls.load(Ordering::SeqCst), 0);

    let context = RequestContext {
        id: "pending".into(),
        deadline: Instant::now() + Duration::from_millis(100),
    };
    let signal = RequestCancellation::new();
    let error = within(context.run(&signal, async {
        polls.fetch_add(1, Ordering::SeqCst);
        pending::<ApiResult<()>>().await
    }))
    .await
    .unwrap_err();
    assert_problem(
        error.into_response(),
        StatusCode::SERVICE_UNAVAILABLE,
        "request_deadline_exceeded",
    )
    .await;
    assert_eq!(polls.load(Ordering::SeqCst), 1);
}

async fn body_length(body: Bytes) -> String {
    body.len().to_string()
}

fn body_request(method: &str, body: &'static str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri("/payload")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn body_limits_are_per_method_and_method_fallback_keeps_global_policy() {
    let running = Api::new("bodies")
        .config(Config {
            max_body_bytes: 16,
            ..Config::default()
        })
        .route_with_limits(
            Endpoint::new(HttpMethod::Post, "/payload", Access::Public, 200),
            RequestLimits::new().max_body_bytes(4),
            body_length,
        )
        .route_with_limits(
            Endpoint::new(HttpMethod::Put, "/payload", Access::Public, 200),
            RequestLimits::new().max_body_bytes(8),
            body_length,
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    assert_problem(
        send(&router, body_request("POST", "123456")).await,
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
    )
    .await;
    let response = send(&router, body_request("PUT", "123456")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), 4096).await.unwrap().as_ref(),
        b"6"
    );
    assert_eq!(
        send(&router, body_request("POST", "1234")).await.status(),
        StatusCode::OK
    );
    let mut unsupported = body_request("DELETE", "123456");
    unsupported
        .headers_mut()
        .insert("content-length", "6".parse().unwrap());
    let response = send(&router, unsupported).await;
    let allow = response.headers()["allow"].to_str().unwrap();
    assert!(allow.split(',').any(|method| method.trim() == "POST"));
    assert!(allow.split(',').any(|method| method.trim() == "PUT"));
    assert_problem(
        response,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    )
    .await;
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn routes_head_health_and_fallbacks_each_run_one_lifecycle() {
    let running = Api::new("trace")
        .config(Config {
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/ok", Access::Public, 200),
            || async { "ok" },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    for (method, path, expected) in [
        ("GET", "/ok", StatusCode::OK),
        ("HEAD", "/ok", StatusCode::OK),
        ("GET", "/health/live", StatusCode::OK),
        ("GET", "/missing", StatusCode::NOT_FOUND),
        ("POST", "/ok", StatusCode::METHOD_NOT_ALLOWED),
    ] {
        let trace = TraceCapture::default();
        let mut request = request(method, path);
        request.extensions_mut().insert(trace.clone());
        assert_eq!(send(&router, request).await.status(), expected);
        let events = trace.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.stage == "request" && event.outcome == "received")
                .count(),
            1,
            "{method} {path} must enter one lifecycle"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.stage == "global_budget")
                .count(),
            1,
            "{method} {path} must acquire global capacity once"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.stage == "request" && event.outcome != "received")
                .count(),
            1,
            "{method} {path} must have one terminal event"
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.stage == "response_headers")
                .count(),
            1
        );
    }
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_body_limit_checks_empty_declarations_and_fragmented_input_only() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let running = Api::new("native-bounds")
        .config(Config {
            max_body_bytes: 4,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Post, "/payload", Access::Public, 200),
            move |body: Body| {
                seen.fetch_add(1, Ordering::SeqCst);
                async move {
                    // Deliberately omit a buffered extractor and its own small limit.
                    match to_bytes(body, usize::MAX).await {
                        Ok(_) => "response larger than four bytes".into_response(),
                        Err(_) => StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let mut empty = request("POST", "/payload");
    empty
        .headers_mut()
        .insert("content-length", "5".parse().unwrap());
    assert_problem(
        send(&router, empty).await,
        StatusCode::PAYLOAD_TOO_LARGE,
        "payload_too_large",
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    for (declared, tail, accepted) in [
        (None, "cd", true),
        (None, "cde", false),
        (Some("3"), "cd", false),
        (Some("4"), "cd", true),
    ] {
        let mut input = request("POST", "/payload");
        if let Some(value) = declared {
            input
                .headers_mut()
                .insert("content-length", value.parse().unwrap());
        }
        *input.body_mut() = Body::from_stream(futures_util::stream::iter(
            ["ab", tail].map(Ok::<_, std::convert::Infallible>),
        ));
        let response = send(&router, input).await;
        if accepted {
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                to_bytes(response.into_body(), 64).await.unwrap(),
                "response larger than four bytes"
            );
        } else {
            assert_problem(response, StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large").await;
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn concrete_handler_future_observes_managed_dispatch_and_method_selection() {
    #[derive(Clone)]
    struct Immediate(Arc<AtomicUsize>);
    impl apikit_rs::axum::handler::Handler<(), apikit_rs::AppState> for Immediate {
        type Future = std::future::Ready<Response>;

        fn call(self, request: Request<Body>, _: apikit_rs::AppState) -> Self::Future {
            self.0.fetch_add(1, Ordering::SeqCst);
            let context =
                FromScope::<RequestContext>::from_extensions(request.extensions()).unwrap();
            std::future::ready(context.id.into_response())
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let running = Api::new("concrete-future")
        .route(
            Endpoint::new(HttpMethod::Get, "/custom", Access::Public, 200),
            Immediate(calls.clone()),
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let rejected = send(&router, request("POST", "/custom")).await;
    assert_problem(
        rejected,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    )
    .await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let mut previous = None;
    for _ in 0..2 {
        let response = send(&router, request("GET", "/custom")).await;
        assert_eq!(response.status(), StatusCode::OK);
        let id = response.headers()["x-request-id"].clone();
        let body = to_bytes(response.into_body(), 64).await.unwrap();
        assert_eq!(body.as_ref(), id.as_bytes());
        assert_ne!(previous.as_ref(), Some(&id));
        previous = Some(id);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn managed_views_require_a_scope_and_ignore_stale_standalone_extensions() {
    use apikit_rs::{core::OperationContext, TraceContext};
    let mut input = request("GET", "/views");
    let stale = TraceContext::new_root();
    let old_id = stale.trace_id().to_string();
    input.extensions_mut().insert(stale);
    input.extensions_mut().insert(OperationContext::new(
        tokio::time::Instant::now(),
        RequestCancellation::new().child_token(),
    ));
    assert!(FromScope::<OperationContext>::from_extensions(input.extensions()).is_none());
    let running = Api::new("views")
        .route(
            Endpoint::new(HttpMethod::Get, "/views", Access::Public, 200),
            |FromScope(operation): FromScope<OperationContext>,
             FromScope(trace): FromScope<TraceContext>,
             request: Request<Body>| async move {
                assert!(operation.check().is_ok());
                assert_eq!(
                    operation.trace_context().unwrap().trace_id(),
                    trace.trace_id()
                );
                assert!(request.extensions().get::<OperationContext>().is_none());
                assert!(request.extensions().get::<TraceContext>().is_none());
                trace.trace_id().to_string()
            },
        )
        .build()
        .await
        .unwrap();
    let response = send(&running.router(), input).await;
    assert_eq!(response.status(), StatusCode::OK);
    let trace = response.headers()["traceparent"]
        .to_str()
        .unwrap()
        .to_owned();
    let body = to_bytes(response.into_body(), 128).await.unwrap();
    assert_ne!(body.as_ref(), old_id.as_bytes());
    assert_eq!(body.as_ref(), &trace.as_bytes()[3..35]);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn live_body_keeps_configured_extractor_limit_above_axum_default() {
    let max = 2 * 1024 * 1024 + 1;
    let running = Api::new("large-body")
        .config(Config {
            max_body_bytes: max,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Post, "/payload", Access::Public, 200),
            |body: Bytes| async move { body.len().to_string() },
        )
        .build()
        .await
        .unwrap();
    for (size, expected) in [
        (max, StatusCode::OK),
        (max + 1, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let mut input = request("POST", "/payload");
        *input.body_mut() = Body::from(vec![1; size]);
        let response = send(&running.router(), input).await;
        assert_eq!(response.status(), expected);
    }
    running.shutdown().await.unwrap();
}
