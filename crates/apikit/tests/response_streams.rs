use apikit_rs::{
    axum::{
        body::{to_bytes, Body, Bytes, HttpBody},
        http::{HeaderMap, Request, StatusCode},
        response::Response,
        Router,
    },
    core::metrics::{Metrics, OperationKind, OperationOutcome},
    Access, Api, Config, Endpoint, FromScope, HttpMethod, LifecycleConfig, PolicyProfile,
    RequestCancellation, RequestLimits,
};
use http_body::{Frame, SizeHint};
use std::{
    collections::VecDeque,
    future::poll_fn,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};
use tower::ServiceExt;

fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap()
}
async fn send(router: &Router, method: &str, path: &str) -> Response {
    router.clone().oneshot(request(method, path)).await.unwrap()
}
fn pending_body() -> Body {
    Body::from_stream(futures_util::stream::pending::<Result<Bytes, std::io::Error>>())
}
async fn problem(response: Response, code: &str) {
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(value["code"], code);
}

#[tokio::test]
async fn response_bodies_retain_global_shared_policy_and_endpoint_capacity() {
    let running = Api::new("stream-capacity")
        .config(Config {
            max_concurrent_requests: 4,
            ..Config::default()
        })
        .policy(
            "shared",
            PolicyProfile::new(Access::Public, Duration::from_secs(10), 2),
        )
        .route_with_limits(
            Endpoint::new(HttpMethod::Get, "/endpoint", Access::Public, 200).policy("shared"),
            RequestLimits::new().concurrency(1),
            || async { pending_body() },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/policy", Access::Public, 200).policy("shared"),
            || async { pending_body() },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/global", Access::Public, 200),
            || async { pending_body() },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let endpoint = send(&router, "GET", "/endpoint").await;
    assert_eq!(endpoint.status(), StatusCode::OK);
    problem(
        send(&router, "GET", "/endpoint").await,
        "endpoint_capacity_exceeded",
    )
    .await;
    let policy = send(&router, "GET", "/policy").await;
    assert_eq!(policy.status(), StatusCode::OK);
    problem(
        send(&router, "GET", "/policy").await,
        "policy_capacity_exceeded",
    )
    .await;
    let global1 = send(&router, "GET", "/global").await;
    let global2 = send(&router, "GET", "/global").await;
    assert_eq!(global1.status(), StatusCode::OK);
    assert_eq!(global2.status(), StatusCode::OK);
    problem(send(&router, "GET", "/global").await, "capacity_exceeded").await;
    drop((endpoint, policy, global1, global2));
    let resumed = send(&router, "GET", "/endpoint").await;
    assert_eq!(resumed.status(), StatusCode::OK);
    drop(resumed);
    drop(router);
    running.shutdown().await.unwrap();
}

struct Frames(VecDeque<Frame<Bytes>>);
impl HttpBody for Frames {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Ready(self.get_mut().0.pop_front().map(Ok))
    }
    fn is_end_stream(&self) -> bool {
        self.0.is_empty()
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(
            self.0
                .iter()
                .filter_map(Frame::data_ref)
                .map(|bytes| bytes.len() as u64)
                .sum(),
        )
    }
}

#[tokio::test]
async fn body_frames_trailers_size_hint_and_completion_are_preserved() {
    let metrics = Metrics::new(16).unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let running = Api::new("frames")
        .metrics(metrics.clone())
        .route(
            Endpoint::new(HttpMethod::Get, "/frames", Access::Public, 200),
            move |FromScope(cancellation): FromScope<RequestCancellation>| {
                let sender = sender.clone();
                async move {
                    sender.send(cancellation).await.unwrap();
                    let mut trailers = HeaderMap::new();
                    trailers.insert("x-finished", "yes".parse().unwrap());
                    Body::new(Frames(VecDeque::from([
                        Frame::data(Bytes::from_static(b"payload")),
                        Frame::trailers(trailers),
                    ])))
                }
            },
        )
        .build()
        .await
        .unwrap();
    let response = send(&running.router(), "GET", "/frames").await;
    let cancellation = receiver.recv().await.unwrap();
    let handle = metrics
        .operation(OperationKind::Inbound, "GET /frames")
        .unwrap();
    assert_eq!(handle.snapshot().active, 1);
    assert!(!cancellation.is_cancelled());
    let mut body = response.into_body();
    assert_eq!(body.size_hint().exact(), Some(7));
    let data = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(data.data_ref().unwrap().as_ref(), b"payload");
    assert!(!cancellation.is_cancelled());
    let trailers = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(trailers.trailers_ref().unwrap()["x-finished"], "yes");
    assert!(cancellation.is_cancelled());
    assert!(body.is_end_stream());
    assert_eq!(handle.snapshot().active, 0);
    assert_eq!(
        handle.snapshot().outcome_count(OperationOutcome::Success),
        1
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn pending_body_wakes_at_original_deadline_and_releases_admission() {
    let metrics = Metrics::new(16).unwrap();
    let running = Api::new("body-deadline")
        .metrics(metrics.clone())
        .config(Config {
            // Long enough for the answer to begin on a busy machine.
            request_timeout: Duration::from_millis(200),
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/pending", Access::Public, 200),
            || async { pending_body() },
        )
        .build()
        .await
        .unwrap();
    let body = send(&running.router(), "GET", "/pending").await.into_body();
    // A pending producer must still wake at the original registered deadline.
    assert!(
        tokio::time::timeout(Duration::from_secs(1), to_bytes(body, 4096))
            .await
            .unwrap()
            .is_err()
    );
    let snapshot = metrics
        .operation(OperationKind::Inbound, "GET /pending")
        .unwrap()
        .snapshot();
    assert_eq!(snapshot.active, 0);
    assert_eq!(snapshot.outcome_count(OperationOutcome::Deadline), 1);
    let resumed = send(&running.router(), "GET", "/pending").await;
    assert_eq!(resumed.status(), StatusCode::OK);
    drop(resumed);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn parent_cancellation_and_body_error_are_terminal_exactly_once() {
    let metrics = Metrics::new(16).unwrap();
    let running = Api::new("terminal-bodies")
        .metrics(metrics.clone())
        .route(
            Endpoint::new(HttpMethod::Get, "/pending", Access::Public, 200),
            || async { pending_body() },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/error", Access::Public, 200),
            || async {
                Body::from_stream(futures_util::stream::iter([Err::<Bytes, _>(
                    std::io::Error::other("producer failed"),
                )]))
            },
        )
        .build()
        .await
        .unwrap();
    let parent = RequestCancellation::new();
    let mut request = request("GET", "/pending");
    request.extensions_mut().insert(parent.clone());
    let response = running.router().oneshot(request).await.unwrap();
    parent.cancel();
    assert!(to_bytes(response.into_body(), 4096).await.is_err());
    assert!(to_bytes(
        send(&running.router(), "GET", "/error").await.into_body(),
        4096
    )
    .await
    .is_err());
    for (name, outcome) in [
        ("GET /pending", OperationOutcome::Cancelled),
        ("GET /error", OperationOutcome::ServerError),
    ] {
        let snapshot = metrics
            .operation(OperationKind::Inbound, name)
            .unwrap()
            .snapshot();
        assert_eq!(
            (snapshot.started, snapshot.completed, snapshot.active),
            (1, 1, 0)
        );
        assert_eq!(snapshot.outcome_count(outcome), 1);
    }
    running.shutdown().await.unwrap();
}

struct SleepingProducer {
    polled: Arc<tokio::sync::Notify>,
    dropped: Arc<AtomicBool>,
}

impl HttpBody for SleepingProducer {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.polled.notify_one();
        // The producer never wakes the consumer. Only the managed request's
        // registered cancellation/forced-drain waiters can make progress.
        Poll::Pending
    }
}

impl Drop for SleepingProducer {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn parked_body_is_woken_by_parent_cancellation_and_forced_drain() {
    for forced in [false, true] {
        let polled = Arc::new(tokio::sync::Notify::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let metrics = Metrics::new(16).unwrap();
        let running = Api::new("parked-cancellation")
            .metrics(metrics.clone())
            .config(Config {
                max_concurrent_requests: 1,
                ..Config::default()
            })
            .lifecycle(LifecycleConfig {
                drain_timeout: Duration::from_millis(10),
                abort_timeout: Duration::from_secs(1),
                ..LifecycleConfig::default()
            })
            .route(
                Endpoint::new(HttpMethod::Get, "/parked", Access::Public, 200),
                {
                    let polled = polled.clone();
                    let dropped = dropped.clone();
                    move || {
                        let polled = polled.clone();
                        let dropped = dropped.clone();
                        async move { Body::new(SleepingProducer { polled, dropped }) }
                    }
                },
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/ready", Access::Public, 204),
                || async { StatusCode::NO_CONTENT },
            )
            .build()
            .await
            .unwrap();
        let parent = RequestCancellation::new();
        let mut incoming = request("GET", "/parked");
        incoming.extensions_mut().insert(parent.clone());
        let response = running.router().oneshot(incoming).await.unwrap();
        let consumer = tokio::spawn(to_bytes(response.into_body(), 4096));
        tokio::time::timeout(Duration::from_secs(1), polled.notified())
            .await
            .unwrap();
        assert!(!dropped.load(Ordering::SeqCst));
        let handle = metrics
            .operation(OperationKind::Inbound, "GET /parked")
            .unwrap();
        assert_eq!(handle.snapshot().active, 1);

        if forced {
            let shutdown = tokio::spawn(running.shutdown());
            assert!(tokio::time::timeout(Duration::from_secs(1), consumer)
                .await
                .unwrap()
                .unwrap()
                .is_err());
            tokio::time::timeout(Duration::from_secs(1), shutdown)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(
                !parent.is_cancelled(),
                "drain cancels only the request child"
            );
        } else {
            parent.cancel();
            assert!(tokio::time::timeout(Duration::from_secs(1), consumer)
                .await
                .unwrap()
                .unwrap()
                .is_err());
            assert_eq!(
                send(&running.router(), "GET", "/ready").await.status(),
                StatusCode::NO_CONTENT,
                "interrupted body releases the only admission permit"
            );
            running.shutdown().await.unwrap();
        }
        assert!(dropped.load(Ordering::SeqCst));
        let snapshot = handle.snapshot();
        assert_eq!(
            (snapshot.started, snapshot.completed, snapshot.active),
            (1, 1, 0)
        );
        assert_eq!(snapshot.outcome_count(OperationOutcome::Cancelled), 1);
        assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 0);
    }
}

struct CancellingBody(RequestCancellation);
impl HttpBody for CancellingBody {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.0.cancel();
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(
            b"must not escape",
        )))))
    }
}

#[tokio::test]
async fn ready_producer_cancellation_cannot_emit_a_frame_or_record_success() {
    let metrics = Metrics::new(16).unwrap();
    let running = Api::new("ready-cancel")
        .metrics(metrics.clone())
        .route(
            Endpoint::new(HttpMethod::Get, "/cancel", Access::Public, 200),
            |FromScope(cancellation): FromScope<RequestCancellation>| async move {
                Body::new(CancellingBody(cancellation))
            },
        )
        .build()
        .await
        .unwrap();
    let mut body = send(&running.router(), "GET", "/cancel").await.into_body();
    assert!(poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
        .await
        .unwrap()
        .is_err());
    let snapshot = metrics
        .operation(OperationKind::Inbound, "GET /cancel")
        .unwrap()
        .snapshot();
    assert_eq!(snapshot.outcome_count(OperationOutcome::Cancelled), 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 0);
    assert_eq!(snapshot.active, 0);
    running.shutdown().await.unwrap();
}

struct CancellingPendingBody {
    cancellation: RequestCancellation,
    metrics: Metrics,
    dropped_with_lease: Arc<AtomicBool>,
}

impl HttpBody for CancellingPendingBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.cancellation.cancel();
        // No producer wake: cancellation occurs before the managed body has
        // registered its lazy waiters, so its same-poll recheck must observe it.
        Poll::Pending
    }
}

impl Drop for CancellingPendingBody {
    fn drop(&mut self) {
        let active = self
            .metrics
            .operation(OperationKind::Inbound, "GET /pending-cancel")
            .unwrap()
            .snapshot()
            .active;
        self.dropped_with_lease.store(active == 1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn cancellation_inside_first_pending_poll_drops_producer_before_releasing_lease() {
    let metrics = Metrics::new(16).unwrap();
    let dropped_with_lease = Arc::new(AtomicBool::new(false));
    let running = Api::new("pending-cancel")
        .metrics(metrics.clone())
        .config(Config {
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/pending-cancel", Access::Public, 200),
            {
                let metrics = metrics.clone();
                let dropped_with_lease = dropped_with_lease.clone();
                move |FromScope(cancellation): FromScope<RequestCancellation>| {
                    let metrics = metrics.clone();
                    let dropped_with_lease = dropped_with_lease.clone();
                    async move {
                        Body::new(CancellingPendingBody {
                            cancellation,
                            metrics,
                            dropped_with_lease,
                        })
                    }
                }
            },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/resumed", Access::Public, 204),
            || async { StatusCode::NO_CONTENT },
        )
        .build()
        .await
        .unwrap();
    let mut body = send(&running.router(), "GET", "/pending-cancel")
        .await
        .into_body();
    let first = poll_fn(|cx| Poll::Ready(Pin::new(&mut body).poll_frame(cx))).await;
    assert!(matches!(first, Poll::Ready(Some(Err(_)))));
    assert!(dropped_with_lease.load(Ordering::SeqCst));
    assert!(poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
        .await
        .is_none());
    let snapshot = metrics
        .operation(OperationKind::Inbound, "GET /pending-cancel")
        .unwrap()
        .snapshot();
    assert_eq!(
        (snapshot.started, snapshot.completed, snapshot.active),
        (1, 1, 0)
    );
    assert_eq!(snapshot.outcome_count(OperationOutcome::Cancelled), 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 0);
    assert_eq!(
        send(&running.router(), "GET", "/resumed").await.status(),
        StatusCode::NO_CONTENT
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn head_keeps_native_content_length_and_releases_without_body_polling() {
    let metrics = Metrics::new(16).unwrap();
    let running = Api::new("head-body")
        .metrics(metrics.clone())
        .config(Config {
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/value", Access::Public, 200),
            || async { "value" },
        )
        .build()
        .await
        .unwrap();
    let response = send(&running.router(), "HEAD", "/value").await;
    assert_eq!(response.headers()["content-length"], "5");
    assert!(response.body().is_end_stream());
    let snapshot = metrics
        .operation(OperationKind::Inbound, "HEAD /value")
        .unwrap()
        .snapshot();
    assert_eq!((snapshot.completed, snapshot.active), (1, 0));
    assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 1);
    drop(response);
    let value = send(&running.router(), "GET", "/value").await;
    assert_eq!(value.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(value.into_body(), 32).await.unwrap().as_ref(),
        b"value"
    );
    running.shutdown().await.unwrap();
}
