//! Static plugins compose jobs and events under the existing task/resource owner.
#![cfg(all(feature = "plugins", feature = "jobs", feature = "events"))]

use apikit::{
    core::{
        CancellationToken, HealthPollingPolicy, OperationContext, Registry, Resource,
        ResourceError, ResourceKey, SpawnError,
    },
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, LocalEventBus,
        LocalEventBusBuilder,
    },
    jobs::{Job, JobConfig, JobError, JobFailure, JobPolicy, JobState, Jobs},
    plugins::{
        Plugin, PluginCapability, PluginDependency, PluginError, PluginManifest, PluginRegistrar,
    },
    Api, LifecycleConfig,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{sync::mpsc, sync::Semaphore, time::Instant};

const WAIT: Duration = Duration::from_secs(3);
const STATE: ResourceKey<Tracked> = ResourceKey::new("plugin-worker-state");
const PUBLISH: Job<u32, u32> = Job::new("plugin.publish");

#[derive(Clone, Default)]
struct Tracked {
    starts: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
    active_handlers: Arc<AtomicUsize>,
    observed: Arc<AtomicUsize>,
    observed_at_stop: Arc<AtomicUsize>,
}

#[async_trait]
impl Resource for Tracked {
    type Handle = Self;

    async fn start(&self, _: &Registry) -> Result<Self, ResourceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(self.clone())
    }

    async fn stop(&self, _: Arc<Self>) -> Result<(), ResourceError> {
        assert_eq!(self.active_handlers.load(Ordering::SeqCst), 0);
        self.observed_at_stop
            .store(self.observed.load(Ordering::SeqCst), Ordering::SeqCst);
        self.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }

    async fn health(&self, _: Arc<Self>) -> Result<Option<()>, ResourceError> {
        if self.stopped.load(Ordering::SeqCst) {
            Err(ResourceError)
        } else {
            Ok(Some(()))
        }
    }
}

struct StatePlugin(Tracked);

impl Plugin for StatePlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("test.worker-state", "1.0.0", "^0.3.0")
            .capability(PluginCapability::Resource)
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        registration.resource_key(&STATE, self.0)
    }
}

struct WorkerPlugin {
    jobs: Jobs,
    events: LocalEventBus,
}

impl Plugin for WorkerPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("test.workers", "1.0.0", "^0.3.0")
            .capability(PluginCapability::Jobs)
            .capability(PluginCapability::Events)
            .dependency(
                PluginDependency::new("test.worker-state", "^1.0.0")
                    .capability(PluginCapability::Resource),
            )
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        registration.events(self.events)?;
        registration.jobs(self.jobs)
    }
}

#[derive(Serialize, Deserialize)]
struct Published {
    value: u32,
}

impl Event for Published {
    const NAME: &'static str = "plugin.published";
    const VERSION: u32 = 1;
}

fn job_config() -> JobConfig {
    JobConfig {
        workers: 1,
        queue_capacity: 2,
        history_capacity: 2,
        max_payload_bytes: 64,
        max_result_bytes: 64,
    }
}

fn event_policy() -> EventBusPolicy {
    EventBusPolicy {
        queue_capacity: 2,
        max_event_bytes: 1024,
        max_handlers: 1,
        max_consumers: 1,
    }
}

fn idle_workers() -> WorkerPlugin {
    WorkerPlugin {
        jobs: Jobs::new(job_config())
            .register(PUBLISH, JobPolicy::default(), |_, value| async move { Ok(value) }),
        events: LocalEventBusBuilder::new(event_policy())
            .subscribe::<Published, _, _>(
                "idle",
                EventHandlerPolicy::default(),
                |_, _| async { Ok(()) },
            )
            .unwrap()
            .build()
            .unwrap(),
    }
}

#[tokio::test]
async fn plugin_workers_share_aggregate_capacity_preflight_before_resource_io() {
    for health in [false, true] {
        let state = Tracked::default();
        let factory = |capacity| {
            let api = Api::new("plugin-worker-capacity")
                .lifecycle(LifecycleConfig {
                    max_background_tasks: capacity,
                    ..LifecycleConfig::default()
                })
                .plugin(StatePlugin(state.clone()))
                .plugin(idle_workers());
            if health {
                api.health_polling(HealthPollingPolicy::default())
            } else {
                api
            }
        };
        let capacity = 1 + usize::from(health);
        let api = factory(capacity);
        assert_eq!(
            api.check().unwrap_err().diagnostics()[0].code,
            "AK_BACKGROUND_TASK_CAPACITY"
        );
        assert!(api.inventory().is_err());
        assert!(api.build().await.is_err());
        assert_eq!(state.starts.load(Ordering::SeqCst), 0);

        let api = factory(capacity + 1);
        let inventory = api.inventory().unwrap();
        assert_eq!(inventory["plugins"].as_array().unwrap().len(), 2);
        assert_eq!(inventory["jobs"][0]["name"], PUBLISH.name());
        assert_eq!(state.starts.load(Ordering::SeqCst), 0);
        let running = api.build().await.unwrap();
        let tasks = running.tasks().clone();
        assert_eq!(tasks.report().unfinished, capacity + 1);
        assert!(matches!(
            tasks.spawn_named("no-extra-worker-owner", |_| async { Ok(()) }),
            Err(SpawnError::Capacity)
        ));
        running.shutdown().await.unwrap();
        assert_eq!(state.starts.load(Ordering::SeqCst), 1);
        assert!(state.stopped.load(Ordering::SeqCst));
        assert_eq!(tasks.report().unfinished, 0);
        assert_eq!(
            tasks.report().completed,
            u64::try_from(capacity + 1).unwrap()
        );
    }
}

struct ActiveHandler(Arc<Tracked>);

impl Drop for ActiveHandler {
    fn drop(&mut self) {
        self.0.active_handlers.fetch_sub(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn plugin_job_publishes_a_real_event_and_shared_shutdown_drains_before_resource_stop() {
    let state = Tracked::default();
    let release = Arc::new(Semaphore::new(0));
    let (entered, mut observed) = mpsc::channel(1);
    let events = LocalEventBusBuilder::new(event_policy())
        .subscribe::<Published, _, _>(
            "record",
            EventHandlerPolicy::default().timeout(WAIT),
            {
                let release = release.clone();
                move |event, context| {
                    let release = release.clone();
                    let entered = entered.clone();
                    async move {
                        let state = STATE
                            .require(context.resources())
                            .map_err(|_| EventError::HandlerFailed)?;
                        state.active_handlers.fetch_add(1, Ordering::SeqCst);
                        let _active = ActiveHandler(state.clone());
                        entered.try_send(()).unwrap();
                        let _permit = context
                            .operation()
                            .run(release.acquire())
                            .await?
                            .map_err(|_| EventError::HandlerFailed)?;
                        assert!(!state.stopped.load(Ordering::SeqCst));
                        state
                            .observed
                            .store(event.payload().value as usize, Ordering::SeqCst);
                        Ok(())
                    }
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let jobs = Jobs::new(job_config()).register(PUBLISH, JobPolicy::default(), {
        let events = events.clone();
        move |context, value| {
            let events = events.clone();
            async move {
                let state = STATE
                    .require(context.resources())
                    .map_err(|_| JobFailure::Permanent)?;
                assert!(!state.stopped.load(Ordering::SeqCst));
                let event = EventEnvelope::new("fixture", Published { value })
                    .map_err(|_| JobFailure::Permanent)?;
                events
                    .publish(context.operation(), event)
                    .await
                    .map_err(|_| JobFailure::Permanent)?;
                Ok(value)
            }
        }
    });
    let running = Api::new("plugin-job-event")
        .lifecycle(LifecycleConfig {
            max_background_tasks: 2,
            ..LifecycleConfig::default()
        })
        .plugin(StatePlugin(state.clone()))
        .plugin(WorkerPlugin {
            jobs,
            events: events.clone(),
        })
        .build()
        .await
        .unwrap();
    let tasks = running.tasks().clone();
    assert_eq!(tasks.report().unfinished, 2);
    let queue = running.jobs().unwrap().clone();
    let submitted = queue.submit(PUBLISH, 42).unwrap();
    assert_eq!(submitted.wait(WAIT).await.unwrap().state, JobState::Succeeded);
    assert_eq!(submitted.result().unwrap(), Some(42));
    tokio::time::timeout(WAIT, observed.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(events.snapshot().pending, 1);

    let shutdown = running.shutdown();
    tokio::pin!(shutdown);
    tokio::select! {
        biased;
        result = &mut shutdown => panic!("accepted event must hold its resource: {result:?}"),
        _ = tokio::task::yield_now() => (),
    }
    assert!(!state.stopped.load(Ordering::SeqCst));
    assert_eq!(queue.submit(PUBLISH, 43).unwrap_err(), JobError::Closed);
    release.add_permits(1);
    tokio::time::timeout(WAIT, &mut shutdown)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(state.observed_at_stop.load(Ordering::SeqCst), 42);
    assert!(state.stopped.load(Ordering::SeqCst));
    assert_eq!(events.snapshot().completed, 1);
    assert_eq!(events.snapshot().pending, 0);
    assert_eq!(events.snapshot().cancelled, 0);
    assert_eq!(tasks.report().unfinished, 0);
    assert_eq!(tasks.report().completed, 2);
    assert!(matches!(
        tasks.spawn_named("late", |_| async { Ok(()) }),
        Err(SpawnError::Closed)
    ));
    let operation = OperationContext::new(Instant::now() + WAIT, CancellationToken::new());
    assert_eq!(
        events
            .publish(
                &operation,
                EventEnvelope::new("fixture", Published { value: 43 }).unwrap(),
            )
            .await
            .unwrap_err(),
        EventError::Closed
    );
}
