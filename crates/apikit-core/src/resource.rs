use crate::{OperationContext, OperationError, SpawnError, TaskId, TaskSupervisor};
use async_trait::async_trait;
use futures_util::{future::join_all, FutureExt};
use serde::Serialize;
use std::{
    any::{Any, TypeId},
    borrow::Cow,
    collections::{HashMap, HashSet},
    future::Future,
    marker::PhantomData,
    panic::AssertUnwindSafe,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use thiserror::Error;
use tokio::{sync::oneshot, time::Instant};
use tokio_util::sync::CancellationToken;

type Handle = Arc<dyn Any + Send + Sync>;
// Membership never changes after validation. Keep snapshots in name order
// so a transition needs neither a second copy of the key nor a map node.
type States = Arc<Mutex<Vec<ResourceSnapshot>>>;

/// A typed name in the existing resource registry, not a handle or owner.
/// Static keys can be constants; dynamic names remain explicit via `named`.
pub struct ResourceKey<T> {
    name: Cow<'static, str>,
    marker: PhantomData<fn() -> T>,
}

impl<T> Clone for ResourceKey<T> {
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            marker: PhantomData,
        }
    }
}

impl<T> std::fmt::Debug for ResourceKey<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ResourceKey").field(&self.name).finish()
    }
}

impl<T> ResourceKey<T> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name: Cow::Borrowed(name),
            marker: PhantomData,
        }
    }

    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: Cow::Owned(name.into()),
            marker: PhantomData,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

impl<T: Send + Sync + 'static> ResourceKey<T> {
    /// The adapter's output must match this key at compile time.
    pub fn spec(&self, adapter: impl Resource<Handle = T>) -> ResourceSpec {
        ResourceSpec::new(self.name().to_owned(), adapter)
    }

    pub fn get(&self, registry: &Registry) -> Option<Arc<T>> {
        registry.get(self.name())
    }

    pub fn require(&self, registry: &Registry) -> Result<Arc<T>, ResourceError> {
        self.get(registry).ok_or(ResourceError)
    }
}

/// Immutable snapshot. Names permit multiple instances of the same concrete type.
#[derive(Clone, Default)]
pub struct Registry {
    handles: HashMap<String, Handle>,
}

impl Registry {
    pub fn get<T: Send + Sync + 'static>(&self, name: &str) -> Option<Arc<T>> {
        self.handles.get(name)?.clone().downcast::<T>().ok()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.handles.contains_key(name)
    }
}

#[derive(Debug, Error)]
pub enum LifecycleError {
    #[error("invalid resource graph: {0}")]
    InvalidGraph(String),
    #[error("resource {name} failed to start; rollback: {rollback:?}")]
    Startup {
        name: String,
        rollback: Vec<StopFailure>,
    },
    #[error("resource startup cancelled; rollback: {rollback:?}")]
    StartupCancelled { rollback: Vec<StopFailure> },
    #[error("global resource startup deadline exceeded; rollback: {rollback:?}")]
    StartupDeadline { rollback: Vec<StopFailure> },
    #[error("resource startup coordinator unavailable")]
    CoordinatorUnavailable,
}

/// Adapter errors must contain a non-sensitive, stable code, never credentials.
#[derive(Debug, Error)]
#[error("resource operation failed")]
pub struct ResourceError;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceStatus {
    Ready,
    Failed,
    DependencyUnavailable,
}

/// Startup evidence, retained unchanged for compatibility. Use `states()` for
/// current lifecycle state and `HealthView::probe` for a fresh observation.
#[derive(Debug, Clone, Serialize)]
pub struct ResourceReport {
    pub name: String,
    pub required: bool,
    pub status: ResourceStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct StopFailure {
    pub name: String,
    /// Includes stops not attempted because the global deadline was exhausted.
    pub timed_out: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleState {
    Registered,
    Starting,
    Ready,
    Failed,
    Unhealthy,
    DependencyUnavailable,
    Recovering,
    Stopping,
    Stopped,
    StopFailed,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleReason {
    AdapterFailed,
    TimedOut,
    Panicked,
    Cancelled,
    DependencyUnavailable,
    Unprobed,
}

/// One bounded last-transition record per resource; this is not an event queue.
#[derive(Debug, Clone, Serialize)]
pub struct ResourceSnapshot {
    pub name: String,
    pub required: bool,
    pub state: LifecycleState,
    pub previous: Option<LifecycleState>,
    pub reason: Option<LifecycleReason>,
    pub transitions: u64,
}

fn transition(states: &States, name: &str, state: LifecycleState, reason: Option<LifecycleReason>) {
    let mut states = states.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(index) = states.binary_search_by(|snapshot| snapshot.name.as_str().cmp(name)) {
        let snapshot = &mut states[index];
        // A cancelled probe/recovery may only get polled after shutdown's
        // deadline. Such late observations must never revive stopped state.
        if matches!(
            snapshot.state,
            LifecycleState::Stopping | LifecycleState::Stopped | LifecycleState::StopFailed
        ) && !matches!(
            state,
            LifecycleState::Stopping | LifecycleState::Stopped | LifecycleState::StopFailed
        ) {
            return;
        }
        if snapshot.state != state || snapshot.reason != reason {
            snapshot.previous = Some(snapshot.state);
            snapshot.state = state;
            snapshot.reason = reason;
            snapshot.transitions = snapshot.transitions.saturating_add(1);
        }
    }
}

fn snapshots(states: &States) -> Vec<ResourceSnapshot> {
    states.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Healthy,
    Unprobed,
    Unhealthy,
    TimedOut,
    StartupFailed,
    DependencyUnavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct HealthReport {
    pub name: String,
    pub required: bool,
    pub status: ProbeStatus,
}

impl HealthReport {
    pub fn available(&self) -> bool {
        matches!(self.status, ProbeStatus::Healthy | ProbeStatus::Unprobed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryOutcome {
    Recovered,
    Unsupported,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryStatus {
    Healthy,
    Recovered,
    Unsupported,
    Disabled,
    NotRunning,
    Busy,
    Closed,
    DependencyUnavailable,
    Failed,
    TimedOut,
    Panicked,
    Cancelled,
    Unprobed,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecoveryReport {
    pub name: String,
    pub status: RecoveryStatus,
}

/// Start must be cancellation-safe and clean up its own partial initialization.
/// Stop must be bounded/cooperative and release external resources even if handles
/// were cloned; dropping a future is not a universal rollback mechanism.
#[async_trait]
pub trait Resource: Send + Sync + 'static {
    type Handle: Send + Sync + 'static;
    async fn start(&self, dependencies: &Registry) -> Result<Self::Handle, ResourceError>;
    /// The graph supplies its existing absolute startup cutoff and cancellation.
    /// Override to pass that same budget to providers/native setup. Legacy
    /// adapters remain bounded by the graph through the default implementation.
    async fn start_with_context(
        &self,
        dependencies: &Registry,
        _context: &OperationContext,
    ) -> Result<Self::Handle, ResourceError> {
        self.start(dependencies).await
    }
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError>;
    /// `None` explicitly means no runtime probe; readiness relies on startup.
    /// Probes must be read-only, bounded and cancellation-safe.
    async fn health(&self, _handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        Ok(None)
    }
    /// Explicit in-place driver recovery. Never replace published handles or
    /// retry arbitrary operations. Partial recovery must be cancellation-safe.
    /// Unsupported is the default; implementing a hook alone does not enable it.
    async fn recover(&self, _handle: Arc<Self::Handle>) -> Result<RecoveryOutcome, ResourceError> {
        Ok(RecoveryOutcome::Unsupported)
    }
    /// Preserve the original recovery budget, including pre/post health checks.
    async fn recover_with_context(
        &self,
        handle: Arc<Self::Handle>,
        _context: &OperationContext,
    ) -> Result<RecoveryOutcome, ResourceError> {
        self.recover(handle).await
    }
}

#[async_trait]
trait ErasedResource: Send + Sync {
    async fn start(
        &self,
        dependencies: &Registry,
        context: &OperationContext,
    ) -> Result<Handle, ResourceError>;
    async fn stop(&self, handle: Handle) -> Result<(), ResourceError>;
    async fn health(&self, handle: Handle) -> Result<Option<()>, ResourceError>;
    async fn recover(
        &self,
        handle: Handle,
        context: &OperationContext,
    ) -> Result<RecoveryOutcome, ResourceError>;
}

struct Adapter<R>(R);

#[async_trait]
impl<R: Resource> ErasedResource for Adapter<R> {
    async fn start(
        &self,
        dependencies: &Registry,
        context: &OperationContext,
    ) -> Result<Handle, ResourceError> {
        Ok(Arc::new(
            self.0.start_with_context(dependencies, context).await?,
        ))
    }
    async fn stop(&self, handle: Handle) -> Result<(), ResourceError> {
        self.0
            .stop(handle.downcast::<R::Handle>().map_err(|_| ResourceError)?)
            .await
    }
    async fn health(&self, handle: Handle) -> Result<Option<()>, ResourceError> {
        self.0
            .health(handle.downcast::<R::Handle>().map_err(|_| ResourceError)?)
            .await
    }
    async fn recover(
        &self,
        handle: Handle,
        context: &OperationContext,
    ) -> Result<RecoveryOutcome, ResourceError> {
        self.0
            .recover_with_context(
                handle.downcast::<R::Handle>().map_err(|_| ResourceError)?,
                context,
            )
            .await
    }
}

#[derive(Clone, Copy)]
enum OperationFailure {
    Failed,
    TimedOut,
    Panicked,
    Cancelled,
}

impl OperationFailure {
    fn reason(self) -> LifecycleReason {
        match self {
            Self::Failed => LifecycleReason::AdapterFailed,
            Self::TimedOut => LifecycleReason::TimedOut,
            Self::Panicked => LifecycleReason::Panicked,
            Self::Cancelled => LifecycleReason::Cancelled,
        }
    }
}

async fn bounded<F, T>(
    future: F,
    deadline: Instant,
    cancellation: &CancellationToken,
) -> Result<T, OperationFailure>
where
    F: Future<Output = Result<T, ResourceError>>,
{
    if cancellation.is_cancelled() {
        return Err(OperationFailure::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(OperationFailure::TimedOut);
    }
    let future = AssertUnwindSafe(future).catch_unwind();
    tokio::pin!(future);
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(OperationFailure::Cancelled),
        _ = tokio::time::sleep_until(deadline) => Err(OperationFailure::TimedOut),
        result = std::future::poll_fn(|cx| {
            // Tokio's timer resolution can be coarser than Instant. Never
            // poll adapter work past the absolute cutoff while the timer
            // itself is still pending, even when that work is now ready.
            if cancellation.is_cancelled() {
                return std::task::Poll::Ready(Err(OperationFailure::Cancelled));
            }
            if Instant::now() >= deadline {
                return std::task::Poll::Ready(Err(OperationFailure::TimedOut));
            }
            future.as_mut().poll(cx).map(|result| match result {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(_)) => Err(OperationFailure::Failed),
                Err(_) => Err(OperationFailure::Panicked),
            })
        }) => result,
    }
}

fn valid_timeout(timeout: Duration) -> bool {
    !timeout.is_zero() && Instant::now().checked_add(timeout).is_some()
}

fn operation_deadline(timeout: Duration, global: Instant) -> Instant {
    Instant::now()
        .checked_add(timeout)
        .map_or(global, |local| local.min(global))
}

/// Opt-in automatic repair of an already published handle. A failure episode
/// has a finite attempt budget. Only consecutive positive polling observations
/// re-arm it; one successful hook or intermittent health cannot reset backoff.
#[derive(Debug, Clone, Copy)]
pub struct RecoveryPolicy {
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
    pub max_attempts: u32,
}

impl Default for RecoveryPolicy {
    fn default() -> Self {
        Self {
            initial_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            max_attempts: 5,
        }
    }
}

impl RecoveryPolicy {
    fn valid(&self) -> bool {
        valid_timeout(self.initial_backoff)
            && valid_timeout(self.max_backoff)
            && self.initial_backoff >= Duration::from_millis(1)
            && self.initial_backoff <= self.max_backoff
            && (1..=1024).contains(&self.max_attempts)
    }

    fn delay(&self, attempts: u32) -> Duration {
        let mut delay = self.initial_backoff;
        for _ in 1..attempts {
            delay = delay
                .checked_mul(2)
                .unwrap_or(self.max_backoff)
                .min(self.max_backoff);
            if delay == self.max_backoff {
                break;
            }
        }
        delay
    }
}

/// Scheduling policy for one graph's supervised health job. Hysteresis applies
/// to automatic-repair decisions and re-arming, not to truthful live readiness:
/// `probe()` still reports an unhealthy observation immediately.
#[derive(Debug, Clone, Copy)]
pub struct HealthPollingPolicy {
    pub interval: Duration,
    /// One absolute budget for a poll and all recovery work in that cycle.
    pub cycle_timeout: Duration,
    pub unhealthy_threshold: u32,
    pub healthy_threshold: u32,
}

impl Default for HealthPollingPolicy {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(5),
            cycle_timeout: Duration::from_secs(10),
            unhealthy_threshold: 3,
            healthy_threshold: 2,
        }
    }
}

impl HealthPollingPolicy {
    /// Validate before resource I/O. No task is started by validation.
    pub fn validate(&self) -> Result<(), HealthSupervisionError> {
        if !valid_timeout(self.interval)
            || self.interval < Duration::from_millis(1)
            || !valid_timeout(self.cycle_timeout)
            || !(1..=65_536).contains(&self.unhealthy_threshold)
            || !(1..=65_536).contains(&self.healthy_threshold)
        {
            return Err(HealthSupervisionError::InvalidPolicy);
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum HealthSupervisionError {
    #[error("invalid health polling policy")]
    InvalidPolicy,
    #[error("resource health is already supervised")]
    AlreadyRunning,
    #[error("resource lifecycle is closing")]
    Closed,
    #[error(transparent)]
    Spawn(#[from] SpawnError),
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AutomaticRecoveryStatus {
    Observing,
    Recovering,
    Backoff,
    Exhausted,
    /// An unsupported hook is never automatically invoked again for this graph.
    Unsupported,
}

/// Bounded diagnostic state, one record per enabled, successfully started
/// resource. There is no event history and no failed-start handle replacement.
#[derive(Debug, Clone, Serialize)]
pub struct AutomaticRecoverySnapshot {
    pub name: String,
    pub status: AutomaticRecoveryStatus,
    pub attempts: u32,
    pub consecutive_failures: u32,
    pub consecutive_successes: u32,
    /// Last selected capped delay, not a wall-clock timestamp or countdown.
    pub backoff_millis: u64,
    pub last_recovery: Option<RecoveryStatus>,
}

#[derive(Default)]
struct HealthSupervision {
    active: AtomicBool,
    // The existing graph owns episode state across task admission/restarts.
    // No separate snapshot cache or background coordinator is needed.
    trackers: Mutex<Vec<RecoveryTracker>>,
}

struct HealthSupervisionLease(Arc<HealthSupervision>);
impl Drop for HealthSupervisionLease {
    fn drop(&mut self) {
        {
            let mut trackers = self
                .0
                .trackers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for tracker in trackers.iter_mut() {
                if tracker.snapshot.status == AutomaticRecoveryStatus::Recovering {
                    tracker.record_attempt(RecoveryStatus::Cancelled);
                }
            }
        }
        self.0.active.store(false, Ordering::Release);
    }
}

struct RecoveryTracker {
    policy: RecoveryPolicy,
    next_attempt: Option<Instant>,
    snapshot: AutomaticRecoverySnapshot,
}

struct RecoveryReservation {
    attempts: u32,
    status: AutomaticRecoveryStatus,
    next_attempt: Option<Instant>,
    backoff_millis: u64,
}

impl RecoveryTracker {
    fn observe(
        &mut self,
        status: ProbeStatus,
        polling: HealthPollingPolicy,
    ) -> Option<RecoveryReservation> {
        if status == ProbeStatus::Healthy {
            self.snapshot.consecutive_failures = 0;
            self.snapshot.consecutive_successes =
                self.snapshot.consecutive_successes.saturating_add(1);
            if self.snapshot.consecutive_successes >= polling.healthy_threshold
                && self.snapshot.status != AutomaticRecoveryStatus::Unsupported
            {
                self.snapshot.attempts = 0;
                self.snapshot.status = AutomaticRecoveryStatus::Observing;
                self.snapshot.backoff_millis = 0;
                self.next_attempt = None;
            }
            return None;
        }
        self.snapshot.consecutive_successes = 0;
        if !matches!(status, ProbeStatus::Unhealthy | ProbeStatus::TimedOut) {
            // Dependency failure, failed start or missing probe evidence does
            // not permit replaying a recovery hook.
            self.snapshot.consecutive_failures = 0;
            return None;
        }
        self.snapshot.consecutive_failures = self.snapshot.consecutive_failures.saturating_add(1);
        if self.snapshot.consecutive_failures < polling.unhealthy_threshold
            || self.snapshot.attempts >= self.policy.max_attempts
            || matches!(
                self.snapshot.status,
                AutomaticRecoveryStatus::Recovering
                    | AutomaticRecoveryStatus::Exhausted
                    | AutomaticRecoveryStatus::Unsupported
            )
            || self.next_attempt.is_some_and(|next| Instant::now() < next)
        {
            return None;
        }
        let previous = RecoveryReservation {
            attempts: self.snapshot.attempts,
            status: self.snapshot.status,
            next_attempt: self.next_attempt,
            backoff_millis: self.snapshot.backoff_millis,
        };
        // Reserve before awaiting the hook. Aborting/dropping the supervisor
        // cannot erase an in-flight attempt and re-arm an exhausted incident.
        self.snapshot.attempts = self.snapshot.attempts.saturating_add(1);
        self.snapshot.status = AutomaticRecoveryStatus::Recovering;
        self.snapshot.last_recovery = None;
        Some(previous)
    }

    fn record_attempt(&mut self, recovery: RecoveryStatus) {
        self.snapshot.last_recovery = Some(recovery);
        let delay = self.policy.delay(self.snapshot.attempts);
        self.snapshot.backoff_millis = delay.as_millis().min(u128::from(u64::MAX)) as u64;
        self.next_attempt = Instant::now().checked_add(delay);
        self.snapshot.status = if recovery == RecoveryStatus::Unsupported {
            AutomaticRecoveryStatus::Unsupported
        } else if self.snapshot.attempts >= self.policy.max_attempts || self.next_attempt.is_none()
        {
            // Unrepresentable time must not silently become immediate retry.
            AutomaticRecoveryStatus::Exhausted
        } else {
            AutomaticRecoveryStatus::Backoff
        };
    }

    fn complete(&mut self, previous: RecoveryReservation, recovery: RecoveryStatus) {
        if matches!(
            recovery,
            RecoveryStatus::Healthy
                | RecoveryStatus::Busy
                | RecoveryStatus::Closed
                | RecoveryStatus::Disabled
                | RecoveryStatus::NotRunning
        ) {
            self.snapshot.attempts = previous.attempts;
            self.snapshot.status = previous.status;
            self.snapshot.backoff_millis = previous.backoff_millis;
            self.next_attempt = previous.next_attempt;
            self.snapshot.last_recovery = Some(recovery);
        } else {
            // DependencyUnavailable can be the post-hook verification result,
            // so refunding it would allow dependency flaps to evade the budget.
            // Normal backoff begins at attempt completion. Drop/abort keeps
            // the reserved attempt and its conservative cancellation evidence.
            self.record_attempt(recovery);
        }
    }
}

pub struct ResourceSpec {
    name: String,
    dependencies: Vec<String>,
    typed_dependencies: Vec<(String, TypeId)>,
    handle_type: TypeId,
    required: bool,
    start_timeout: Duration,
    stop_timeout: Duration,
    health_timeout: Duration,
    recovery_timeout: Option<Duration>,
    automatic_recovery: Option<RecoveryPolicy>,
    adapter: Arc<dyn ErasedResource>,
}

impl ResourceSpec {
    pub fn new<R: Resource>(name: impl Into<String>, adapter: R) -> Self {
        Self {
            name: name.into(),
            dependencies: Vec::new(),
            typed_dependencies: Vec::new(),
            handle_type: TypeId::of::<R::Handle>(),
            required: true,
            start_timeout: Duration::from_secs(10),
            stop_timeout: Duration::from_secs(5),
            health_timeout: Duration::from_secs(2),
            recovery_timeout: None,
            automatic_recovery: None,
            adapter: Arc::new(Adapter(adapter)),
        }
    }
    pub fn depends_on(mut self, name: impl Into<String>) -> Self {
        self.dependencies.push(name.into());
        self
    }
    /// Declare an explicit dependency and validate its handle type before I/O.
    /// The adapter still receives only its declared registry subset.
    pub fn depends_on_key<T: Send + Sync + 'static>(mut self, key: &ResourceKey<T>) -> Self {
        let name = key.name().to_owned();
        self.dependencies.push(name.clone());
        self.typed_dependencies.push((name, TypeId::of::<T>()));
        self
    }
    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }
    pub fn health_timeout(mut self, timeout: Duration) -> Self {
        self.health_timeout = timeout;
        self
    }
    pub fn timeouts(mut self, start: Duration, stop: Duration) -> Self {
        self.start_timeout = start;
        self.stop_timeout = stop;
        self
    }
    /// Opt in to operator-requested, one-at-a-time recovery. The budget covers
    /// dependency checks, the hook and post-recovery health verification together.
    pub fn recovery_timeout(mut self, timeout: Duration) -> Self {
        self.recovery_timeout = Some(timeout);
        self
    }
    /// Enable automatic, in-place repair when a health job is explicitly
    /// registered with `HealthView::supervise`. Also requires a recovery timeout.
    /// This never retries domain operations or replaces registry handles.
    pub fn automatic_recovery(mut self, policy: RecoveryPolicy) -> Self {
        self.automatic_recovery = Some(policy);
        self
    }
}

/// Static resource metadata. Adapter settings, handles and credentials are never
/// inspected. Durations are in milliseconds; inspection performs no I/O.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct ResourceDescription {
    pub name: String,
    pub dependencies: Vec<String>,
    pub required: bool,
    pub start_timeout_ms: u64,
    pub stop_timeout_ms: u64,
    pub health_timeout_ms: u64,
    pub recovery_timeout_ms: Option<u64>,
    pub automatic_recovery: bool,
}

pub struct ResourceGraph {
    specs: Vec<ResourceSpec>,
    parallelism: usize,
    startup_timeout: Duration,
    shutdown_timeout: Duration,
}

impl Default for ResourceGraph {
    fn default() -> Self {
        Self {
            specs: Vec::new(),
            parallelism: 4,
            startup_timeout: Duration::from_secs(30),
            shutdown_timeout: Duration::from_secs(30),
        }
    }
}

impl ResourceGraph {
    /// Validate a typed consumer binding against the existing graph without I/O.
    /// This does not start a resource, construct a handle or add a dependency.
    pub fn check_key<T: Send + Sync + 'static>(
        &self,
        key: &ResourceKey<T>,
    ) -> Result<(), LifecycleError> {
        let mut matches = self.specs.iter().filter(|spec| spec.name == key.name());
        if matches
            .next()
            .is_none_or(|spec| spec.handle_type != TypeId::of::<T>())
            || matches.next().is_some()
        {
            return Err(LifecycleError::InvalidGraph(
                "resource binding requires one registered handle of the declared type".into(),
            ));
        }
        Ok(())
    }

    /// Describe the existing graph in stable name order without starting it.
    /// Call `order` to validate it and obtain its actual startup order.
    pub fn inventory(&self) -> Vec<ResourceDescription> {
        let millis = |value: Duration| u64::try_from(value.as_millis()).unwrap_or(u64::MAX);
        let mut entries = self
            .specs
            .iter()
            .map(|spec| {
                let mut dependencies = spec.dependencies.clone();
                dependencies.sort();
                ResourceDescription {
                    name: spec.name.clone(),
                    dependencies,
                    required: spec.required,
                    start_timeout_ms: millis(spec.start_timeout),
                    stop_timeout_ms: millis(spec.stop_timeout),
                    health_timeout_ms: millis(spec.health_timeout),
                    recovery_timeout_ms: spec.recovery_timeout.map(millis),
                    automatic_recovery: spec.automatic_recovery.is_some(),
                }
            })
            .collect::<Vec<_>>();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }

    pub fn add(&mut self, spec: ResourceSpec) {
        self.specs.push(spec);
    }
    pub fn set_parallelism(&mut self, parallelism: usize) {
        self.parallelism = parallelism;
    }
    pub fn set_startup_timeout(&mut self, timeout: Duration) {
        self.startup_timeout = timeout;
    }
    pub fn set_shutdown_timeout(&mut self, timeout: Duration) {
        self.shutdown_timeout = timeout;
    }

    /// Stable topological order for inspection. Validate all budgets before I/O.
    pub fn order(&self) -> Result<Vec<String>, LifecycleError> {
        if !(1..=64).contains(&self.parallelism) {
            return Err(LifecycleError::InvalidGraph(
                "parallelism must be 1..=64".into(),
            ));
        }
        if !valid_timeout(self.startup_timeout) || !valid_timeout(self.shutdown_timeout) {
            return Err(LifecycleError::InvalidGraph(
                "invalid global timeout".into(),
            ));
        }
        let mut index = HashMap::with_capacity(self.specs.len());
        for spec in &self.specs {
            if spec.name.trim().is_empty()
                || !valid_timeout(spec.start_timeout)
                || !valid_timeout(spec.stop_timeout)
                || !valid_timeout(spec.health_timeout)
                || spec.recovery_timeout.is_some_and(|t| !valid_timeout(t))
            {
                return Err(LifecycleError::InvalidGraph(
                    "empty name or invalid timeout".into(),
                ));
            }
            if spec
                .automatic_recovery
                .is_some_and(|policy| spec.recovery_timeout.is_none() || !policy.valid())
            {
                return Err(LifecycleError::InvalidGraph(
                    "automatic recovery requires a valid policy and recovery timeout".into(),
                ));
            }
            if index.insert(spec.name.as_str(), spec).is_some() {
                return Err(LifecycleError::InvalidGraph(format!(
                    "duplicate resource: {}",
                    spec.name
                )));
            }
        }
        for spec in &self.specs {
            for dependency in &spec.dependencies {
                if !index.contains_key(dependency.as_str()) {
                    return Err(LifecycleError::InvalidGraph(format!(
                        "{} depends on unknown {}",
                        spec.name, dependency
                    )));
                }
            }
            for (name, expected) in &spec.typed_dependencies {
                if index
                    .get(name.as_str())
                    .is_none_or(|dependency| dependency.handle_type != *expected)
                {
                    return Err(LifecycleError::InvalidGraph(format!(
                        "{} has an incompatible typed dependency: {}",
                        spec.name, name
                    )));
                }
            }
        }
        // The hash index is lookup-only. Inspection always picks the
        // lexically first ready name, including newly unblocked nodes.
        let mut pending: Vec<_> = self.specs.iter().collect();
        pending.sort_unstable_by(|a, b| b.name.cmp(&a.name));
        let mut done = HashSet::with_capacity(pending.len());
        let mut order = Vec::with_capacity(pending.len());
        while !pending.is_empty() {
            let Some(next) = pending.iter().rposition(|spec| {
                spec.dependencies
                    .iter()
                    .all(|dep| done.contains(dep.as_str()))
            }) else {
                return Err(LifecycleError::InvalidGraph("dependency cycle".into()));
            };
            let name = &pending.remove(next).name;
            done.insert(name.as_str());
            order.push(name.clone());
        }
        Ok(order)
    }

    /// Bounded startup with rollback if this future is dropped. A live Tokio
    /// runtime and cooperative adapters are required for asynchronous cleanup.
    /// Startup and rollback have separate global budgets (30 s each by default).
    pub async fn start(self) -> Result<RunningResources, LifecycleError> {
        self.start_with_cancellation(CancellationToken::new()).await
    }

    pub async fn start_with_cancellation(
        self,
        cancellation: CancellationToken,
    ) -> Result<RunningResources, LifecycleError> {
        self.order()?;
        let deadline = Instant::now()
            .checked_add(self.startup_timeout)
            .ok_or_else(|| LifecycleError::InvalidGraph("invalid global timeout".into()))?;
        // No handles can require rollback or coordinated delivery on an empty graph.
        if self.specs.is_empty() {
            if cancellation.is_cancelled() {
                return Err(LifecycleError::StartupCancelled {
                    rollback: Vec::new(),
                });
            }
            if Instant::now() >= deadline {
                return Err(LifecycleError::StartupDeadline {
                    rollback: Vec::new(),
                });
            }
            return Ok(RunningResources {
                shutdown_timeout: self.shutdown_timeout,
                ..RunningResources::default()
            });
        }
        let cancellation = cancellation.child_token();
        let _guard = CancelOnDrop(cancellation.clone());
        let (sender, receiver) = oneshot::channel();
        let worker_cancellation = cancellation.clone();
        // The receiver owns cancellation, while the coordinator owns every
        // successful handle until transfer. It must not be aborted on drop.
        drop(tokio::spawn(async move {
            let result = self
                .start_owned(deadline, worker_cancellation)
                .await
                .map(|running| StartupDelivery(Some(running)));
            let _ = sender.send(result);
        }));
        match receiver
            .await
            .map_err(|_| LifecycleError::CoordinatorUnavailable)?
        {
            Ok(mut delivery) => {
                let running = delivery
                    .0
                    .take()
                    .expect("startup delivery owns its resources");
                if cancellation.is_cancelled() {
                    Err(LifecycleError::StartupCancelled {
                        rollback: running.shutdown().await,
                    })
                } else {
                    Ok(running)
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn start_owned(
        self,
        deadline: Instant,
        cancellation: CancellationToken,
    ) -> Result<RunningResources, LifecycleError> {
        // Reuse the owned spec vector. Reverse sorting puts the smallest
        // independent names at the tail, so ordinary waves pop in O(1) per spec.
        let mut pending = self.specs;
        pending.sort_unstable_by(|a, b| b.name.cmp(&a.name));
        let mut running = RunningResources {
            shutdown_timeout: self.shutdown_timeout,
            ..RunningResources::default()
        };
        *running.states.lock().unwrap_or_else(|e| e.into_inner()) = pending
            .iter()
            .rev()
            .map(|spec| ResourceSnapshot {
                name: spec.name.clone(),
                required: spec.required,
                state: LifecycleState::Registered,
                previous: None,
                reason: None,
                transitions: 0,
            })
            .collect();
        let mut done = HashSet::with_capacity(pending.len());
        loop {
            if cancellation.is_cancelled() {
                return Err(LifecycleError::StartupCancelled {
                    rollback: running.shutdown().await,
                });
            }
            if Instant::now() >= deadline {
                return Err(LifecycleError::StartupDeadline {
                    rollback: running.shutdown().await,
                });
            }
            if pending.is_empty() {
                return Ok(running);
            }
            // Collect indices before starting any sibling. Removing in
            // descending index order leaves every remaining index valid.
            let wave: Vec<_> = pending
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, spec)| spec.dependencies.iter().all(|dep| done.contains(dep)))
                .take(self.parallelism)
                .map(|(index, _)| index)
                .collect();
            let mut jobs = Vec::with_capacity(wave.len());
            for index in wave {
                let spec = pending.remove(index);
                let dependencies = Registry {
                    handles: spec
                        .dependencies
                        .iter()
                        .filter_map(|dep| {
                            running
                                .registry
                                .handles
                                .get(dep)
                                .map(|handle| (dep.clone(), handle.clone()))
                        })
                        .collect(),
                };
                transition(&running.states, &spec.name, LifecycleState::Starting, None);
                let cancellation = cancellation.clone();
                jobs.push(async move {
                    let result = if spec
                        .dependencies
                        .iter()
                        .all(|dep| dependencies.contains(dep))
                    {
                        let operation = OperationContext::new(
                            operation_deadline(spec.start_timeout, deadline),
                            cancellation.child_token(),
                        );
                        bounded(
                            async { spec.adapter.start(&dependencies, &operation).await },
                            operation.deadline(),
                            &cancellation,
                        )
                        .await
                        .map_err(|failure| (ResourceStatus::Failed, failure.reason()))
                    } else {
                        Err((
                            ResourceStatus::DependencyUnavailable,
                            LifecycleReason::DependencyUnavailable,
                        ))
                    };
                    (spec, result)
                });
            }
            let mut required_failure = None;
            // Never timeout/drop join_all itself: completed sibling handles
            // must be registered before any cancellation/deadline rollback.
            for (spec, result) in join_all(jobs).await {
                let (status, reason) = match result {
                    Ok(handle) => {
                        running
                            .registry
                            .handles
                            .insert(spec.name.clone(), handle.clone());
                        running.started.push(Started {
                            handle,
                            adapter: spec.adapter,
                            name: spec.name.clone(),
                            timeout: spec.stop_timeout,
                            health_timeout: spec.health_timeout,
                            recovery_timeout: spec.recovery_timeout,
                            automatic_recovery: spec.automatic_recovery,
                            dependencies: spec.dependencies,
                            needs_verification: Arc::new(AtomicBool::new(false)),
                        });
                        (ResourceStatus::Ready, None)
                    }
                    Err((status, reason)) => (status, Some(reason)),
                };
                let state = match status {
                    ResourceStatus::Ready => LifecycleState::Ready,
                    ResourceStatus::Failed => LifecycleState::Failed,
                    ResourceStatus::DependencyUnavailable => LifecycleState::DependencyUnavailable,
                };
                transition(&running.states, &spec.name, state, reason);
                if status != ResourceStatus::Ready && spec.required && required_failure.is_none() {
                    required_failure = Some(spec.name.clone());
                }
                done.insert(spec.name.clone());
                running.reports.push(ResourceReport {
                    name: spec.name,
                    required: spec.required,
                    status,
                });
            }
            if cancellation.is_cancelled() {
                return Err(LifecycleError::StartupCancelled {
                    rollback: running.shutdown().await,
                });
            }
            if Instant::now() >= deadline {
                return Err(LifecycleError::StartupDeadline {
                    rollback: running.shutdown().await,
                });
            }
            if let Some(name) = required_failure {
                return Err(LifecycleError::Startup {
                    name,
                    rollback: running.shutdown().await,
                });
            }
        }
    }
}

struct CancelOnDrop(CancellationToken);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Covers both send failure and receiver drop after a successful queued send.
struct StartupDelivery(Option<RunningResources>);
impl Drop for StartupDelivery {
    fn drop(&mut self) {
        if let Some(running) = self.0.take() {
            drop(running.begin_shutdown());
        }
    }
}

#[derive(Clone)]
struct Started {
    handle: Handle,
    adapter: Arc<dyn ErasedResource>,
    name: String,
    timeout: Duration,
    health_timeout: Duration,
    recovery_timeout: Option<Duration>,
    automatic_recovery: Option<RecoveryPolicy>,
    dependencies: Vec<String>,
    // Local adapter evidence survives the dependency status overlay. Only a
    // positive probe clears a known failure or unverified recovery attempt.
    needs_verification: Arc<AtomicBool>,
}

/// Owns initialized resources. Explicit shutdown is required (async Drop does not exist).
#[must_use = "call shutdown to release resources"]
pub struct RunningResources {
    registry: Registry,
    reports: Vec<ResourceReport>,
    started: Vec<Started>,
    health_gate: Arc<tokio::sync::Semaphore>,
    supervision: Arc<HealthSupervision>,
    closing: CancellationToken,
    states: States,
    shutdown_timeout: Duration,
}

impl Default for RunningResources {
    fn default() -> Self {
        Self {
            registry: Registry::default(),
            reports: Vec::new(),
            started: Vec::new(),
            health_gate: Arc::new(tokio::sync::Semaphore::new(1)),
            supervision: Arc::new(HealthSupervision::default()),
            closing: CancellationToken::new(),
            states: Arc::new(Mutex::new(Vec::new())),
            shutdown_timeout: Duration::from_secs(30),
        }
    }
}

impl RunningResources {
    pub fn registry(&self) -> Registry {
        self.registry.clone()
    }
    pub fn reports(&self) -> &[ResourceReport] {
        &self.reports
    }
    pub fn states(&self) -> Vec<ResourceSnapshot> {
        snapshots(&self.states)
    }
    pub fn health_view(&self) -> HealthView {
        HealthView {
            started: Arc::new(self.started.clone()),
            reports: Arc::new(self.reports.clone()),
            gate: self.health_gate.clone(),
            supervision: self.supervision.clone(),
            closing: self.closing.clone(),
            states: self.states.clone(),
        }
    }

    /// Reverse cleanup, with one global budget including any active health or
    /// recovery operation. Once polled, cleanup continues if this future is
    /// dropped. Unattempted resources after the deadline are timeout failures.
    pub async fn shutdown(self) -> Vec<StopFailure> {
        let fallback: Vec<_> = self
            .started
            .iter()
            .rev()
            .map(|resource| StopFailure {
                name: resource.name.clone(),
                timed_out: false,
            })
            .collect();
        self.begin_shutdown().await.unwrap_or(fallback)
    }

    fn begin_shutdown(self) -> oneshot::Receiver<Vec<StopFailure>> {
        let (sender, receiver) = oneshot::channel();
        self.closing.cancel();
        let deadline = Instant::now()
            .checked_add(self.shutdown_timeout)
            .unwrap_or_else(Instant::now);
        drop(tokio::spawn(async move {
            let failures = self.shutdown_owned(deadline).await;
            let _ = sender.send(failures);
        }));
        receiver
    }

    async fn shutdown_owned(mut self, deadline: Instant) -> Vec<StopFailure> {
        let gate = self.health_gate.clone();
        let permit = tokio::time::timeout_at(deadline, gate.acquire()).await;
        self.health_gate.close();
        self.registry.handles.clear();
        let mut failures = Vec::new();
        let cancellation = CancellationToken::new();
        while let Some(resource) = self.started.pop() {
            transition(&self.states, &resource.name, LifecycleState::Stopping, None);
            let result = if matches!(permit, Ok(Ok(_))) {
                bounded(
                    async { resource.adapter.stop(resource.handle.clone()).await },
                    operation_deadline(resource.timeout, deadline),
                    &cancellation,
                )
                .await
            } else {
                Err(OperationFailure::TimedOut)
            };
            match result {
                Ok(()) => transition(&self.states, &resource.name, LifecycleState::Stopped, None),
                Err(failure) => {
                    transition(
                        &self.states,
                        &resource.name,
                        LifecycleState::StopFailed,
                        Some(failure.reason()),
                    );
                    failures.push(StopFailure {
                        name: resource.name,
                        timed_out: matches!(failure, OperationFailure::TimedOut),
                    });
                }
            }
        }
        failures
    }
}

/// Cheap clone of runtime metadata. No polling or automatic recovery is started.
#[derive(Clone)]
pub struct HealthView {
    started: Arc<Vec<Started>>,
    reports: Arc<Vec<ResourceReport>>,
    gate: Arc<tokio::sync::Semaphore>,
    supervision: Arc<HealthSupervision>,
    closing: CancellationToken,
    states: States,
}

impl HealthView {
    pub fn states(&self) -> Vec<ResourceSnapshot> {
        snapshots(&self.states)
    }

    /// Install one bounded polling job in the application's existing task
    /// owner. Starting resources or cloning HealthView does not start this job.
    /// The caller must drain that supervisor before releasing resources.
    pub fn supervise(
        &self,
        supervisor: &mut TaskSupervisor,
        policy: HealthPollingPolicy,
    ) -> Result<TaskId, HealthSupervisionError> {
        policy.validate()?;
        if self.closing.is_cancelled() {
            return Err(HealthSupervisionError::Closed);
        }
        self.supervision
            .active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| HealthSupervisionError::AlreadyRunning)?;
        let lease = HealthSupervisionLease(self.supervision.clone());
        {
            let mut trackers = self
                .supervision
                .trackers
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if trackers.is_empty() {
                trackers.extend(self.started.iter().filter_map(|resource| {
                    let policy = resource.automatic_recovery?;
                    Some(RecoveryTracker {
                        policy,
                        next_attempt: None,
                        snapshot: AutomaticRecoverySnapshot {
                            name: resource.name.clone(),
                            status: AutomaticRecoveryStatus::Observing,
                            attempts: 0,
                            consecutive_failures: 0,
                            consecutive_successes: 0,
                            backoff_millis: 0,
                            last_recovery: None,
                        },
                    })
                }));
            }
        }
        let health = self.clone();
        Ok(
            supervisor.spawn_named("resource-health", move |cancellation| async move {
                let _lease = lease;
                health.poll_supervised(policy, cancellation).await;
                Ok(())
            })?,
        )
    }

    pub fn is_supervised(&self) -> bool {
        self.supervision.active.load(Ordering::Acquire)
    }

    /// Episode state survives task shutdown, resupervision and failed task
    /// admission. Only stable positive polling re-arms exhausted attempts.
    pub fn automatic_recovery(&self) -> Vec<AutomaticRecoverySnapshot> {
        self.supervision
            .trackers
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .map(|tracker| tracker.snapshot.clone())
            .collect()
    }

    async fn poll_supervised(&self, policy: HealthPollingPolicy, cancellation: CancellationToken) {
        let mut ticks = tokio::time::interval(policy.interval);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = cancellation.cancelled() => break,
                _ = self.closing.cancelled() => break,
                _ = ticks.tick() => {}
            }
            let Some(deadline) = Instant::now().checked_add(policy.cycle_timeout) else {
                break;
            };
            let operation = OperationContext::new(deadline, cancellation.clone());
            let reports = match operation.run(self.probe()).await {
                Ok(Some(reports)) => reports,
                Err(OperationError::Cancelled) => break,
                _ => continue,
            };
            for (index, resource) in self
                .started
                .iter()
                .filter(|resource| resource.automatic_recovery.is_some())
                .enumerate()
            {
                if operation.check().is_err() {
                    break;
                }
                let Some(report) = reports.iter().find(|report| report.name == resource.name)
                else {
                    continue;
                };
                let previous = {
                    let mut trackers = self
                        .supervision
                        .trackers
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                    trackers[index].observe(report.status, policy)
                };
                let Some(previous) = previous else {
                    continue;
                };
                let recovery = match operation.run(self.recover(&resource.name)).await {
                    Ok(report) => report.status,
                    Err(OperationError::Deadline) => RecoveryStatus::TimedOut,
                    Err(OperationError::Cancelled) => RecoveryStatus::Cancelled,
                };
                self.supervision
                    .trackers
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())[index]
                    .complete(previous, recovery);
            }
        }
    }

    /// None means another probe/recovery is active or shutdown has begun.
    /// Dropping this operation leaves the last completed snapshot intact.
    pub async fn probe(&self) -> Option<Vec<HealthReport>> {
        if self.closing.is_cancelled() {
            return None;
        }
        let _permit = self.gate.try_acquire().ok()?;
        self.probe_owned(None).await
    }

    async fn probe_owned(&self, global: Option<Instant>) -> Option<Vec<HealthReport>> {
        let mut observed = HashMap::with_capacity(self.reports.len());
        for chunk in self.started.chunks(4) {
            let jobs = chunk.iter().map(|resource| async move {
                let deadline = match global {
                    Some(global) => operation_deadline(resource.health_timeout, global),
                    None => Instant::now()
                        .checked_add(resource.health_timeout)
                        .unwrap_or_else(Instant::now),
                };
                let (status, reason) = match bounded(
                    async { resource.adapter.health(resource.handle.clone()).await },
                    deadline,
                    &self.closing,
                )
                .await
                {
                    Ok(Some(())) => (ProbeStatus::Healthy, None),
                    Ok(None) => {
                        let lost_evidence = resource.needs_verification.load(Ordering::Relaxed);
                        if lost_evidence {
                            (ProbeStatus::Unhealthy, Some(LifecycleReason::Unprobed))
                        } else {
                            (ProbeStatus::Unprobed, None)
                        }
                    }
                    Err(failure) => (
                        if matches!(failure, OperationFailure::TimedOut) {
                            ProbeStatus::TimedOut
                        } else {
                            ProbeStatus::Unhealthy
                        },
                        Some(failure.reason()),
                    ),
                };
                (resource.name.as_str(), (status, reason))
            });
            observed.extend(join_all(jobs).await);
            if self.closing.is_cancelled() {
                return None;
            }
        }
        let mut reports = Vec::with_capacity(self.reports.len());
        for report in self.reports.iter() {
            let (mut status, mut reason) = match report.status {
                ResourceStatus::Ready => observed[report.name.as_str()],
                ResourceStatus::Failed => {
                    let states = self.states.lock().unwrap_or_else(|e| e.into_inner());
                    let reason = states
                        .binary_search_by(|snapshot| snapshot.name.cmp(&report.name))
                        .ok()
                        .and_then(|index| states[index].reason);
                    (ProbeStatus::StartupFailed, reason)
                }
                ResourceStatus::DependencyUnavailable => (
                    ProbeStatus::DependencyUnavailable,
                    Some(LifecycleReason::DependencyUnavailable),
                ),
            };
            if let Some(resource) = self
                .started
                .iter()
                .find(|resource| resource.name == report.name)
            {
                // Record the adapter's own result before applying dependency
                // availability to the public snapshot.
                match status {
                    ProbeStatus::Healthy => {
                        resource.needs_verification.store(false, Ordering::Relaxed);
                    }
                    ProbeStatus::Unhealthy | ProbeStatus::TimedOut => {
                        resource.needs_verification.store(true, Ordering::Relaxed);
                    }
                    _ => {}
                }
                if resource.dependencies.iter().any(|dep| {
                    !matches!(
                        observed.get(dep.as_str()),
                        Some((ProbeStatus::Healthy | ProbeStatus::Unprobed, _))
                    )
                }) {
                    status = ProbeStatus::DependencyUnavailable;
                    reason = Some(LifecycleReason::DependencyUnavailable);
                }
            }
            let state = match status {
                ProbeStatus::Healthy | ProbeStatus::Unprobed => LifecycleState::Ready,
                ProbeStatus::Unhealthy | ProbeStatus::TimedOut => LifecycleState::Unhealthy,
                ProbeStatus::StartupFailed => LifecycleState::Failed,
                ProbeStatus::DependencyUnavailable => LifecycleState::DependencyUnavailable,
            };
            transition(&self.states, &report.name, state, reason);
            observed.insert(report.name.as_str(), (status, reason));
            reports.push(HealthReport {
                name: report.name.clone(),
                required: report.required,
                status,
            });
        }
        Some(reports)
    }

    /// One explicit, serialized recovery attempt on an existing handle. The
    /// adapter must opt in and the whole attempt has one absolute deadline.
    /// Successful hooks require a positive health probe before reporting success.
    pub async fn recover(&self, name: &str) -> RecoveryReport {
        let report = |status| RecoveryReport {
            name: name.to_owned(),
            status,
        };
        if self.closing.is_cancelled() {
            return report(RecoveryStatus::Closed);
        }
        let Ok(_permit) = self.gate.try_acquire() else {
            return report(RecoveryStatus::Busy);
        };
        let Some(resource) = self.started.iter().find(|resource| resource.name == name) else {
            return report(RecoveryStatus::NotRunning);
        };
        let Some(timeout) = resource.recovery_timeout else {
            return report(RecoveryStatus::Disabled);
        };
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            return report(RecoveryStatus::TimedOut);
        };
        let Some(before) = self.probe_owned(Some(deadline)).await else {
            return report(RecoveryStatus::Closed);
        };
        if Instant::now() >= deadline {
            return report(RecoveryStatus::TimedOut);
        }
        if resource.dependencies.iter().any(|dependency| {
            !before
                .iter()
                .any(|item| item.name == *dependency && item.available())
        }) {
            return report(RecoveryStatus::DependencyUnavailable);
        }
        if before
            .iter()
            .any(|item| item.name == name && item.status == ProbeStatus::Healthy)
        {
            return report(RecoveryStatus::Healthy);
        }
        let previous = self
            .states()
            .into_iter()
            .find(|snapshot| snapshot.name == name)
            .expect("registered resource");
        let previously_unverified = resource.needs_verification.swap(true, Ordering::Relaxed);
        transition(&self.states, name, LifecycleState::Recovering, None);
        let mut guard = RecoveryGuard {
            states: self.states.clone(),
            needs_verification: resource.needs_verification.clone(),
            name: name.to_owned(),
            active: true,
        };
        let operation = OperationContext::new(deadline, self.closing.child_token());
        let outcome = bounded(
            async {
                resource
                    .adapter
                    .recover(resource.handle.clone(), &operation)
                    .await
            },
            deadline,
            &self.closing,
        )
        .await;
        let status = match outcome {
            Ok(RecoveryOutcome::Unsupported) => {
                resource
                    .needs_verification
                    .store(previously_unverified, Ordering::Relaxed);
                transition(&self.states, name, previous.state, previous.reason);
                RecoveryStatus::Unsupported
            }
            Err(failure) => {
                transition(
                    &self.states,
                    name,
                    LifecycleState::Unhealthy,
                    Some(failure.reason()),
                );
                match failure {
                    OperationFailure::Failed => RecoveryStatus::Failed,
                    OperationFailure::TimedOut => RecoveryStatus::TimedOut,
                    OperationFailure::Panicked => RecoveryStatus::Panicked,
                    OperationFailure::Cancelled => RecoveryStatus::Cancelled,
                }
            }
            Ok(RecoveryOutcome::Recovered) => match self.probe_owned(Some(deadline)).await {
                None => {
                    transition(
                        &self.states,
                        name,
                        LifecycleState::Unhealthy,
                        Some(LifecycleReason::Cancelled),
                    );
                    RecoveryStatus::Cancelled
                }
                Some(_) if Instant::now() >= deadline => {
                    transition(
                        &self.states,
                        name,
                        LifecycleState::Unhealthy,
                        Some(LifecycleReason::TimedOut),
                    );
                    RecoveryStatus::TimedOut
                }
                Some(after) => match after
                    .iter()
                    .find(|item| item.name == name)
                    .map(|item| item.status)
                {
                    Some(ProbeStatus::Healthy) => RecoveryStatus::Recovered,
                    Some(ProbeStatus::Unprobed) => {
                        transition(
                            &self.states,
                            name,
                            LifecycleState::Unhealthy,
                            Some(LifecycleReason::Unprobed),
                        );
                        RecoveryStatus::Unprobed
                    }
                    Some(ProbeStatus::TimedOut) => RecoveryStatus::TimedOut,
                    Some(ProbeStatus::DependencyUnavailable) => {
                        RecoveryStatus::DependencyUnavailable
                    }
                    _ if self.states().iter().any(|snapshot| {
                        snapshot.name == name && snapshot.reason == Some(LifecycleReason::Unprobed)
                    }) =>
                    {
                        RecoveryStatus::Unprobed
                    }
                    _ => RecoveryStatus::Failed,
                },
            },
        };
        if status != RecoveryStatus::Recovered && status != RecoveryStatus::Unsupported {
            resource.needs_verification.store(true, Ordering::Relaxed);
        }
        guard.active = false;
        report(status)
    }
}

struct RecoveryGuard {
    states: States,
    needs_verification: Arc<AtomicBool>,
    name: String,
    active: bool,
}

impl Drop for RecoveryGuard {
    fn drop(&mut self) {
        if self.active {
            self.needs_verification.store(true, Ordering::Relaxed);
            transition(
                &self.states,
                &self.name,
                LifecycleState::Unhealthy,
                Some(LifecycleReason::Cancelled),
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn empty_graph_preserves_validation_cancellation_and_shutdown_budget() {
        let mut invalid = ResourceGraph::default();
        invalid.set_startup_timeout(Duration::ZERO);
        assert!(matches!(
            invalid.start().await,
            Err(LifecycleError::InvalidGraph(_))
        ));

        let token = CancellationToken::new();
        token.cancel();
        assert!(
            matches!(ResourceGraph::default().start_with_cancellation(token).await,
            Err(LifecycleError::StartupCancelled { rollback }) if rollback.is_empty())
        );

        let mut graph = ResourceGraph::default();
        graph.set_shutdown_timeout(Duration::from_secs(7));
        let token = CancellationToken::new();
        let running = graph.start_with_cancellation(token.clone()).await.unwrap();
        assert_eq!(running.shutdown_timeout, Duration::from_secs(7));
        assert!(running.shutdown().await.is_empty());
        assert!(!token.is_cancelled());
    }

    struct Fake {
        name: &'static str,
        log: Arc<Mutex<Vec<String>>>,
        fail: bool,
    }
    #[async_trait]
    impl Resource for Fake {
        type Handle = u32;
        async fn start(&self, _: &Registry) -> Result<u32, ResourceError> {
            self.log
                .lock()
                .unwrap()
                .push(format!("start:{}", self.name));
            if self.fail {
                Err(ResourceError)
            } else {
                Ok(7)
            }
        }
        async fn stop(&self, _: Arc<u32>) -> Result<(), ResourceError> {
            self.log.lock().unwrap().push(format!("stop:{}", self.name));
            Ok(())
        }
    }
    fn spec(name: &'static str, log: &Arc<Mutex<Vec<String>>>, fail: bool) -> ResourceSpec {
        ResourceSpec::new(
            name,
            Fake {
                name,
                log: log.clone(),
                fail,
            },
        )
    }
    #[tokio::test]
    async fn inspection_and_parallel_waves_preserve_their_distinct_stable_orders() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.set_parallelism(2);
        graph.add(spec("d", &log, false));
        graph.add(spec("a", &log, false).depends_on("b"));
        graph.add(spec("c", &log, false).depends_on("d"));
        graph.add(spec("b", &log, false));
        assert_eq!(graph.order().unwrap(), ["b", "a", "d", "c"]);
        let running = graph.start().await.unwrap();
        assert_eq!(
            running
                .reports()
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["b", "d", "a", "c"]
        );
        let states = running.states();
        assert_eq!(
            states.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c", "d"]
        );
        assert!(states.iter().all(|r| r.state == LifecycleState::Ready));
        assert!(running.shutdown().await.is_empty());
        assert_eq!(
            &log.lock().unwrap()[4..],
            ["stop:c", "stop:a", "stop:d", "stop:b"]
        );
    }

    #[tokio::test]
    async fn starts_dependencies_and_stops_in_reverse() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("b", &log, false).depends_on("a"));
        graph.add(spec("a", &log, false));
        let running = graph.start().await.unwrap();
        assert_eq!(*running.registry().get::<u32>("a").unwrap(), 7);
        assert!(running.registry().get::<String>("a").is_none());
        assert!(running.shutdown().await.is_empty());
        assert_eq!(
            *log.lock().unwrap(),
            ["start:a", "start:b", "stop:b", "stop:a"]
        );
    }
    #[tokio::test]
    async fn required_failure_rolls_back() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, false));
        graph.add(spec("b", &log, true).depends_on("a"));
        assert!(matches!(
            graph.start().await,
            Err(LifecycleError::Startup { .. })
        ));
        assert_eq!(*log.lock().unwrap(), ["start:a", "start:b", "stop:a"]);
    }
    #[tokio::test]
    async fn optional_failure_degrades_and_skips_optional_dependents() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, true).optional());
        graph.add(spec("b", &log, false).depends_on("a").optional());
        let running = graph.start().await.unwrap();
        assert_eq!(
            running.reports()[1].status,
            ResourceStatus::DependencyUnavailable
        );
        assert!(!running.registry().contains("a"));
        assert!(running.shutdown().await.is_empty());
        assert_eq!(*log.lock().unwrap(), ["start:a"]);
    }
    #[test]
    fn rejects_cycles_and_unknown_dependencies() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, false).depends_on("b"));
        assert!(graph.order().is_err());
        graph.add(spec("b", &log, false).depends_on("a"));
        assert!(graph.order().is_err());
    }

    #[tokio::test]
    async fn required_failure_rolls_back_successful_sibling() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, true));
        graph.add(spec("b", &log, false));
        assert!(graph.start().await.is_err());
        assert!(log.lock().unwrap().contains(&"stop:b".to_string()));
    }

    struct Probe(Arc<std::sync::atomic::AtomicBool>);
    #[async_trait]
    impl Resource for Probe {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
            if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                Ok(Some(()))
            } else {
                Err(ResourceError)
            }
        }
    }
    #[tokio::test]
    async fn health_reflects_failure_and_recovery_and_propagates_dependencies() {
        let healthy = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", Probe(healthy.clone())));
        graph.add(spec("b", &log, false).depends_on("a"));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        assert_eq!(
            health.probe().await.unwrap()[1].status,
            ProbeStatus::Unprobed
        );
        healthy.store(false, std::sync::atomic::Ordering::Relaxed);
        let reports = health.probe().await.unwrap();
        assert_eq!(reports[0].status, ProbeStatus::Unhealthy);
        assert_eq!(reports[1].status, ProbeStatus::DependencyUnavailable);
        healthy.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(health
            .probe()
            .await
            .unwrap()
            .iter()
            .all(HealthReport::available));
        assert!(running.shutdown().await.is_empty());
        assert!(health.probe().await.is_none());
    }
}

#[cfg(test)]
mod lifecycle_regressions {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use tokio::sync::Notify;

    #[derive(Clone, Copy)]
    enum Action {
        Ok,
        Fail,
        Panic,
        Delay(Duration),
        Pending,
    }

    async fn act(action: Action) -> Result<(), ResourceError> {
        match action {
            Action::Ok => Ok(()),
            Action::Fail => Err(ResourceError),
            Action::Panic => panic!("simulated adapter panic"),
            Action::Delay(duration) => {
                tokio::time::sleep(duration).await;
                Ok(())
            }
            Action::Pending => std::future::pending().await,
        }
    }

    struct Controlled {
        name: &'static str,
        log: Arc<Mutex<Vec<String>>>,
        start: Action,
        stop: Action,
        start_entered: Arc<Notify>,
        stop_entered: Arc<Notify>,
    }

    impl Controlled {
        fn new(name: &'static str, log: &Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                name,
                log: log.clone(),
                start: Action::Ok,
                stop: Action::Ok,
                start_entered: Arc::new(Notify::new()),
                stop_entered: Arc::new(Notify::new()),
            }
        }
    }

    #[async_trait]
    impl Resource for Controlled {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            self.log
                .lock()
                .unwrap()
                .push(format!("start:{}", self.name));
            self.start_entered.notify_one();
            act(self.start).await
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            self.log.lock().unwrap().push(format!("stop:{}", self.name));
            self.stop_entered.notify_one();
            act(self.stop).await
        }
    }

    #[tokio::test]
    async fn dropping_startup_rolls_back_completed_sibling() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let good = Controlled::new("a", &log);
        let stopped = good.stop_entered.clone();
        let mut pending = Controlled::new("b", &log);
        pending.start = Action::Pending;
        let entered = pending.start_entered.clone();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", good));
        graph.add(ResourceSpec::new("b", pending));
        let task = tokio::spawn(graph.start());
        entered.notified().await;
        task.abort();
        assert!(matches!(task.await, Err(error) if error.is_cancelled()));
        tokio::time::timeout(Duration::from_secs(1), stopped.notified())
            .await
            .unwrap();
        assert_eq!(*log.lock().unwrap(), ["start:a", "start:b", "stop:a"]);
    }

    #[tokio::test]
    async fn explicit_cancellation_waits_for_rollback_without_cancelling_parent() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut pending = Controlled::new("b", &log);
        pending.start = Action::Pending;
        let entered = pending.start_entered.clone();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", Controlled::new("a", &log)));
        graph.add(ResourceSpec::new("b", pending).depends_on("a"));
        let parent = CancellationToken::new();
        let cancellation = parent.child_token();
        let worker_token = cancellation.clone();
        let task = tokio::spawn(graph.start_with_cancellation(worker_token));
        entered.notified().await;
        cancellation.cancel();
        assert!(
            matches!(task.await.unwrap(), Err(LifecycleError::StartupCancelled { rollback }) if rollback.is_empty())
        );
        assert!(!parent.is_cancelled());
        assert_eq!(*log.lock().unwrap(), ["start:a", "start:b", "stop:a"]);
    }

    #[tokio::test]
    async fn queued_success_is_cleaned_up_when_receiver_is_dropped() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let resource = Controlled::new("a", &log);
        let stopped = resource.stop_entered.clone();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", resource));
        let running = graph.start().await.unwrap();
        let (sender, receiver) = oneshot::channel();
        assert!(sender.send(StartupDelivery(Some(running))).is_ok());
        drop(receiver);
        tokio::time::timeout(Duration::from_secs(1), stopped.notified())
            .await
            .unwrap();
        assert_eq!(*log.lock().unwrap(), ["start:a", "stop:a"]);
    }

    #[tokio::test(start_paused = true)]
    async fn one_startup_deadline_covers_all_waves() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.set_startup_timeout(Duration::from_secs(3));
        for (name, dependency) in [("a", None), ("b", Some("a")), ("c", Some("b"))] {
            let mut resource = Controlled::new(name, &log);
            resource.start = Action::Delay(Duration::from_secs(2));
            let mut spec = ResourceSpec::new(name, resource);
            if let Some(dependency) = dependency {
                spec = spec.depends_on(dependency);
            }
            graph.add(spec);
        }
        let began = Instant::now();
        assert!(
            matches!(graph.start().await, Err(LifecycleError::StartupDeadline { rollback }) if rollback.is_empty())
        );
        assert_eq!(began.elapsed(), Duration::from_secs(3));
        assert_eq!(*log.lock().unwrap(), ["start:a", "start:b", "stop:a"]);
    }

    #[tokio::test(start_paused = true)]
    async fn expired_microsecond_deadline_does_not_repoll_adapter() {
        let cancellation = CancellationToken::new();
        let ready = AtomicBool::new(false);
        let polls = AtomicUsize::new(0);
        let adapter = std::future::poll_fn(|_| {
            polls.fetch_add(1, Ordering::SeqCst);
            if ready.load(Ordering::SeqCst) {
                std::task::Poll::Ready(Ok(()))
            } else {
                std::task::Poll::Pending
            }
        });
        let deadline = Instant::now() + Duration::from_micros(100);
        let mut operation = Box::pin(bounded(adapter, deadline, &cancellation));
        assert!(futures_util::poll!(&mut operation).is_pending());
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        tokio::time::advance(Duration::from_micros(100)).await;
        ready.store(true, Ordering::SeqCst);
        assert!(matches!(operation.await, Err(OperationFailure::TimedOut)));
        assert_eq!(polls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_deadline_reports_unattempted_stops() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.set_shutdown_timeout(Duration::from_secs(2));
        graph.add(ResourceSpec::new("a", Controlled::new("a", &log)));
        let mut stuck = Controlled::new("b", &log);
        stuck.stop = Action::Pending;
        graph.add(ResourceSpec::new("b", stuck).depends_on("a"));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        let began = Instant::now();
        let failures = running.shutdown().await;
        assert_eq!(began.elapsed(), Duration::from_secs(2));
        assert_eq!(
            failures
                .iter()
                .map(|failure| failure.name.as_str())
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        assert!(failures.iter().all(|failure| failure.timed_out));
        assert!(!log.lock().unwrap().contains(&"stop:a".into()));
        assert!(health
            .states()
            .iter()
            .all(|snapshot| snapshot.state == LifecycleState::StopFailed));
        assert!(health.probe().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_shutdown_future_continues_reverse_cleanup() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let first = Controlled::new("a", &log);
        let first_stopped = first.stop_entered.clone();
        let mut last = Controlled::new("b", &log);
        last.stop = Action::Delay(Duration::from_secs(1));
        let last_stopping = last.stop_entered.clone();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", first));
        graph.add(ResourceSpec::new("b", last).depends_on("a"));
        let running = graph.start().await.unwrap();
        let mut shutdown = Box::pin(running.shutdown());
        assert!(futures_util::poll!(&mut shutdown).is_pending());
        last_stopping.notified().await;
        drop(shutdown);
        tokio::time::timeout(Duration::from_secs(2), first_stopped.notified())
            .await
            .unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            ["start:a", "start:b", "stop:b", "stop:a"]
        );
    }

    #[tokio::test]
    async fn panicked_start_rolls_back_sibling_and_stop_failures_do_not_short_circuit() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut panic_start = Controlled::new("a", &log);
        panic_start.start = Action::Panic;
        let mut failed_stop = Controlled::new("b", &log);
        failed_stop.stop = Action::Fail;
        let mut panic_stop = Controlled::new("c", &log);
        panic_stop.stop = Action::Panic;
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", panic_start));
        graph.add(ResourceSpec::new("b", failed_stop));
        graph.add(ResourceSpec::new("c", panic_stop));
        graph.add(ResourceSpec::new("d", Controlled::new("d", &log)));
        let Err(LifecycleError::Startup { name, rollback }) = graph.start().await else {
            panic!("expected startup error");
        };
        assert_eq!(name, "a");
        assert_eq!(
            rollback
                .iter()
                .map(|failure| failure.name.as_str())
                .collect::<Vec<_>>(),
            ["c", "b"]
        );
        assert!(rollback.iter().all(|failure| !failure.timed_out));
        assert!(log.lock().unwrap().ends_with(&[
            "stop:d".into(),
            "stop:c".into(),
            "stop:b".into()
        ]));
    }

    struct Concurrent {
        active: Arc<AtomicUsize>,
        peak: Arc<AtomicUsize>,
    }
    struct ActiveGuard(Arc<AtomicUsize>);
    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }
    #[async_trait]
    impl Resource for Concurrent {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            let _guard = ActiveGuard(self.active.clone());
            self.peak.fetch_max(active, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(1)).await;
            Ok(())
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn parallelism_is_bounded_and_independent_resources_overlap() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut graph = ResourceGraph::default();
        graph.set_parallelism(2);
        for name in ["a", "b", "c", "d", "e", "f"] {
            graph.add(ResourceSpec::new(
                name,
                Concurrent {
                    active: active.clone(),
                    peak: peak.clone(),
                },
            ));
        }
        let began = Instant::now();
        let running = graph.start().await.unwrap();
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(began.elapsed(), Duration::from_secs(3));
        assert!(running.shutdown().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn global_timeout_drops_every_partial_start_future() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut graph = ResourceGraph::default();
        graph.set_startup_timeout(Duration::from_millis(100));
        for name in ["a", "b"] {
            graph.add(ResourceSpec::new(
                name,
                Concurrent {
                    active: active.clone(),
                    peak: peak.clone(),
                },
            ));
        }
        assert!(matches!(
            graph.start().await,
            Err(LifecycleError::StartupDeadline { .. })
        ));
        assert_eq!(peak.load(Ordering::SeqCst), 2);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn startup_failure_reason_survives_health_probe_without_new_evidence() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut resource = Controlled::new("a", &log);
        resource.start = Action::Panic;
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", resource).optional());
        let running = graph.start().await.unwrap();
        let before = running.states()[0].clone();
        let health = running.health_view();
        assert_eq!(
            health.probe().await.unwrap()[0].status,
            ProbeStatus::StartupFailed
        );
        let after = health.states()[0].clone();
        assert_eq!(after.state, LifecycleState::Failed);
        assert_eq!(after.reason, Some(LifecycleReason::Panicked));
        assert_eq!(after.transitions, before.transitions);
        assert!(running.shutdown().await.is_empty());
    }

    #[tokio::test]
    async fn required_dependent_of_failed_optional_resource_triggers_rollback() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut optional = Controlled::new("a", &log);
        optional.start = Action::Fail;
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", optional).optional());
        graph.add(ResourceSpec::new("b", Controlled::new("b", &log)).depends_on("a"));
        graph.add(ResourceSpec::new("c", Controlled::new("c", &log)));
        assert!(
            matches!(graph.start().await, Err(LifecycleError::Startup { name, rollback }) if name == "b" && rollback.is_empty())
        );
        assert!(!log.lock().unwrap().contains(&"start:b".into()));
        assert!(log.lock().unwrap().contains(&"stop:c".into()));
    }

    #[test]
    fn rejects_zero_and_overflowing_budgets() {
        let log = Arc::new(Mutex::new(Vec::new()));
        for timeout in [Duration::ZERO, Duration::MAX] {
            let mut graph = ResourceGraph::default();
            graph.set_startup_timeout(timeout);
            assert!(graph.order().is_err());
            let mut graph = ResourceGraph::default();
            graph.set_shutdown_timeout(timeout);
            assert!(graph.order().is_err());
            let mut graph = ResourceGraph::default();
            graph.add(ResourceSpec::new("a", Controlled::new("a", &log)).recovery_timeout(timeout));
            assert!(graph.order().is_err());
        }
        assert!(log.lock().unwrap().is_empty());
    }

    struct Recoverable {
        healthy: Arc<AtomicBool>,
        action: Action,
        entered: Arc<Notify>,
        calls: Arc<AtomicUsize>,
        unprobed: bool,
        unsupported: bool,
    }
    impl Recoverable {
        fn new(healthy: &Arc<AtomicBool>) -> Self {
            Self {
                healthy: healthy.clone(),
                action: Action::Ok,
                entered: Arc::new(Notify::new()),
                calls: Arc::new(AtomicUsize::new(0)),
                unprobed: false,
                unsupported: false,
            }
        }
    }
    #[async_trait]
    impl Resource for Recoverable {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
            if self.unprobed {
                Ok(None)
            } else if self.healthy.load(Ordering::SeqCst) {
                Ok(Some(()))
            } else {
                Err(ResourceError)
            }
        }
        async fn recover(&self, _: Arc<()>) -> Result<RecoveryOutcome, ResourceError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            if self.unsupported {
                return Ok(RecoveryOutcome::Unsupported);
            }
            act(self.action).await?;
            self.healthy.store(true, Ordering::SeqCst);
            Ok(RecoveryOutcome::Recovered)
        }
    }

    #[tokio::test]
    async fn recovery_is_explicit_verified_and_preserves_published_handles() {
        let healthy = Arc::new(AtomicBool::new(false));
        let resource = Recoverable::new(&healthy);
        let calls = resource.calls.clone();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", resource).recovery_timeout(Duration::from_secs(2)));
        let running = graph.start().await.unwrap();
        let original = running.registry().get::<()>("a").unwrap();
        let health = running.health_view();
        assert_eq!(health.recover("a").await.status, RecoveryStatus::Recovered);
        assert!(Arc::ptr_eq(
            &original,
            &running.registry().get::<()>("a").unwrap()
        ));
        assert_eq!(health.states()[0].state, LifecycleState::Ready);
        assert_eq!(health.recover("a").await.status, RecoveryStatus::Healthy);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(running.shutdown().await.is_empty());
        assert_eq!(health.recover("a").await.status, RecoveryStatus::Closed);
    }

    #[tokio::test]
    async fn recovery_requires_opt_in_and_available_dependencies() {
        let unhealthy = Arc::new(AtomicBool::new(false));
        let dependent = Recoverable::new(&unhealthy);
        let calls = dependent.calls.clone();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", Recoverable::new(&unhealthy)));
        graph.add(
            ResourceSpec::new("b", dependent)
                .depends_on("a")
                .recovery_timeout(Duration::from_secs(1)),
        );
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        assert_eq!(health.recover("a").await.status, RecoveryStatus::Disabled);
        assert_eq!(
            health.recover("b").await.status,
            RecoveryStatus::DependencyUnavailable
        );
        assert_eq!(
            health.recover("missing").await.status,
            RecoveryStatus::NotRunning
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(running.shutdown().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_hook_has_one_deadline_and_records_failure() {
        let unhealthy = Arc::new(AtomicBool::new(false));
        let mut resource = Recoverable::new(&unhealthy);
        resource.action = Action::Delay(Duration::from_secs(2));
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", resource).recovery_timeout(Duration::from_secs(1)));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        let began = Instant::now();
        assert_eq!(health.recover("a").await.status, RecoveryStatus::TimedOut);
        assert_eq!(began.elapsed(), Duration::from_secs(1));
        assert_eq!(health.states()[0].reason, Some(LifecycleReason::TimedOut));
        assert!(!unhealthy.load(Ordering::SeqCst));
        assert!(running.shutdown().await.is_empty());
    }

    #[tokio::test]
    async fn dropped_recovery_releases_gate_and_does_not_leave_recovering_state() {
        let unhealthy = Arc::new(AtomicBool::new(false));
        let mut resource = Recoverable::new(&unhealthy);
        resource.action = Action::Pending;
        let entered = resource.entered.clone();
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", resource).recovery_timeout(Duration::from_secs(5)));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        let worker = health.clone();
        let task = tokio::spawn(async move { worker.recover("a").await });
        entered.notified().await;
        assert_eq!(health.states()[0].state, LifecycleState::Recovering);
        assert!(health.probe().await.is_none());
        assert_eq!(health.recover("a").await.status, RecoveryStatus::Busy);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(health.states()[0].state, LifecycleState::Unhealthy);
        assert_eq!(health.states()[0].reason, Some(LifecycleReason::Cancelled));
        assert!(health.probe().await.is_some());
        assert!(running.shutdown().await.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn late_recovery_cannot_overwrite_terminal_shutdown_state() {
        let unhealthy = Arc::new(AtomicBool::new(false));
        let mut resource = Recoverable::new(&unhealthy);
        resource.action = Action::Pending;
        let mut graph = ResourceGraph::default();
        graph.set_shutdown_timeout(Duration::from_secs(1));
        graph.add(ResourceSpec::new("a", resource).recovery_timeout(Duration::from_secs(5)));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        let mut recovery = Box::pin(health.recover("a"));
        assert!(futures_util::poll!(&mut recovery).is_pending());
        assert_eq!(health.states()[0].state, LifecycleState::Recovering);
        let failures = running.shutdown().await;
        assert_eq!(failures.len(), 1);
        assert!(failures[0].timed_out);
        assert_eq!(health.states()[0].state, LifecycleState::StopFailed);
        drop(recovery);
        assert_eq!(health.states()[0].state, LifecycleState::StopFailed);
        assert_eq!(health.states()[0].reason, Some(LifecycleReason::TimedOut));
    }

    #[tokio::test]
    async fn unprobed_recovery_never_claims_success_or_restores_readiness() {
        let unhealthy = Arc::new(AtomicBool::new(false));
        let mut resource = Recoverable::new(&unhealthy);
        resource.unprobed = true;
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", resource).recovery_timeout(Duration::from_secs(1)));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        assert_eq!(health.recover("a").await.status, RecoveryStatus::Unprobed);
        assert_eq!(health.states()[0].state, LifecycleState::Unhealthy);
        assert!(!health.probe().await.unwrap()[0].available());
        assert!(running.shutdown().await.is_empty());
    }

    #[tokio::test]
    async fn unsupported_and_panicked_recovery_are_reported_without_handle_replacement() {
        let unhealthy = Arc::new(AtomicBool::new(false));
        let mut unsupported = Recoverable::new(&unhealthy);
        unsupported.unsupported = true;
        let mut panic_resource = Recoverable::new(&unhealthy);
        panic_resource.action = Action::Panic;
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", unsupported).recovery_timeout(Duration::from_secs(1)));
        graph.add(ResourceSpec::new("b", panic_resource).recovery_timeout(Duration::from_secs(1)));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        assert_eq!(
            health.recover("a").await.status,
            RecoveryStatus::Unsupported
        );
        assert_eq!(health.recover("b").await.status, RecoveryStatus::Panicked);
        assert_eq!(health.states()[1].reason, Some(LifecycleReason::Panicked));
        assert!(running.shutdown().await.is_empty());
    }

    struct ChangingHealth(Arc<AtomicUsize>);

    #[async_trait]
    impl Resource for ChangingHealth {
        type Handle = ();

        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            Ok(())
        }

        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            Ok(())
        }

        async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
            match self.0.load(Ordering::SeqCst) {
                0 => Err(ResourceError),
                1 => Ok(None),
                _ => Ok(Some(())),
            }
        }

        async fn recover(&self, _: Arc<()>) -> Result<RecoveryOutcome, ResourceError> {
            Err(ResourceError)
        }
    }

    #[tokio::test]
    async fn dependency_overlay_cannot_erase_local_health_failure() {
        let parent_healthy = Arc::new(AtomicBool::new(false));
        let child_health = Arc::new(AtomicUsize::new(0));
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", Recoverable::new(&parent_healthy)));
        graph.add(ResourceSpec::new("b", ChangingHealth(child_health.clone())).depends_on("a"));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        let failed = health.probe().await.unwrap();
        assert_eq!(failed[1].status, ProbeStatus::DependencyUnavailable);

        parent_healthy.store(true, Ordering::SeqCst);
        child_health.store(1, Ordering::SeqCst);
        let unverified = health.probe().await.unwrap();
        assert_eq!(unverified[1].status, ProbeStatus::Unhealthy);
        assert!(!unverified[1].available());

        child_health.store(2, Ordering::SeqCst);
        assert!(health
            .probe()
            .await
            .unwrap()
            .iter()
            .all(HealthReport::available));
        assert!(running.shutdown().await.is_empty());
    }

    #[tokio::test]
    async fn dependency_overlay_cannot_erase_failed_recovery_evidence() {
        let parent_healthy = Arc::new(AtomicBool::new(true));
        let child_health = Arc::new(AtomicUsize::new(1));
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", Recoverable::new(&parent_healthy)));
        graph.add(
            ResourceSpec::new("b", ChangingHealth(child_health.clone()))
                .depends_on("a")
                .recovery_timeout(Duration::from_secs(1)),
        );
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        assert_eq!(health.recover("b").await.status, RecoveryStatus::Failed);

        parent_healthy.store(false, Ordering::SeqCst);
        let failed = health.probe().await.unwrap();
        assert_eq!(failed[1].status, ProbeStatus::DependencyUnavailable);
        parent_healthy.store(true, Ordering::SeqCst);
        let unverified = health.probe().await.unwrap();
        assert_eq!(unverified[1].status, ProbeStatus::Unhealthy);
        assert!(!unverified[1].available());

        child_health.store(2, Ordering::SeqCst);
        assert!(health
            .probe()
            .await
            .unwrap()
            .iter()
            .all(HealthReport::available));
        assert!(running.shutdown().await.is_empty());
    }

    struct SlowAfterRecovery(Arc<AtomicBool>);
    #[async_trait]
    impl Resource for SlowAfterRecovery {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
            if self.0.load(Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            Ok(Some(()))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn recovery_cannot_succeed_after_later_probe_consumes_global_budget() {
        let recovered = Arc::new(AtomicBool::new(false));
        let mut graph = ResourceGraph::default();
        graph.add(
            ResourceSpec::new("a", Recoverable::new(&recovered))
                .recovery_timeout(Duration::from_secs(1)),
        );
        // Target succeeds early; a separate health chunk still consumes the
        // remaining attempt budget. The early result is not overall success.
        for name in ["b", "c", "d", "e"] {
            graph.add(ResourceSpec::new(
                name,
                SlowAfterRecovery(recovered.clone()),
            ));
        }
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        let began = Instant::now();
        assert_eq!(health.recover("a").await.status, RecoveryStatus::TimedOut);
        assert_eq!(began.elapsed(), Duration::from_secs(1));
        assert_eq!(health.states()[0].state, LifecycleState::Unhealthy);
        assert_eq!(health.states()[0].reason, Some(LifecycleReason::TimedOut));
        assert!(running.shutdown().await.is_empty());
    }
}
