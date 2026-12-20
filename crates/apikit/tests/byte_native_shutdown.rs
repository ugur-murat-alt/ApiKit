//! A real stalled native writer is closed by the existing server drain owner.
#![cfg(feature = "byte-streams")]

use apikit_rs::{
    axum::{
        body::{Body, Bytes, HttpBody},
        http::StatusCode,
    },
    byte_streams::{ByteCapacityPolicy, ByteDownload},
    core::CancellationToken,
    Access, Api, AppError, ByteStreamContract, Config, Contract, Endpoint, HttpMethod,
    LifecycleConfig,
};
use http_body::Frame;
use std::{
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::AsyncWriteExt;

const CHUNK: usize = 64 * 1024;
const TOTAL: usize = 64 * 1024 * 1024;

struct Producer {
    remaining: usize,
    polls: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl HttpBody for Producer {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.polls.fetch_add(1, Ordering::SeqCst);
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        let size = self.remaining.min(CHUNK);
        self.remaining -= size;
        Poll::Ready(Some(Ok(Frame::data(Bytes::from(vec![0x5a; size])))))
    }
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_native_writer_is_forced_closed_and_reports_incomplete_drain() {
    let polls = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicBool::new(false));
    let handler_polls = polls.clone();
    let handler_dropped = dropped.clone();
    let running = Api::new("native-byte-drain")
        .config(Config {
            request_timeout: Duration::from_secs(10),
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .lifecycle(LifecycleConfig {
            drain_timeout: Duration::from_millis(30),
            abort_timeout: Duration::from_secs(1),
            shutdown_timeout: Duration::from_secs(2),
            ..LifecycleConfig::default()
        })
        .byte_capacity(ByteCapacityPolicy::default())
        .route(
            Endpoint::new(
                HttpMethod::Get,
                "/bytes",
                Access::Public,
                StatusCode::OK.as_u16(),
            )
            .contract(Contract::default().response_bytes(ByteStreamContract::new(
                TOTAL as u64,
                CHUNK,
                2 * CHUNK,
            ))),
            move || {
                let polls = handler_polls.clone();
                let dropped = handler_dropped.clone();
                async move {
                    ByteDownload::stream(
                        Body::new(Producer {
                            remaining: TOTAL,
                            polls,
                            dropped,
                        }),
                        TOTAL as u64,
                        CHUNK,
                    )
                }
            },
        )
        .build()
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let server = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    let mut client = tokio::net::TcpStream::connect(address).await.unwrap();
    client
        .write_all(b"GET /bytes HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    // Never read the response. Wait for native TCP pressure to stop body polling,
    // rather than assuming that a particular number of writes fills every OS.
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut previous = 0;
        let mut unchanged = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let current = polls.load(Ordering::SeqCst);
            assert!(
                !dropped.load(Ordering::SeqCst),
                "fixture completed before native backpressure"
            );
            if current > 0 && current == previous {
                unchanged += 1;
            } else {
                unchanged = 0;
            }
            if unchanged >= 3 {
                break;
            }
            previous = current;
        }
    })
    .await
    .unwrap();
    stop.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(3), server)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(outcome, Err(AppError::DrainTimeout { .. })),
        "forced cleanup must not report graceful success"
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "native socket cutoff must drop the producer"
    );
    drop(client);
}
