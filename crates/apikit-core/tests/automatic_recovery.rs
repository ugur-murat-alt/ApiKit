use apikit_rs_core::{
    AutomaticRecoveryStatus, HealthPollingPolicy, HealthSupervisionError, LifecycleState,
    ProbeStatus, RecoveryOutcome, RecoveryPolicy, RecoveryStatus, Registry, Resource,
    ResourceError, ResourceGraph, ResourceSpec, SpawnError, TaskSupervisor,
};
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

#[derive(Clone, Copy)]
enum Repair {
    Fail,
    Succeed,
    Unsupported,
    Pending,
}

struct State {
    healthy: AtomicBool,
    probe_pending: AtomicBool,
    calls: Mutex<Vec<Instant>>,
    probes: AtomicUsize,
    stops: AtomicUsize,
    recovering: AtomicBool,
    entered: Notify,
}

impl Default for State {
    fn default() -> Self {
        Self {
            healthy: AtomicBool::new(false),
            probe_pending: AtomicBool::new(false),
            calls: Mutex::new(Vec::new()),
            probes: AtomicUsize::new(0),
            stops: AtomicUsize::new(0),
            recovering: AtomicBool::new(false),
            entered: Notify::new(),
        }
    }
}

struct Adapter {
    state: Arc<State>,
    repair: Repair,
    fail_start: bool,
}

impl Adapter {
    fn new(state: &Arc<State>, repair: Repair) -> Self {
        Self {
            state: state.clone(),
            repair,
            fail_start: false,
        }
    }
}

struct RepairGuard(Arc<State>);
impl Drop for RepairGuard {
    fn drop(&mut self) {
        self.0.recovering.store(false, Ordering::SeqCst);
    }
}

#[async_trait]
impl Resource for Adapter {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        if self.fail_start {
            Err(ResourceError)
        } else {
            Ok(())
        }
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        assert!(!self.state.recovering.load(Ordering::SeqCst));
        self.state.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
        self.state.probes.fetch_add(1, Ordering::SeqCst);
        if self.state.probe_pending.load(Ordering::SeqCst) {
            return std::future::pending().await;
        }
        if self.state.healthy.load(Ordering::SeqCst) {
            Ok(Some(()))
        } else {
            Err(ResourceError)
        }
    }

    async fn recover(&self, _: Arc<()>) -> Result<RecoveryOutcome, ResourceError> {
        self.state.calls.lock().unwrap().push(Instant::now());
        self.state.recovering.store(true, Ordering::SeqCst);
        let _guard = RepairGuard(self.state.clone());
        self.state.entered.notify_one();
        match self.repair {
            Repair::Fail => Err(ResourceError),
            Repair::Succeed => {
                self.state.healthy.store(true, Ordering::SeqCst);
                Ok(RecoveryOutcome::Recovered)
            }
            Repair::Unsupported => Ok(RecoveryOutcome::Unsupported),
            Repair::Pending => std::future::pending().await,
        }
    }
}

fn polling() -> HealthPollingPolicy {
    HealthPollingPolicy {
        interval: Duration::from_secs(1),
        cycle_timeout: Duration::from_secs(1),
        unhealthy_threshold: 1,
        healthy_threshold: 2,
    }
}

fn spec(name: &str, state: &Arc<State>, repair: Repair, attempts: u32) -> ResourceSpec {
    ResourceSpec::new(name, Adapter::new(state, repair))
        .recovery_timeout(Duration::from_secs(1))
        .automatic_recovery(RecoveryPolicy {
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(2),
            max_attempts: attempts,
        })
}

async fn settle() {
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

async fn next_poll() {
    tokio::time::advance(Duration::from_secs(1)).await;
    settle().await;
}

async fn stop_tasks(tasks: TaskSupervisor) {
    let report = tasks
        .shutdown(Duration::from_secs(1), Duration::from_secs(1))
        .await;
    assert_eq!(report.unfinished, 0);
    assert_eq!(report.failed, 0);
    assert_eq!(report.panicked, 0);
}

#[test]
fn invalid_polling_and_recovery_are_rejected_before_io() {
    for policy in [
        HealthPollingPolicy {
            interval: Duration::ZERO,
            ..polling()
        },
        HealthPollingPolicy {
            interval: Duration::MAX,
            ..polling()
        },
        HealthPollingPolicy {
            interval: Duration::from_nanos(1),
            ..polling()
        },
        HealthPollingPolicy {
            cycle_timeout: Duration::ZERO,
            ..polling()
        },
        HealthPollingPolicy {
            unhealthy_threshold: 0,
            ..polling()
        },
        HealthPollingPolicy {
            healthy_threshold: 65_537,
            ..polling()
        },
    ] {
        assert!(matches!(
            policy.validate(),
            Err(HealthSupervisionError::InvalidPolicy)
        ));
    }
    let state = Arc::new(State::default());
    let mut missing_budget = ResourceGraph::default();
    missing_budget.add(
        ResourceSpec::new("db", Adapter::new(&state, Repair::Fail))
            .automatic_recovery(RecoveryPolicy::default()),
    );
    assert!(missing_budget.order().is_err());
    for policy in [
        RecoveryPolicy {
            max_attempts: 0,
            ..RecoveryPolicy::default()
        },
        RecoveryPolicy {
            max_backoff: Duration::MAX,
            ..RecoveryPolicy::default()
        },
        RecoveryPolicy {
            max_attempts: 1025,
            ..RecoveryPolicy::default()
        },
        RecoveryPolicy {
            initial_backoff: Duration::ZERO,
            ..RecoveryPolicy::default()
        },
        RecoveryPolicy {
            max_backoff: Duration::from_millis(1),
            ..RecoveryPolicy::default()
        },
    ] {
        let mut graph = ResourceGraph::default();
        graph.add(
            ResourceSpec::new("db", Adapter::new(&state, Repair::Fail))
                .recovery_timeout(Duration::from_secs(1))
                .automatic_recovery(policy),
        );
        assert!(graph.order().is_err());
    }
    assert_eq!(state.probes.load(Ordering::SeqCst), 0);
    assert!(state.calls.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn registration_alone_does_not_spawn_or_automatically_repair() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Succeed, 3));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    tokio::time::advance(Duration::from_secs(300)).await;
    settle().await;
    assert!(!health.is_supervised());
    assert_eq!(state.probes.load(Ordering::SeqCst), 0);
    assert!(state.calls.lock().unwrap().is_empty());
    assert!(health.automatic_recovery().is_empty());
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn automatic_recovery_caps_backoff_and_exhausts_finite_attempts() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Fail, 4));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let original = running.registry().get::<()>("db").unwrap();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    let start = Instant::now();
    health.supervise(&mut tasks, polling()).unwrap();
    settle().await;
    for _ in 0..10 {
        next_poll().await;
    }
    let times: Vec<_> = state
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|time| *time - start)
        .collect();
    assert_eq!(times, [0, 1, 3, 5].map(Duration::from_secs));
    let snapshot = &health.automatic_recovery()[0];
    assert_eq!(snapshot.status, AutomaticRecoveryStatus::Exhausted);
    assert_eq!(snapshot.attempts, 4);
    assert_eq!(snapshot.backoff_millis, 2_000);
    assert!(Arc::ptr_eq(
        &original,
        &running.registry().get::<()>("db").unwrap()
    ));
    stop_tasks(tasks).await;
    assert!(!health.is_supervised());
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn hysteresis_requires_consecutive_failures_and_stable_positive_rearming() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Fail, 1));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health
        .supervise(
            &mut tasks,
            HealthPollingPolicy {
                unhealthy_threshold: 3,
                ..polling()
            },
        )
        .unwrap();
    settle().await;
    // Live evidence is immediate; hysteresis must not claim healthy readiness.
    assert_eq!(
        health.probe().await.unwrap()[0].status,
        ProbeStatus::Unhealthy
    );
    assert!(state.calls.lock().unwrap().is_empty());
    state.healthy.store(true, Ordering::SeqCst);
    next_poll().await;
    state.healthy.store(false, Ordering::SeqCst);
    next_poll().await;
    next_poll().await;
    assert!(state.calls.lock().unwrap().is_empty());
    next_poll().await;
    assert_eq!(state.calls.lock().unwrap().len(), 1);
    // One healthy tick followed by failure never resets the exhausted budget.
    state.healthy.store(true, Ordering::SeqCst);
    next_poll().await;
    state.healthy.store(false, Ordering::SeqCst);
    next_poll().await;
    assert_eq!(
        health.automatic_recovery()[0].status,
        AutomaticRecoveryStatus::Exhausted
    );
    state.healthy.store(true, Ordering::SeqCst);
    next_poll().await;
    next_poll().await;
    assert_eq!(health.automatic_recovery()[0].attempts, 0);
    state.healthy.store(false, Ordering::SeqCst);
    for _ in 0..3 {
        next_poll().await;
    }
    assert_eq!(state.calls.lock().unwrap().len(), 2);
    stop_tasks(tasks).await;
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn unsupported_hook_stays_suppressed_even_after_positive_health() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Unsupported, 5));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut tasks, polling()).unwrap();
    settle().await;
    state.healthy.store(true, Ordering::SeqCst);
    next_poll().await;
    next_poll().await;
    state.healthy.store(false, Ordering::SeqCst);
    for _ in 0..10 {
        next_poll().await;
    }
    assert_eq!(state.calls.lock().unwrap().len(), 1);
    assert_eq!(
        health.automatic_recovery()[0].status,
        AutomaticRecoveryStatus::Unsupported
    );
    stop_tasks(tasks).await;
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn failed_start_unavailable_dependencies_and_manual_only_resources_are_not_repaired() {
    let parent = Arc::new(State::default());
    let child = Arc::new(State::default());
    let failed = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(
        ResourceSpec::new("parent", Adapter::new(&parent, Repair::Succeed))
            .recovery_timeout(Duration::from_secs(1)),
    );
    graph.add(spec("child", &child, Repair::Succeed, 3).depends_on("parent"));
    graph.add(
        ResourceSpec::new(
            "failed",
            Adapter {
                fail_start: true,
                ..Adapter::new(&failed, Repair::Succeed)
            },
        )
        .optional()
        .recovery_timeout(Duration::from_secs(1))
        .automatic_recovery(RecoveryPolicy::default()),
    );
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut tasks, polling()).unwrap();
    settle().await;
    for _ in 0..5 {
        next_poll().await;
    }
    assert!(parent.calls.lock().unwrap().is_empty());
    assert!(child.calls.lock().unwrap().is_empty());
    assert!(failed.calls.lock().unwrap().is_empty());
    assert_eq!(health.automatic_recovery().len(), 1);
    assert_eq!(health.automatic_recovery()[0].attempts, 0);
    stop_tasks(tasks).await;
    assert!(running.shutdown().await.is_empty());
    assert_eq!(failed.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn shared_views_reject_duplicate_jobs_and_failed_admission_releases_lease() {
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &Arc::new(State::default()), Repair::Succeed, 3));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let other = running.health_view();
    let mut full = TaskSupervisor::new(1).unwrap();
    full.spawn(|token| async move {
        token.cancelled().await;
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        health.supervise(&mut full, polling()),
        Err(HealthSupervisionError::Spawn(SpawnError::Capacity))
    ));
    assert!(!health.is_supervised());
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut tasks, polling()).unwrap();
    assert!(matches!(
        other.supervise(&mut full, polling()),
        Err(HealthSupervisionError::AlreadyRunning)
    ));
    assert!(other.is_supervised());
    stop_tasks(tasks).await;
    stop_tasks(full).await;
    assert!(!other.is_supervised());
    assert!(running.shutdown().await.is_empty());
    let mut closed = TaskSupervisor::new(1).unwrap();
    assert!(matches!(
        other.supervise(&mut closed, polling()),
        Err(HealthSupervisionError::Closed)
    ));
}

#[tokio::test(start_paused = true)]
async fn cancellation_drops_recovery_before_resource_stop_and_clears_recovering_state() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Pending, 3));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut tasks, polling()).unwrap();
    state.entered.notified().await;
    assert_eq!(health.states()[0].state, LifecycleState::Recovering);
    stop_tasks(tasks).await;
    assert!(!state.recovering.load(Ordering::SeqCst));
    assert_eq!(health.states()[0].state, LifecycleState::Unhealthy);
    assert!(running.shutdown().await.is_empty());
    assert_eq!(state.stops.load(Ordering::SeqCst), 1);
    assert_eq!(health.states()[0].state, LifecycleState::Stopped);
}

#[tokio::test(start_paused = true)]
async fn cycle_deadline_drops_slow_probe_and_releases_shared_gate() {
    let state = Arc::new(State::default());
    state.probe_pending.store(true, Ordering::SeqCst);
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Succeed, 3).health_timeout(Duration::from_secs(30)));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health
        .supervise(
            &mut tasks,
            HealthPollingPolicy {
                cycle_timeout: Duration::from_millis(100),
                ..polling()
            },
        )
        .unwrap();
    settle().await;
    assert!(health.probe().await.is_none());
    tokio::time::advance(Duration::from_millis(100)).await;
    settle().await;
    state.probe_pending.store(false, Ordering::SeqCst);
    assert!(health.probe().await.is_some());
    assert!(state.calls.lock().unwrap().is_empty());
    stop_tasks(tasks).await;
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn extended_polling_retains_one_owned_job_and_bounded_recovery_records() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Fail, 3));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut tasks, polling()).unwrap();
    settle().await;
    for _ in 0..512 {
        next_poll().await;
    }
    assert_eq!(state.calls.lock().unwrap().len(), 3);
    assert_eq!(health.automatic_recovery().len(), 1);
    assert_eq!(
        health.automatic_recovery()[0].status,
        AutomaticRecoveryStatus::Exhausted
    );
    assert_eq!(tasks.reap().unfinished, 1);
    assert_eq!(state.stops.load(Ordering::SeqCst), 0);
    stop_tasks(tasks).await;
    assert!(running.shutdown().await.is_empty());
    assert_eq!(state.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn exhausted_episode_survives_resupervision_and_failed_admission() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Fail, 1));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut first = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut first, polling()).unwrap();
    settle().await;
    assert_eq!(health.automatic_recovery()[0].attempts, 1);
    stop_tasks(first).await;
    let before = health.automatic_recovery().remove(0);
    let mut full = TaskSupervisor::new(1).unwrap();
    full.spawn(|token| async move {
        token.cancelled().await;
        Ok(())
    })
    .unwrap();
    assert!(matches!(
        health.supervise(&mut full, polling()),
        Err(HealthSupervisionError::Spawn(SpawnError::Capacity))
    ));
    let after = health.automatic_recovery().remove(0);
    assert_eq!(after.attempts, before.attempts);
    assert_eq!(after.status, before.status);
    assert_eq!(after.consecutive_failures, before.consecutive_failures);
    assert_eq!(after.last_recovery, before.last_recovery);
    assert_eq!(after.backoff_millis, before.backoff_millis);
    let mut resumed = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut resumed, polling()).unwrap();
    settle().await;
    for _ in 0..5 {
        next_poll().await;
    }
    assert_eq!(state.calls.lock().unwrap().len(), 1);
    assert_eq!(
        health.automatic_recovery()[0].status,
        AutomaticRecoveryStatus::Exhausted
    );
    state.healthy.store(true, Ordering::SeqCst);
    next_poll().await;
    next_poll().await;
    assert_eq!(health.automatic_recovery()[0].attempts, 0);
    stop_tasks(resumed).await;
    stop_tasks(full).await;
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn aborting_owner_during_recovery_retains_reserved_attempt() {
    let state = Arc::new(State::default());
    let mut graph = ResourceGraph::default();
    graph.add(spec("db", &state, Repair::Pending, 1));
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut tasks, polling()).unwrap();
    state.entered.notified().await;
    assert_eq!(
        health.automatic_recovery()[0].status,
        AutomaticRecoveryStatus::Recovering
    );
    assert_eq!(health.automatic_recovery()[0].last_recovery, None);
    drop(tasks);
    settle().await;
    assert!(!health.is_supervised());
    assert!(!state.recovering.load(Ordering::SeqCst));
    let snapshot = health.automatic_recovery().remove(0);
    assert_eq!(snapshot.attempts, 1);
    assert_eq!(snapshot.status, AutomaticRecoveryStatus::Exhausted);
    assert_eq!(snapshot.last_recovery, Some(RecoveryStatus::Cancelled));
    let mut resumed = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut resumed, polling()).unwrap();
    settle().await;
    next_poll().await;
    assert_eq!(state.calls.lock().unwrap().len(), 1);
    stop_tasks(resumed).await;
    assert!(running.shutdown().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn dependency_failure_after_hook_does_not_refund_automatic_attempts() {
    struct DisruptsDependency {
        inner: Adapter,
        parent: Arc<State>,
    }

    #[async_trait]
    impl Resource for DisruptsDependency {
        type Handle = ();

        async fn start(&self, registry: &Registry) -> Result<(), ResourceError> {
            self.inner.start(registry).await
        }

        async fn stop(&self, handle: Arc<()>) -> Result<(), ResourceError> {
            self.inner.stop(handle).await
        }

        async fn health(&self, handle: Arc<()>) -> Result<Option<()>, ResourceError> {
            self.inner.health(handle).await
        }

        async fn recover(&self, handle: Arc<()>) -> Result<RecoveryOutcome, ResourceError> {
            let result = self.inner.recover(handle).await;
            self.parent.healthy.store(false, Ordering::SeqCst);
            result
        }
    }

    let parent = Arc::new(State::default());
    let child = Arc::new(State::default());
    parent.healthy.store(true, Ordering::SeqCst);
    let mut graph = ResourceGraph::default();
    let parent_adapter = Adapter::new(&parent, Repair::Succeed);
    graph.add(ResourceSpec::new("parent", parent_adapter));
    graph.add(
        ResourceSpec::new(
            "child",
            DisruptsDependency {
                inner: Adapter::new(&child, Repair::Succeed),
                parent: parent.clone(),
            },
        )
        .depends_on("parent")
        .recovery_timeout(Duration::from_secs(1))
        .automatic_recovery(RecoveryPolicy {
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(1),
            max_attempts: 2,
        }),
    );
    let running = graph.start().await.unwrap();
    let health = running.health_view();
    let mut tasks = TaskSupervisor::new(1).unwrap();
    health.supervise(&mut tasks, polling()).unwrap();
    settle().await;
    assert_eq!(child.calls.lock().unwrap().len(), 1);
    assert_eq!(health.automatic_recovery()[0].attempts, 1);
    assert_eq!(
        health.automatic_recovery()[0].last_recovery,
        Some(RecoveryStatus::DependencyUnavailable)
    );
    // Each hook makes its dependency unavailable only after admission. Restoring
    // that dependency must not grant another uncounted repair of the child.
    for _ in 0..5 {
        parent.healthy.store(true, Ordering::SeqCst);
        child.healthy.store(false, Ordering::SeqCst);
        next_poll().await;
    }
    assert_eq!(child.calls.lock().unwrap().len(), 2);
    assert_eq!(health.automatic_recovery()[0].attempts, 2);
    assert_eq!(
        health.automatic_recovery()[0].status,
        AutomaticRecoveryStatus::Exhausted
    );
    stop_tasks(tasks).await;
    assert!(running.shutdown().await.is_empty());
}
