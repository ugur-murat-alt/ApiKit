use apikit_rs::{
    axum::{
        body::{Body, Bytes},
        extract::State,
        http::{Request, StatusCode},
    },
    core::{
        CancellationToken, HealthPollingPolicy, Registry, Resource, ResourceError, ResourceSpec,
        SpawnError, TaskFailure,
    },
    Access, Api, AppError, AppState, Config, Endpoint, HttpMethod, LifecycleConfig,
};
use async_trait::async_trait;
use std::{
    future::{pending, Future},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::Notify;
use tower::ServiceExt;

const WAIT: Duration = Duration::from_secs(3);
async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .expect("bounded application lifecycle")
}

#[derive(Clone, Default)]
struct Tracked {
    events: Arc<Mutex<Vec<&'static str>>>,
    starts: Arc<AtomicUsize>,
    stops: Arc<AtomicUsize>,
    stopped: Arc<Notify>,
}
#[async_trait]
impl Resource for Tracked {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.events.lock().unwrap().push("resource_stopped");
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.stopped.notify_one();
        Ok(())
    }
}

fn short_limits() -> LifecycleConfig {
    LifecycleConfig {
        drain_timeout: Duration::from_millis(30),
        abort_timeout: Duration::from_millis(200),
        task_grace_timeout: Duration::from_millis(30),
        task_abort_timeout: Duration::from_millis(200),
        ..LifecycleConfig::default()
    }
}

#[tokio::test]
async fn app_state_tasks_share_owner_close_admission_and_finish_before_resources() {
    let tracked = Tracked::default();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let running = Api::new("task-order")
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .route(
            Endpoint::new(HttpMethod::Get, "/spawn", Access::Public, 200),
            {
                let tracked = tracked.clone();
                move |State(state): State<AppState>| {
                    let tracked = tracked.clone();
                    let sender = sender.clone();
                    async move {
                        let escaped_state = state.clone();
                        state
                            .tasks()
                            .spawn_named("owned-worker", move |token| async move {
                                sender.send(escaped_state).await.unwrap();
                                token.cancelled().await;
                                assert_eq!(tracked.stops.load(Ordering::SeqCst), 0);
                                tracked.events.lock().unwrap().push("worker_finished");
                                Ok(())
                            })
                            .unwrap();
                        StatusCode::NO_CONTENT
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let router = running.router();
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/spawn")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    drop(response);
    let retained_state = within(receiver.recv()).await.unwrap();
    assert!(retained_state.resources().contains("tracked"));
    within(running.shutdown()).await.unwrap();
    assert_eq!(
        *tracked.events.lock().unwrap(),
        ["worker_finished", "resource_stopped"]
    );
    assert_eq!(
        (tasks.report().completed, tasks.report().unfinished),
        (1, 0)
    );
    assert!(matches!(
        tasks.spawn_named("late", |_| async { Ok(()) }),
        Err(SpawnError::Closed)
    ));
    assert!(matches!(
        retained_state
            .clone()
            .tasks()
            .spawn_named("retained-state", |_| async { Ok(()) }),
        Err(SpawnError::Closed),
    ));
    drop(retained_state);
    assert_eq!(tracked.starts.load(Ordering::SeqCst), 1);
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
    let rejected = router
        .oneshot(
            Request::builder()
                .uri("/spawn")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        rejected.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "escaped router cannot use stopped resources"
    );
}

#[tokio::test]
async fn poller_and_application_jobs_share_one_capacity_and_drop_cleanup_owner() {
    let tracked = Tracked::default();
    let running = Api::new("shared-task-owner")
        .lifecycle(LifecycleConfig {
            max_background_tasks: 2,
            ..short_limits()
        })
        .health_polling(HealthPollingPolicy::default())
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    assert_eq!(
        tasks.report().unfinished,
        1,
        "one supervised poller occupies an ordinary task slot"
    );
    tasks
        .spawn_named("worker", |token| async move {
            token.cancelled().await;
            Ok(())
        })
        .unwrap();
    assert!(matches!(
        tasks.spawn_named("excess", |_| async { Ok(()) }),
        Err(SpawnError::Capacity)
    ));
    drop(running);
    within(tracked.stopped.notified()).await;
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
    assert_eq!(
        (tasks.report().completed, tasks.report().unfinished),
        (2, 0)
    );
    assert!(matches!(
        tasks.spawn_named("late", |_| async { Ok(()) }),
        Err(SpawnError::Closed)
    ));
}

#[tokio::test]
async fn failed_and_forced_tasks_remain_visible_while_resources_still_stop() {
    for fail in [true, false] {
        let tracked = Tracked::default();
        let running = Api::new("task-failure")
            .lifecycle(short_limits())
            .resource(ResourceSpec::new("tracked", tracked.clone()))
            .build()
            .await
            .unwrap();
        let tasks = running.tasks().clone();
        tasks
            .spawn_named("job", move |_| async move {
                if fail {
                    Err(TaskFailure)
                } else {
                    pending().await
                }
            })
            .unwrap();
        let Err(AppError::TaskShutdown(report)) = within(running.shutdown()).await else {
            panic!("failed or forced application jobs must remain visible");
        };
        if fail {
            assert_eq!(report.failed, 1);
        } else {
            assert_eq!(report.cancelled, 1);
        }
        assert_eq!(report.unfinished, 0);
        assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
        assert_eq!(tasks.report().unfinished, 0);
    }
}

#[tokio::test]
async fn invalid_lifecycle_and_polling_policy_fail_before_resource_io() {
    let tracked = Tracked::default();
    let invalid = Api::new("bad-limits")
        .lifecycle(LifecycleConfig {
            max_connections: 0,
            ..LifecycleConfig::default()
        })
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .build()
        .await;
    assert!(matches!(invalid, Err(AppError::Invalid(_))));
    let invalid = Api::new("bad-health")
        .health_polling(HealthPollingPolicy {
            interval: Duration::ZERO,
            ..HealthPollingPolicy::default()
        })
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .build()
        .await;
    assert!(matches!(invalid, Err(AppError::Invalid(_))));
    assert_eq!(tracked.starts.load(Ordering::SeqCst), 0);
}

async fn connect(address: std::net::SocketAddr) -> tokio::net::TcpStream {
    within(async {
        loop {
            match tokio::net::TcpStream::connect(address).await {
                Ok(stream) => return stream,
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                    tokio::task::yield_now().await
                }
                Err(error) => panic!("loopback connect failed: {error}"),
            }
        }
    })
    .await
}
async fn write_request(stream: &tokio::net::TcpStream, path: &str) {
    within(async {
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        let mut bytes = request.as_bytes();
        while !bytes.is_empty() {
            stream.writable().await.unwrap();
            match stream.try_write(bytes) {
                Ok(0) => panic!("socket closed before request"),
                Ok(written) => bytes = &bytes[written..],
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("loopback write failed: {error}"),
            }
        }
    })
    .await;
}

struct Producer {
    tracked: Tracked,
}
impl futures_util::Stream for Producer {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        std::task::Poll::Pending
    }
}
impl Drop for Producer {
    fn drop(&mut self) {
        assert_eq!(self.tracked.stops.load(Ordering::SeqCst), 0);
        self.tracked.events.lock().unwrap().push("producer_dropped");
    }
}

#[tokio::test]
async fn forced_socket_drain_drops_stream_producer_before_resource_stop() {
    let tracked = Tracked::default();
    let entered = Arc::new(Notify::new());
    let running = Api::new("forced-drain")
        .lifecycle(short_limits())
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .route(
            Endpoint::new(HttpMethod::Get, "/stream", Access::Public, 200),
            {
                let tracked = tracked.clone();
                let entered = entered.clone();
                move || {
                    let tracked = tracked.clone();
                    let entered = entered.clone();
                    async move {
                        entered.notify_one();
                        Body::from_stream(Producer { tracked })
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let reserved = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let shutdown = CancellationToken::new();
    let serve = tokio::spawn(running.serve_with_shutdown(address, shutdown.clone()));
    let client = connect(address).await;
    write_request(&client, "/stream").await;
    within(entered.notified()).await;
    shutdown.cancel();
    assert!(matches!(
        within(serve).await.unwrap(),
        Err(AppError::DrainTimeout { .. })
    ));
    assert_eq!(
        *tracked.events.lock().unwrap(),
        ["producer_dropped", "resource_stopped"]
    );
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
    drop(client);
}

#[tokio::test]
async fn connection_capacity_prevents_dispatch_until_an_owned_socket_closes() {
    let tracked = Tracked::default();
    let running = Api::new("idle-connections")
        .lifecycle(LifecycleConfig {
            max_connections: 1,
            ..short_limits()
        })
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .build()
        .await
        .unwrap();
    let reserved = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let shutdown = CancellationToken::new();
    let serve = tokio::spawn(running.serve_with_shutdown(address, shutdown.clone()));
    let first = connect(address).await;
    // An incomplete HTTP request keeps the one admitted socket alive. Other
    // clients can enter the kernel backlog but cannot create another owner.
    within(async {
        first.writable().await.unwrap();
        assert_eq!(first.try_write(b"G").unwrap(), 1);
    })
    .await;
    let second = connect(address).await;
    write_request(&second, "/health/live").await;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), second.readable())
            .await
            .is_err(),
        "the second socket must not dispatch beyond max_connections"
    );
    drop(first);
    let response = within(async {
        let mut bytes = Vec::new();
        let mut buffer = [0; 1024];
        loop {
            second.readable().await.unwrap();
            match second.try_read(&mut buffer) {
                Ok(0) => break bytes,
                Ok(count) => bytes.extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("loopback response failed: {error}"),
            }
        }
    })
    .await;
    assert!(response.starts_with(b"HTTP/1.1 200"));
    shutdown.cancel();
    within(serve).await.unwrap().unwrap();
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
    drop(second);
}

#[tokio::test]
async fn task_admission_closes_when_shutdown_starts_while_accepted_request_drains() {
    let tracked = Tracked::default();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let running = Api::new("drain-task-admission")
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .route(
            Endpoint::new(HttpMethod::Get, "/hold", Access::Public, 200),
            {
                let entered = entered.clone();
                let release = release.clone();
                move || {
                    let entered = entered.clone();
                    let release = release.clone();
                    async move {
                        entered.notify_one();
                        release.notified().await;
                        StatusCode::OK
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let request = tokio::spawn(
        running
            .router()
            .oneshot(Request::builder().uri("/hold").body(Body::empty()).unwrap()),
    );
    within(entered.notified()).await;
    let mut shutdown = Box::pin(running.shutdown());
    // The first poll starts owned shutdown and must close admission before its
    // coordinator yields waiting for the already accepted request.
    assert!(
        std::future::poll_fn(|cx| std::task::Poll::Ready(shutdown.as_mut().poll(cx)))
            .await
            .is_pending()
    );
    assert!(matches!(
        tasks.spawn_named("late", |_| async { Ok(()) }),
        Err(SpawnError::Closed)
    ));
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 0);
    release.notify_one();
    assert_eq!(
        within(request).await.unwrap().unwrap().status(),
        StatusCode::OK
    );
    within(shutdown).await.unwrap();
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
}

struct PeerWork {
    tracked: Tracked,
    dropped: Arc<Notify>,
    first_frame: bool,
}

impl futures_util::Stream for PeerWork {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        if std::mem::take(&mut self.first_frame) {
            std::task::Poll::Ready(Some(Ok(Bytes::from_static(b"started"))))
        } else {
            std::task::Poll::Pending
        }
    }
}

impl Drop for PeerWork {
    fn drop(&mut self) {
        assert_eq!(self.tracked.stops.load(Ordering::SeqCst), 0);
        self.tracked
            .events
            .lock()
            .unwrap()
            .push("peer_work_dropped");
        self.dropped.notify_one();
    }
}

async fn disconnected_peer_returns_capacity(streaming: bool) {
    let tracked = Tracked::default();
    let entered = Arc::new(Notify::new());
    let dropped = Arc::new(Notify::new());
    let running = Api::new("peer-disconnect")
        .config(Config {
            // Longer than the assertion deadline: request timeout must not
            // masquerade as cleanup caused by the remote peer disconnect.
            request_timeout: Duration::from_secs(30),
            max_concurrent_requests: 1,
            max_body_bytes: 1024,
        })
        .lifecycle(LifecycleConfig {
            max_connections: 1,
            ..short_limits()
        })
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .route(
            Endpoint::new(HttpMethod::Get, "/work", Access::Public, 200),
            {
                let tracked = tracked.clone();
                let entered = entered.clone();
                let dropped = dropped.clone();
                move || {
                    let work = PeerWork {
                        tracked: tracked.clone(),
                        dropped: dropped.clone(),
                        first_frame: true,
                    };
                    let entered = entered.clone();
                    async move {
                        entered.notify_one();
                        if streaming {
                            Body::from_stream(work)
                        } else {
                            let _work = work;
                            pending::<Body>().await
                        }
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let reserved = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reserved.local_addr().unwrap();
    drop(reserved);
    let shutdown = CancellationToken::new();
    let serve = tokio::spawn(running.serve_with_shutdown(address, shutdown.clone()));
    let client = connect(address).await;
    write_request(&client, "/work").await;
    within(entered.notified()).await;
    if streaming {
        // Establish that headers/body crossed the actual socket before closing
        // the peer. The handler-only case disconnects before response headers.
        within(async {
            let mut response = Vec::new();
            let mut buffer = [0; 1024];
            while !response.windows(7).any(|window| window == b"started") {
                client.readable().await.unwrap();
                match client.try_read(&mut buffer) {
                    Ok(0) => panic!("peer closed before the first response frame"),
                    Ok(count) => {
                        response.extend_from_slice(&buffer[..count]);
                        assert!(response.len() <= 4096, "bounded fixture response");
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(error) => panic!("loopback response failed: {error}"),
                }
            }
            assert!(response.starts_with(b"HTTP/1.1 200"));
        })
        .await;
    }
    drop(client);
    within(dropped.notified()).await;
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 0);

    let next = connect(address).await;
    write_request(&next, "/health/live").await;
    let response = within(async {
        let mut response = Vec::new();
        let mut buffer = [0; 1024];
        loop {
            next.readable().await.unwrap();
            match next.try_read(&mut buffer) {
                Ok(0) => break response,
                Ok(count) => {
                    response.extend_from_slice(&buffer[..count]);
                    assert!(response.len() <= 4096, "bounded fixture response");
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("loopback response failed: {error}"),
            }
        }
    })
    .await;
    assert!(response.starts_with(b"HTTP/1.1 200"));
    drop(next);
    shutdown.cancel();
    within(serve).await.unwrap().unwrap();
    assert_eq!(
        *tracked.events.lock().unwrap(),
        ["peer_work_dropped", "resource_stopped"]
    );
    assert_eq!(tracked.starts.load(Ordering::SeqCst), 1);
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn peer_disconnect_before_headers_drops_handler_and_returns_capacity() {
    disconnected_peer_returns_capacity(false).await;
}

#[tokio::test]
async fn peer_disconnect_after_headers_drops_body_and_returns_capacity() {
    disconnected_peer_returns_capacity(true).await;
}
