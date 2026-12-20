//! The test adapter verifies runtime ownership, not PostgreSQL durability.
#![cfg(feature = "outbox")]

use apikit_rs::{
    core::{
        identity::{
            AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId, SubjectId, TenantId,
        },
        metrics::{Metrics, OperationKind, OperationOutcome},
        CancellationToken, OperationContext, Registry, Resource, ResourceError, ResourceKey,
    },
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, EventMessage,
        LocalEventBusBuilder,
    },
    outbox::{
        Acknowledgement, ClaimRequest, DeliveryOutcome, LocalEventDelivery, Outbox, OutboxDelivery,
        OutboxError, OutboxKey, OutboxLease, OutboxPolicy, OutboxRecord, OutboxRetry, OutboxStatus,
        OutboxStore, Settlement, MAX_RECORD_BYTES,
    },
    Api, LifecycleConfig,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, Semaphore},
    time::Instant,
};

const STORE: ResourceKey<Store> = ResourceKey::new("outbox-test-store");
const WAIT: Duration = Duration::from_secs(3);

#[derive(Serialize, Deserialize)]
struct Notice;
impl Event for Notice {
    const NAME: &'static str = "outbox.notice";
    const VERSION: u32 = 1;
}

fn operation() -> OperationContext {
    OperationContext::new(Instant::now() + WAIT, CancellationToken::new())
}

fn record() -> OutboxRecord {
    OutboxRecord::new(
        "sink",
        &EventEnvelope::new("outbox-tests", Notice).unwrap(),
        OutboxRetry::at_least_once(3, Duration::from_millis(10)).unwrap(),
    )
    .unwrap()
}

fn policy() -> OutboxPolicy {
    OutboxPolicy {
        batch_size: 1,
        poll_interval: Duration::from_millis(10),
        ..OutboxPolicy::default()
    }
}

#[derive(Clone, Default)]
struct Store {
    starts: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
    claims: Arc<AtomicUsize>,
    active: Arc<AtomicUsize>,
    queued: Arc<Mutex<VecDeque<OutboxLease>>>,
    outcomes: Arc<Mutex<Vec<DeliveryOutcome>>>,
    settled: Arc<Notify>,
    late_claim: Arc<AtomicBool>,
    claim_returned: Arc<Notify>,
    lose_settlement_response: Arc<AtomicBool>,
}

impl Store {
    fn queued() -> Self {
        let store = Self::default();
        store.queued.lock().unwrap().push_back(OutboxLease {
            storage_scope: apikit_rs::outbox::OutboxScope::new(uuid::Uuid::new_v4().to_string())
                .unwrap(),
            record: record(),
            fencing_token: 1,
            attempt: 1,
            // The runtime uses its conservative monotonic budget; a real
            // adapter validates expiry using the database's authoritative clock.
            expires_at_unix_ms: u64::MAX,
        });
        store
    }

    async fn wait_settled(&self) {
        tokio::time::timeout(WAIT, self.settled.notified())
            .await
            .unwrap();
    }
}

#[async_trait]
impl Resource for Store {
    type Handle = Self;
    async fn start(&self, _: &Registry) -> Result<Self, ResourceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(self.clone())
    }
    async fn stop(&self, _: Arc<Self>) -> Result<(), ResourceError> {
        assert_eq!(
            self.active.load(Ordering::SeqCst),
            0,
            "delivery must end before resource stop"
        );
        self.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[async_trait]
impl OutboxStore for Store {
    async fn claim(
        &self,
        context: &OperationContext,
        request: &ClaimRequest,
    ) -> Result<Vec<OutboxLease>, OutboxError> {
        context.check()?;
        request.validate()?;
        assert!(!self.stopped.load(Ordering::SeqCst));
        self.claims.fetch_add(1, Ordering::SeqCst);
        let mut queued = self.queued.lock().unwrap();
        let length = request.limit.min(queued.len());
        let claimed = queued.drain(..length).collect();
        if self.late_claim.swap(false, Ordering::SeqCst) {
            // Intentionally broken test adapter: returns a possibly committed
            // claim after its deadline without yielding to the timeout branch.
            std::thread::sleep(Duration::from_millis(40));
            self.claim_returned.notify_one();
        }
        Ok(claimed)
    }
    async fn settle(
        &self,
        context: &OperationContext,
        _: &OutboxLease,
        outcome: DeliveryOutcome,
    ) -> Result<Settlement, OutboxError> {
        context.check()?;
        assert!(!self.stopped.load(Ordering::SeqCst));
        self.outcomes.lock().unwrap().push(outcome);
        self.settled.notify_one();
        if self.lose_settlement_response.load(Ordering::SeqCst) {
            // Storage may have committed; the runtime only sees response loss.
            return Err(OutboxError::Storage);
        }
        Ok(match outcome {
            DeliveryOutcome::Acknowledged(_) => Settlement::Delivered,
            DeliveryOutcome::Retryable => Settlement::RetryScheduled,
            DeliveryOutcome::Rejected => Settlement::Dead,
            DeliveryOutcome::Unknown => Settlement::Unknown,
            _ => Settlement::Unknown,
        })
    }
    async fn renew(
        &self,
        _: &OperationContext,
        _: &OutboxLease,
        _: Duration,
    ) -> Result<OutboxLease, OutboxError> {
        Err(OutboxError::Invalid)
    }
    async fn get(
        &self,
        context: &OperationContext,
        _: &OutboxKey,
    ) -> Result<Option<OutboxStatus>, OutboxError> {
        context.check()?;
        Ok(None)
    }
    async fn list(
        &self,
        context: &OperationContext,
        _: usize,
    ) -> Result<Vec<OutboxStatus>, OutboxError> {
        context.check()?;
        Ok(Vec::new())
    }
}

struct Complete(Arc<AtomicUsize>);

#[async_trait]
impl OutboxDelivery for Complete {
    async fn deliver(&self, _: &OperationContext, _: &OutboxRecord) -> DeliveryOutcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        DeliveryOutcome::Acknowledged(Acknowledgement::DurablyAccepted)
    }
}

#[tokio::test]
async fn build_and_status_are_inert_and_activation_is_owned_and_explicit() {
    let store = Store::queued();
    let delivered = Arc::new(AtomicUsize::new(0));
    let api = Api::new("outbox-explicit")
        .resource_key(&STORE, store.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(Complete(delivered.clone())))
                .unwrap(),
        );
    let inventory = api.inventory().unwrap();
    assert_eq!(inventory["outbox"]["activation"], "explicit");
    assert_eq!(store.starts.load(Ordering::SeqCst), 0);
    let running = api.build().await.unwrap();
    let handle = running.outbox().unwrap().clone();
    let tasks = running.tasks().clone();
    assert!(handle.status(&operation(), 10).await.unwrap().is_empty());
    assert_eq!(
        handle.status(&operation(), 0).await.unwrap_err(),
        OutboxError::Invalid
    );
    assert_eq!(store.claims.load(Ordering::SeqCst), 0);
    assert_eq!(tasks.report().unfinished, 0);
    running.start_outbox().unwrap();
    assert_eq!(running.start_outbox(), Err(OutboxError::AlreadyStarted));
    store.wait_settled().await;
    assert_eq!(delivered.load(Ordering::SeqCst), 1);
    assert_eq!(handle.snapshot().delivered, 1);
    assert_eq!(tasks.report().unfinished, 1);
    running.shutdown().await.unwrap();
    assert!(store.stopped.load(Ordering::SeqCst));
    assert_eq!(tasks.report().unfinished, 0);
    assert_eq!(
        handle.status(&operation(), 10).await.unwrap_err(),
        OutboxError::Closed
    );
}

#[tokio::test]
async fn dropping_api_closes_retained_outbox_before_returning() {
    let store = Store::queued();
    let running = Api::new("outbox-drop")
        .resource_key(&STORE, store.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(Complete(Arc::new(AtomicUsize::new(0)))))
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    let handle = running.outbox().unwrap().clone();
    assert!(!handle.snapshot().closed);
    drop(running);
    assert!(handle.snapshot().closed);
    assert_eq!(
        handle.status(&operation(), 10).await.unwrap_err(),
        OutboxError::Closed
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !store.stopped.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn partial_task_admission_closes_all_workers_before_any_claim() {
    let store = Store::queued();
    let delivered = Arc::new(AtomicUsize::new(0));
    let running = Api::new("outbox-partial-start")
        .lifecycle(LifecycleConfig {
            max_background_tasks: 2,
            ..LifecycleConfig::default()
        })
        .resource_key(&STORE, store.clone())
        .outbox(
            Outbox::new(
                &STORE,
                OutboxPolicy {
                    workers: 2,
                    ..policy()
                },
            )
            .destination("sink", Arc::new(Complete(delivered.clone())))
            .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running
        .tasks()
        .spawn_named("occupied-after-build", |owner| async move {
            owner.cancelled().await;
            Ok(())
        })
        .unwrap();
    assert_eq!(running.start_outbox(), Err(OutboxError::TaskAdmission));
    tokio::task::yield_now().await;
    assert_eq!(store.claims.load(Ordering::SeqCst), 0);
    assert_eq!(delivered.load(Ordering::SeqCst), 0);
    assert!(running.outbox().unwrap().snapshot().closed);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn worker_and_memory_reservations_fail_before_starting_resources() {
    let oversized = OutboxPolicy {
        workers: 64,
        batch_size: 5,
        ..policy()
    };
    assert_eq!(oversized.validate(), Err(OutboxError::Invalid));
    let too_short = OutboxPolicy {
        lease_duration: Duration::from_secs(40),
        ..policy()
    };
    assert_eq!(too_short.validate(), Err(OutboxError::Invalid));
    let store = Store::default();
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Notice, _, _>("idle", EventHandlerPolicy::default(), |_, _| async {
            Ok(())
        })
        .unwrap()
        .build()
        .unwrap();
    let api = Api::new("outbox-budget")
        .lifecycle(LifecycleConfig {
            max_background_tasks: if cfg!(feature = "jobs") { 2 } else { 1 },
            ..LifecycleConfig::default()
        })
        .resource_key(&STORE, store.clone())
        .events(bus.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(LocalEventDelivery::new(bus)))
                .unwrap(),
        );
    #[cfg(feature = "jobs")]
    let api = api.jobs(
        apikit_rs::jobs::Jobs::new(apikit_rs::jobs::JobConfig {
            workers: 1,
            ..apikit_rs::jobs::JobConfig::default()
        })
        .register(
            apikit_rs::jobs::Job::<(), ()>::new("idle-job"),
            apikit_rs::jobs::JobPolicy::default(),
            |_, _| async { Ok(()) },
        ),
    );
    assert_eq!(
        api.check().unwrap_err().diagnostics()[0].code,
        "AK_BACKGROUND_TASK_CAPACITY"
    );
    assert!(api.build().await.is_err());
    assert_eq!(store.starts.load(Ordering::SeqCst), 0);
}

struct Active(Arc<AtomicUsize>);
impl Active {
    fn new(count: Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count)
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn volatile_event_admission_cannot_settle_before_handler_completion() {
    let store = Store::queued();
    let release = Arc::new(Semaphore::new(0));
    let entered = Arc::new(Notify::new());
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Notice, _, _>("observed", EventHandlerPolicy::default(), {
            let entered = entered.clone();
            let release = release.clone();
            let active = store.active.clone();
            move |_, _| {
                let entered = entered.clone();
                let release = release.clone();
                let active = active.clone();
                async move {
                    let _active = Active::new(active);
                    entered.notify_one();
                    release.acquire().await.unwrap().forget();
                    Ok(())
                }
            }
        })
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("outbox-local-completion")
        .resource_key(&STORE, store.clone())
        .events(bus.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(LocalEventDelivery::new(bus.clone())))
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running.start_outbox().unwrap();
    tokio::time::timeout(WAIT, entered.notified())
        .await
        .unwrap();
    assert_eq!(bus.snapshot().enqueued, 1);
    assert!(store.outcomes.lock().unwrap().is_empty());
    release.add_permits(1);
    store.wait_settled().await;
    assert_eq!(
        *store.outcomes.lock().unwrap(),
        vec![DeliveryOutcome::Acknowledged(
            Acknowledgement::HandlerCompleted
        )]
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn partial_event_completion_is_unknown_and_never_acknowledged() {
    let store = Store::queued();
    let effects = Arc::new(AtomicUsize::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Notice, _, _>("first", EventHandlerPolicy::default(), {
            let effects = effects.clone();
            move |_, _| {
                let effects = effects.clone();
                async move {
                    effects.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            }
        })
        .unwrap()
        .subscribe::<Notice, _, _>("second", EventHandlerPolicy::default(), |_, _| async {
            Err(EventError::HandlerFailed)
        })
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("outbox-partial")
        .resource_key(&STORE, store.clone())
        .events(bus.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(LocalEventDelivery::new(bus)))
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running.start_outbox().unwrap();
    store.wait_settled().await;
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    assert_eq!(
        *store.outcomes.lock().unwrap(),
        vec![DeliveryOutcome::Unknown]
    );
    running.shutdown().await.unwrap();
}

struct Blocking {
    entered: Arc<Notify>,
    active: Arc<AtomicUsize>,
}
#[async_trait]
impl OutboxDelivery for Blocking {
    async fn deliver(&self, _: &OperationContext, _: &OutboxRecord) -> DeliveryOutcome {
        let _active = Active::new(self.active.clone());
        self.entered.notify_one();
        std::future::pending().await
    }
}

#[tokio::test]
async fn shutdown_joins_delivery_before_storage_stop_and_never_acknowledges_cancellation() {
    let store = Store::queued();
    let entered = Arc::new(Notify::new());
    let sink = Arc::new(Blocking {
        entered: entered.clone(),
        active: store.active.clone(),
    });
    let running = Api::new("outbox-cancel")
        .resource_key(&STORE, store.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", sink)
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running.start_outbox().unwrap();
    tokio::time::timeout(WAIT, entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(WAIT, running.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(store.stopped.load(Ordering::SeqCst));
    assert!(store.outcomes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn acknowledged_delivery_with_lost_settlement_is_unknown_not_delivered() {
    let store = Store::queued();
    store.lose_settlement_response.store(true, Ordering::SeqCst);
    let deliveries = Arc::new(AtomicUsize::new(0));
    let running = Api::new("outbox-lost-settlement")
        .resource_key(&STORE, store.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(Complete(deliveries.clone())))
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    let handle = running.outbox().unwrap().clone();
    running.start_outbox().unwrap();
    store.wait_settled().await;
    handle.close();
    running.shutdown().await.unwrap();
    assert_eq!(deliveries.load(Ordering::SeqCst), 1);
    assert_eq!(
        *store.outcomes.lock().unwrap(),
        [DeliveryOutcome::Acknowledged(
            Acknowledgement::DurablyAccepted
        )]
    );
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.delivered, 0);
    assert_eq!(snapshot.unknown, 1);
    assert_eq!(snapshot.storage_failures, 1);
    assert_eq!(snapshot.workers, 0);
    assert!(snapshot.closed);
    assert!(store.stopped.load(Ordering::SeqCst));
}

struct Panics;
#[async_trait]
impl OutboxDelivery for Panics {
    async fn deliver(&self, _: &OperationContext, _: &OutboxRecord) -> DeliveryOutcome {
        panic!("intentional test delivery panic")
    }
}

#[tokio::test]
async fn delivery_panic_is_uncertain_without_losing_worker_ownership() {
    let store = Store::queued();
    let running = Api::new("outbox-panic")
        .resource_key(&STORE, store.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(Panics))
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running.start_outbox().unwrap();
    store.wait_settled().await;
    assert_eq!(
        *store.outcomes.lock().unwrap(),
        vec![DeliveryOutcome::Unknown]
    );
    assert_eq!(running.tasks().report().panicked, 0);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn serialized_attribution_is_not_reauthenticated_by_local_delivery() {
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("issuer").unwrap(),
            SubjectId::new("subject").unwrap(),
        ),
        Some(TenantId::new("tenant").unwrap()),
        [],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap();
    let event = EventEnvelope::new("outbox-tests", Notice)
        .unwrap()
        .with_principal(&principal)
        .unwrap();
    let record = OutboxRecord::new("sink", &event, OutboxRetry::once()).unwrap();
    assert!(record.event().principal().is_none());
    let local = event.into_message(MAX_RECORD_BYTES).unwrap();
    assert!(local.principal().is_some());
    let decoded = OutboxRecord::from_message("sink", local, OutboxRetry::once()).unwrap();
    assert_eq!(decoded.event().as_bytes(), record.event().as_bytes());
    assert_eq!(decoded.key(), record.key());
    assert!(decoded.event().principal().is_none());
    assert!(decoded
        .event()
        .decode::<Notice>()
        .unwrap()
        .principal()
        .is_none());
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Notice, _, _>("system", EventHandlerPolicy::default(), |_, _| async {
            panic!("must not promote persisted attribution")
        })
        .unwrap()
        .build()
        .unwrap();
    let sink = LocalEventDelivery::new(bus);
    assert_eq!(
        sink.deliver(&operation(), &record).await,
        DeliveryOutcome::Rejected
    );
    assert_eq!(
        sink.deliver(&operation(), &decoded).await,
        DeliveryOutcome::Rejected
    );
}

#[test]
fn durable_records_preserve_wire_bytes_and_enforce_the_outbox_byte_limit() {
    let envelope = EventEnvelope::new("outbox-tests", Notice).unwrap();
    let pretty = serde_json::to_vec_pretty(&envelope).unwrap();
    let message = EventMessage::from_json(&pretty, MAX_RECORD_BYTES).unwrap();
    let record = OutboxRecord::from_message("sink", message, OutboxRetry::once()).unwrap();
    assert_eq!(record.event().as_bytes(), pretty);
    assert_eq!(record.key().event_id(), envelope.id());

    // A valid general event can exceed the narrower durable-record boundary.
    // This path must still validate that boundary even when it already has a
    // validated EventMessage from another adapter.
    let mut large = serde_json::to_value(&envelope).unwrap();
    large["data"] = serde_json::json!("x".repeat(MAX_RECORD_BYTES));
    let bytes = serde_json::to_vec(&large).unwrap();
    let message = EventMessage::from_json(&bytes, 2 * MAX_RECORD_BYTES).unwrap();
    assert_eq!(
        OutboxRecord::from_message("sink", message, OutboxRetry::once()).unwrap_err(),
        OutboxError::Event(EventError::TooLarge)
    );
}

#[tokio::test]
async fn a_claim_returning_after_its_budget_is_never_dispatched() {
    let store = Store::queued();
    store.late_claim.store(true, Ordering::SeqCst);
    let delivered = Arc::new(AtomicUsize::new(0));
    let policy = OutboxPolicy {
        storage_timeout: Duration::from_millis(10),
        delivery_timeout: Duration::from_millis(20),
        lease_duration: Duration::from_millis(100),
        ..policy()
    };
    let running = Api::new("outbox-late-claim")
        .resource_key(&STORE, store.clone())
        .outbox(
            Outbox::new(&STORE, policy)
                .destination("sink", Arc::new(Complete(delivered.clone())))
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running.start_outbox().unwrap();
    tokio::time::timeout(WAIT, store.claim_returned.notified())
        .await
        .unwrap();
    assert_eq!(delivered.load(Ordering::SeqCst), 0);
    assert_eq!(running.outbox().unwrap().snapshot().storage_failures, 1);
    assert!(store.outcomes.lock().unwrap().is_empty());
    running.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn tracked_event_timeout_cancels_the_handler_within_the_delivery_budget() {
    let active = Arc::new(AtomicUsize::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Notice, _, _>(
            "long-handler",
            EventHandlerPolicy::default().timeout(Duration::from_secs(100)),
            {
                let active = active.clone();
                move |_, _| {
                    let active = active.clone();
                    async move {
                        let _active = Active::new(active);
                        std::future::pending::<Result<(), EventError>>().await
                    }
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("tracked-deadline")
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    let start = Instant::now();
    let short = OperationContext::new(start + Duration::from_millis(20), CancellationToken::new());
    assert!(bus
        .publish_message_and_wait(&short, record().event().clone())
        .await
        .is_err());
    tokio::task::yield_now().await;
    assert_eq!(active.load(Ordering::SeqCst), 0);
    assert_eq!(Instant::now() - start, Duration::from_millis(20));
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn local_handler_panic_reports_unknown_and_remains_visible_to_task_shutdown() {
    let store = Store::queued();
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Notice, _, _>(
            "panicking-handler",
            EventHandlerPolicy::default(),
            |_, _| async { panic!("intentional handler panic") },
        )
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("outbox-handler-panic")
        .resource_key(&STORE, store.clone())
        .events(bus.clone())
        .outbox(
            Outbox::new(&STORE, policy())
                .destination("sink", Arc::new(LocalEventDelivery::new(bus)))
                .unwrap(),
        )
        .build()
        .await
        .unwrap();
    running.start_outbox().unwrap();
    store.wait_settled().await;
    assert_eq!(
        *store.outcomes.lock().unwrap(),
        vec![DeliveryOutcome::Unknown]
    );
    assert_eq!(running.tasks().report().panicked, 1);
    assert!(running.shutdown().await.is_err());
    assert!(store.stopped.load(Ordering::SeqCst));
}

struct Outcome(DeliveryOutcome);
#[async_trait]
impl OutboxDelivery for Outcome {
    async fn deliver(&self, _: &OperationContext, _: &OutboxRecord) -> DeliveryOutcome {
        self.0
    }
}

#[tokio::test]
async fn delivery_failures_are_not_successful_resilience_metrics() {
    for outcome in [
        DeliveryOutcome::Retryable,
        DeliveryOutcome::Rejected,
        DeliveryOutcome::Unknown,
    ] {
        let metrics = Metrics::new(64).unwrap();
        let store = Store::queued();
        let running = Api::new("outbox-failure-metrics")
            .metrics(metrics.clone())
            .resource_key(&STORE, store.clone())
            .outbox(
                Outbox::new(&STORE, policy())
                    .destination("sink", Arc::new(Outcome(outcome)))
                    .unwrap(),
            )
            .build()
            .await
            .unwrap();
        running.start_outbox().unwrap();
        store.wait_settled().await;
        let metric = metrics
            .operation(OperationKind::Resilience, "outbox.sink")
            .unwrap()
            .snapshot();
        assert_eq!(metric.outcome_count(OperationOutcome::Success), 0);
        assert_eq!(*store.outcomes.lock().unwrap(), vec![outcome]);
        running.shutdown().await.unwrap();
    }
}

#[cfg(feature = "webhooks")]
mod webhook {
    use super::*;
    use apikit_rs::{
        axum::{
            body::Bytes,
            extract::Path,
            http::{HeaderMap, StatusCode},
            routing::post,
            Router,
        },
        integrations::http::{Destination, ManagedHttpClient, OutboundPolicy},
        outbox::WebhookOutboxDelivery,
        secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
        webhooks::{WebhookPolicy, WebhookSender, WebhookSigner},
    };
    use std::net::{IpAddr, Ipv4Addr};

    struct FixtureSecrets;
    #[async_trait]
    impl SecretProvider for FixtureSecrets {
        async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
            // Public upstream test vector, never a live credential.
            SecretValue::new("whsec_C2FVsBQIhrscChlQIMV+b5sSYspob7oD".into())
        }
    }

    #[tokio::test]
    async fn awaited_http_ack_rejection_and_lost_response_remain_distinct() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Semaphore::new(0));
        let router = Router::new().route(
            "/{kind}",
            post({
                let seen = seen.clone();
                let entered = entered.clone();
                let release = release.clone();
                move |Path(kind): Path<String>, headers: HeaderMap, body: Bytes| {
                    let seen = seen.clone();
                    let entered = entered.clone();
                    let release = release.clone();
                    async move {
                        seen.lock().unwrap().push((
                            headers["webhook-id"].to_str().unwrap().to_owned(),
                            body.to_vec(),
                        ));
                        match kind.as_str() {
                            "accepted" => StatusCode::NO_CONTENT,
                            "retry" => StatusCode::SERVICE_UNAVAILABLE,
                            "reject" => StatusCode::BAD_REQUEST,
                            _ => {
                                entered.notify_one();
                                release.acquire().await.unwrap().forget();
                                StatusCode::NO_CONTENT
                            }
                        }
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let stopped = stop.clone();
        let peer = tokio::spawn(async move {
            apikit_rs::axum::serve(listener, router)
                .with_graceful_shutdown(async move { stopped.cancelled().await })
                .await
                .unwrap();
        });
        let adapter = ManagedHttpClient::new(
            OutboundPolicy::default(),
            vec![Destination::private_service(
                "receiver",
                &format!("http://{address}"),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
                4,
            )
            .unwrap()],
        );
        let client = adapter.start(&Registry::default()).await.unwrap();
        let signer = WebhookSigner::new(
            Arc::new(FixtureSecrets),
            vec![SecretRef::parse("fixture:webhook").unwrap()],
            WebhookPolicy::default(),
        )
        .unwrap();
        let sink = |path: &str| {
            WebhookOutboxDelivery::new(
                WebhookSender::new(
                    "outbox-test",
                    client.clone(),
                    signer.clone(),
                    "receiver",
                    path,
                )
                .unwrap(),
            )
        };
        let record = record();
        for (path, expected) in [
            (
                "/accepted",
                DeliveryOutcome::Acknowledged(Acknowledgement::RemoteAcknowledged),
            ),
            ("/retry", DeliveryOutcome::Retryable),
            ("/reject", DeliveryOutcome::Rejected),
        ] {
            assert_eq!(sink(path).deliver(&operation(), &record).await, expected);
        }
        let cancellation = CancellationToken::new();
        let context = OperationContext::new(Instant::now() + WAIT, cancellation.clone());
        let lost = sink("/lost");
        let delivery = lost.deliver(&context, &record);
        tokio::pin!(delivery);
        tokio::select! {
            _ = entered.notified() => (),
            outcome = &mut delivery => panic!("receiver must start before cancellation: {outcome:?}"),
        }
        cancellation.cancel();
        assert_eq!(delivery.await, DeliveryOutcome::Unknown);
        release.add_permits(1);
        assert_eq!(seen.lock().unwrap().len(), 4);
        for (id, bytes) in seen.lock().unwrap().iter() {
            assert_eq!(id, record.key().event_id());
            assert_eq!(bytes, record.event().as_bytes());
        }
        adapter.stop(Arc::new(client)).await.unwrap();
        stop.cancel();
        tokio::time::timeout(WAIT, peer).await.unwrap().unwrap();
    }
}

#[cfg(all(feature = "plugins", feature = "object-storage-s3"))]
mod composed {
    use super::*;
    use apikit_rs::{
        object_storage::{
            s3::{S3Config, S3Credentials, S3Resource},
            ObjectStorage, StoragePolicy,
        },
        plugins::{Plugin, PluginCapability, PluginError, PluginManifest, PluginRegistrar},
        secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    };

    struct Secrets(Arc<AtomicUsize>);

    #[async_trait]
    impl SecretProvider for Secrets {
        async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            SecretValue::new("synthetic-test-value".into())
        }
    }

    struct Files(Store, Arc<AtomicUsize>);

    fn definition() -> Outbox {
        Outbox::new(&STORE, policy())
            .destination("sink", Arc::new(Complete(Arc::default())))
            .unwrap()
    }

    impl Plugin for Files {
        fn manifest(&self) -> PluginManifest {
            PluginManifest::new("files", "1.0.0", "^1.0.0-beta")
                .capability(PluginCapability::Resource)
                .capability(PluginCapability::Outbox)
                .capability(PluginCapability::ObjectStorage)
                .requires_feature("object-storage-s3")
                .requires_feature("outbox")
        }

        fn register(self, registrar: &mut PluginRegistrar) -> Result<(), PluginError> {
            registrar.resource_key(&STORE, self.0)?;
            registrar.object_storage(
                &ResourceKey::<ObjectStorage>::new("files-storage"),
                S3Resource::new(
                    S3Config::new("private-bucket", "us-east-1"),
                    S3Credentials::new(
                        SecretRef::parse("test:access").unwrap(),
                        SecretRef::parse("test:secret").unwrap(),
                    ),
                    Arc::new(Secrets(self.1)),
                    StoragePolicy::default(),
                ),
            )?;
            registrar.outbox(definition())
        }
    }

    #[tokio::test]
    async fn plugin_composes_managed_storage_and_explicit_dispatch() {
        let store = Store::queued();
        let reads = Arc::new(AtomicUsize::new(0));
        let api = Api::new("composed").plugin(Files(store.clone(), reads.clone()));
        api.check().unwrap();
        let inventory = api.inventory().unwrap();
        assert_eq!(inventory["plugins"][0]["id"], "files");
        assert_eq!(inventory["resources"].as_array().unwrap().len(), 2);
        assert_eq!(inventory["outbox"]["activation"], "explicit");
        assert!(!inventory.to_string().contains("private-bucket"));
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        let running = api.build().await.unwrap();
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert_eq!(store.claims.load(Ordering::SeqCst), 0);
        let tasks = running.tasks().clone();
        running.start_outbox().unwrap();
        store.wait_settled().await;
        running.shutdown().await.unwrap();
        assert_eq!(tasks.report().unfinished, 0);
        assert!(store.stopped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn plugin_cannot_replace_host_outbox_even_after_resource_registration() {
        let reads = Arc::new(AtomicUsize::new(0));
        let api = Api::new("duplicate")
            .outbox(definition())
            .plugin(Files(Store::default(), reads.clone()));
        assert_eq!(
            api.check().unwrap_err().diagnostics()[0].code,
            "AK_PLUGIN_DUPLICATE"
        );
        assert!(api.build().await.is_err());
        assert_eq!(reads.load(Ordering::SeqCst), 0);
    }
}
