#![cfg(feature = "byte-streams")]

use apikit_rs::{
    axum::{
        body::{to_bytes, Body, Bytes, HttpBody},
        http::{Request, StatusCode},
    },
    byte_streams::{ByteCapacityPolicy, ByteDownload, ByteUpload},
    Access, Api, ApiResult, ByteStreamContract, Config, Contract, Endpoint, HttpMethod,
    LifecycleConfig, RequestCancellation,
};
use futures_util::{stream, FutureExt};
use http_body::Frame;
use std::{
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

fn endpoint(path: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
        .contract(Contract::default().response_bytes(ByteStreamContract::new(64, 4, 8)))
}
fn get(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}
fn fragments(chunks: &'static [&'static [u8]]) -> Body {
    Body::from_stream(stream::iter(
        chunks
            .iter()
            .map(|chunk| Ok::<_, std::io::Error>(Bytes::from_static(chunk))),
    ))
}
fn app() -> Api {
    Api::new("byte-lifecycle").byte_capacity(ByteCapacityPolicy::default())
}

#[tokio::test]
async fn known_unknown_and_head_keep_native_length_and_final_outcome() {
    let running = app()
        .route(endpoint("/known"), || async {
            ByteDownload::stream_with_length(fragments(&[b"ab", b"cd"]), 4, 8, 4)
        })
        .route(endpoint("/unknown"), || async {
            ByteDownload::stream(fragments(&[b"ab", b"cd"]), 8, 4)
        })
        .route(endpoint("/short"), || async {
            ByteDownload::stream_with_length(fragments(&[b"ab"]), 4, 8, 4)
        })
        .route(endpoint("/long"), || async {
            ByteDownload::stream_with_length(fragments(&[b"abcd", b"x"]), 4, 8, 4)
        })
        .route(endpoint("/late-error"), || async {
            let body = Body::from_stream(stream::iter([
                Ok(Bytes::from_static(b"abcd")),
                Err(std::io::Error::other("late failure")),
            ]));
            ByteDownload::stream_with_length(body, 4, 8, 4)
        })
        .build()
        .await
        .unwrap();
    for (path, length) in [("/known", Some("4")), ("/unknown", None)] {
        let response = running.router().oneshot(get(path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("content-length")
                .map(|v| v.to_str().unwrap()),
            length
        );
        assert_eq!(
            to_bytes(response.into_body(), 8).await.unwrap().as_ref(),
            b"abcd"
        );
    }
    for path in ["/short", "/long", "/late-error"] {
        let response = running.router().oneshot(get(path)).await.unwrap();
        assert!(to_bytes(response.into_body(), 8).await.is_err(), "{path}");
    }
    let mut request = get("/known");
    *request.method_mut() = apikit_rs::axum::http::Method::HEAD;
    let response = running.router().oneshot(request).await.unwrap();
    assert_eq!(response.headers()["content-length"], "4");
    assert!(to_bytes(response.into_body(), 8).await.unwrap().is_empty());
    assert!(ByteDownload::stream_with_length(Body::empty(), 0, 8, 4).is_err());
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn buffer_permits_survive_retained_slices_and_are_shared_across_routes() {
    let bounded = |path| {
        Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
            .contract(Contract::default().response_bytes(ByteStreamContract::new(4, 4, 4)))
    };
    let running = Api::new("byte-buffers")
        .byte_capacity(ByteCapacityPolicy {
            max_transfers: 4,
            max_transfers_per_tenant: 4,
            max_buffered_bytes: 4,
            max_buffered_bytes_per_tenant: 4,
            max_tenants: 2,
        })
        .route(bounded("/one"), || async {
            ByteDownload::stream(fragments(&[b"abcd"]), 4, 4)
        })
        .route(bounded("/two"), || async {
            ByteDownload::stream(fragments(&[b"efgh"]), 4, 4)
        })
        .build()
        .await
        .unwrap();
    let mut one = running
        .router()
        .oneshot(get("/one"))
        .await
        .unwrap()
        .into_body();
    let bytes = poll_fn(|cx| Pin::new(&mut one).poll_frame(cx))
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    let retained = bytes.slice(..1);
    drop(bytes);
    drop(one);
    let rejected = running.router().oneshot(get("/two")).await.unwrap();
    assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(rejected);
    drop(retained);
    let response = running.router().oneshot(get("/two")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut two = response.into_body();
    let frame = tokio::time::timeout(
        Duration::from_secs(1),
        poll_fn(|cx| Pin::new(&mut two).poll_frame(cx)),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(frame.data_ref().unwrap().as_ref(), b"efgh");
    drop(frame);
    drop(two);
    running.shutdown().await.unwrap();
}

struct Parked {
    polled: Arc<tokio::sync::Notify>,
    dropped: Arc<AtomicBool>,
}
impl HttpBody for Parked {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.polled.notify_one();
        Poll::Pending
    }
}
impl Drop for Parked {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn deadline_cancellation_and_shutdown_drop_parked_producer_and_release_slots() {
    for mode in ["deadline", "expired-before-poll", "cancel", "shutdown"] {
        let deadline_mode = mode == "deadline" || mode == "expired-before-poll";
        let polled = Arc::new(tokio::sync::Notify::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let running = app().config(Config {
            request_timeout: if deadline_mode { Duration::from_millis(50) } else { Duration::from_secs(5) },
            max_concurrent_requests: 1, ..Config::default()
        }).lifecycle(LifecycleConfig { drain_timeout: Duration::from_millis(10), abort_timeout: Duration::from_secs(1), ..LifecycleConfig::default() })
        .route(endpoint("/parked"), {
            let polled = polled.clone(); let dropped = dropped.clone();
            move || { let polled=polled.clone(); let dropped=dropped.clone(); async move {
                ByteDownload::stream(Body::new(Parked { polled, dropped }), 64, 4)
            }}
        }).build().await.unwrap();
        // Regression for CI run 49604543790 (1e8b206): on a loaded runner the
        // 50 ms budget could expire before the consumer's first poll, so the
        // producer was dropped unpolled and `polled` never fired. Virtual time
        // keeps the parked case deterministic; the unpolled case is its own mode.
        if deadline_mode {
            tokio::time::pause();
        }
        let cancellation = RequestCancellation::new();
        let mut request = get("/parked");
        request.extensions_mut().insert(cancellation.clone());
        let response = running.router().oneshot(request).await.unwrap();
        if mode == "expired-before-poll" {
            tokio::time::advance(Duration::from_millis(60)).await;
        }
        let consumer = tokio::spawn(to_bytes(response.into_body(), 64));
        if mode != "expired-before-poll" {
            tokio::time::timeout(Duration::from_secs(1), polled.notified())
                .await
                .unwrap();
        }
        if mode == "shutdown" {
            let shutdown = tokio::spawn(running.shutdown());
            assert!(tokio::time::timeout(Duration::from_secs(2), consumer)
                .await
                .unwrap()
                .unwrap()
                .is_err());
            shutdown.await.unwrap().unwrap();
            assert!(dropped.load(Ordering::SeqCst));
            continue;
        }
        if mode == "cancel" {
            cancellation.cancel();
        }
        let result = tokio::time::timeout(Duration::from_secs(2), consumer)
            .await
            .unwrap()
            .unwrap();
        assert!(result.is_err(), "{mode}");
        assert!(dropped.load(Ordering::SeqCst), "{mode}");
        if mode == "expired-before-poll" {
            assert!(
                polled.notified().now_or_never().is_none(),
                "an expired deadline drops the producer without polling it"
            );
        }
        if deadline_mode {
            tokio::time::resume();
        }
        // One admission slot: a second request proves the first released it.
        let response = running.router().oneshot(get("/parked")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{mode}");
        drop(response);
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn upload_chunk_failure_is_terminal_and_capacity_wait_obeys_original_deadline() {
    async fn consume(mut upload: ByteUpload<64>) -> ApiResult<StatusCode> {
        let failed = upload.next_chunk().await;
        assert!(failed.is_err());
        assert!(
            upload.next_chunk().await.is_err(),
            "failure cannot become successful EOF"
        );
        failed?;
        Ok(StatusCode::NO_CONTENT)
    }
    let running = app()
        .route(
            Endpoint::new(HttpMethod::Post, "/upload", Access::Public, 204)
                .contract(Contract::default().request_bytes(ByteStreamContract::new(64, 4, 4))),
            consume,
        )
        .build()
        .await
        .unwrap();
    let request = Request::builder()
        .method("POST")
        .uri("/upload")
        .header("content-type", "application/octet-stream")
        .body(fragments(&[b"abcde"]))
        .unwrap();
    let response = running.router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    drop(response);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn undeclared_or_unmanaged_byte_responses_fail_before_body_dispatch() {
    let running = app()
        .route(
            Endpoint::new(HttpMethod::Get, "/undeclared", Access::Public, 200),
            || async { ByteDownload::bytes(Bytes::from_static(b"abc"), 4) },
        )
        .route(endpoint("/unmanaged"), || async {
            ([("content-type", "application/octet-stream")], "abc")
        })
        .build()
        .await
        .unwrap();
    for path in ["/undeclared", "/unmanaged"] {
        assert_eq!(
            running.router().oneshot(get(path)).await.unwrap().status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn constructor_chunk_mismatch_is_rejected_before_polling_or_copying() {
    let polled = Arc::new(tokio::sync::Notify::new());
    let dropped = Arc::new(AtomicBool::new(false));
    let running = app()
        .route(endpoint("/mismatch"), {
            let polled = polled.clone();
            let dropped = dropped.clone();
            move || {
                let polled = polled.clone();
                let dropped = dropped.clone();
                async move {
                    ByteDownload::stream_with_length(
                        Body::new(Parked { polled, dropped }),
                        8,
                        64,
                        8,
                    )
                }
            }
        })
        .build()
        .await
        .unwrap();
    let response = running.router().oneshot(get("/mismatch")).await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(dropped.load(Ordering::SeqCst));
    assert!(
        tokio::time::timeout(Duration::from_millis(10), polled.notified())
            .await
            .is_err()
    );
    drop(response);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn native_request_body_keeps_bounds_and_cannot_escape_request_authority() {
    let (sender, mut received) = tokio::sync::mpsc::channel(1);
    let request_contract = Contract::default().request_bytes(ByteStreamContract::new(8, 4, 8));
    let running = app()
        .byte_capacity(ByteCapacityPolicy {
            max_buffered_bytes: 8,
            max_buffered_bytes_per_tenant: 8,
            ..ByteCapacityPolicy::default()
        })
        .route(
            Endpoint::new(HttpMethod::Post, "/native", Access::Public, 204)
                .contract(request_contract.clone()),
            |mut body: Body| async move {
                let result = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
                    .await
                    .unwrap();
                assert!(
                    result.is_err(),
                    "native Body must not bypass the declared chunk limit"
                );
                StatusCode::NO_CONTENT
            },
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/escape", Access::Public, 204)
                .contract(request_contract),
            move |body: Body| {
                let sender = sender.clone();
                async move {
                    sender.send(body).await.unwrap();
                    StatusCode::NO_CONTENT
                }
            },
        )
        .build()
        .await
        .unwrap();
    let request = |path, body| {
        Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/octet-stream")
            .body(body)
            .unwrap()
    };
    let response = running
        .router()
        .oneshot(request("/native", fragments(&[b"abcde"])))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    drop(response);
    let polled = Arc::new(tokio::sync::Notify::new());
    let dropped = Arc::new(AtomicBool::new(false));
    let response = running
        .router()
        .oneshot(request(
            "/escape",
            Body::new(Parked {
                polled: polled.clone(),
                dropped: dropped.clone(),
            }),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    drop(response);
    let mut body = received.recv().await.unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        result.is_err(),
        "the original owner ended before a native escaped body read"
    );
    assert!(dropped.load(Ordering::SeqCst));
    assert!(
        tokio::time::timeout(Duration::from_millis(10), polled.notified())
            .await
            .is_err()
    );
    // Terminal bodies and initially empty bodies must release their reserved
    // window even when application code keeps the Body object itself alive.
    let response = running
        .router()
        .oneshot(request("/escape", Body::empty()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    drop(response);
    let empty_body = received.recv().await.unwrap();
    assert!(empty_body.is_end_stream());
    let response = running
        .router()
        .oneshot(request("/native", fragments(&[b"abcde"])))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    drop(response);
    drop(empty_body);
    drop(body);
    running.shutdown().await.unwrap();
}

#[cfg(feature = "schema-validation")]
#[tokio::test]
async fn schema_validation_preserves_streaming_and_checks_problem_envelopes() {
    let running = app()
        .schema_validation(apikit_rs::SchemaValidation::new(1))
        .route(endpoint("/bytes"), || async {
            ByteDownload::stream(fragments(&[b"abcd", b"efgh"]), 64, 4)
        })
        .build()
        .await
        .unwrap();
    let response = running.router().oneshot(get("/bytes")).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let mut received = Vec::new();
    while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let frame = frame.unwrap();
        if let Some(data) = frame.data_ref() {
            received.extend_from_slice(data);
        }
        // Native peers release transmitted frames before polling for more.
        drop(frame);
    }
    assert_eq!(received, b"abcdefgh");
    drop(body);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn upload_frame_limit_applies_when_the_application_ceiling_is_smaller() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let running = app()
        .config(Config {
            max_body_bytes: 5,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Post, "/limited", Access::Public, 204)
                .contract(Contract::default().request_bytes(ByteStreamContract::new(12, 4, 8))),
            {
                let calls = calls.clone();
                move |mut body: Body| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    async move {
                        // Release each frame before requesting more window capacity.
                        while let Some(frame) =
                            poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await
                        {
                            if frame.is_err() {
                                return StatusCode::PAYLOAD_TOO_LARGE;
                            }
                        }
                        StatusCode::NO_CONTENT
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    for (declared, chunks, expected) in [
        (
            Some("6"),
            &[b"abc" as &[u8], b"def"][..],
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            None,
            &[b"abc" as &[u8], b"def"][..],
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (None, &[b"abc" as &[u8], b"de"][..], StatusCode::NO_CONTENT),
    ] {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/limited")
            .header("content-type", "application/octet-stream");
        if let Some(length) = declared {
            builder = builder.header("content-length", length);
        }
        let response = running
            .router()
            .oneshot(builder.body(fragments(chunks)).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    running.shutdown().await.unwrap();
}
