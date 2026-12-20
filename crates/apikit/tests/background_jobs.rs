#![cfg(feature = "jobs")]

use apikit_rs::{
    core::{
        metrics::{Metrics, OperationKind, OperationOutcome},
        HealthPollingPolicy, Registry, Resource, ResourceError, ResourceKey, SpawnError,
    },
    jobs::{Job, JobConfig, JobError, JobFailure, JobFailureCode, JobPolicy, JobState, Jobs},
    Api, LifecycleConfig,
};
use async_trait::async_trait;
use std::{
    future::pending,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{mpsc, Semaphore};

const WAIT: Duration = Duration::from_secs(2);
async fn receive<T>(receiver: &mut mpsc::Receiver<T>) -> T {
    tokio::time::timeout(WAIT, receiver.recv())
        .await
        .expect("bounded job event")
        .expect("job event sender alive")
}
const TRACK: ResourceKey<Tracked> = ResourceKey::new("tracked-jobs");

#[derive(Clone, Default)]
struct Tracked {
    starts: Arc<AtomicUsize>,
    stops: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    events: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl Resource for Tracked {
    type Handle = Self;
    async fn start(&self, _: &Registry) -> Result<Self, ResourceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(self.clone())
    }
    async fn stop(&self, _: Arc<Self>) -> Result<(), ResourceError> {
        assert_eq!(
            self.active.load(Ordering::SeqCst),
            0,
            "job future must be dropped before driver stop"
        );
        self.events.lock().unwrap().push("resource_stopped");
        self.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct Active(Arc<Tracked>);
impl Active {
    fn new(tracked: Arc<Tracked>) -> Self {
        tracked.active.fetch_add(1, Ordering::SeqCst);
        Self(tracked)
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
        self.0.events.lock().unwrap().push("job_dropped");
    }
}

#[tokio::test(start_paused = true)]
async fn preflight_reserves_shared_supervisor_capacity_before_resource_io() {
    let tracked = Tracked::default();
    let job = Job::<(), ()>::new("noop");
    let configured = |workers| {
        Jobs::new(JobConfig {
            workers,
            ..JobConfig::default()
        })
        .register(job, JobPolicy::default(), |_, _| async { Ok(()) })
    };
    let api = Api::new("job-preflight")
        .lifecycle(LifecycleConfig {
            max_background_tasks: 2,
            ..LifecycleConfig::default()
        })
        .resource_key(&TRACK, tracked.clone())
        .health_polling(HealthPollingPolicy::default())
        .jobs(configured(2));
    let error = api.check().unwrap_err();
    assert_eq!(error.diagnostics()[0].code, "AK_JOB_CONFIG");
    assert!(api.build().await.is_err());
    assert_eq!(tracked.starts.load(Ordering::SeqCst), 0);

    let running = Api::new("shared-owner")
        .lifecycle(LifecycleConfig {
            max_background_tasks: 2,
            ..LifecycleConfig::default()
        })
        .health_polling(HealthPollingPolicy::default())
        .jobs(configured(1))
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    assert_eq!(
        tasks.report().unfinished,
        2,
        "one worker plus existing health poller"
    );
    assert!(matches!(
        tasks.spawn_named("no-extra-owner", |_| async { Ok(()) }),
        Err(SpawnError::Capacity)
    ));
    running.shutdown().await.unwrap();
    assert_eq!(tasks.report().unfinished, 0);
    assert_eq!(tasks.report().completed, 2);
}

#[tokio::test(start_paused = true)]
async fn discovery_and_build_do_not_execute_jobs_and_metrics_fail_before_io() {
    let tracked = Tracked::default();
    let effects = Arc::new(AtomicUsize::new(0));
    let configured = || {
        let effects = effects.clone();
        Jobs::new(JobConfig::default()).register(
            Job::<(), ()>::new("static.job"),
            JobPolicy::default(),
            move |_, _| {
                effects.fetch_add(1, Ordering::SeqCst);
                async { Ok(()) }
            },
        )
    };
    let api = Api::new("discovery")
        .resource_key(&TRACK, tracked.clone())
        .jobs(configured());
    let inventory = api.inventory().unwrap();
    assert_eq!(inventory["jobs"][0]["name"], "static.job");
    assert_eq!(inventory["jobs"][0]["delivery"], "volatile_best_effort");
    assert_eq!(tracked.starts.load(Ordering::SeqCst), 0);
    let running = api.build().await.unwrap();
    tokio::task::yield_now().await;
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    assert_eq!(running.jobs().unwrap().snapshot().accepted, 0);
    running.shutdown().await.unwrap();
    let starts = tracked.starts.load(Ordering::SeqCst);
    // Six built-in HTTP series fit; the registered job needs a seventh.
    assert!(Api::new("metrics-full")
        .resource_key(&TRACK, tracked.clone())
        .metrics(Metrics::new(6).unwrap())
        .jobs(configured())
        .build()
        .await
        .is_err());
    assert_eq!(tracked.starts.load(Ordering::SeqCst), starts);
}

#[tokio::test(start_paused = true)]
async fn queue_cap_and_per_job_overlap_are_independent_of_worker_capacity() {
    let serial = Job::<u32, u32>::new("serial");
    let independent = Job::<u32, u32>::new("independent");
    let release = Arc::new(Semaphore::new(0));
    let (started, mut events) = mpsc::channel(4);
    let mut jobs = Jobs::new(JobConfig {
        workers: 3,
        queue_capacity: 3,
        ..JobConfig::default()
    });
    for job in [serial, independent] {
        let release = release.clone();
        let started = started.clone();
        jobs = jobs.register(job, JobPolicy::default(), move |_, value| {
            let release = release.clone();
            let started = started.clone();
            async move {
                started.try_send((job.name(), value)).unwrap();
                release.acquire().await.unwrap().forget();
                Ok(value)
            }
        });
    }
    let running = Api::new("bounded-jobs").jobs(jobs).build().await.unwrap();
    let queue = running.jobs().unwrap();
    let first = queue.submit(serial, 1).unwrap();
    let second = queue.submit(serial, 2).unwrap();
    let other = queue.submit(independent, 3).unwrap();
    assert_eq!(
        queue.submit(independent, 4).unwrap_err(),
        JobError::Capacity
    );
    let mut observed = vec![receive(&mut events).await, receive(&mut events).await];
    observed.sort_unstable();
    assert_eq!(observed, [("independent", 3), ("serial", 1)]);
    assert!(
        events.try_recv().is_err(),
        "the second serial job must remain queued"
    );
    assert_eq!(queue.snapshot().running, 2);
    release.add_permits(3);
    for handle in [first, second, other] {
        assert_eq!(handle.wait(WAIT).await.unwrap().state, JobState::Succeeded);
    }
    assert_eq!(receive(&mut events).await, ("serial", 2));
    assert_eq!(queue.snapshot().running, 0);
    running.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn periodic_work_uses_fixed_delay_and_does_not_accumulate_missed_ticks() {
    let job = Job::<(), ()>::new("periodic");
    let (sender, mut events) = mpsc::channel(4);
    let running = Api::new("periodic")
        .jobs(
            Jobs::new(JobConfig {
                queue_capacity: 1,
                ..JobConfig::default()
            })
            .register(
                job,
                JobPolicy {
                    timeout_ms: 120_000,
                    attempt_timeout_ms: 120_000,
                    ..JobPolicy::default()
                },
                move |_, _| {
                    let sender = sender.clone();
                    async move {
                        sender.try_send("start").unwrap();
                        tokio::time::sleep(Duration::from_secs(40)).await;
                        sender.try_send("finish").unwrap();
                        Ok(())
                    }
                },
            ),
        )
        .build()
        .await
        .unwrap();
    let queue = running.jobs().unwrap();
    let handle = queue.schedule(job, (), Duration::from_secs(10)).unwrap();
    assert_eq!(queue.submit(job, ()).unwrap_err(), JobError::Capacity);
    tokio::time::advance(Duration::from_secs(9)).await;
    assert!(events.try_recv().is_err());
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(receive(&mut events).await, "start");
    tokio::time::advance(Duration::from_secs(40)).await;
    assert_eq!(receive(&mut events).await, "finish");
    assert_eq!(handle.status().unwrap().runs, 1);
    assert_eq!(handle.status().unwrap().state, JobState::Scheduled);
    tokio::time::advance(Duration::from_secs(9)).await;
    assert!(
        events.try_recv().is_err(),
        "no catch-up burst after slow execution"
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(receive(&mut events).await, "start");
    handle.cancel().unwrap();
    assert_eq!(handle.wait(WAIT).await.unwrap().state, JobState::Cancelled);
    assert!(events.try_recv().is_err());
    assert_eq!(queue.snapshot().accepted, 1);
    running.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn queue_deadline_prevents_late_execution_and_cancellation_releases_capacity() {
    let job = Job::<(), ()>::new("blocked");
    let (sender, mut started) = mpsc::channel(4);
    let running = Api::new("queue-expiry")
        .jobs(
            Jobs::new(JobConfig {
                workers: 1,
                queue_capacity: 2,
                ..JobConfig::default()
            })
            .register(
                job,
                JobPolicy {
                    max_queue_wait_ms: 10,
                    ..JobPolicy::default()
                },
                move |_, _| {
                    sender.try_send(()).unwrap();
                    pending::<Result<(), JobFailure>>()
                },
            ),
        )
        .build()
        .await
        .unwrap();
    let queue = running.jobs().unwrap();
    let first = queue.submit(job, ()).unwrap();
    receive(&mut started).await;
    let expires = queue.submit(job, ()).unwrap();
    tokio::time::advance(Duration::from_millis(11)).await;
    first.cancel().unwrap();
    first.wait(WAIT).await.unwrap();
    let expired = expires.wait(WAIT).await.unwrap();
    assert_eq!(expired.state, JobState::TimedOut);
    assert_eq!(expired.failure, Some(JobFailureCode::QueueDeadline));
    assert_eq!(expired.attempts, 0);
    assert!(started.try_recv().is_err());
    let delayed = queue
        .submit_after(job, (), Duration::from_secs(10))
        .unwrap();
    delayed.cancel().unwrap();
    assert_eq!(delayed.status().unwrap().state, JobState::Cancelled);
    let admitted = queue
        .submit_after(job, (), Duration::from_secs(10))
        .unwrap();
    assert!(admitted.id().0 > delayed.id().0);
    running.shutdown().await.unwrap();
    assert_eq!(admitted.status().unwrap().state, JobState::Cancelled);
}

#[tokio::test(start_paused = true)]
async fn job_results_and_metadata_are_bounded_and_restart_is_explicitly_volatile() {
    let job = Job::<String, String>::new("echo");
    let factory = || {
        Api::new("history").jobs(
            Jobs::new(JobConfig {
                history_capacity: 1,
                ..JobConfig::default()
            })
            .register(job, JobPolicy::default(), |_, value| async { Ok(value) }),
        )
    };
    let running = factory().build().await.unwrap();
    let queue = running.jobs().unwrap();
    let first = queue.submit(job, "private-first".to_string()).unwrap();
    first.wait(WAIT).await.unwrap();
    let second = queue.submit(job, "private-second".to_string()).unwrap();
    second.wait(WAIT).await.unwrap();
    assert_eq!(first.status().unwrap_err(), JobError::NotFound);
    assert_eq!(queue.snapshot().retained, 1);
    assert_eq!(queue.snapshot().dropped_results, 1);
    assert!(!serde_json::to_string(&queue.snapshot())
        .unwrap()
        .contains("private-"));
    assert_eq!(second.result().unwrap().as_deref(), Some("private-second"));
    running.shutdown().await.unwrap();
    let restarted = factory().build().await.unwrap();
    assert_eq!(restarted.jobs().unwrap().snapshot().accepted, 0);
    assert_eq!(restarted.jobs().unwrap().snapshot().retained, 0);
    restarted.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn explicit_shutdown_and_dropped_owner_cancel_work_before_stopping_resources() {
    for abandon_owner in [false, true] {
        let tracked = Tracked::default();
        let job = Job::<(), ()>::new("uses-resource");
        let (sender, mut started) = mpsc::channel(1);
        let running = Api::new("resource-order")
            .resource_key(&TRACK, tracked.clone())
            .jobs(
                Jobs::new(JobConfig {
                    workers: 1,
                    ..JobConfig::default()
                })
                .register(job, JobPolicy::default(), move |context, _| {
                    let sender = sender.clone();
                    async move {
                        let _guard = Active::new(TRACK.require(context.resources()).unwrap());
                        sender.try_send(()).unwrap();
                        pending::<Result<(), JobFailure>>().await
                    }
                }),
            )
            .build()
            .await
            .unwrap();
        let tasks = running.tasks().clone();
        let queue = running.jobs().unwrap().clone();
        let handle = queue.submit(job, ()).unwrap();
        receive(&mut started).await;
        if abandon_owner {
            drop(running);
            // Progress existing cleanup, without installing an independent task owner.
            for _ in 0..32 {
                if tracked.stops.load(Ordering::SeqCst) == 1 {
                    break;
                }
                tokio::task::yield_now().await;
            }
        } else {
            running.shutdown().await.unwrap();
        }
        assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
        assert_eq!(
            *tracked.events.lock().unwrap(),
            ["job_dropped", "resource_stopped"]
        );
        assert_eq!(handle.status().unwrap().state, JobState::Cancelled);
        assert_eq!(queue.submit(job, ()).unwrap_err(), JobError::Closed);
        assert_eq!(tasks.report().unfinished, 0);
    }
}

#[tokio::test(start_paused = true)]
async fn existing_metrics_observe_actual_job_execution_with_finite_names() {
    let metrics = Metrics::new(16).unwrap();
    let job = Job::<(), u32>::new("measured");
    let running = Api::new("metrics")
        .metrics(metrics.clone())
        .jobs(
            Jobs::new(JobConfig::default())
                .register(job, JobPolicy::default(), |_, _| async { Ok(42) }),
        )
        .build()
        .await
        .unwrap();
    let handle = running.jobs().unwrap().submit(job, ()).unwrap();
    handle.wait(WAIT).await.unwrap();
    let snapshot = metrics.snapshot();
    let series = snapshot
        .operations
        .iter()
        .find(|series| series.name == "jobs.measured")
        .unwrap();
    assert_eq!(series.kind, OperationKind::Resilience);
    assert_eq!(series.outcome_count(OperationOutcome::Success), 1);
    assert_eq!(series.active, 0);
    running.shutdown().await.unwrap();
}
