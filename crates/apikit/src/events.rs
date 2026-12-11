//! Optional process-local pub/sub using Tokio queues and the application's one
//! TaskSupervisor. There is no broker, scheduler, durable log or automatic retry.

pub use apikit_core::events::*;
use apikit_core::{
    identity::{AuthorizationPolicy, PrincipalContext, TenantId},
    metrics::{Metrics, OperationKind, OperationMetrics, OperationOutcome},
    CancellationToken, OperationContext, OperationError, Registry, TaskFailure,
};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet},
    future::Future,
    pin::Pin,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{mpsc, oneshot, Mutex as AsyncMutex, Notify},
    time::Instant,
};
use tracing::Instrument;

/// Conservative configured queue-plus-active wire-byte ceiling. Shared fanout
/// copies can use less; caller payloads, serializers and allocator overhead are
/// outside this bound. It is not a hard process-memory limit.
pub const MAX_EVENT_BUFFER_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct EventBusPolicy {
    /// Waiting deliveries per registered handler; active consumers are separate.
    pub queue_capacity: usize,
    pub max_event_bytes: usize,
    pub max_handlers: usize,
    pub max_consumers: usize,
}

impl Default for EventBusPolicy {
    fn default() -> Self {
        Self {
            queue_capacity: 64,
            max_event_bytes: 256 * 1024,
            max_handlers: 64,
            max_consumers: 64,
        }
    }
}

impl EventBusPolicy {
    pub fn validate(&self) -> Result<(), EventError> {
        if !(1..=65_536).contains(&self.queue_capacity)
            || !(1..=MAX_EVENT_BYTES).contains(&self.max_event_bytes)
            || !(1..=1024).contains(&self.max_handlers)
            || !(1..=1024).contains(&self.max_consumers)
        {
            return Err(EventError::InvalidConfiguration);
        }
        Ok(())
    }
}

/// Each accepted delivery gets its own absolute budget starting at admission.
/// Queue waiting consumes this budget. Caller cancellation after acceptance does
/// not revoke work. Protected policies are re-evaluated before invoking a handler.
#[derive(Clone)]
pub struct EventHandlerPolicy {
    pub concurrency: usize,
    pub timeout: Duration,
    authorization: Option<AuthorizationPolicy>,
    tenant: Option<TenantId>,
}

impl Default for EventHandlerPolicy {
    fn default() -> Self {
        Self {
            concurrency: 1,
            timeout: Duration::from_secs(30),
            authorization: None,
            tenant: None,
        }
    }
}

impl EventHandlerPolicy {
    /// The default handles only explicit system events with no actor/tenant.
    pub fn system() -> Self {
        Self::default()
    }

    pub fn concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = concurrency;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn authenticated(mut self, policy: AuthorizationPolicy) -> Self {
        self.authorization = Some(policy);
        self
    }

    /// Route only verified publishers of this tenant. A serialized tenant claim
    /// alone cannot select this subscription or satisfy its authorization.
    pub fn tenant(mut self, tenant: TenantId) -> Self {
        self.authorization = Some(
            self.authorization
                .take()
                .unwrap_or_else(AuthorizationPolicy::authenticated)
                .tenant(tenant.clone()),
        );
        self.tenant = Some(tenant);
        self
    }

    fn validate(&self) -> Result<(), EventError> {
        if !(1..=1024).contains(&self.concurrency)
            || self.timeout.is_zero()
            || self.timeout > Duration::from_secs(3600)
            || self
                .authorization
                .as_ref()
                .is_some_and(AuthorizationPolicy::requires_resource)
        {
            return Err(EventError::InvalidConfiguration);
        }
        Ok(())
    }

    fn matches_tenant(&self, message: &EventMessage) -> bool {
        self.tenant.as_ref().is_none_or(|tenant| {
            message.principal().and_then(PrincipalContext::tenant) == Some(tenant)
        })
    }

    fn authorize(&self, message: &EventMessage) -> Result<(), EventError> {
        match &self.authorization {
            Some(policy) => policy
                .evaluate(message.principal(), None)
                .map_err(|_| EventError::Unauthorized),
            None if message.principal().is_none()
                && message.tenant().is_none()
                && message.actor().is_none() =>
            {
                Ok(())
            }
            None => Err(EventError::Unauthorized),
        }
    }
}

/// Resources and verified publisher identity are local execution capabilities;
/// neither comes from wire attribution. The context's cancellation is closed at
/// handler completion/timeout/abort, including clones retained by application code.
#[derive(Clone)]
pub struct EventContext {
    operation: OperationContext,
    resources: Arc<Registry>,
    principal: Option<Arc<PrincipalContext>>,
}

impl EventContext {
    pub fn operation(&self) -> &OperationContext {
        &self.operation
    }
    pub fn resources(&self) -> &Registry {
        &self.resources
    }
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.principal.as_deref()
    }
}

type HandlerFuture = Pin<Box<dyn Future<Output = Result<(), EventError>> + Send>>;
type Handler = Arc<dyn Fn(EventMessage, EventContext) -> HandlerFuture + Send + Sync>;

struct Registration {
    name: String,
    event: EventDescriptor,
    policy: EventHandlerPolicy,
    handler: Handler,
    metrics: Option<OperationMetrics>,
}

pub struct LocalEventBusBuilder {
    policy: EventBusPolicy,
    registrations: Vec<Registration>,
    types: BTreeMap<(String, u32), TypeId>,
    metrics: Option<Metrics>,
}

impl LocalEventBusBuilder {
    pub fn new(policy: EventBusPolicy) -> Self {
        Self {
            policy,
            registrations: Vec::new(),
            types: BTreeMap::new(),
            metrics: None,
        }
    }

    pub fn metrics(mut self, metrics: Metrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    pub fn subscribe<E, F, Fut>(
        mut self,
        name: impl Into<String>,
        policy: EventHandlerPolicy,
        handler: F,
    ) -> Result<Self, EventError>
    where
        E: Event,
        F: Fn(EventEnvelope<E>, EventContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), EventError>> + Send + 'static,
    {
        let descriptor = EventDescriptor::of::<E>()?;
        let key = (E::NAME.to_owned(), E::VERSION);
        if self
            .types
            .get(&key)
            .is_some_and(|kind| *kind != TypeId::of::<E>())
        {
            return Err(EventError::DuplicateRegistration);
        }
        let handler = Arc::new(handler);
        self.add(
            name.into(),
            descriptor,
            policy,
            Arc::new(move |message, context| {
                let handler = handler.clone();
                Box::pin(async move { handler(message.decode::<E>()?, context).await })
            }),
        )?;
        self.types.insert(key, TypeId::of::<E>());
        Ok(self)
    }

    fn add(
        &mut self,
        name: String,
        event: EventDescriptor,
        policy: EventHandlerPolicy,
        handler: Handler,
    ) -> Result<(), EventError> {
        self.policy.validate()?;
        policy.validate()?;
        if !valid_event_name(&name) || name.len() > 96 {
            return Err(EventError::InvalidConfiguration);
        }
        if self
            .registrations
            .iter()
            .any(|registration| registration.name == name)
        {
            return Err(EventError::DuplicateRegistration);
        }
        if self.registrations.len() >= self.policy.max_handlers
            || self
                .registrations
                .iter()
                .map(|entry| entry.policy.concurrency)
                .sum::<usize>()
                + policy.concurrency
                > self.policy.max_consumers
        {
            return Err(EventError::InvalidConfiguration);
        }
        configured_buffer_bound(
            &self.policy,
            self.registrations
                .iter()
                .map(|entry| entry.policy.concurrency)
                .chain(std::iter::once(policy.concurrency)),
        )?;
        self.registrations.push(Registration {
            name,
            event,
            policy,
            handler,
            metrics: None,
        });
        Ok(())
    }

    pub fn build(mut self) -> Result<LocalEventBus, EventError> {
        self.policy.validate()?;
        if self.registrations.is_empty() {
            return Err(EventError::InvalidConfiguration);
        }
        let configured_buffer_bytes = configured_buffer_bound(
            &self.policy,
            self.registrations
                .iter()
                .map(|entry| entry.policy.concurrency),
        )?;
        let publish_metrics = self
            .metrics
            .as_ref()
            .map(|metrics| metrics.operation(OperationKind::Resource, "events.publish"))
            .transpose()
            .map_err(|_| EventError::Metrics)?;
        let mut channels = Vec::with_capacity(self.registrations.len());
        let mut receivers = Vec::with_capacity(self.registrations.len());
        for registration in &mut self.registrations {
            registration.metrics = self
                .metrics
                .as_ref()
                .map(|metrics| {
                    metrics.operation(
                        OperationKind::Resource,
                        &format!("events.handler.{}", registration.name),
                    )
                })
                .transpose()
                .map_err(|_| EventError::Metrics)?;
            let (sender, receiver) = mpsc::channel(self.policy.queue_capacity);
            channels.push(sender);
            receivers.push(receiver);
        }
        Ok(LocalEventBus {
            inner: Arc::new(Inner {
                policy: self.policy,
                configured_buffer_bytes,
                registrations: self.registrations.into_iter().map(Arc::new).collect(),
                types: self.types,
                channels,
                receivers: Mutex::new(Some(receivers)),
                publish_metrics,
                shared: Arc::new(Shared::default()),
            }),
        })
    }
}

impl EventSubscriber for LocalEventBusBuilder {
    /// The neutral registration uses the same explicit system/default policy.
    /// Typed subscriptions expose authorization and per-handler overrides.
    fn register_handler(
        &mut self,
        name: &str,
        descriptor: EventDescriptor,
        handler: Arc<dyn EventHandler>,
    ) -> Result<(), EventError> {
        self.add(
            name.to_owned(),
            descriptor,
            EventHandlerPolicy::system(),
            Arc::new(move |message, context| {
                let handler = handler.clone();
                Box::pin(async move { handler.handle(context.operation(), message).await })
            }),
        )
    }
}

#[derive(Clone)]
pub struct LocalEventBus {
    inner: Arc<Inner>,
}

struct Inner {
    policy: EventBusPolicy,
    configured_buffer_bytes: usize,
    registrations: Vec<Arc<Registration>>,
    types: BTreeMap<(String, u32), TypeId>,
    channels: Vec<mpsc::Sender<Delivery>>,
    receivers: Mutex<Option<Vec<mpsc::Receiver<Delivery>>>>,
    publish_metrics: Option<OperationMetrics>,
    shared: Arc<Shared>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    New,
    Starting,
    Running,
    Closing,
    Stopped,
}

#[derive(Default)]
struct Shared {
    phase: Mutex<Phase>,
    ready: CancellationToken,
    closing: CancellationToken,
    changed: Notify,
    published: AtomicU64,
    rejected: AtomicU64,
    enqueued: AtomicU64,
    completed: AtomicU64,
    failed: AtomicU64,
    timed_out: AtomicU64,
    cancelled: AtomicU64,
    pending: AtomicUsize,
    workers: AtomicUsize,
}

impl Shared {
    fn close(&self) {
        let mut phase = self.phase.lock().unwrap_or_else(|error| error.into_inner());
        if !matches!(*phase, Phase::Stopped | Phase::Closing) {
            *phase = Phase::Closing;
            self.closing.cancel();
        }
        self.changed.notify_waiters();
    }
}

/// Cumulative, bounded aggregate evidence. Queued and active deliveries both
/// count as pending; cancellation includes forced-abort and dropped queues.
#[derive(Clone, Debug, Serialize)]
pub struct EventBusSnapshot {
    pub published: u64,
    pub rejected: u64,
    pub enqueued: u64,
    pub completed: u64,
    pub failed: u64,
    pub timed_out: u64,
    pub cancelled: u64,
    pub pending: usize,
    pub workers: usize,
    pub running: bool,
    pub closed: bool,
}

impl LocalEventBus {
    pub fn check(&self) -> Result<(), EventError> {
        self.inner.policy.validate()?;
        for registration in &self.inner.registrations {
            registration.policy.validate()?;
        }
        configured_buffer_bound(
            &self.inner.policy,
            self.inner
                .registrations
                .iter()
                .map(|entry| entry.policy.concurrency),
        )?;
        match *self
            .inner
            .shared
            .phase
            .lock()
            .unwrap_or_else(|error| error.into_inner())
        {
            Phase::New => Ok(()),
            Phase::Starting | Phase::Running => Err(EventError::AlreadyStarted),
            Phase::Closing | Phase::Stopped => Err(EventError::Closed),
        }
    }

    pub fn worker_count(&self) -> usize {
        self.inner
            .registrations
            .iter()
            .map(|registration| registration.policy.concurrency)
            .sum()
    }

    /// Static, redacted inventory only: no startup, payload, tenant or credential.
    pub fn inventory(&self) -> Value {
        let definitions: BTreeSet<_> = self
            .inner
            .registrations
            .iter()
            .map(|entry| entry.event.clone())
            .collect();
        json!({
            "transport": "local", "delivery_guarantee": "volatile_at_most_one_attempt",
            "durable": false, "automatic_retry": false, "exactly_once": false,
            "queue_capacity_per_handler": self.inner.policy.queue_capacity,
            "max_event_bytes": self.inner.policy.max_event_bytes,
            "max_handlers": self.inner.policy.max_handlers,
            "max_consumers": self.inner.policy.max_consumers,
            "configured_buffer_bound_bytes": self.inner.configured_buffer_bytes,
            "max_configured_buffer_bytes": MAX_EVENT_BUFFER_BYTES,
            "worker_count": self.worker_count(), "definitions": definitions,
            "handlers": self.inner.registrations.iter().map(|entry| json!({
                "name": entry.name, "event": entry.event,
                "concurrency": entry.policy.concurrency,
                "delivery_timeout_ms": entry.policy.timeout.as_millis(),
                "authorization": if entry.policy.authorization.is_some() { "verified_principal" } else { "system_only" },
                "tenant_filtered": entry.policy.tenant.is_some(),
            })).collect::<Vec<_>>()
        })
    }

    /// Bind once after resource startup. Every worker belongs to AppTasks; a
    /// partial admission failure closes this bus and unblocks admitted workers.
    pub fn start(
        &self,
        tasks: &crate::AppTasks,
        resources: Arc<Registry>,
    ) -> Result<(), EventError> {
        self.check()?;
        {
            let mut phase = self
                .inner
                .shared
                .phase
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            match *phase {
                Phase::New => *phase = Phase::Starting,
                Phase::Closing | Phase::Stopped => return Err(EventError::Closed),
                _ => return Err(EventError::AlreadyStarted),
            }
        }
        let receivers = self
            .inner
            .receivers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
            .ok_or(EventError::AlreadyStarted)?;
        for (registration, receiver) in self.inner.registrations.iter().zip(receivers) {
            let receiver = Arc::new(AsyncMutex::new(receiver));
            for index in 0..registration.policy.concurrency {
                let shared = self.inner.shared.clone();
                shared.workers.fetch_add(1, Ordering::AcqRel);
                let guard = WorkerGuard {
                    shared: shared.clone(),
                    normal: false,
                };
                let registration = registration.clone();
                let receiver = receiver.clone();
                let resources = resources.clone();
                let name = format!("event.{}.{}", registration.name, index);
                if tasks
                    .spawn_named(name, move |owner| async move {
                        worker(shared, registration, receiver, resources, owner, guard).await
                    })
                    .is_err()
                {
                    self.inner.shared.close();
                    self.inner.shared.ready.cancel();
                    return Err(EventError::TaskAdmission);
                }
            }
        }
        {
            let mut phase = self
                .inner
                .shared
                .phase
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if *phase != Phase::Starting {
                self.inner.shared.ready.cancel();
                return Err(EventError::Closed);
            }
            *phase = Phase::Running;
        }
        self.inner.shared.ready.cancel();
        Ok(())
    }

    pub async fn publish<E: Event>(
        &self,
        context: &OperationContext,
        event: EventEnvelope<E>,
    ) -> Result<PublishReceipt, EventError> {
        self.observe_publish(|| {
            context.check()?;
            if self
                .inner
                .types
                .get(&(E::NAME.to_owned(), E::VERSION))
                .is_some_and(|kind| *kind != TypeId::of::<E>())
            {
                return Err(EventError::ContractMismatch);
            }
            let event = if let Some(trace) = context.trace_context() {
                event.with_trace_context(trace)
            } else {
                event
            };
            let message = event.into_message(self.inner.policy.max_event_bytes)?;
            self.admit(context, message)
        })
    }

    /// Await the outcome of every handler admitted by this publication. Unlike
    /// `publish_message`, success means all callbacks returned successfully.
    /// It does not prove persistence of their business effects. A timeout,
    /// cancellation or partial failure can leave committed effects; repeating
    /// this publication requires idempotent consumers. Tracked callbacks inherit
    /// the waiter's deadline and are cancelled when the waiter finishes/drops.
    /// Decoded attribution never supplies a verified publisher principal.
    pub async fn publish_message_and_wait(
        &self,
        context: &OperationContext,
        message: EventMessage,
    ) -> Result<PublishReceipt, EventError> {
        let mut completions = Vec::new();
        let cancellation = CancellationToken::new();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let receipt = self.observe_publish(|| {
            self.admit_tracked(context, message, Some((&mut completions, &cancellation)))
        })?;
        context
            .run(async {
                for completion in completions {
                    match completion.await {
                        Ok(OperationOutcome::Success) => (),
                        Ok(OperationOutcome::Deadline) => {
                            return Err(EventError::Operation(OperationError::Deadline));
                        }
                        Ok(OperationOutcome::Cancelled) | Err(_) => {
                            return Err(EventError::Operation(OperationError::Cancelled));
                        }
                        _ => return Err(EventError::HandlerFailed),
                    }
                }
                Ok(receipt)
            })
            .await?
    }

    pub fn close(&self) {
        self.inner.shared.close();
    }

    pub async fn drain(&self, context: &OperationContext) -> Result<EventBusSnapshot, EventError> {
        self.close();
        context
            .run(async {
                loop {
                    let changed = self.inner.shared.changed.notified();
                    tokio::pin!(changed);
                    changed.as_mut().enable();
                    if self.inner.shared.pending.load(Ordering::Acquire) == 0
                        && self.inner.shared.workers.load(Ordering::Acquire) == 0
                    {
                        return self.snapshot();
                    }
                    changed.await;
                }
            })
            .await
            .map_err(EventError::from)
    }

    pub fn snapshot(&self) -> EventBusSnapshot {
        let shared = &self.inner.shared;
        let phase = *shared
            .phase
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        EventBusSnapshot {
            published: shared.published.load(Ordering::Relaxed),
            rejected: shared.rejected.load(Ordering::Relaxed),
            enqueued: shared.enqueued.load(Ordering::Relaxed),
            completed: shared.completed.load(Ordering::Relaxed),
            failed: shared.failed.load(Ordering::Relaxed),
            timed_out: shared.timed_out.load(Ordering::Relaxed),
            cancelled: shared.cancelled.load(Ordering::Relaxed),
            pending: shared.pending.load(Ordering::Acquire),
            workers: shared.workers.load(Ordering::Acquire),
            running: phase == Phase::Running,
            closed: matches!(phase, Phase::Closing | Phase::Stopped),
        }
    }

    fn admit(
        &self,
        context: &OperationContext,
        message: EventMessage,
    ) -> Result<PublishReceipt, EventError> {
        self.admit_tracked(context, message, None)
    }

    fn admit_tracked(
        &self,
        context: &OperationContext,
        message: EventMessage,
        mut completions: Option<(
            &mut Vec<oneshot::Receiver<OperationOutcome>>,
            &CancellationToken,
        )>,
    ) -> Result<PublishReceipt, EventError> {
        context.check()?;
        if message.as_bytes().len() > self.inner.policy.max_event_bytes {
            return Err(EventError::TooLarge);
        }
        let shared = &self.inner.shared;
        let phase = shared
            .phase
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match *phase {
            Phase::Running => (),
            Phase::New | Phase::Starting => return Err(EventError::NotStarted),
            Phase::Closing | Phase::Stopped => return Err(EventError::Closed),
        }
        let mut reserved = Vec::new();
        for (registration, sender) in self.inner.registrations.iter().zip(&self.inner.channels) {
            if registration.event.name() == message.event_type()
                && registration.event.version() == message.version()
                && registration.policy.matches_tenant(&message)
            {
                registration.policy.authorize(&message)?;
                let permit = sender
                    .clone()
                    .try_reserve_owned()
                    .map_err(|error| match error {
                        mpsc::error::TrySendError::Full(_) => EventError::Capacity,
                        mpsc::error::TrySendError::Closed(_) => EventError::Closed,
                    })?;
                reserved.push((registration, permit));
            }
        }
        if reserved.is_empty() {
            return Err(EventError::NoSubscribers);
        }
        context.check()?;
        let accepted_at = Instant::now();
        let accepted_handlers = reserved.len();
        let event_id = message.id().to_owned();
        let message = Arc::new(message);
        for (registration, permit) in reserved {
            let cancellation = completions
                .as_ref()
                .map_or_else(CancellationToken::new, |(_, owner)| owner.child_token());
            let deadline = accepted_at + registration.policy.timeout;
            let deadline = if completions.is_some() {
                deadline.min(context.deadline())
            } else {
                deadline
            };
            let operation = OperationContext::new(deadline, cancellation.clone())
                .with_trace_context(message.trace_context().child());
            shared.pending.fetch_add(1, Ordering::AcqRel);
            increment(&shared.enqueued);
            let guard = DeliveryGuard {
                shared: shared.clone(),
                cancellation,
                outcome: None,
                completion: completions.as_mut().map(|(receivers, _)| {
                    let (sender, receiver) = oneshot::channel();
                    receivers.push(receiver);
                    sender
                }),
            };
            permit.send(Delivery {
                message: message.clone(),
                operation,
                guard,
            });
        }
        increment(&shared.published);
        Ok(PublishReceipt {
            event_id,
            accepted_handlers,
            guarantee: self.delivery_guarantee(),
        })
    }

    fn observe_publish(
        &self,
        operation: impl FnOnce() -> Result<PublishReceipt, EventError>,
    ) -> Result<PublishReceipt, EventError> {
        let observation = self
            .inner
            .publish_metrics
            .as_ref()
            .map(OperationMetrics::start);
        let result = operation();
        if result.is_err() {
            increment(&self.inner.shared.rejected);
        }
        if let Some(observation) = observation {
            observation.finish(match &result {
                Ok(_) => OperationOutcome::Success,
                Err(EventError::Operation(OperationError::Cancelled)) => {
                    OperationOutcome::Cancelled
                }
                Err(EventError::Operation(OperationError::Deadline)) => OperationOutcome::Deadline,
                Err(_) => OperationOutcome::Rejected,
            });
        }
        result
    }
}

#[async_trait]
impl EventPublisher for LocalEventBus {
    fn delivery_guarantee(&self) -> EventDeliveryGuarantee {
        EventDeliveryGuarantee::VolatileAtMostOneAttempt
    }

    async fn publish_message(
        &self,
        context: &OperationContext,
        event: EventMessage,
    ) -> Result<PublishReceipt, EventError> {
        self.observe_publish(|| self.admit(context, event))
    }
}

struct Delivery {
    message: Arc<EventMessage>,
    operation: OperationContext,
    guard: DeliveryGuard,
}

struct DeliveryGuard {
    shared: Arc<Shared>,
    cancellation: CancellationToken,
    outcome: Option<OperationOutcome>,
    completion: Option<oneshot::Sender<OperationOutcome>>,
}
impl Drop for DeliveryGuard {
    fn drop(&mut self) {
        self.cancellation.cancel();
        let outcome = self.outcome.unwrap_or(OperationOutcome::Cancelled);
        let counter = match outcome {
            OperationOutcome::Success => &self.shared.completed,
            OperationOutcome::Deadline => &self.shared.timed_out,
            OperationOutcome::Cancelled => &self.shared.cancelled,
            _ => &self.shared.failed,
        };
        increment(counter);
        self.shared.pending.fetch_sub(1, Ordering::AcqRel);
        self.shared.changed.notify_waiters();
        if let Some(completion) = self.completion.take() {
            let _ = completion.send(outcome);
        }
    }
}

struct WorkerGuard {
    shared: Arc<Shared>,
    normal: bool,
}
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if !self.normal {
            self.shared.close();
        }
        if self.shared.workers.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut phase = self
                .shared
                .phase
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *phase = Phase::Stopped;
        }
        self.shared.changed.notify_waiters();
    }
}

async fn worker(
    shared: Arc<Shared>,
    registration: Arc<Registration>,
    receiver: Arc<AsyncMutex<mpsc::Receiver<Delivery>>>,
    resources: Arc<Registry>,
    owner: CancellationToken,
    mut guard: WorkerGuard,
) -> Result<(), TaskFailure> {
    shared.ready.cancelled().await;
    loop {
        let delivery = {
            let mut receiver = receiver.lock().await;
            tokio::select! {
                biased;
                _ = shared.closing.cancelled() => { receiver.close(); receiver.recv().await },
                _ = owner.cancelled() => { shared.close(); receiver.close(); receiver.recv().await },
                delivery = receiver.recv() => delivery,
            }
        };
        let Some(mut delivery) = delivery else {
            break;
        };
        let observation = registration.metrics.as_ref().map(OperationMetrics::start);
        let operation = delivery_operation(&delivery);
        let outcome = if registration.policy.authorize(&delivery.message).is_err() {
            OperationOutcome::Rejected
        } else if let Ok(operation) = operation {
            let context = EventContext {
                principal: delivery
                    .message
                    .principal()
                    .map(|principal| Arc::new(principal.clone())),
                operation: operation.clone(),
                resources: resources.clone(),
            };
            let span = tracing::info_span!("event.handle", handler = %registration.name,
                event_type = %registration.event.name(), version = registration.event.version(),
                trace_id = %delivery.message.trace_context().trace_id());
            let message = (*delivery.message).clone();
            let run = operation
                .run(async { (registration.handler)(message, context).await })
                .instrument(span);
            tokio::pin!(run);
            let result = tokio::select! {
                biased;
                _ = owner.cancelled() => { shared.close(); run.await },
                result = &mut run => result,
            };
            match result {
                Ok(Ok(())) => OperationOutcome::Success,
                Ok(Err(EventError::Operation(OperationError::Deadline)))
                | Err(OperationError::Deadline) => OperationOutcome::Deadline,
                Ok(Err(EventError::Operation(OperationError::Cancelled)))
                | Err(OperationError::Cancelled) => OperationOutcome::Cancelled,
                Ok(Err(_)) => OperationOutcome::Failure,
            }
        } else {
            OperationOutcome::Rejected
        };
        if let Some(observation) = observation {
            observation.finish(outcome);
        }
        delivery.guard.outcome = Some(outcome);
        drop(delivery);
    }
    guard.normal = true;
    Ok(())
}

fn delivery_operation(delivery: &Delivery) -> Result<OperationContext, EventError> {
    let Some(expiration) = delivery
        .message
        .principal()
        .and_then(PrincipalContext::expires_at)
    else {
        return Ok(delivery.operation.clone());
    };
    let remaining = expiration
        .duration_since(SystemTime::now())
        .map_err(|_| EventError::Unauthorized)?;
    let now = Instant::now();
    let deadline = now
        .checked_add(remaining)
        .unwrap_or(delivery.operation.deadline());
    Ok(delivery.operation.child(deadline))
}

fn increment(counter: &AtomicU64) {
    let _ = counter.try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
        Some(value.saturating_add(1))
    });
}

fn configured_buffer_bound(
    policy: &EventBusPolicy,
    concurrency: impl IntoIterator<Item = usize>,
) -> Result<usize, EventError> {
    let slots = concurrency
        .into_iter()
        .try_fold(0_usize, |sum, count| {
            sum.checked_add(policy.queue_capacity)?.checked_add(count)
        })
        .ok_or(EventError::InvalidConfiguration)?;
    slots
        .checked_mul(policy.max_event_bytes)
        .filter(|bytes| *bytes <= MAX_EVENT_BUFFER_BYTES)
        .ok_or(EventError::InvalidConfiguration)
}
