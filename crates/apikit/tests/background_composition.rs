//! Jobs and events retain different delivery contracts under one task owner.
#![cfg(all(feature = "jobs", feature = "events"))]

use apikit_rs::{
    core::{
        CancellationToken, HealthPollingPolicy, OperationContext, Registry, Resource,
        ResourceError, ResourceKey, SpawnError,
    },
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, LocalEventBus,
        LocalEventBusBuilder,
    },
    jobs::{Job, JobConfig, JobError, JobFailure, JobPolicy, JobState, Jobs},
    Api, LifecycleConfig,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    future::pending,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{sync::mpsc, sync::Semaphore, time::Instant};

const WAIT: Duration = Duration::from_secs(3);
const TRACK: ResourceKey<Tracked> = ResourceKey::new("combined-resource");
const JOB: Job<(), ()> = Job::new("combined.job");

#[derive(Clone, Default)]
struct Tracked {
    starts: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
    active_jobs: Arc<AtomicUsize>,
}

#[async_trait]
impl Resource for Tracked {
    type Handle = Self;

    async fn start(&self, _: &Registry) -> Result<Self, ResourceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(self.clone())
    }

    async fn stop(&self, _: Arc<Self>) -> Result<(), ResourceError> {
        assert_eq!(self.active_jobs.load(Ordering::SeqCst), 0);
        self.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }
}

struct ActiveJob(Arc<Tracked>);

impl Drop for ActiveJob {
    fn drop(&mut self) {
        self.0.active_jobs.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Serialize, Deserialize)]
struct Message;

impl Event for Message {
    const NAME: &'static str = "combined.event";
    const VERSION: u32 = 1;
}

fn operation() -> OperationContext {
    OperationContext::new(Instant::now() + WAIT, CancellationToken::new())
}

fn idle_jobs() -> Jobs {
    Jobs::new(JobConfig {
        workers: 1,
        ..JobConfig::default()
    })
    .register(JOB, JobPolicy::default(), |_, _| async { Ok(()) })
}

fn idle_bus() -> LocalEventBus {
    LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Message, _, _>("idle", EventHandlerPolicy::default(), |_, _| async {
            Ok(())
        })
        .unwrap()
        .build()
        .unwrap()
}

#[tokio::test]
async fn combined_worker_reservation_is_checked_before_resource_io() {
    for health in [false, true] {
        let tracked = Tracked::default();
        let factory = |capacity| {
            let mut api = Api::new("composed-preflight")
                .lifecycle(LifecycleConfig {
                    max_background_tasks: capacity,
                    ..LifecycleConfig::default()
                })
                .resource_key(&TRACK, tracked.clone())
                .jobs(idle_jobs())
                .events(idle_bus());
            if health {
                api = api.health_polling(HealthPollingPolicy::default());
            }
            api
        };
        // Either module fits by itself, but both cannot reserve the same slot.
        let capacity = 1 + usize::from(health);
        let api = factory(capacity);
        assert_eq!(
            api.check().unwrap_err().diagnostics()[0].code,
            "AK_BACKGROUND_TASK_CAPACITY"
        );
        assert_eq!(
            api.inventory().unwrap_err().diagnostics()[0].code,
            "AK_BACKGROUND_TASK_CAPACITY"
        );
        assert!(api.build().await.is_err());
        assert_eq!(tracked.starts.load(Ordering::SeqCst), 0);

        let running = factory(capacity + 1).build().await.unwrap();
        let tasks = running.tasks().clone();
        assert_eq!(tasks.report().unfinished, capacity + 1);
        assert!(matches!(
            tasks.spawn_named("no-spare-slot", |_| async { Ok(()) }),
            Err(SpawnError::Capacity)
        ));
        running.shutdown().await.unwrap();
        assert_eq!(tracked.starts.load(Ordering::SeqCst), 1);
        assert!(tracked.stopped.load(Ordering::SeqCst));
        assert_eq!(tasks.report().unfinished, 0);
    }
}

#[tokio::test]
async fn shutdown_cancels_jobs_but_drains_accepted_events_before_resource_stop() {
    let tracked = Tracked::default();
    let release = Arc::new(Semaphore::new(0));
    let (job_started, mut job_observed) = mpsc::channel(1);
    let (event_started, mut event_observed) = mpsc::channel(1);
    let jobs = Jobs::new(JobConfig {
        workers: 1,
        ..JobConfig::default()
    })
    .register(JOB, JobPolicy::default(), move |context, _| {
        let job_started = job_started.clone();
        async move {
            let resource = TRACK.require(context.resources()).unwrap();
            resource.active_jobs.fetch_add(1, Ordering::SeqCst);
            let _active = ActiveJob(resource);
            job_started.try_send(()).unwrap();
            pending::<Result<(), JobFailure>>().await
        }
    });
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Message, _, _>(
            "draining-event",
            EventHandlerPolicy::default().timeout(WAIT),
            {
                let release = release.clone();
                move |_, context| {
                    let release = release.clone();
                    let event_started = event_started.clone();
                    async move {
                        let resource = TRACK.require(context.resources()).unwrap();
                        event_started.try_send(()).unwrap();
                        let _permit = context
                            .operation()
                            .run(release.acquire())
                            .await?
                            .map_err(|_| EventError::HandlerFailed)?;
                        assert!(!resource.stopped.load(Ordering::SeqCst));
                        Ok(())
                    }
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("different-delivery-contracts")
        .resource_key(&TRACK, tracked.clone())
        .jobs(jobs)
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    let queue = running.jobs().unwrap().clone();
    let job = queue.submit(JOB, ()).unwrap();
    tokio::time::timeout(WAIT, job_observed.recv())
        .await
        .unwrap()
        .unwrap();
    let publish_cancel = CancellationToken::new();
    let publish = OperationContext::new(Instant::now() + WAIT, publish_cancel.clone());
    bus.publish(&publish, EventEnvelope::new("fixture", Message).unwrap())
        .await
        .unwrap();
    publish_cancel.cancel();
    tokio::time::timeout(WAIT, event_observed.recv())
        .await
        .unwrap()
        .unwrap();
    let shutdown = running.shutdown();
    tokio::pin!(shutdown);
    tokio::select! {
        biased;
        result = &mut shutdown => panic!("accepted event must retain resource ownership: {result:?}"),
        _ = tokio::task::yield_now() => (),
    }
    assert_eq!(job.wait(WAIT).await.unwrap().state, JobState::Cancelled);
    assert_eq!(queue.submit(JOB, ()).unwrap_err(), JobError::Closed);
    assert!(!tracked.stopped.load(Ordering::SeqCst));
    release.add_permits(1);
    tokio::time::timeout(WAIT, &mut shutdown)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(bus.snapshot().completed, 1);
    assert_eq!(bus.snapshot().cancelled, 0);
    assert_eq!(bus.snapshot().pending, 0);
    assert_eq!(tasks.report().unfinished, 0);
    assert!(tracked.stopped.load(Ordering::SeqCst));
    assert_eq!(
        bus.publish(
            &operation(),
            EventEnvelope::new("fixture", Message).unwrap()
        )
        .await
        .unwrap_err(),
        EventError::Closed
    );
}
