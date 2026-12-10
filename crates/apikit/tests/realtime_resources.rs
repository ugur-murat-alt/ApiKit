#![cfg(feature = "sse")]

use apikit::{
    axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
    },
    core::{Registry, Resource, ResourceError, ResourceSpec},
    realtime::{ConnectionError, ConnectionPolicy},
    Access, Api, AppError, Endpoint, HttpMethod, LifecycleConfig,
};
use async_trait::async_trait;
use serde_json::Value;
use std::{
    future::{pending, Future},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{oneshot, Notify};
use tower::ServiceExt;

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .expect("real-time resource cleanup must remain bounded")
}

fn request() -> Request<Body> {
    Request::builder()
        .uri("/events")
        .body(Body::empty())
        .unwrap()
}

fn lifecycle() -> LifecycleConfig {
    LifecycleConfig {
        drain_timeout: Duration::from_millis(100),
        abort_timeout: Duration::from_millis(100),
        task_grace_timeout: Duration::from_millis(100),
        task_abort_timeout: Duration::from_millis(100),
        ..LifecycleConfig::default()
    }
}

#[derive(Clone, Default)]
struct TrackedResource {
    events: Arc<Mutex<Vec<&'static str>>>,
}

struct TrackedHandle {
    events: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl Resource for TrackedResource {
    type Handle = TrackedHandle;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        Ok(TrackedHandle {
            events: self.events.clone(),
        })
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.events.lock().unwrap().push("resource_stopped");
        Ok(())
    }
}

struct ProducerDrop(Arc<TrackedHandle>);

impl Drop for ProducerDrop {
    fn drop(&mut self) {
        self.0.events.lock().unwrap().push("producer_dropped");
    }
}

#[tokio::test]
async fn shutdown_drops_pending_sse_producer_before_stopping_its_resource() {
    let tracked = TrackedResource::default();
    let started = Arc::new(Notify::new());
    let running = Api::new("realtime-resource-order")
        .lifecycle(lifecycle())
        .resource(ResourceSpec::new("tracked", tracked.clone()))
        .sse::<Value, _, _>(
            Endpoint::new(HttpMethod::Get, "/events", Access::Public, 200),
            ConnectionPolicy::default(),
            {
                let started = started.clone();
                move |state, connection| {
                    let started = started.clone();
                    async move {
                        let handle = state
                            .resources()
                            .get::<TrackedHandle>("tracked")
                            .expect("producer uses the application resource registry");
                        let _connection = connection;
                        let _guard = ProducerDrop(handle);
                        started.notify_one();
                        // Deliberately do not poll a cancellation token. The
                        // transport owner must cancel this awaited producer.
                        pending::<Result<(), ConnectionError>>().await
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let response = within(running.router().oneshot(request())).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    within(started.notified()).await;
    assert_eq!(tasks.report().unfinished, 1);

    // Retain the unconsumed body: cleanup must come from application shutdown,
    // not from the test dropping its connection before resources stop.
    within(running.shutdown()).await.unwrap();
    assert_eq!(
        *tracked.events.lock().unwrap(),
        ["producer_dropped", "resource_stopped"]
    );
    let report = tasks.report();
    assert_eq!(report.unfinished, 0);
    assert_eq!(report.completed, 1);
    assert_eq!(report.failed + report.panicked + report.cancelled, 0);
    drop(response);
}

#[tokio::test]
async fn task_capacity_rejection_releases_the_connection_slot_without_running_callback() {
    let callbacks = Arc::new(AtomicUsize::new(0));
    let started = Arc::new(Notify::new());
    let running = Api::new("realtime-task-capacity")
        .lifecycle(LifecycleConfig {
            max_background_tasks: 1,
            ..lifecycle()
        })
        .sse::<Value, _, _>(
            Endpoint::new(HttpMethod::Get, "/events", Access::Public, 200),
            ConnectionPolicy {
                max_connections: 1,
                ..ConnectionPolicy::default()
            },
            {
                let callbacks = callbacks.clone();
                let started = started.clone();
                move |_, connection| {
                    callbacks.fetch_add(1, Ordering::SeqCst);
                    let started = started.clone();
                    async move {
                        let _connection = connection;
                        started.notify_one();
                        pending::<Result<(), ConnectionError>>().await
                    }
                }
            },
        )
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let (release, wait) = oneshot::channel();
    tasks
        .spawn_named("capacity-blocker", |_| async move {
            wait.await.unwrap();
            Ok(())
        })
        .unwrap();

    let rejected = within(running.router().oneshot(request())).await.unwrap();
    assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
    let problem: Value = serde_json::from_slice(
        &within(to_bytes(rejected.into_body(), 4096))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(problem["code"], "realtime_task_capacity");
    assert_eq!(callbacks.load(Ordering::SeqCst), 0);
    assert_eq!(tasks.report().unfinished, 1);

    release.send(()).unwrap();
    within(async {
        while tasks.report().unfinished != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;

    // The route has only one connection permit. A successful retry proves
    // that failed task admission released the earlier connection reservation.
    let response = within(running.router().oneshot(request())).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    within(started.notified()).await;
    assert_eq!(callbacks.load(Ordering::SeqCst), 1);
    assert_eq!(tasks.report().unfinished, 1);
    within(running.shutdown()).await.unwrap();
    let report = tasks.report();
    assert_eq!(report.unfinished, 0);
    assert_eq!(report.completed, 2);
    assert_eq!(report.failed + report.panicked + report.cancelled, 0);
    drop(response);
}

#[tokio::test]
async fn producer_panic_cancels_escaped_handles_even_when_the_body_is_unpolled() {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let running = Api::new("realtime-panic-ownership")
        .lifecycle(lifecycle())
        .sse::<Value, _, _>(
            Endpoint::new(HttpMethod::Get, "/events", Access::Public, 200),
            ConnectionPolicy::default(),
            move |_, connection| {
                let sender = sender.clone();
                async move {
                    sender
                        .send((connection.context().clone(), connection.sender()))
                        .await
                        .unwrap();
                    panic!("intentional supervised producer failure");
                }
            },
        )
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let response = within(running.router().oneshot(request())).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let (context, sender) = within(receiver.recv()).await.unwrap();

    // A body-owned connection permit and an escaped sender must not preserve a
    // usable connection after its supervised producer has panicked.
    within(context.cancelled()).await;
    assert_eq!(context.check(), Err(ConnectionError::Cancelled));
    assert_eq!(
        within(sender.send(Value::Null)).await,
        Err(ConnectionError::Cancelled)
    );
    let result = within(running.shutdown()).await;
    let Err(AppError::TaskShutdown(report)) = result else {
        panic!("producer panic must remain visible in application shutdown");
    };
    assert_eq!(report.panicked, 1);
    assert_eq!(report.unfinished, 0);
    assert_eq!(tasks.report().panicked, 1);
    drop(response);
}
