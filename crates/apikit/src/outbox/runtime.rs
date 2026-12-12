//! Explicitly activated, bounded dispatch under the application's task owner.

use super::{
    ClaimRequest, DeliveryOutcome, OutboxDelivery, OutboxError, OutboxKey, OutboxLease,
    OutboxStatus, OutboxStore, Settlement,
};
use crate::AppTasks;
use apikit_core::{
    metrics::Metrics,
    resilience::{
        AttemptError, DependencyPolicy, OperationMode, ResilienceError, ResilienceManager,
    },
    CancellationToken, OperationContext, Registry, ResourceKey, TaskFailure,
};
use futures_util::{stream::FuturesUnordered, FutureExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fmt,
    panic::AssertUnwindSafe,
    sync::{
        atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::time::Instant;

const NEW: u8 = 0;
const STARTING: u8 = 1;
const RUNNING: u8 = 2;
const STOPPED: u8 = 3;
const MAX_DESTINATIONS: usize = 128;
const MAX_ACTIVE: usize = 256;

/// Every bound is per application instance. Storage remains responsible for
/// database quotas and its authoritative clock. The complete claimed batch is
/// polled inline; no per-record task or secondary queue is spawned.
#[derive(Clone, Debug)]
pub struct OutboxPolicy {
    pub workers: usize,
    pub batch_size: usize,
    pub lease_duration: Duration,
    pub delivery_timeout: Duration,
    pub storage_timeout: Duration,
    pub poll_interval: Duration,
}

impl Default for OutboxPolicy {
    fn default() -> Self {
        Self {
            workers: 1,
            batch_size: 8,
            lease_duration: Duration::from_secs(60),
            delivery_timeout: Duration::from_secs(30),
            storage_timeout: Duration::from_secs(5),
            poll_interval: Duration::from_secs(1),
        }
    }
}

impl OutboxPolicy {
    pub fn validate(&self) -> Result<(), OutboxError> {
        let active = self.workers.checked_mul(self.batch_size);
        let operation_window = self
            .storage_timeout
            .checked_mul(2)
            .and_then(|storage| storage.checked_add(self.delivery_timeout));
        if !(1..=64).contains(&self.workers)
            || !(1..=256).contains(&self.batch_size)
            || active.is_none_or(|value| value > MAX_ACTIVE)
            || [
                self.lease_duration,
                self.delivery_timeout,
                self.storage_timeout,
            ]
            .into_iter()
            .any(|value| value < Duration::from_millis(1) || value > Duration::from_secs(3600))
            || self.poll_interval < Duration::from_millis(10)
            || self.poll_interval > Duration::from_secs(60)
            || operation_window.is_none_or(|value| value >= self.lease_duration)
        {
            return Err(OutboxError::Invalid);
        }
        Ok(())
    }
}

type ResolveStore = dyn Fn(&Registry) -> Result<Arc<dyn OutboxStore>, OutboxError> + Send + Sync;

/// Build-time registration. Building an API only resolves its resource handle;
/// neither discovery nor build starts polling. Call `RunningApi::start_outbox`
/// explicitly after the application has established its intended execution mode.
pub struct Outbox {
    resource_name: String,
    resolve: Arc<ResolveStore>,
    policy: OutboxPolicy,
    destinations: BTreeMap<String, Arc<dyn OutboxDelivery>>,
}

impl fmt::Debug for Outbox {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Outbox")
            .field("resource", &self.resource_name)
            .field("destinations", &self.destinations.len())
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl Outbox {
    pub fn new<S: OutboxStore>(key: &ResourceKey<S>, policy: OutboxPolicy) -> Self {
        let resource_name = key.name().to_owned();
        let key = key.clone();
        Self {
            resource_name,
            resolve: Arc::new(move |registry| {
                key.require(registry)
                    .map(|handle| handle as Arc<dyn OutboxStore>)
                    .map_err(|_| OutboxError::Storage)
            }),
            policy,
            destinations: BTreeMap::new(),
        }
    }

    pub fn destination(
        mut self,
        name: impl Into<String>,
        delivery: Arc<dyn OutboxDelivery>,
    ) -> Result<Self, OutboxError> {
        let name = name.into();
        if !valid_name(&name)
            || self.destinations.len() >= MAX_DESTINATIONS
            || self.destinations.contains_key(&name)
        {
            return Err(OutboxError::Invalid);
        }
        self.destinations.insert(name, delivery);
        Ok(self)
    }

    pub fn check(&self) -> Result<(), OutboxError> {
        self.policy.validate()?;
        if self.destinations.is_empty() || !valid_name(&self.resource_name) {
            return Err(OutboxError::Invalid);
        }
        Ok(())
    }

    pub fn worker_count(&self) -> usize {
        self.policy.workers
    }

    pub(crate) fn resource_name(&self) -> &str {
        &self.resource_name
    }

    pub fn inventory(&self) -> Value {
        json!({
            "storage_resource": self.resource_name,
            "destinations": self.destinations.keys().collect::<Vec<_>>(),
            "durable": true,
            "delivery_guarantee": "conditional_at_least_once",
            "exactly_once": false,
            "activation": "explicit",
            "worker_count": self.policy.workers,
            "batch_size_per_worker": self.policy.batch_size,
            "max_concurrent_deliveries": self.policy.workers.saturating_mul(self.policy.batch_size),
            "lease_duration_ms": self.policy.lease_duration.as_millis(),
            "delivery_timeout_ms": self.policy.delivery_timeout.as_millis(),
            "storage_timeout_ms": self.policy.storage_timeout.as_millis(),
            "poll_interval_ms": self.policy.poll_interval.as_millis(),
            "queue_admission_is_delivery": false,
        })
    }

    pub(crate) fn bind(
        self,
        tasks: &AppTasks,
        resources: &Registry,
        metrics: Option<&Metrics>,
    ) -> Result<OutboxHandle, OutboxError> {
        self.check()?;
        let store = (self.resolve)(resources)?;
        // Exactly one transport operation per durable claim. Durable retries
        // belong to the store; the transport may apply its explicitly bounded
        // existing policy (e.g. ManagedHttpClient's repeatable webhook policy).
        let policies = self
            .destinations
            .keys()
            .map(|name| {
                (
                    format!("outbox.{name}"),
                    DependencyPolicy {
                        max_in_flight: self.policy.workers * self.policy.batch_size,
                        attempt_timeout_ms: self.policy.delivery_timeout.as_millis() as u64,
                        ..DependencyPolicy::default()
                    },
                )
            })
            .collect();
        let mut resilience = ResilienceManager::new(policies).map_err(|_| OutboxError::Invalid)?;
        if let Some(metrics) = metrics {
            resilience = resilience
                .with_metrics(metrics)
                .map_err(|_| OutboxError::Invalid)?;
        }
        Ok(OutboxHandle {
            shared: Arc::new(Shared {
                store,
                policy: self.policy,
                destinations: self.destinations.into_iter().collect(),
                resilience,
                admission_closed: tasks.admission_closed_token(),
                closing: CancellationToken::new(),
                ready: CancellationToken::new(),
                phase: AtomicU8::new(NEW),
                workers: AtomicUsize::new(0),
                claimed: AtomicU64::new(0),
                delivered: AtomicU64::new(0),
                retry_scheduled: AtomicU64::new(0),
                dead: AtomicU64::new(0),
                unknown: AtomicU64::new(0),
                storage_failures: AtomicU64::new(0),
            }),
        })
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 120
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Clone)]
pub struct OutboxHandle {
    shared: Arc<Shared>,
}

impl fmt::Debug for OutboxHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OutboxHandle")
            .field("snapshot", &self.snapshot())
            .finish()
    }
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct OutboxRuntimeSnapshot {
    pub started: bool,
    pub closed: bool,
    pub workers: usize,
    pub claimed: u64,
    pub delivered: u64,
    pub retry_scheduled: u64,
    pub dead: u64,
    pub unknown: u64,
    pub storage_failures: u64,
}

impl OutboxHandle {
    /// Reads retained delivery evidence without starting workers or taking
    /// leases. Payloads and identity attribution are not part of status output.
    pub async fn status(
        &self,
        context: &OperationContext,
        limit: usize,
    ) -> Result<Vec<OutboxStatus>, OutboxError> {
        self.ensure_open()?;
        if !(1..=super::MAX_CLAIM_BATCH).contains(&limit) {
            return Err(OutboxError::Invalid);
        }
        let result = context
            .run(self.shared.store.list(context, limit))
            .await??;
        if result.len() > limit {
            return Err(OutboxError::Invalid);
        }
        Ok(result)
    }

    pub async fn get(
        &self,
        context: &OperationContext,
        key: &OutboxKey,
    ) -> Result<Option<OutboxStatus>, OutboxError> {
        self.ensure_open()?;
        context.run(self.shared.store.get(context, key)).await?
    }

    pub fn snapshot(&self) -> OutboxRuntimeSnapshot {
        let shared = &self.shared;
        OutboxRuntimeSnapshot {
            started: shared.phase.load(Ordering::Acquire) != NEW,
            closed: shared.closing.is_cancelled() || shared.admission_closed.is_cancelled(),
            workers: shared.workers.load(Ordering::Acquire),
            claimed: shared.claimed.load(Ordering::Relaxed),
            delivered: shared.delivered.load(Ordering::Relaxed),
            retry_scheduled: shared.retry_scheduled.load(Ordering::Relaxed),
            dead: shared.dead.load(Ordering::Relaxed),
            unknown: shared.unknown.load(Ordering::Relaxed),
            storage_failures: shared.storage_failures.load(Ordering::Relaxed),
        }
    }

    fn ensure_open(&self) -> Result<(), OutboxError> {
        if self.shared.closing.is_cancelled() || self.shared.admission_closed.is_cancelled() {
            Err(OutboxError::Closed)
        } else {
            Ok(())
        }
    }

    pub(crate) fn start(&self, tasks: &AppTasks) -> Result<(), OutboxError> {
        self.ensure_open()?;
        self.shared
            .phase
            .compare_exchange(NEW, STARTING, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| OutboxError::AlreadyStarted)?;
        for index in 0..self.shared.policy.workers {
            let guard = WorkerGuard::new(self.shared.clone());
            if tasks
                .spawn_named(format!("outbox.worker.{index}"), move |owner| async move {
                    guard.run(owner, index).await
                })
                .is_err()
            {
                self.close();
                return Err(OutboxError::TaskAdmission);
            }
        }
        self.shared.phase.store(RUNNING, Ordering::Release);
        self.shared.ready.cancel();
        Ok(())
    }

    /// Stop new claims. Application shutdown still owns joining these workers
    /// and closing the SQL/HTTP resources. Unsettled leases recover by expiry.
    pub fn close(&self) {
        self.shared.closing.cancel();
        self.shared.ready.cancel();
    }
}

struct Shared {
    store: Arc<dyn OutboxStore>,
    policy: OutboxPolicy,
    destinations: Vec<(String, Arc<dyn OutboxDelivery>)>,
    resilience: ResilienceManager,
    admission_closed: CancellationToken,
    closing: CancellationToken,
    ready: CancellationToken,
    phase: AtomicU8,
    workers: AtomicUsize,
    claimed: AtomicU64,
    delivered: AtomicU64,
    retry_scheduled: AtomicU64,
    dead: AtomicU64,
    unknown: AtomicU64,
    storage_failures: AtomicU64,
}

struct WorkerGuard {
    shared: Arc<Shared>,
    normal: bool,
}

impl WorkerGuard {
    fn new(shared: Arc<Shared>) -> Self {
        shared.workers.fetch_add(1, Ordering::AcqRel);
        Self {
            shared,
            normal: false,
        }
    }

    async fn run(mut self, owner: CancellationToken, index: usize) -> Result<(), TaskFailure> {
        self.shared.ready.cancelled().await;
        let shared = &self.shared;
        let mut destination_index = index % shared.destinations.len();
        loop {
            if owner.is_cancelled()
                || shared.closing.is_cancelled()
                || shared.admission_closed.is_cancelled()
            {
                break;
            }
            let (destination, delivery) = &shared.destinations[destination_index];
            destination_index = (destination_index + 1) % shared.destinations.len();
            let claim_started = Instant::now();
            let cancellation = owner.child_token();
            let _cancel_scope = cancellation.clone().drop_guard();
            let operation = OperationContext::new(
                claim_started + shared.policy.storage_timeout,
                cancellation.clone(),
            );
            let request = ClaimRequest {
                destination: destination.clone(),
                limit: shared.policy.batch_size,
                lease_duration: shared.policy.lease_duration,
            };
            let claim = tokio::select! {
                biased;
                _ = shared.closing.cancelled() => break,
                _ = shared.admission_closed.cancelled() => break,
                result = operation.run(shared.store.claim(&operation, &request)) => result,
            };
            match claim {
                Ok(Ok(leases)) if leases.len() <= request.limit => {
                    let mut in_flight = FuturesUnordered::new();
                    for lease in leases {
                        if lease.record.key().destination() != destination
                            || lease.fencing_token == 0
                            || lease.attempt == 0
                        {
                            // A broken adapter cannot redirect work to an
                            // unregistered sink. Leave all claims recoverable.
                            increment(&shared.storage_failures);
                            return Err(TaskFailure);
                        }
                        increment(&shared.claimed);
                        in_flight.push(dispatch(
                            shared,
                            delivery.as_ref(),
                            lease,
                            claim_started,
                            &owner,
                        ));
                    }
                    while in_flight.next().await.is_some() {}
                }
                _ => increment(&shared.storage_failures),
            }
            tokio::select! {
                biased;
                _ = owner.cancelled() => break,
                _ = shared.closing.cancelled() => break,
                _ = shared.admission_closed.cancelled() => break,
                _ = tokio::time::sleep(shared.policy.poll_interval) => (),
            }
        }
        self.normal = true;
        Ok(())
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if !self.normal {
            self.shared.closing.cancel();
            self.shared.ready.cancel();
        }
        if self.shared.workers.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.shared.phase.store(STOPPED, Ordering::Release);
            self.shared.resilience.close();
        }
    }
}

async fn dispatch(
    shared: &Shared,
    delivery: &dyn OutboxDelivery,
    lease: OutboxLease,
    claim_started: Instant,
    owner: &CancellationToken,
) {
    // Starting the local bound before the database claim is conservative:
    // reserve a complete storage operation for fenced settlement before expiry.
    let latest_delivery =
        claim_started + shared.policy.lease_duration - shared.policy.storage_timeout;
    let cancellation = owner.child_token();
    let _cancel_scope = cancellation.clone().drop_guard();
    let operation = OperationContext::new(
        (Instant::now() + shared.policy.delivery_timeout).min(latest_delivery),
        cancellation.clone(),
    )
    .with_trace_context(lease.record.event().trace_context().child());
    let name = format!("outbox.{}", lease.record.key().destination());
    let observed = Mutex::new(None);
    let outcome = AssertUnwindSafe(shared.resilience.execute(
        &name,
        &operation,
        OperationMode::Once,
        || async {
            let outcome = delivery.deliver(&operation, &lease.record).await;
            *observed.lock().unwrap_or_else(|error| error.into_inner()) = Some(outcome);
            match outcome {
                DeliveryOutcome::Acknowledged(_) => Ok(outcome),
                DeliveryOutcome::Retryable | DeliveryOutcome::Unknown => {
                    Err(AttemptError::Transient)
                }
                DeliveryOutcome::Rejected => Err(AttemptError::Permanent),
            }
        },
    ))
    .catch_unwind()
    .await;
    cancellation.cancel();
    let outcome = match outcome {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(ResilienceError::Transient | ResilienceError::Permanent)) => observed
            .into_inner()
            .unwrap_or_else(|error| error.into_inner())
            .unwrap_or(DeliveryOutcome::Unknown),
        _ => DeliveryOutcome::Unknown,
    };
    // A cancelled operation cannot claim rollback of a remote effect. If owner
    // cancellation prevents settlement, the retained lease is the recovery path.
    let settle_cancel = owner.child_token();
    let _cancel_settle = settle_cancel.clone().drop_guard();
    let settle = OperationContext::new(
        Instant::now() + shared.policy.storage_timeout,
        settle_cancel,
    );
    match settle
        .run(shared.store.settle(&settle, &lease, outcome))
        .await
    {
        Ok(Ok(Settlement::Delivered)) => increment(&shared.delivered),
        Ok(Ok(Settlement::RetryScheduled)) => increment(&shared.retry_scheduled),
        Ok(Ok(Settlement::Dead)) => increment(&shared.dead),
        Ok(Ok(Settlement::Unknown)) => increment(&shared.unknown),
        _ => {
            increment(&shared.storage_failures);
            increment(&shared.unknown);
        }
    }
}

fn increment(value: &AtomicU64) {
    let _ = value.try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        Some(value.saturating_add(1))
    });
}
