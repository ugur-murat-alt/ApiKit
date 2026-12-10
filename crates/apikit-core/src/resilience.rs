//! Explicit, dependency-scoped resilience for awaited operations.
use crate::metrics::{
    Metrics, MetricsError, OperationKind, OperationMetrics, OperationObservation, OperationOutcome,
    ResilienceEvent,
};
use crate::{OperationContext, OperationError};
use rand::Rng;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::Semaphore, time::Instant};
use tokio_util::sync::CancellationToken;

const MAX_DEPENDENCIES: usize = 128;
const MAX_CAPACITY: usize = 65_536;
const MAX_TIMEOUT_MS: u64 = 3_600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResilienceError {
    #[error("invalid dependency policy")]
    InvalidPolicy,
    #[error("unknown dependency")]
    UnknownDependency,
    #[error("dependency capacity exhausted")]
    Capacity,
    #[error("dependency circuit open")]
    CircuitOpen,
    #[error("resilience manager closed")]
    Closed,
    #[error("dependency attempt timed out")]
    AttemptTimeout,
    #[error("transient dependency failure")]
    Transient,
    #[error("permanent dependency failure")]
    Permanent,
    #[error(transparent)]
    Operation(#[from] OperationError),
}

/// Application classifies failures; raw adapter errors are never stored or
/// formatted by this manager. Only transient failures qualify for retry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptError {
    Transient,
    Permanent,
}

/// Repeatable is an explicit application assertion, not inferred from HTTP
/// methods. Even a timeout can conceal a committed external side effect.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OperationMode {
    #[default]
    Once,
    Repeatable,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RetryPolicy {
    /// Includes the first attempt. At most eight attempts are allowed.
    pub max_attempts: u8,
    pub initial_backoff_ms: u64,
    pub max_backoff_ms: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 1,
            initial_backoff_ms: 50,
            max_backoff_ms: 1_000,
        }
    }
}

impl RetryPolicy {
    fn valid(&self) -> bool {
        (1..=8).contains(&self.max_attempts)
            && self.initial_backoff_ms > 0
            && self.initial_backoff_ms <= self.max_backoff_ms
            && self.max_backoff_ms <= MAX_TIMEOUT_MS
    }

    fn delay(&self, failed_attempt: u8) -> Duration {
        let cap = self
            .initial_backoff_ms
            .saturating_mul(1_u64 << (failed_attempt - 1))
            .min(self.max_backoff_ms);
        // Equal jitter: sample between half the exponential cap and the cap.
        // The thread-local RNG is dropped before any await.
        let lower = cap.div_ceil(2);
        Duration::from_millis(rand::thread_rng().gen_range(lower..=cap))
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CircuitPolicy {
    pub failure_threshold: u32,
    pub cooldown_ms: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DependencyPolicy {
    /// Bulkhead covers the entire logical operation, including retry backoff.
    pub max_in_flight: usize,
    pub attempt_timeout_ms: u64,
    pub retry: RetryPolicy,
    /// None disables breaker state transitions.
    pub circuit: Option<CircuitPolicy>,
}

impl Default for DependencyPolicy {
    fn default() -> Self {
        Self {
            max_in_flight: 16,
            attempt_timeout_ms: 1_000,
            retry: RetryPolicy::default(),
            circuit: None,
        }
    }
}

impl DependencyPolicy {
    pub fn validate(&self) -> Result<(), ResilienceError> {
        if !(1..=MAX_CAPACITY).contains(&self.max_in_flight)
            || !(1..=MAX_TIMEOUT_MS).contains(&self.attempt_timeout_ms)
            || !self.retry.valid()
            || self.circuit.as_ref().is_some_and(|policy| {
                !(1..=65_536).contains(&policy.failure_threshold)
                    || !(1..=MAX_TIMEOUT_MS).contains(&policy.cooldown_ms)
            })
        {
            return Err(ResilienceError::InvalidPolicy);
        }
        Ok(())
    }
}

pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

pub(crate) fn validate_policies(
    policies: &BTreeMap<String, DependencyPolicy>,
) -> Result<(), ResilienceError> {
    if policies.len() > MAX_DEPENDENCIES {
        return Err(ResilienceError::InvalidPolicy);
    }
    let mut capacity = 0_usize;
    for (name, policy) in policies {
        policy.validate()?;
        capacity = capacity.saturating_add(policy.max_in_flight);
        if !valid_name(name) || capacity > MAX_CAPACITY {
            return Err(ResilienceError::InvalidPolicy);
        }
    }
    Ok(())
}

#[derive(Clone)]
pub struct ResilienceManager {
    dependencies: Arc<BTreeMap<String, Dependency>>,
    closing: CancellationToken,
    metrics: Arc<BTreeMap<String, OperationMetrics>>,
}

struct Dependency {
    policy: DependencyPolicy,
    permits: Semaphore,
    circuit: Mutex<CircuitState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitStatus {
    Disabled,
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DependencySnapshot {
    pub circuit: CircuitStatus,
    pub available_permits: usize,
    pub closed: bool,
}

#[derive(Clone, Copy)]
enum Phase {
    Closed { failures: u32 },
    Open { until: Instant },
    HalfOpen,
}

struct CircuitState {
    phase: Phase,
    generation: u64,
}

impl CircuitState {
    fn transition(&mut self, phase: Phase) {
        self.generation = self.generation.wrapping_add(1);
        self.phase = phase;
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Success,
    Failure,
    Neutral,
}

impl Dependency {
    fn state(&self) -> MutexGuard<'_, CircuitState> {
        // The critical sections contain no user code, awaits or fallible I/O.
        self.circuit
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    fn admit(&self) -> Result<CircuitLease<'_>, ResilienceError> {
        if self.policy.circuit.is_none() {
            return Ok(CircuitLease {
                dependency: self,
                generation: 0,
                active: false,
            });
        }
        let mut state = self.state();
        match state.phase {
            Phase::Closed { .. } => {}
            Phase::Open { until } if Instant::now() >= until => {
                state.transition(Phase::HalfOpen);
            }
            Phase::Open { .. } | Phase::HalfOpen => {
                return Err(ResilienceError::CircuitOpen);
            }
        }
        Ok(CircuitLease {
            dependency: self,
            generation: state.generation,
            active: true,
        })
    }

    fn complete(&self, generation: u64, outcome: Outcome) {
        let Some(policy) = &self.policy.circuit else {
            return;
        };
        let mut state = self.state();
        // Results from attempts admitted before a transition cannot reset a
        // newer circuit generation, including a successful half-open probe.
        if state.generation != generation {
            return;
        }
        let open = || Phase::Open {
            until: Instant::now() + Duration::from_millis(policy.cooldown_ms),
        };
        match (state.phase, outcome) {
            (Phase::Closed { .. }, Outcome::Success) => {
                state.phase = Phase::Closed { failures: 0 };
            }
            (Phase::Closed { failures }, Outcome::Failure) => {
                let failures = failures.saturating_add(1);
                if failures >= policy.failure_threshold {
                    state.transition(open());
                } else {
                    state.phase = Phase::Closed { failures };
                }
            }
            (Phase::HalfOpen, Outcome::Success) => {
                state.transition(Phase::Closed { failures: 0 });
            }
            (Phase::HalfOpen, _) => state.transition(open()),
            _ => {}
        }
    }
}

/// Dropping a probe without positive evidence reopens it for one cooldown.
/// Closed-circuit cancellation is neutral and never increments failures.
struct CircuitLease<'a> {
    dependency: &'a Dependency,
    generation: u64,
    active: bool,
}

impl CircuitLease<'_> {
    fn finish(mut self, outcome: Outcome) {
        if self.active {
            self.active = false;
            self.dependency.complete(self.generation, outcome);
        }
    }
}

impl Drop for CircuitLease<'_> {
    fn drop(&mut self) {
        if self.active {
            self.dependency.complete(self.generation, Outcome::Neutral);
        }
    }
}

impl ResilienceManager {
    pub fn new(policies: BTreeMap<String, DependencyPolicy>) -> Result<Self, ResilienceError> {
        validate_policies(&policies)?;
        let dependencies = policies
            .into_iter()
            .map(|(name, policy)| {
                let dependency = Dependency {
                    permits: Semaphore::new(policy.max_in_flight),
                    policy,
                    circuit: Mutex::new(CircuitState {
                        phase: Phase::Closed { failures: 0 },
                        generation: 0,
                    }),
                };
                (name, dependency)
            })
            .collect();
        Ok(Self {
            dependencies: Arc::new(dependencies),
            closing: CancellationToken::new(),
            metrics: Arc::new(BTreeMap::new()),
        })
    }

    /// Bind the finite configured dependency catalog before sharing the manager.
    /// No request values become labels and no sampler or worker is installed.
    pub fn with_metrics(mut self, metrics: &Metrics) -> Result<Self, MetricsError> {
        self.metrics = Arc::new(
            self.dependencies
                .keys()
                .map(|name| {
                    metrics
                        .operation(OperationKind::Resilience, name)
                        .map(|metric| (name.clone(), metric))
                })
                .collect::<Result<_, _>>()?,
        );
        for name in self.dependencies.keys() {
            self.sample(name);
        }
        Ok(self)
    }

    fn record(&self, name: &str, event: ResilienceEvent) {
        if let Some(metrics) = self.metrics.get(name) {
            let _ = metrics.record_resilience(event);
        }
    }

    fn sample(&self, name: &str) {
        let Some(metrics) = self.metrics.get(name) else {
            return;
        };
        if let (Some(dependency), Ok(sample)) = (self.dependencies.get(name), self.snapshot(name)) {
            let _ =
                metrics.record_dependency_snapshot(sample, dependency.policy.max_in_flight as u64);
        }
    }

    /// Shared clones close together; in-flight awaited operations observe it.
    /// The owner is still responsible for awaiting its tasks before driver stop.
    pub fn close(&self) {
        self.closing.cancel();
        for name in self.metrics.keys() {
            self.sample(name);
        }
    }

    /// Close admission, cancel active work and await release of every lease.
    /// Cancellation of the drain leaves the manager closed. The resource
    /// lifecycle or caller must bound this wait and own the operation tasks.
    pub async fn close_and_drain(&self) {
        self.close();
        for dependency in self.dependencies.values() {
            let _permits = dependency
                .permits
                .acquire_many(dependency.policy.max_in_flight as u32)
                .await
                .expect("manager semaphore is never closed");
        }
    }

    pub fn snapshot(&self, name: &str) -> Result<DependencySnapshot, ResilienceError> {
        let dependency = self
            .dependencies
            .get(name)
            .ok_or(ResilienceError::UnknownDependency)?;
        let circuit = if dependency.policy.circuit.is_none() {
            CircuitStatus::Disabled
        } else {
            match dependency.state().phase {
                Phase::Closed { .. } => CircuitStatus::Closed,
                Phase::Open { .. } => CircuitStatus::Open,
                Phase::HalfOpen => CircuitStatus::HalfOpen,
            }
        };
        Ok(DependencySnapshot {
            circuit,
            available_permits: dependency.permits.available_permits(),
            closed: self.closing.is_cancelled(),
        })
    }

    async fn within<T>(
        &self,
        context: &OperationContext,
        future: impl Future<Output = T>,
    ) -> Result<T, ResilienceError> {
        if self.closing.is_cancelled() {
            return Err(ResilienceError::Closed);
        }
        tokio::select! {
            biased;
            _ = self.closing.cancelled() => Err(ResilienceError::Closed),
            result = context.run(future) => {
                if self.closing.is_cancelled() {
                    return Err(ResilienceError::Closed);
                }
                Ok(result?)
            }
        }
    }

    /// No admission queue, detached task, implicit replay or new deadline.
    /// The factory is invoked only after admission and must be nonblocking.
    pub async fn execute<T, F, Fut>(
        &self,
        name: &str,
        context: &OperationContext,
        mode: OperationMode,
        mut operation: F,
    ) -> Result<T, ResilienceError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, AttemptError>>,
    {
        let observation = DependencyObservation {
            manager: self,
            name,
            operation: self.metrics.get(name).map(OperationMetrics::start),
        };
        let result = async {
            context.check()?;
            if self.closing.is_cancelled() {
                return Err(ResilienceError::Closed);
            }
            let dependency = self
                .dependencies
                .get(name)
                .ok_or(ResilienceError::UnknownDependency)?;
            let _permit = dependency.permits.try_acquire().map_err(|_| {
                self.record(name, ResilienceEvent::BulkheadRejected);
                ResilienceError::Capacity
            })?;
            self.sample(name);
            let attempts = match mode {
                OperationMode::Once => 1,
                OperationMode::Repeatable => dependency.policy.retry.max_attempts,
            };
            for attempt in 1..=attempts {
                context.check()?;
                if self.closing.is_cancelled() {
                    return Err(ResilienceError::Closed);
                }
                let lease = dependency.admit().inspect_err(|error| {
                    if *error == ResilienceError::CircuitOpen {
                        self.record(name, ResilienceEvent::CircuitRejected);
                    }
                })?;
                self.sample(name);
                if attempt > 1 {
                    self.record(name, ResilienceEvent::Retry);
                }
                self.record(name, ResilienceEvent::Attempt);
                let attempt_deadline =
                    Instant::now() + Duration::from_millis(dependency.policy.attempt_timeout_ms);
                // Parent expiry is neutral, whereas a strictly shorter attempt
                // timeout is a transient dependency failure.
                let error = match self
                    .within(context, async {
                        if attempt_deadline < context.deadline() {
                            context
                                .child(attempt_deadline)
                                .run(async { operation().await })
                                .await
                                .map_err(|error| match error {
                                    OperationError::Deadline => ResilienceError::AttemptTimeout,
                                    OperationError::Cancelled => ResilienceError::Operation(error),
                                })
                        } else {
                            Ok(operation().await)
                        }
                    })
                    .await?
                {
                    Ok(Ok(value)) => {
                        lease.finish(Outcome::Success);
                        return Ok(value);
                    }
                    Ok(Err(AttemptError::Permanent)) => {
                        lease.finish(Outcome::Neutral);
                        return Err(ResilienceError::Permanent);
                    }
                    Ok(Err(AttemptError::Transient)) => ResilienceError::Transient,
                    Err(error) => error,
                };
                if matches!(error, ResilienceError::Operation(_)) {
                    return Err(error);
                }
                if error == ResilienceError::AttemptTimeout {
                    self.record(name, ResilienceEvent::AttemptTimeout);
                }
                lease.finish(Outcome::Failure);
                self.sample(name);
                if attempt == attempts {
                    return Err(error);
                }
                let delay = dependency.policy.retry.delay(attempt);
                self.within(context, tokio::time::sleep(delay)).await?;
            }
            unreachable!("validated retry policy has at least one attempt")
        }
        .await;
        observation.finish(&result);
        result
    }
}

/// Snapshot after the admitted operation releases its native lease, including
/// cancellation/drop. The existing observation owns active accounting.
struct DependencyObservation<'a> {
    manager: &'a ResilienceManager,
    name: &'a str,
    operation: Option<OperationObservation>,
}

impl DependencyObservation<'_> {
    fn finish<T>(mut self, result: &Result<T, ResilienceError>) {
        if let Some(operation) = self.operation.take() {
            operation.finish(match result {
                Ok(_) => OperationOutcome::Success,
                Err(ResilienceError::Operation(OperationError::Cancelled))
                | Err(ResilienceError::Closed) => OperationOutcome::Cancelled,
                Err(ResilienceError::Operation(OperationError::Deadline))
                | Err(ResilienceError::AttemptTimeout) => OperationOutcome::Deadline,
                Err(ResilienceError::Capacity | ResilienceError::CircuitOpen) => {
                    OperationOutcome::Rejected
                }
                Err(_) => OperationOutcome::Failure,
            });
        }
    }
}

impl Drop for DependencyObservation<'_> {
    fn drop(&mut self) {
        self.manager.sample(self.name);
    }
}

/// Optional resource-graph adapter. Register with depends_on for each driver
/// that must outlive this manager. This adapter starts no background tasks.
pub struct ResilienceResource {
    policies: BTreeMap<String, DependencyPolicy>,
    metrics: Option<Metrics>,
}

impl ResilienceResource {
    pub fn new(policies: BTreeMap<String, DependencyPolicy>) -> Result<Self, ResilienceError> {
        validate_policies(&policies)?;
        Ok(Self {
            policies,
            metrics: None,
        })
    }

    /// Reserve deployment-time series before resource I/O. The started manager
    /// reuses these same handles rather than creating another metric catalog.
    pub fn with_metrics(mut self, metrics: &Metrics) -> Result<Self, MetricsError> {
        for name in self.policies.keys() {
            metrics.operation(OperationKind::Resilience, name)?;
        }
        self.metrics = Some(metrics.clone());
        Ok(self)
    }
}

#[async_trait::async_trait]
impl crate::Resource for ResilienceResource {
    type Handle = ResilienceManager;

    async fn start(
        &self,
        _dependencies: &crate::Registry,
    ) -> Result<Self::Handle, crate::ResourceError> {
        let manager =
            ResilienceManager::new(self.policies.clone()).map_err(|_| crate::ResourceError)?;
        match &self.metrics {
            Some(metrics) => manager
                .with_metrics(metrics)
                .map_err(|_| crate::ResourceError),
            None => Ok(manager),
        }
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), crate::ResourceError> {
        handle.close_and_drain().await;
        Ok(())
    }
}
