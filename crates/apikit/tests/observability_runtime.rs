use apikit::{
    axum::{
        body::{to_bytes, Body},
        extract::Extension,
        http::{Request, StatusCode},
        Json,
    },
    core::{
        metrics::{Metrics, OperationKind, OperationOutcome},
        Registry, Resource, ResourceError, ResourceSpec,
    },
    Access, Api, AppError, Config, Endpoint, HttpMethod, RequestContext, TraceContext,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    future::pending,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::mpsc;
use tower::ServiceExt;

fn request(method: &str, uri: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn registered_routes_correlate_traces_without_identity_or_uri_metric_labels() {
    let metrics = Metrics::new(32).unwrap();
    let running = Api::new("observed")
        .metrics(metrics.clone())
        .route(
            Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200),
            |Extension(trace): Extension<TraceContext>,
             Extension(context): Extension<RequestContext>| async move {
                Json(json!({
                    "trace_id": trace.trace_id().to_string(),
                    "span_id": trace.span_id().to_string(),
                    "request_id": context.id,
                }))
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let parent = TraceContext::parse(
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        Some("vendor=private-vendor-state"),
    )
    .unwrap();
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/items/private-customer?token=hidden-value")
                .header("traceparent", parent.traceparent())
                .header("tracestate", parent.tracestate().unwrap())
                .header("x-request-id", "untrusted-correlation")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key("tracestate"));
    let emitted =
        TraceContext::parse(response.headers()["traceparent"].to_str().unwrap(), None).unwrap();
    assert_eq!(emitted.trace_id(), parent.trace_id());
    assert_ne!(emitted.span_id(), parent.span_id());
    let request_id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_ne!(request_id, "untrusted-correlation");
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["trace_id"], emitted.trace_id().to_string());
    assert_eq!(body["span_id"], emitted.span_id().to_string());
    assert_eq!(body["request_id"], request_id);

    let head = router
        .clone()
        .oneshot(request("HEAD", "/items/another-private-id"))
        .await
        .unwrap();
    assert_eq!(head.status(), StatusCode::OK);
    assert!(to_bytes(head.into_body(), 4096).await.unwrap().is_empty());
    assert_eq!(
        router
            .clone()
            .oneshot(request("POST", "/items/third-private-id"))
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    for index in 0..32 {
        let response = router
            .clone()
            .oneshot(request("GET", &format!("/unknown-{index}?secret=value")))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        to_bytes(response.into_body(), 4096).await.unwrap();
    }
    let snapshot = metrics.snapshot();
    // Six fixed health/routing series, plus GET and native HEAD for one route.
    assert_eq!(snapshot.operations.len(), 8);
    let get = snapshot
        .operations
        .iter()
        .find(|item| item.name == "GET /items/{id}")
        .unwrap();
    assert_eq!((get.started, get.completed, get.active), (1, 1, 0));
    assert_eq!(get.outcome_count(OperationOutcome::Success), 1);
    assert_eq!(get.latency.count, 1);
    assert_eq!(get.latency.cumulative_buckets.last(), Some(&1));
    assert!(get.latency.percentiles().p99_seconds.is_some());
    let fallback = snapshot
        .operations
        .iter()
        .find(|item| item.name == "routing.not_found")
        .unwrap();
    assert_eq!(fallback.outcome_count(OperationOutcome::ClientError), 32);
    assert_eq!(fallback.error_ratio(), Some(0.0));
    let serialized = serde_json::to_string(&snapshot).unwrap();
    for sensitive in [
        "private-customer",
        "hidden-value",
        "secret=value",
        "private-vendor-state",
        "untrusted-correlation",
        "4bf92f3577b34da6a3ce929d0e0e4736",
    ] {
        assert!(!serialized.contains(sensitive));
    }
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn active_metrics_cover_admission_rejection_and_dropped_request_once() {
    let metrics = Metrics::new(16).unwrap();
    let (started_tx, mut started_rx) = mpsc::channel(1);
    let running = Api::new("capacity")
        .metrics(metrics.clone())
        .config(Config {
            max_concurrent_requests: 1,
            request_timeout: Duration::from_secs(5),
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/wait", Access::Public, 200),
            move || {
                let started = started_tx.clone();
                async move {
                    started.send(()).await.unwrap();
                    pending::<&'static str>().await
                }
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let first = tokio::spawn(router.clone().oneshot(request("GET", "/wait")));
    tokio::time::timeout(Duration::from_secs(2), started_rx.recv())
        .await
        .unwrap()
        .unwrap();
    let handle = metrics
        .operation(OperationKind::Inbound, "GET /wait")
        .unwrap();
    assert_eq!(handle.snapshot().active, 1);
    let rejected = router
        .clone()
        .oneshot(request("GET", "/wait"))
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
    let while_active = handle.snapshot();
    assert_eq!(
        (
            while_active.started,
            while_active.completed,
            while_active.active
        ),
        (2, 1, 1)
    );
    assert_eq!(while_active.outcome_count(OperationOutcome::Rejected), 1);
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    let completed = handle.snapshot();
    assert_eq!(
        (completed.started, completed.completed, completed.active),
        (2, 2, 0)
    );
    assert_eq!(completed.outcome_count(OperationOutcome::Cancelled), 1);
    assert_eq!(completed.latency.count, 2);
    assert_eq!(completed.errors, 1);
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn deadline_and_error_normalization_feed_metrics_and_invalid_parent_starts_new_trace() {
    let metrics = Metrics::new(32).unwrap();
    let running = Api::new("errors")
        .metrics(metrics.clone())
        .config(Config {
            request_timeout: Duration::from_millis(20),
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/wait", Access::Public, 200),
            pending::<&'static str>,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/fail", Access::Public, 200),
            || async { StatusCode::INTERNAL_SERVER_ERROR },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let timeout = tokio::time::timeout(
        Duration::from_secs(2),
        router.clone().oneshot(request("GET", "/wait")),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(timeout.status(), StatusCode::SERVICE_UNAVAILABLE);
    let timed = metrics
        .operation(OperationKind::Inbound, "GET /wait")
        .unwrap()
        .snapshot();
    assert_eq!(timed.outcome_count(OperationOutcome::Deadline), 1);
    assert_eq!(timed.active, 0);
    assert_eq!(timed.error_ratio(), Some(1.0));
    let mut malformed = request("GET", "/fail");
    malformed.headers_mut().insert(
        "traceparent",
        "00-00000000000000000000000000000000-0000000000000000-01"
            .parse()
            .unwrap(),
    );
    let failed = router.clone().oneshot(malformed).await.unwrap();
    assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(failed.headers()["content-type"], "application/problem+json");
    assert!(TraceContext::parse(failed.headers()["traceparent"].to_str().unwrap(), None).is_ok());
    to_bytes(failed.into_body(), 4096).await.unwrap();
    let failed_metrics = metrics
        .operation(OperationKind::Inbound, "GET /fail")
        .unwrap()
        .snapshot();
    assert_eq!(
        failed_metrics.outcome_count(OperationOutcome::ServerError),
        1
    );
    assert_eq!(failed_metrics.error_ratio(), Some(1.0));
    drop(router);
    running.shutdown().await.unwrap();
}

struct StartCounter(Arc<AtomicUsize>);
#[async_trait]
impl Resource for StartCounter {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[tokio::test]
async fn metric_catalog_exhaustion_precedes_resource_io() {
    let starts = Arc::new(AtomicUsize::new(0));
    let result = Api::new("bounded")
        .metrics(Metrics::new(1).unwrap())
        .resource(ResourceSpec::new(
            "must-not-start",
            StartCounter(starts.clone()),
        ))
        .build()
        .await;
    assert!(matches!(result, Err(AppError::Invalid(_))));
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}
