use apikit_rs::{
    core::{Registry, Resource, ResourceError, ResourceSpec},
    Access, Api, AppError, Endpoint, HttpMethod,
};
use async_trait::async_trait;
use std::{
    future::{pending, poll_fn, Future},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    task::Poll,
    time::Duration,
};
use tokio::sync::Notify;

const WAIT: Duration = Duration::from_secs(3);

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .expect("facade cleanup must complete within its test deadline")
}

#[derive(Clone, Default)]
struct Tracked {
    stops: Arc<AtomicUsize>,
    stopping: Arc<Notify>,
    stopped: Arc<Notify>,
    release_stop: Option<Arc<Notify>>,
    fail_stop: bool,
}

#[async_trait]
impl Resource for Tracked {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        self.stopping.notify_one();
        if let Some(release) = &self.release_stop {
            release.notified().await;
        }
        self.stopped.notify_one();
        if self.fail_stop {
            Err(ResourceError)
        } else {
            Ok(())
        }
    }
}

struct PendingStart(Arc<Notify>);

#[async_trait]
impl Resource for PendingStart {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.notify_one();
        pending().await
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        panic!("an unfinished resource must not be stopped as initialized")
    }
}

#[tokio::test]
async fn cancelled_facade_build_preserves_core_rollback_ownership() {
    let resource = Tracked::default();
    let starting = Arc::new(Notify::new());
    let api = Api::new("cancel-build")
        .resource(ResourceSpec::new("ready", resource.clone()))
        .resource(ResourceSpec::new("pending", PendingStart(starting.clone())).depends_on("ready"));
    let build = tokio::spawn(api.build());
    within(starting.notified()).await;
    build.abort();
    assert!(matches!(within(build).await, Err(error) if error.is_cancelled()));
    within(resource.stopped.notified()).await;
    assert_eq!(resource.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn dropped_facade_owner_runs_core_cleanup_once() {
    let resource = Tracked::default();
    let running = Api::new("drop-owner")
        .resource(ResourceSpec::new("tracked", resource.clone()))
        .build()
        .await
        .unwrap();
    drop(running);
    within(resource.stopped.notified()).await;
    assert_eq!(resource.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unpolled_facade_shutdown_retains_cleanup_ownership() {
    let resource = Tracked::default();
    let running = Api::new("unpolled-shutdown")
        .resource(ResourceSpec::new("tracked", resource.clone()))
        .build()
        .await
        .unwrap();
    drop(running.shutdown());
    within(resource.stopped.notified()).await;
    assert_eq!(resource.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancelled_facade_shutdown_keeps_the_single_core_finalizer() {
    let release = Arc::new(Notify::new());
    let resource = Tracked {
        release_stop: Some(release.clone()),
        ..Tracked::default()
    };
    let running = Api::new("cancel-shutdown")
        .resource(ResourceSpec::new("tracked", resource.clone()))
        .build()
        .await
        .unwrap();
    let shutdown = tokio::spawn(running.shutdown());
    within(resource.stopping.notified()).await;
    shutdown.abort();
    assert!(within(shutdown).await.unwrap_err().is_cancelled());
    release.notify_one();
    within(resource.stopped.notified()).await;
    assert_eq!(resource.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn explicit_facade_shutdown_preserves_typed_stop_failures() {
    let resource = Tracked {
        fail_stop: true,
        ..Tracked::default()
    };
    let running = Api::new("shutdown-failure")
        .resource(ResourceSpec::new("failing-stop", resource.clone()))
        .build()
        .await
        .unwrap();
    let Err(AppError::Shutdown(failures)) = within(running.shutdown()).await else {
        panic!("the facade completion observer must preserve stop failures");
    };
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].name, "failing-stop");
    assert!(!failures[0].timed_out);
    assert_eq!(resource.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cancelled_serve_keeps_cleanup_owned_before_listener_start() {
    let resource = Tracked::default();
    let running = Api::new("cancel-serve")
        .resource(ResourceSpec::new("tracked", resource.clone()))
        .build()
        .await
        .unwrap();
    let mut serve = Box::pin(running.serve("127.0.0.1:0".parse().unwrap()));
    // Poll exactly once on this single-thread test runtime. The serving owner
    // is queued, but cannot run before cancellation drops the caller below.
    assert!(poll_fn(|cx| Poll::Ready(serve.as_mut().poll(cx)))
        .await
        .is_pending());
    drop(serve);
    within(resource.stopped.notified()).await;
    assert_eq!(resource.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_listener_bind_still_waits_for_managed_resource_shutdown() {
    let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let resource = Tracked::default();
    let running = Api::new("bind-failure")
        .resource(ResourceSpec::new("tracked", resource.clone()))
        .build()
        .await
        .unwrap();
    let result = within(running.serve(occupied.local_addr().unwrap())).await;
    assert!(matches!(result, Err(AppError::Io(_))));
    assert_eq!(resource.stops.load(Ordering::SeqCst), 1);
    within(resource.stopped.notified()).await;
}

struct DrainResource {
    tracked: Tracked,
    events: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl Resource for DrainResource {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn stop(&self, handle: Arc<()>) -> Result<(), ResourceError> {
        self.events.lock().unwrap().push("resource_stopped");
        self.tracked.stop(handle).await
    }
}

#[tokio::test]
async fn cancelled_serve_drains_active_handler_before_resource_stop() {
    let tracked = Tracked::default();
    let events = Arc::new(Mutex::new(Vec::new()));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let running = Api::new("drain-on-cancel")
        .resource(ResourceSpec::new(
            "tracked",
            DrainResource {
                tracked: tracked.clone(),
                events: events.clone(),
            },
        ))
        .route(
            Endpoint::new(HttpMethod::Get, "/hold", Access::Public, 200),
            {
                let entered = entered.clone();
                let release = release.clone();
                let events = events.clone();
                move || {
                    let entered = entered.clone();
                    let release = release.clone();
                    let events = events.clone();
                    async move {
                        entered.notify_one();
                        release.notified().await;
                        events.lock().unwrap().push("handler_completed");
                        "drained"
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let reservation = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = reservation.local_addr().unwrap();
    drop(reservation);
    let serve = tokio::spawn(running.serve(address));
    let stream = within(async {
        loop {
            match tokio::net::TcpStream::connect(address).await {
                Ok(stream) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                    tokio::task::yield_now().await;
                }
                Err(error) => panic!("loopback connection failed: {error}"),
            }
        }
    })
    .await;
    within(async {
        let mut request =
            &b"GET /hold HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"[..];
        while !request.is_empty() {
            stream.writable().await.unwrap();
            match stream.try_write(request) {
                Ok(0) => panic!("loopback connection closed before the request"),
                Ok(written) => request = &request[written..],
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("loopback request failed: {error}"),
            }
        }
    })
    .await;
    within(entered.notified()).await;
    serve.abort();
    assert!(within(serve).await.unwrap_err().is_cancelled());
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 0);
    release.notify_one();
    let response = within(async {
        let mut response = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            stream.readable().await.unwrap();
            match stream.try_read(&mut chunk) {
                Ok(0) => break response,
                Ok(read) => response.extend_from_slice(&chunk[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => panic!("loopback response failed: {error}"),
            }
        }
    })
    .await;
    assert!(response.starts_with(b"HTTP/1.1 200"));
    assert!(response.ends_with(b"drained"));
    within(tracked.stopped.notified()).await;
    assert_eq!(
        *events.lock().unwrap(),
        ["handler_completed", "resource_stopped"]
    );
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
}
