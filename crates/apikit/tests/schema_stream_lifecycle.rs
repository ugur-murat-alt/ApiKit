//! The contract checker and response body share one admission/deadline owner.
#![cfg(feature = "schema-validation")]

use apikit::{
    axum::{
        body::{to_bytes, Body, Bytes, HttpBody},
        extract::Extension,
        http::{header, HeaderMap, Request, StatusCode},
        response::{IntoResponse, Response},
        Json,
    },
    core::{
        metrics::{Metrics, OperationKind, OperationOutcome},
        OperationContext, Registry, Resource, ResourceError, ResourceSpec,
    },
    Access, Api, Config, Contract, Endpoint, HttpMethod, LifecycleConfig, PolicyProfile,
    RequestCancellation, RequestContext, RequestLimits, SchemaValidation,
};
use async_trait::async_trait;
use http_body::{Frame, SizeHint};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    future::{poll_fn, Future},
    pin::Pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use tower::ServiceExt;

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .expect("schema lifecycle must remain bounded")
}

fn endpoint(method: HttpMethod, path: &str) -> Endpoint {
    let schema = json!({"type":"object", "required":["value"],
        "properties":{"value":{"type":"integer"}}, "additionalProperties":false});
    let mut contract = Contract::default().response_json(schema.clone());
    if method == HttpMethod::Post {
        contract = contract.request_json(schema);
    }
    Endpoint::new(method, path, Access::Public, 200).contract(contract)
}

fn request(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

async fn problem(response: Response, expected: &str) {
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["code"], expected);
}

#[tokio::test]
async fn validated_buffers_retain_global_profile_and_endpoint_leases_until_consumption() {
    let metrics = Metrics::new(16).unwrap();
    let running = Api::new("buffered schema admission")
        .schema_validation(SchemaValidation::default())
        .metrics(metrics.clone())
        .config(Config {
            max_concurrent_requests: 4,
            ..Config::default()
        })
        .policy(
            "shared",
            PolicyProfile::new(Access::Public, Duration::from_secs(10), 2),
        )
        .route_with_limits(
            endpoint(HttpMethod::Get, "/endpoint").policy("shared"),
            RequestLimits::new().concurrency(1),
            || async { Json(json!({"value":1})) },
        )
        .route(
            endpoint(HttpMethod::Get, "/policy").policy("shared"),
            || async { Json(json!({"value":2})) },
        )
        .route(endpoint(HttpMethod::Get, "/global"), || async {
            Json(json!({"value":3}))
        })
        .build()
        .await
        .unwrap();
    let router = running.router();
    let endpoint_response = router.clone().oneshot(request("/endpoint")).await.unwrap();
    problem(
        router.clone().oneshot(request("/endpoint")).await.unwrap(),
        "endpoint_capacity_exceeded",
    )
    .await;
    let policy_response = router.clone().oneshot(request("/policy")).await.unwrap();
    problem(
        router.clone().oneshot(request("/policy")).await.unwrap(),
        "policy_capacity_exceeded",
    )
    .await;
    let global1 = router.clone().oneshot(request("/global")).await.unwrap();
    let global2 = router.clone().oneshot(request("/global")).await.unwrap();
    problem(
        router.clone().oneshot(request("/global")).await.unwrap(),
        "capacity_exceeded",
    )
    .await;
    assert_eq!(
        metrics
            .operation(OperationKind::Inbound, "GET /endpoint")
            .unwrap()
            .snapshot()
            .active,
        1
    );
    for response in [endpoint_response, policy_response, global1, global2] {
        assert_eq!(response.status(), StatusCode::OK);
        let value: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        assert!(value["value"].is_u64());
    }
    let snapshot = metrics
        .operation(OperationKind::Inbound, "GET /endpoint")
        .unwrap()
        .snapshot();
    assert_eq!((snapshot.completed, snapshot.active), (2, 0));
    assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::Rejected), 1);
    let resumed = router.clone().oneshot(request("/endpoint")).await.unwrap();
    assert_eq!(resumed.status(), StatusCode::OK);
    to_bytes(resumed.into_body(), 4096).await.unwrap();
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn rebuilt_schema_body_keeps_the_original_context_and_terminal_signals() {
    for cancel in [false, true] {
        let metrics = Metrics::new(16).unwrap();
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let running = Api::new("schema body terminal context")
            .schema_validation(SchemaValidation::default())
            .metrics(metrics.clone())
            .route(
                endpoint(HttpMethod::Get, "/value"),
                move |Extension(context): Extension<RequestContext>,
                      Extension(operation): Extension<OperationContext>,
                      Extension(cancellation): Extension<RequestCancellation>| {
                    let sender = sender.clone();
                    async move {
                        sender
                            .send((context, operation, cancellation))
                            .await
                            .unwrap();
                        Json(json!({"value":1}))
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_millis(500);
        let parent = RequestCancellation::new();
        let mut req = request("/value");
        req.extensions_mut().insert(RequestContext {
            id: "trusted-parent".into(),
            deadline,
        });
        req.extensions_mut().insert(parent.clone());
        let response = running.router().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (context, operation, cancellation) = receiver.recv().await.unwrap();
        assert_eq!(context.deadline, deadline);
        assert_eq!(
            operation.deadline(),
            tokio::time::Instant::from_std(deadline)
        );
        assert!(
            !cancellation.is_cancelled(),
            "buffering must not finish the request"
        );
        if cancel {
            parent.cancel();
        } else {
            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
        }
        assert!(to_bytes(response.into_body(), 4096).await.is_err());
        assert!(cancellation.is_cancelled());
        assert_eq!(
            parent.is_cancelled(),
            cancel,
            "child completion must not cancel its parent"
        );
        let snapshot = metrics
            .operation(OperationKind::Inbound, "GET /value")
            .unwrap()
            .snapshot();
        assert_eq!(
            (snapshot.started, snapshot.completed, snapshot.active),
            (1, 1, 0)
        );
        assert_eq!(
            snapshot.outcome_count(if cancel {
                OperationOutcome::Cancelled
            } else {
                OperationOutcome::Deadline
            }),
            1
        );
        assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 0);
        running.shutdown().await.unwrap();
    }
}

struct Frames {
    frames: VecDeque<Frame<Bytes>>,
    polls: Arc<AtomicUsize>,
}
impl HttpBody for Frames {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        this.polls.fetch_add(1, Ordering::SeqCst);
        Poll::Ready(this.frames.pop_front().map(Ok))
    }
    fn is_end_stream(&self) -> bool {
        self.frames.is_empty()
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(
            self.frames
                .iter()
                .filter_map(Frame::data_ref)
                .map(|bytes| bytes.len() as u64)
                .sum(),
        )
    }
}

#[tokio::test]
async fn schema_mode_leaves_untyped_stream_backpressure_and_trailers_intact() {
    let polls = Arc::new(AtomicUsize::new(0));
    let metrics = Metrics::new(16).unwrap();
    let running = Api::new("untyped stream with schema mode")
        .schema_validation(SchemaValidation::default())
        .metrics(metrics.clone())
        .route(
            Endpoint::new(HttpMethod::Get, "/stream", Access::Public, 200),
            {
                let polls = polls.clone();
                move || {
                    let polls = polls.clone();
                    async move {
                        let mut trailers = HeaderMap::new();
                        trailers.insert("x-finished", "yes".parse().unwrap());
                        Body::new(Frames {
                            frames: VecDeque::from([
                                Frame::data(Bytes::from_static(b"payload")),
                                Frame::trailers(trailers),
                            ]),
                            polls,
                        })
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let response = running.router().oneshot(request("/stream")).await.unwrap();
    assert_eq!(
        polls.load(Ordering::SeqCst),
        0,
        "untyped streams must not be eagerly read"
    );
    let handle = metrics
        .operation(OperationKind::Inbound, "GET /stream")
        .unwrap();
    let mut body = response.into_body();
    assert_eq!(body.size_hint().exact(), Some(7));
    let data = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(data.data_ref().unwrap().as_ref(), b"payload");
    assert_eq!(handle.snapshot().active, 1);
    let trailers = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(trailers.trailers_ref().unwrap()["x-finished"], "yes");
    assert!(body.is_end_stream());
    assert_eq!(handle.snapshot().active, 0);
    assert_eq!(
        handle.snapshot().outcome_count(OperationOutcome::Success),
        1
    );
    running.shutdown().await.unwrap();
}

#[derive(Clone, Default)]
struct Tracked(Arc<Mutex<Vec<&'static str>>>);
#[async_trait]
impl Resource for Tracked {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.0.lock().unwrap().push("resource_stopped");
        Ok(())
    }
}
struct PendingBody {
    entered: Arc<Notify>,
    tracked: Tracked,
}
impl HttpBody for PendingBody {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.entered.notify_one();
        Poll::Pending
    }
}
impl Drop for PendingBody {
    fn drop(&mut self) {
        self.tracked.0.lock().unwrap().push("body_dropped");
    }
}

#[tokio::test]
async fn forced_drain_cancels_schema_reads_and_drops_the_producer_before_resource_stop() {
    for pending_request in [false, true] {
        let tracked = Tracked::default();
        let entered = Arc::new(Notify::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let running = Api::new("schema read drain")
            .schema_validation(SchemaValidation::default())
            .config(Config {
                max_concurrent_requests: 1,
                ..Config::default()
            })
            .lifecycle(LifecycleConfig {
                drain_timeout: Duration::from_millis(20),
                abort_timeout: Duration::from_secs(1),
                ..LifecycleConfig::default()
            })
            .resource(ResourceSpec::new("tracked", tracked.clone()))
            .route(endpoint(HttpMethod::Post, "/value"), {
                let entered = entered.clone();
                let tracked = tracked.clone();
                let calls = calls.clone();
                move || {
                    let entered = entered.clone();
                    let tracked = tracked.clone();
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        (
                            [(header::CONTENT_TYPE, "application/json")],
                            Body::new(PendingBody { entered, tracked }),
                        )
                            .into_response()
                    }
                }
            })
            .build()
            .await
            .unwrap();
        let parent = RequestCancellation::new();
        let body = if pending_request {
            Body::new(PendingBody {
                entered: entered.clone(),
                tracked: tracked.clone(),
            })
        } else {
            Body::from("{\"value\":1}")
        };
        let mut request = Request::builder()
            .method("POST")
            .uri("/value")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body)
            .unwrap();
        request.extensions_mut().insert(parent.clone());
        let pending = tokio::spawn(running.router().oneshot(request));
        within(entered.notified()).await;
        assert!(tracked.0.lock().unwrap().is_empty());
        let shutdown = tokio::spawn(running.shutdown());
        let response = within(pending).await.unwrap().unwrap();
        problem(response, "request_cancelled").await;
        within(shutdown).await.unwrap().unwrap();
        assert_eq!(
            *tracked.0.lock().unwrap(),
            ["body_dropped", "resource_stopped"]
        );
        assert_eq!(calls.load(Ordering::SeqCst), usize::from(!pending_request));
        assert!(!parent.is_cancelled());
    }
}
