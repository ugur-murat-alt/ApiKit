//! Bounded operation metrics shared by transports and dependency adapters.
//!
//! Register a finite deployment-time catalog, then retain the returned handles.
//! Never derive names from request values, identities, SQL text, URLs or secrets.
//! Recording uses no I/O, background task or event queue. Snapshots are cumulative
//! since registry creation; rates over an interval belong to the consumer.
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fmt,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::Duration,
};
use tokio::time::Instant;

pub const MAX_METRIC_SERIES: usize = 4_096;
pub const MAX_METRIC_NAME_BYTES: usize = 256;
/// Finite bounds in seconds; one extra overflow bucket is always retained.
pub const LATENCY_BUCKETS_SECONDS: [f64; 14] = [
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
];
const BUCKET_COUNT: usize = LATENCY_BUCKETS_SECONDS.len() + 1;
static NEXT_SAMPLE_REVISION: AtomicU64 = AtomicU64::new(1);

/// Internal ordering metadata, never a metric label. Revisions are allocated
/// under each series' sample lock, before callbacks run outside that lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct SampleRevision(u64);
impl SampleRevision {
    fn next() -> Result<Self, MetricsError> {
        NEXT_SAMPLE_REVISION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map(Self)
            .map_err(|_| MetricsError::RevisionExhausted)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationKind {
    Inbound,
    Outbound,
    OutboundAttempt,
    Sql,
    Cache,
    Resilience,
    Resource,
    Authentication,
    RateLimit,
    Idempotency,
    Live,
}
impl OperationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Inbound => "inbound",
            Self::Outbound => "outbound",
            Self::OutboundAttempt => "outbound_attempt",
            Self::Sql => "sql",
            Self::Cache => "cache",
            Self::Resilience => "resilience",
            Self::Resource => "resource",
            Self::Authentication => "authentication",
            Self::RateLimit => "rate_limit",
            Self::Idempotency => "idempotency",
            Self::Live => "live",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(usize)]
pub enum OperationOutcome {
    Success,
    ClientError,
    ServerError,
    Cancelled,
    Deadline,
    Rejected,
    Failure,
}
impl OperationOutcome {
    pub const ALL: [Self; 7] = [
        Self::Success,
        Self::ClientError,
        Self::ServerError,
        Self::Cancelled,
        Self::Deadline,
        Self::Rejected,
        Self::Failure,
    ];
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::ClientError => "client_error",
            Self::ServerError => "server_error",
            Self::Cancelled => "cancelled",
            Self::Deadline => "deadline",
            Self::Rejected => "rejected",
            Self::Failure => "failure",
        }
    }
    /// Availability errors exclude expected client errors and abandoned calls.
    pub const fn is_error(self) -> bool {
        matches!(
            self,
            Self::ServerError | Self::Deadline | Self::Rejected | Self::Failure
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(usize)]
pub enum CacheEvent {
    Hit,
    Miss,
    Stored,
    Invalidated,
    LoadFailure,
    CapacityRejected,
}
impl CacheEvent {
    pub const ALL: [Self; 6] = [
        Self::Hit,
        Self::Miss,
        Self::Stored,
        Self::Invalidated,
        Self::LoadFailure,
        Self::CapacityRejected,
    ];
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Miss => "miss",
            Self::Stored => "stored",
            Self::Invalidated => "invalidated",
            Self::LoadFailure => "load_failure",
            Self::CapacityRejected => "capacity_rejected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(usize)]
pub enum ResilienceEvent {
    Attempt,
    Retry,
    CircuitRejected,
    BulkheadRejected,
    AttemptTimeout,
}
impl ResilienceEvent {
    pub const ALL: [Self; 5] = [
        Self::Attempt,
        Self::Retry,
        Self::CircuitRejected,
        Self::BulkheadRejected,
        Self::AttemptTimeout,
    ];
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attempt => "attempt",
            Self::Retry => "retry",
            Self::CircuitRejected => "circuit_rejected",
            Self::BulkheadRejected => "bulkhead_rejected",
            Self::AttemptTimeout => "attempt_timeout",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum ResourceMetricState {
    Registered,
    Starting,
    Ready,
    Degraded,
    Failed,
    Stopping,
    Stopped,
    Unhealthy,
    DependencyUnavailable,
    Recovering,
    StopFailed,
}
impl ResourceMetricState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::Starting => "starting",
            Self::Ready => "ready",
            Self::Degraded => "degraded",
            Self::Failed => "failed",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Unhealthy => "unhealthy",
            Self::DependencyUnavailable => "dependency_unavailable",
            Self::Recovering => "recovering",
            Self::StopFailed => "stop_failed",
        }
    }
}

/// A point-in-time native pool sample. No automatic polling is installed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PoolSample {
    pub capacity: u64,
    pub connections: u64,
    pub idle: u64,
    /// None means the native driver does not expose waiters; never invent zero.
    pub waiting: Option<u64>,
}
impl PoolSample {
    pub fn validate(self) -> Result<Self, MetricsError> {
        if self.idle > self.connections || self.connections > self.capacity {
            return Err(MetricsError::InvalidSample);
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ResilienceSample {
    pub capacity: u64,
    pub available: u64,
    pub circuit: CircuitMetricState,
    pub closed: bool,
}
impl ResilienceSample {
    pub fn validate(self) -> Result<Self, MetricsError> {
        if self.available > self.capacity {
            return Err(MetricsError::InvalidSample);
        }
        Ok(self)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum CircuitMetricState {
    Disabled,
    Closed,
    Open,
    HalfOpen,
}

/// Why a follower of a live stream ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[repr(usize)]
pub enum LiveEnd {
    /// The client asked for it.
    Client,
    /// The connection ended.
    Disconnected,
    /// It was too slow for the events the stream keeps.
    Behind,
    /// An event could not be encoded or joined.
    Lost,
    /// The application closed the stream or revoked the subscription.
    Application,
    Shutdown,
}
impl LiveEnd {
    pub const ALL: [Self; 6] = [
        Self::Client,
        Self::Disconnected,
        Self::Behind,
        Self::Lost,
        Self::Application,
        Self::Shutdown,
    ];
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Disconnected => "disconnected",
            Self::Behind => "behind",
            Self::Lost => "lost",
            Self::Application => "application",
            Self::Shutdown => "shutdown",
        }
    }
}

/// The state of all live streams of one name. No automatic polling is installed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LiveSample {
    pub feeds: u64,
    pub receivers: u64,
    pub kept_events: u64,
    pub kept_bytes: u64,
    /// What the slowest follower has not been sent yet.
    pub pending_events: u64,
    pub pending_bytes: u64,
    /// Cumulative, as everything below.
    pub published: u64,
    /// Events handed to connections, counted per follower.
    pub delivered: u64,
    /// Events a slow follower did not get on their own, because a later one
    /// replaced them or they were joined.
    pub skipped: u64,
    /// Indexed by [`LiveEnd`].
    pub ended: [u64; LiveEnd::ALL.len()],
}

impl From<crate::LifecycleState> for ResourceMetricState {
    fn from(value: crate::LifecycleState) -> Self {
        match value {
            crate::LifecycleState::Registered => Self::Registered,
            crate::LifecycleState::Starting => Self::Starting,
            crate::LifecycleState::Ready => Self::Ready,
            crate::LifecycleState::Failed => Self::Failed,
            crate::LifecycleState::Unhealthy => Self::Unhealthy,
            crate::LifecycleState::DependencyUnavailable => Self::DependencyUnavailable,
            crate::LifecycleState::Recovering => Self::Recovering,
            crate::LifecycleState::Stopping => Self::Stopping,
            crate::LifecycleState::Stopped => Self::Stopped,
            crate::LifecycleState::StopFailed => Self::StopFailed,
        }
    }
}
impl From<crate::resilience::CircuitStatus> for CircuitMetricState {
    fn from(value: crate::resilience::CircuitStatus) -> Self {
        match value {
            crate::resilience::CircuitStatus::Disabled => Self::Disabled,
            crate::resilience::CircuitStatus::Closed => Self::Closed,
            crate::resilience::CircuitStatus::Open => Self::Open,
            crate::resilience::CircuitStatus::HalfOpen => Self::HalfOpen,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum MetricsError {
    #[error("invalid metric catalog capacity")]
    InvalidCapacity,
    #[error("invalid metric name")]
    InvalidName,
    #[error("metric catalog capacity exhausted")]
    Capacity,
    #[error("metric sample does not match its operation kind")]
    WrongKind,
    #[error("invalid metric sample")]
    InvalidSample,
    #[error("metric sample revision space exhausted")]
    RevisionExhausted,
}

/// Only fixed categories and validated catalog names reach a sink. Implementors
/// must be synchronous and nonblocking. They must not retain an unbounded queue.
/// Sink failures and unwinding panics are isolated and counted by the registry.
pub trait MetricsSink: Send + Sync + 'static {
    fn record(
        &self,
        kind: OperationKind,
        name: &str,
        event: MetricEvent,
    ) -> Result<(), MetricSinkError>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("metric sink unavailable")]
pub struct MetricSinkError;

#[derive(Clone, Copy, Debug)]
pub enum MetricEvent {
    Started,
    Finished {
        duration: Duration,
        outcome: OperationOutcome,
    },
    Pool {
        sample: PoolSample,
        revision: SampleRevision,
    },
    Cache(CacheEvent),
    Resilience(ResilienceEvent),
    ResilienceState {
        sample: ResilienceSample,
        revision: SampleRevision,
    },
    ResourceState {
        state: ResourceMetricState,
        changed: bool,
        revision: SampleRevision,
    },
    Live {
        sample: LiveSample,
        /// The cumulative members since the previous sample.
        added: LiveSample,
        revision: SampleRevision,
    },
}

#[derive(Clone)]
pub struct Metrics {
    inner: Arc<MetricsInner>,
}
struct MetricsInner {
    capacity: usize,
    series: Mutex<BTreeMap<(OperationKind, String), Arc<Series>>>,
    sink: Option<Arc<dyn MetricsSink>>,
    sink_failures: Arc<AtomicU64>,
}
impl fmt::Debug for Metrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Metrics")
            .field("capacity", &self.inner.capacity)
            .finish_non_exhaustive()
    }
}
impl Metrics {
    pub fn new(max_series: usize) -> Result<Self, MetricsError> {
        Self::create(max_series, None)
    }
    pub fn with_sink(max_series: usize, sink: Arc<dyn MetricsSink>) -> Result<Self, MetricsError> {
        Self::create(max_series, Some(sink))
    }
    fn create(capacity: usize, sink: Option<Arc<dyn MetricsSink>>) -> Result<Self, MetricsError> {
        if !(1..=MAX_METRIC_SERIES).contains(&capacity) {
            return Err(MetricsError::InvalidCapacity);
        }
        Ok(Self {
            inner: Arc::new(MetricsInner {
                capacity,
                series: Mutex::new(BTreeMap::new()),
                sink,
                sink_failures: Arc::new(AtomicU64::new(0)),
            }),
        })
    }
    /// Idempotent registration of a deployment-time name. Registration must not
    /// happen on request data; a full catalog rejects new names without eviction.
    pub fn operation(
        &self,
        kind: OperationKind,
        name: &str,
    ) -> Result<OperationMetrics, MetricsError> {
        if name.is_empty()
            || name.len() > MAX_METRIC_NAME_BYTES
            || !name.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(
                        byte,
                        b'_' | b'-' | b'.' | b'/' | b'{' | b'}' | b':' | b'*' | b' '
                    )
            })
        {
            return Err(MetricsError::InvalidName);
        }
        let mut catalog = lock(&self.inner.series);
        let key = (kind, name.to_owned());
        if let Some(series) = catalog.get(&key) {
            return Ok(OperationMetrics {
                series: series.clone(),
            });
        }
        if catalog.len() >= self.inner.capacity {
            return Err(MetricsError::Capacity);
        }
        let series = Arc::new(Series {
            kind,
            name: name.into(),
            state: Mutex::new(SeriesState::default()),
            sink: self.inner.sink.clone(),
            sink_failures: self.inner.sink_failures.clone(),
        });
        catalog.insert(key, series.clone());
        Ok(OperationMetrics { series })
    }
    /// Each series is internally coherent. Different series may reflect slightly
    /// different instants; there is no global stop-the-world sampling lock.
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            operations: lock(&self.inner.series)
                .values()
                .map(|series| series.snapshot())
                .collect(),
            sink_failures: self.inner.sink_failures.load(Ordering::Relaxed),
        }
    }
}

struct Series {
    kind: OperationKind,
    name: Arc<str>,
    state: Mutex<SeriesState>,
    sink: Option<Arc<dyn MetricsSink>>,
    sink_failures: Arc<AtomicU64>,
}
#[derive(Default)]
struct SeriesState {
    started: u64,
    active: u64,
    outcomes: [u64; OperationOutcome::ALL.len()],
    buckets: [u64; BUCKET_COUNT],
    sum_seconds: f64,
    max_seconds: f64,
    pool: Option<PoolSample>,
    cache: [u64; CacheEvent::ALL.len()],
    resilience: [u64; ResilienceEvent::ALL.len()],
    resilience_state: Option<ResilienceSample>,
    resource_state: Option<ResourceMetricState>,
    resource_transitions: u64,
    live: Option<LiveSample>,
}
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}
impl Series {
    fn emit(&self, event: MetricEvent) {
        if let Some(sink) = &self.sink {
            if !matches!(
                catch_unwind(AssertUnwindSafe(
                    || sink.record(self.kind, &self.name, event)
                )),
                Ok(Ok(()))
            ) {
                let _ =
                    self.sink_failures
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                            Some(value.saturating_add(1))
                        });
            }
        }
    }
    fn complete(&self, duration: Duration, outcome: OperationOutcome) {
        let seconds = duration.as_secs_f64();
        {
            let mut state = lock(&self.state);
            state.active = state.active.saturating_sub(1);
            state.outcomes[outcome as usize] = state.outcomes[outcome as usize].saturating_add(1);
            let bucket = LATENCY_BUCKETS_SECONDS
                .iter()
                .position(|bound| seconds <= *bound)
                .unwrap_or(LATENCY_BUCKETS_SECONDS.len());
            state.buckets[bucket] = state.buckets[bucket].saturating_add(1);
            state.sum_seconds = (state.sum_seconds + seconds).min(f64::MAX);
            state.max_seconds = state.max_seconds.max(seconds);
        }
        self.emit(MetricEvent::Finished { duration, outcome });
    }
    fn snapshot(&self) -> OperationSnapshot {
        let state = lock(&self.state);
        let completed = state
            .outcomes
            .iter()
            .fold(0_u64, |sum, count| sum.saturating_add(*count));
        let errors = OperationOutcome::ALL
            .iter()
            .filter(|outcome| outcome.is_error())
            .fold(0_u64, |sum, outcome| {
                sum.saturating_add(state.outcomes[*outcome as usize])
            });
        let mut cumulative = 0_u64;
        let cumulative_buckets = state
            .buckets
            .iter()
            .map(|count| {
                cumulative = cumulative.saturating_add(*count);
                cumulative
            })
            .collect();
        OperationSnapshot {
            kind: self.kind,
            name: self.name.to_string(),
            started: state.started,
            active: state.active,
            completed,
            errors,
            outcomes: state.outcomes,
            latency: LatencyHistogram {
                bounds_seconds: LATENCY_BUCKETS_SECONDS.to_vec(),
                cumulative_buckets,
                count: completed,
                sum_seconds: state.sum_seconds,
                max_seconds: state.max_seconds,
            },
            pool: state.pool,
            cache_events: state.cache,
            resilience_events: state.resilience,
            resilience_state: state.resilience_state,
            resource_state: state.resource_state,
            resource_transitions: state.resource_transitions,
            live: state.live,
        }
    }
}

#[derive(Clone)]
pub struct OperationMetrics {
    series: Arc<Series>,
}
impl fmt::Debug for OperationMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OperationMetrics")
            .field("kind", &self.series.kind)
            .field("name", &self.series.name)
            .finish()
    }
}
impl OperationMetrics {
    pub fn kind(&self) -> OperationKind {
        self.series.kind
    }
    pub fn name(&self) -> &str {
        &self.series.name
    }
    pub fn start(&self) -> OperationObservation {
        let started = Instant::now();
        {
            let mut state = lock(&self.series.state);
            state.started = state.started.saturating_add(1);
            state.active = state.active.saturating_add(1);
        }
        self.series.emit(MetricEvent::Started);
        OperationObservation {
            metrics: self.clone(),
            started,
            finished: false,
        }
    }
    pub fn snapshot(&self) -> OperationSnapshot {
        self.series.snapshot()
    }
    pub fn record_pool(&self, sample: PoolSample) -> Result<(), MetricsError> {
        self.require_kind(OperationKind::Sql)?;
        let sample = sample.validate()?;
        let revision = {
            let mut state = lock(&self.series.state);
            let revision = SampleRevision::next()?;
            state.pool = Some(sample);
            revision
        };
        self.series.emit(MetricEvent::Pool { sample, revision });
        Ok(())
    }
    pub fn record_cache(&self, event: CacheEvent) -> Result<(), MetricsError> {
        self.require_kind(OperationKind::Cache)?;
        {
            let mut state = lock(&self.series.state);
            state.cache[event as usize] = state.cache[event as usize].saturating_add(1);
        }
        self.series.emit(MetricEvent::Cache(event));
        Ok(())
    }
    pub fn record_resilience(&self, event: ResilienceEvent) -> Result<(), MetricsError> {
        self.require_kind(OperationKind::Resilience)?;
        {
            let mut state = lock(&self.series.state);
            state.resilience[event as usize] = state.resilience[event as usize].saturating_add(1);
        }
        self.series.emit(MetricEvent::Resilience(event));
        Ok(())
    }
    pub fn record_resilience_state(&self, sample: ResilienceSample) -> Result<(), MetricsError> {
        self.require_kind(OperationKind::Resilience)?;
        let sample = sample.validate()?;
        let revision = {
            let mut state = lock(&self.series.state);
            let revision = SampleRevision::next()?;
            state.resilience_state = Some(sample);
            revision
        };
        self.series
            .emit(MetricEvent::ResilienceState { sample, revision });
        Ok(())
    }
    /// Translate a caller-obtained native resilience snapshot without installing
    /// a sampler, changing the manager or recording request-specific labels.
    pub fn record_dependency_snapshot(
        &self,
        sample: crate::resilience::DependencySnapshot,
        capacity: u64,
    ) -> Result<(), MetricsError> {
        self.record_resilience_state(ResilienceSample {
            capacity,
            available: sample.available_permits as u64,
            circuit: sample.circuit.into(),
            closed: sample.closed,
        })
    }
    pub fn record_lifecycle_state(&self, state: crate::LifecycleState) -> Result<(), MetricsError> {
        self.record_resource_state(state.into())
    }
    /// Repeated samples of the same state are not counted as transitions. The
    /// first observation establishes a baseline; only later changes increment.
    pub fn record_resource_state(&self, value: ResourceMetricState) -> Result<(), MetricsError> {
        self.require_kind(OperationKind::Resource)?;
        let (changed, revision) = {
            let mut state = lock(&self.series.state);
            let revision = SampleRevision::next()?;
            let changed = state
                .resource_state
                .is_some_and(|previous| previous != value);
            if changed {
                state.resource_transitions = state.resource_transitions.saturating_add(1);
            }
            state.resource_state = Some(value);
            (changed, revision)
        };
        self.series.emit(MetricEvent::ResourceState {
            state: value,
            changed,
            revision,
        });
        Ok(())
    }
    /// Cumulative members must not decrease between samples of one source.
    pub fn record_live(&self, sample: LiveSample) -> Result<(), MetricsError> {
        self.require_kind(OperationKind::Live)?;
        let (added, revision) = {
            let mut state = lock(&self.series.state);
            let revision = SampleRevision::next()?;
            let before = state.live.replace(sample).unwrap_or_default();
            let added = LiveSample {
                published: sample.published.saturating_sub(before.published),
                delivered: sample.delivered.saturating_sub(before.delivered),
                skipped: sample.skipped.saturating_sub(before.skipped),
                ended: std::array::from_fn(|index| {
                    sample.ended[index].saturating_sub(before.ended[index])
                }),
                ..LiveSample::default()
            };
            (added, revision)
        };
        self.series.emit(MetricEvent::Live {
            sample,
            added,
            revision,
        });
        Ok(())
    }
    fn require_kind(&self, kind: OperationKind) -> Result<(), MetricsError> {
        if self.series.kind == kind {
            Ok(())
        } else {
            Err(MetricsError::WrongKind)
        }
    }
}

/// Holds one active operation. Completion or unwinding/cancellation decrements
/// it exactly once. Timing ends where the caller completes the guard; HTTP
/// callers should document whether that means headers or an entire body.
#[must_use = "keep the observation until the operation completes"]
pub struct OperationObservation {
    metrics: OperationMetrics,
    started: Instant,
    finished: bool,
}
impl OperationObservation {
    pub fn finish(mut self, outcome: OperationOutcome) {
        self.finished = true;
        self.metrics
            .series
            .complete(self.started.elapsed(), outcome);
    }
}
impl Drop for OperationObservation {
    fn drop(&mut self) {
        if !self.finished {
            self.finished = true;
            self.metrics
                .series
                .complete(self.started.elapsed(), OperationOutcome::Cancelled);
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MetricsSnapshot {
    pub operations: Vec<OperationSnapshot>,
    pub sink_failures: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct OperationSnapshot {
    pub kind: OperationKind,
    pub name: String,
    pub started: u64,
    pub active: u64,
    pub completed: u64,
    pub errors: u64,
    /// Indexed by OperationOutcome, in OperationOutcome::ALL order.
    pub outcomes: [u64; OperationOutcome::ALL.len()],
    pub latency: LatencyHistogram,
    pub pool: Option<PoolSample>,
    pub cache_events: [u64; CacheEvent::ALL.len()],
    pub resilience_events: [u64; ResilienceEvent::ALL.len()],
    pub resilience_state: Option<ResilienceSample>,
    pub resource_state: Option<ResourceMetricState>,
    pub resource_transitions: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<LiveSample>,
}
impl OperationSnapshot {
    pub fn outcome_count(&self, outcome: OperationOutcome) -> u64 {
        self.outcomes[outcome as usize]
    }
    /// Cumulative availability-error fraction. Client errors and cancellation
    /// are separate counters and intentionally excluded from the numerator.
    pub fn error_ratio(&self) -> Option<f64> {
        (self.completed > 0).then(|| self.errors as f64 / self.completed as f64)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct LatencyHistogram {
    pub bounds_seconds: Vec<f64>,
    /// Includes the final +Inf bucket, which must equal count.
    pub cumulative_buckets: Vec<u64>,
    pub count: u64,
    pub sum_seconds: f64,
    pub max_seconds: f64,
}
impl LatencyHistogram {
    /// Bucket upper-bound estimate of the requested sample quantile (0..=1).
    /// Uses nearest rank, without interpolating samples. The observed maximum
    /// caps finite buckets and bounds the +Inf bucket. This is cumulative, not
    /// a sliding window, and is not an exact percentile. Empty/invalid -> None.
    pub fn quantile_upper_bound(&self, quantile: f64) -> Option<f64> {
        if self.count == 0 || !quantile.is_finite() || !(0.0..=1.0).contains(&quantile) {
            return None;
        }
        let rank = ((self.count as f64 * quantile).ceil() as u64).max(1);
        let bucket = self
            .cumulative_buckets
            .iter()
            .position(|count| *count >= rank)?;
        Some(
            self.bounds_seconds
                .get(bucket)
                .copied()
                .unwrap_or(self.max_seconds)
                .min(self.max_seconds),
        )
    }
    pub fn percentiles(&self) -> LatencyPercentiles {
        LatencyPercentiles {
            p50_seconds: self.quantile_upper_bound(0.50),
            p95_seconds: self.quantile_upper_bound(0.95),
            p99_seconds: self.quantile_upper_bound(0.99),
        }
    }
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct LatencyPercentiles {
    pub p50_seconds: Option<f64>,
    pub p95_seconds: Option<f64>,
    pub p99_seconds: Option<f64>,
}
