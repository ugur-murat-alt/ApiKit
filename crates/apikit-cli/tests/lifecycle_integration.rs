//! The existing fixture runner must retain the combined body, poller, recovery
//! and application-task owners until each disposable case has finished.
use apikit::{
    axum::{
        body::{Body, Bytes},
        response::Response,
    },
    core::{HealthPollingPolicy, RecoveryOutcome, RecoveryPolicy},
    prelude::*,
    LifecycleConfig,
};
use apikit_rs_cli::{
    run_suite, CaseResult, FixtureStep, RequestSpec, RunOptions, TestFixture, TestSuite,
};
use async_trait::async_trait;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use serde_json::json;
use std::{
    convert::Infallible,
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::sync::Notify;

type Events = Arc<Mutex<Vec<&'static str>>>;
struct StateData {
    events: Events,
    healthy: AtomicBool,
    recovering: AtomicBool,
    body_live: AtomicBool,
    worker_live: AtomicBool,
    repaired: Notify,
}
impl StateData {
    fn event(&self, event: &'static str) {
        self.events.lock().unwrap().push(event);
    }
}
struct Disposable(Arc<StateData>);
struct RepairGuard(Arc<StateData>);
impl Drop for RepairGuard {
    fn drop(&mut self) {
        self.0.recovering.store(false, Ordering::SeqCst);
    }
}
#[async_trait]
impl Resource for Disposable {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.event("start");
        Ok(())
    }
    async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
        if self.0.healthy.load(Ordering::SeqCst) {
            Ok(Some(()))
        } else {
            Err(ResourceError)
        }
    }
    async fn recover(&self, _: Arc<()>) -> Result<RecoveryOutcome, ResourceError> {
        self.0.recovering.store(true, Ordering::SeqCst);
        let _guard = RepairGuard(self.0.clone());
        tokio::task::yield_now().await;
        self.0.healthy.store(true, Ordering::SeqCst);
        self.0.event("recover");
        self.0.repaired.notify_one();
        Ok(RecoveryOutcome::Recovered)
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        assert!(!self.0.body_live.load(Ordering::SeqCst));
        assert!(!self.0.worker_live.load(Ordering::SeqCst));
        assert!(!self.0.recovering.load(Ordering::SeqCst));
        self.0.event("stop");
        Ok(())
    }
}
struct ResponseBody {
    state: Arc<StateData>,
    ready: Pin<Box<dyn Future<Output = ()> + Send>>,
    sent: bool,
}
impl HttpBody for ResponseBody {
    type Data = Bytes;
    type Error = Infallible;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.sent {
            return Poll::Ready(None);
        }
        if self.ready.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        self.sent = true;
        self.state.event("body_complete");
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(br#"{"value":7}"#)))))
    }
    fn is_end_stream(&self) -> bool {
        self.sent
    }
    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(if self.sent { 0 } else { 11 })
    }
}
impl Drop for ResponseBody {
    fn drop(&mut self) {
        self.state.body_live.store(false, Ordering::SeqCst);
        self.state.event("body_drop");
    }
}
fn app(events: &Events, pending: bool) -> Api {
    let state = Arc::new(StateData {
        events: events.clone(),
        healthy: AtomicBool::new(true),
        recovering: AtomicBool::new(false),
        body_live: AtomicBool::new(false),
        worker_live: AtomicBool::new(false),
        repaired: Notify::new(),
    });
    Api::new("fixture lifecycle integration")
        .isolated_test_environment(true)
        .lifecycle(LifecycleConfig {
            drain_timeout: Duration::from_millis(200),
            abort_timeout: Duration::from_millis(200),
            task_grace_timeout: Duration::from_secs(1),
            task_abort_timeout: Duration::from_millis(200),
            ..Default::default()
        })
        .health_polling(HealthPollingPolicy {
            interval: Duration::from_millis(5),
            cycle_timeout: Duration::from_secs(1),
            unhealthy_threshold: 1,
            healthy_threshold: 1,
        })
        .resource(
            ResourceSpec::new("disposable", Disposable(state.clone()))
                .recovery_timeout(Duration::from_millis(500))
                .automatic_recovery(RecoveryPolicy {
                    initial_backoff: Duration::from_millis(5),
                    max_backoff: Duration::from_millis(10),
                    max_attempts: 2,
                }),
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/setup", Access::Public, 204),
            {
                let data = state.clone();
                move |State(state): State<AppState>| {
                    let data = data.clone();
                    async move {
                        data.event("setup");
                        data.healthy.store(false, Ordering::SeqCst);
                        data.worker_live.store(true, Ordering::SeqCst);
                        state
                            .tasks()
                            .spawn_named("fixture-worker", move |token| async move {
                                token.cancelled().await;
                                data.worker_live.store(false, Ordering::SeqCst);
                                data.event("worker_finished");
                                Ok(())
                            })
                            .unwrap();
                        StatusCode::NO_CONTENT
                    }
                }
            },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/stream", Access::Public, 200),
            {
                let state = state.clone();
                move || {
                    let state = state.clone();
                    async move {
                        state.body_live.store(true, Ordering::SeqCst);
                        let waiting = state.clone();
                        let ready = Box::pin(async move {
                            if pending {
                                std::future::pending::<()>().await;
                            }
                            while !waiting.healthy.load(Ordering::SeqCst) {
                                waiting.repaired.notified().await;
                            }
                        });
                        Response::builder()
                            .header("content-type", "application/json")
                            .body(Body::new(ResponseBody {
                                state,
                                ready,
                                sent: false,
                            }))
                            .unwrap()
                    }
                }
            },
        )
        .route(
            Endpoint::new(HttpMethod::Delete, "/teardown", Access::Public, 204),
            move || {
                let state = state.clone();
                async move {
                    assert!(!state.body_live.load(Ordering::SeqCst));
                    assert!(state.worker_live.load(Ordering::SeqCst));
                    state.event("teardown");
                    StatusCode::NO_CONTENT
                }
            },
        )
}
fn fixture(id: &str) -> TestFixture {
    let mut case = TestFixture::new(id, RequestSpec::new("GET", "/stream"), 200);
    case.checks.json.insert("/value".into(), json!(7));
    case.setup
        .push(FixtureStep::new(RequestSpec::new("POST", "/setup"), 204));
    case.teardown.push(FixtureStep::new(
        RequestSpec::new("DELETE", "/teardown"),
        204,
    ));
    case
}
fn options(local: bool, timeout_ms: u64) -> RunOptions {
    RunOptions {
        allow_write: true,
        local,
        timeout_ms,
        include_smoke: false,
        ..Default::default()
    }
}

#[tokio::test]
async fn fixture_stream_recovery_and_supervisor_finish_before_each_resource_stop() {
    for local in [false, true] {
        let events = Events::default();
        let report = run_suite(
            || app(&events, false),
            TestSuite::new()
                .case(fixture("first"))
                .case(fixture("second")),
            options(local, 2_000),
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 0, "{report:?}");
        assert_eq!(report.passed, 2);
        assert_eq!(
            *events.lock().unwrap(),
            [
                "start",
                "setup",
                "recover",
                "body_complete",
                "body_drop",
                "teardown",
                "worker_finished",
                "stop",
                "start",
                "setup",
                "recover",
                "body_complete",
                "body_drop",
                "teardown",
                "worker_finished",
                "stop",
            ]
        );
    }
}

#[tokio::test]
async fn fixture_body_timeout_keeps_teardown_and_supervisor_cleanup_visible() {
    for local in [false, true] {
        let events = Events::default();
        let report = run_suite(
            || app(&events, true),
            TestSuite::new().case(fixture("cancelled")),
            options(local, 200),
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 3);
        assert_eq!(report.cases[0].result, CaseResult::RuntimeError);
        assert_eq!(report.cases[0].teardown[0].result, CaseResult::Passed);
        let events = events.lock().unwrap();
        let position = |event| events.iter().position(|value| *value == event).unwrap();
        assert!(position("body_drop") < position("teardown"));
        assert!(position("teardown") < position("worker_finished"));
        assert!(position("worker_finished") < position("stop"));
        assert!(!events.contains(&"body_complete"));
    }
}
