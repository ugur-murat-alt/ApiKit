//! Owned native TLS termination tests. Native WS/HTTP clients use a private
//! loopback bridge; OpenSSL verifies the encrypted hop. No deployment claim.
#![cfg(all(unix, feature = "websocket", feature = "sse", feature = "http-client"))]

#[path = "support/tls_proxy.rs"]
mod tls_proxy;

use apikit_rs::{
    core::{metrics::Metrics, CancellationToken, Registry, Resource, ResourceError, ResourceSpec},
    realtime::{ConnectionError, ConnectionPolicy},
    Access, Api, Endpoint, HttpMethod, LifecycleConfig,
};
use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use std::{
    future::Future,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(8), future)
        .await
        .expect("owned transport assertion must finish within its deadline")
}

#[derive(Default)]
struct Counters {
    active: AtomicUsize,
    created: AtomicUsize,
    dropped: AtomicUsize,
    stopped: AtomicUsize,
}
struct Tracked(Arc<Counters>);
#[async_trait]
impl Resource for Tracked {
    type Handle = Arc<Counters>;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        Ok(self.0.clone())
    }
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        assert_eq!(handle.active.load(Ordering::SeqCst), 0);
        assert_eq!(
            handle.created.load(Ordering::SeqCst),
            handle.dropped.load(Ordering::SeqCst)
        );
        handle.stopped.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
struct Guard(Arc<Counters>);
impl Guard {
    fn new(state: &apikit_rs::AppState) -> Self {
        let handle = state.resources().get::<Arc<Counters>>("tracked").unwrap();
        let handle = Arc::clone(handle.as_ref());
        handle.active.fetch_add(1, Ordering::SeqCst);
        handle.created.fetch_add(1, Ordering::SeqCst);
        Self(handle)
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
        self.0.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

fn policy() -> ConnectionPolicy {
    ConnectionPolicy {
        max_connections: 1,
        queue_capacity: 2,
        max_message_bytes: 32 * 1024,
        max_lifetime: Some(Duration::from_secs(30)),
        idle_timeout: Duration::from_secs(20),
        send_timeout: Duration::from_millis(250),
        heartbeat_interval: Duration::from_secs(10),
        heartbeat_timeout: Duration::from_secs(5),
        ..ConnectionPolicy::default()
    }
}
fn endpoint(path: &str, status: u16) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, status)
}
fn fixture(address: std::net::SocketAddr) -> tls_proxy::TlsProxy {
    tls_proxy::TlsProxy::start(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../scripts/transport_tls_fixture.py"),
        address,
        "http/1.1",
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "native Python/OpenSSL TLS acceptance; run explicitly with --ignored"]
async fn tls_proxy_ws_sse_disconnect_reclaim_capacity_and_shutdown_before_resources() {
    let counters = Arc::new(Counters::default());
    let metrics = Metrics::new(32).unwrap();
    let entered = Arc::new(Notify::new());
    let handler_entered = entered.clone();
    let running = Api::new("owned TLS realtime")
        .metrics(metrics.clone())
        .lifecycle(LifecycleConfig {
            drain_timeout: Duration::from_secs(3),
            ..LifecycleConfig::default()
        })
        .resource(ResourceSpec::new("tracked", Tracked(counters.clone())))
        .websocket::<u64, u64, _, _>(
            endpoint("/echo", 101),
            policy(),
            |state, mut connection| async move {
                let _guard = Guard::new(&state);
                while let Some(value) = connection.recv().await? {
                    connection.send(value).await?;
                }
                Ok(())
            },
        )
        .sse::<u64, _, _>(
            endpoint("/events", 200),
            policy(),
            move |state, connection| {
                let entered = handler_entered.clone();
                async move {
                    let _guard = Guard::new(&state);
                    connection.send(7).await?;
                    entered.notify_one();
                    std::future::pending::<Result<(), ConnectionError>>().await
                }
            },
        )
        .route(endpoint("/ok", 200), || async { "ok" })
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let server = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    let proxy = fixture(address);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let ok = within(client.get(format!("http://{}/ok", proxy.address)).send())
        .await
        .unwrap();
    assert_eq!(ok.status(), 200);
    assert!(ok.headers().contains_key("x-request-id"));
    assert_eq!(within(ok.text()).await.unwrap(), "ok");
    let (mut socket, _) = within(tokio_tungstenite::connect_async(format!(
        "ws://{}/echo",
        proxy.address
    )))
    .await
    .unwrap();
    socket.send(Message::Text("42".into())).await.unwrap();
    assert_eq!(
        within(socket.next()).await.unwrap().unwrap(),
        Message::Text("42".into())
    );
    drop(socket); // actual peer loss, no close handshake
    within(async {
        while tasks.report().unfinished != 0
            || metrics
                .snapshot()
                .operations
                .iter()
                .any(|item| item.active != 0)
        {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(counters.active.load(Ordering::SeqCst), 0);
    let (mut socket, _) = within(tokio_tungstenite::connect_async(format!(
        "ws://{}/echo",
        proxy.address
    )))
    .await
    .unwrap();
    socket.send(Message::Text("43".into())).await.unwrap();
    assert_eq!(
        within(socket.next()).await.unwrap().unwrap(),
        Message::Text("43".into())
    );
    let response = within(
        client
            .get(format!("http://{}/events", proxy.address))
            .send(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    let mut events = response.bytes_stream();
    let event = within(async {
        let mut event = Vec::new();
        // HTTP body chunks are not SSE event boundaries. Keep the assertion
        // valid when the native transport splits the first event arbitrarily.
        while !event.windows(2).any(|bytes| bytes == b"\n\n") {
            let chunk = events.next().await.unwrap().unwrap();
            assert!(event.len() + chunk.len() <= 1024);
            event.extend_from_slice(&chunk);
        }
        event
    })
    .await;
    assert!(std::str::from_utf8(&event).unwrap().contains("data: 7"));
    within(entered.notified()).await;
    drop(events);
    within(async {
        while tasks.report().unfinished != 1
            || metrics
                .snapshot()
                .operations
                .iter()
                .filter(|item| item.name.starts_with("rt.connection "))
                .map(|item| item.active)
                .sum::<u64>()
                != 1
        {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(counters.active.load(Ordering::SeqCst), 1);
    let response = within(
        client
            .get(format!("http://{}/events", proxy.address))
            .send(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    within(entered.notified()).await;
    assert_eq!(counters.active.load(Ordering::SeqCst), 2);
    // Keep both clients alive: application shutdown must own producer cleanup.
    stop.cancel();
    let closed = within(socket.next()).await;
    assert!(matches!(closed, Some(Ok(Message::Close(_))) | None));
    drop((socket, response, client));
    within(server).await.unwrap().unwrap();
    assert_eq!(tasks.report().unfinished, 0);
    assert_eq!(counters.created.load(Ordering::SeqCst), 4);
    assert_eq!(counters.dropped.load(Ordering::SeqCst), 4);
    assert_eq!(counters.stopped.load(Ordering::SeqCst), 1);
    assert!(metrics
        .snapshot()
        .operations
        .iter()
        .all(|item| item.active == 0));
    proxy.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "native Python/OpenSSL slow-peer acceptance; run explicitly with --ignored"]
async fn tls_proxy_slow_sse_peer_exhausts_only_bounded_queue_and_releases_producer() {
    let counters = Arc::new(Counters::default());
    let backpressure = Arc::new(AtomicUsize::new(0));
    let sent = Arc::new(AtomicUsize::new(0));
    let handler_backpressure = backpressure.clone();
    let handler_sent = sent.clone();
    let running = Api::new("owned TLS slow receiver")
        .resource(ResourceSpec::new("tracked", Tracked(counters.clone())))
        .sse::<String, _, _>(
            endpoint("/events", 200),
            policy(),
            move |state, connection| {
                let backpressure = handler_backpressure.clone();
                let sent = handler_sent.clone();
                async move {
                    let _guard = Guard::new(&state);
                    let payload = "x".repeat(16 * 1024);
                    for _ in 0..4096 {
                        match connection.send(payload.clone()).await {
                            Ok(()) => {
                                sent.fetch_add(1, Ordering::SeqCst);
                            }
                            Err(ConnectionError::Backpressure) => {
                                backpressure.store(1, Ordering::SeqCst);
                                return Ok(());
                            }
                            Err(error) => return Err(error),
                        }
                    }
                    panic!("slow peer consumed the finite 64 MiB work cap without backpressure");
                }
            },
        )
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let server = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    let proxy = fixture(address);
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let response = within(
        client
            .get(format!("http://{}/events", proxy.address))
            .send(),
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    // Retain an unconsumed body. Proxy buffers, native buffers and application
    // queue are all finite; the producer's own send deadline must end its work.
    within(async {
        while backpressure.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    within(async {
        while counters.active.load(Ordering::SeqCst) != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!((2..4096).contains(&sent.load(Ordering::SeqCst)));
    eprintln!(
        "TLS SSE slow peer: admitted_messages={}, queue_capacity=2, message_bytes=16384",
        sent.load(Ordering::SeqCst)
    );
    drop((response, client));
    stop.cancel();
    within(server).await.unwrap().unwrap();
    assert_eq!(tasks.report().unfinished, 0);
    assert_eq!(counters.stopped.load(Ordering::SeqCst), 1);
    proxy.close();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "native Python/OpenSSL slow-peer acceptance; run explicitly with --ignored"]
async fn tls_proxy_slow_websocket_peer_preserves_backpressure_and_returns_capacity() {
    use apikit_rs::core::metrics::OperationOutcome;
    use std::sync::Mutex;
    let counters = Arc::new(Counters::default());
    let metrics = Metrics::new(32).unwrap();
    let context = Arc::new(Mutex::new(None));
    let handler_context = context.clone();
    let sent = Arc::new(AtomicUsize::new(0));
    let handler_sent = sent.clone();
    let running = Api::new("owned TLS unread WebSocket")
        .metrics(metrics.clone())
        .resource(ResourceSpec::new("tracked", Tracked(counters.clone())))
        .websocket::<(), String, _, _>(
            endpoint("/flood", 101),
            policy(),
            move |state, connection| {
                let context = handler_context.clone();
                let sent = handler_sent.clone();
                async move {
                    let _guard = Guard::new(&state);
                    *context.lock().unwrap() = Some(connection.context().clone());
                    let payload = "x".repeat(16 * 1024);
                    for _ in 0..4096 {
                        connection.send(payload.clone()).await?;
                        sent.fetch_add(1, Ordering::SeqCst);
                    }
                    panic!("unread WS consumed the finite 64 MiB work cap without backpressure");
                }
            },
        )
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let server = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    let proxy = fixture(address);
    let (socket, _) = within(tokio_tungstenite::connect_async(format!(
        "ws://{}/flood",
        proxy.address
    )))
    .await
    .unwrap();
    // No reads after the native upgrade; wait for the real write/send deadline.
    within(async {
        loop {
            let snapshot = metrics.snapshot();
            let complete = snapshot.operations.iter().any(|item| {
                item.name == "rt.connection GET /flood" && item.completed == 1 && item.active == 0
            });
            if complete && tasks.report().unfinished == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(
        context.lock().unwrap().as_ref().unwrap().check(),
        Err(ConnectionError::Backpressure)
    );
    let snapshot = metrics.snapshot();
    let connection = snapshot
        .operations
        .iter()
        .find(|item| item.name == "rt.connection GET /flood")
        .unwrap();
    assert_eq!(connection.outcome_count(OperationOutcome::Rejected), 1);
    assert_eq!(counters.active.load(Ordering::SeqCst), 0);
    assert!((2..4096).contains(&sent.load(Ordering::SeqCst)));
    eprintln!(
        "TLS WS slow peer: admitted_messages={}, queue_capacity=2, message_bytes=16384",
        sent.load(Ordering::SeqCst)
    );
    drop(socket);
    // Reuse that exact route's single connection capacity after backpressure.
    let (mut recovered, _) = within(tokio_tungstenite::connect_async(format!(
        "ws://{}/flood",
        proxy.address
    )))
    .await
    .unwrap();
    let frame = within(recovered.next()).await.unwrap().unwrap();
    let Message::Text(text) = frame else {
        panic!("recovered WS did not return a typed application message");
    };
    assert_eq!(
        serde_json::from_str::<String>(&text).unwrap().len(),
        16 * 1024
    );
    drop(recovered);
    stop.cancel();
    within(server).await.unwrap().unwrap();
    assert_eq!(tasks.report().unfinished, 0);
    assert_eq!(counters.created.load(Ordering::SeqCst), 2);
    assert_eq!(counters.dropped.load(Ordering::SeqCst), 2);
    assert_eq!(counters.stopped.load(Ordering::SeqCst), 1);
    proxy.close();
}
