//! Optional, volatile background jobs owned by the application's TaskSupervisor.
//!
//! Queue admission is not a durable receipt. Restart loses pending work and
//! retained results. Explicit repeatability permits another attempt after an
//! uncertain timeout; handlers must make their external effects idempotent.

pub mod storage;

use crate::AppTasks;
use apikit_core::{
    metrics::{Metrics, OperationKind},
    resilience::{
        AttemptError, DependencyPolicy, OperationMode, ResilienceError, ResilienceManager,
        RetryPolicy,
    },
    CancellationToken, OperationContext, OperationError, Registry,
};
use futures_util::FutureExt;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    any::{type_name, TypeId},
    collections::{BTreeMap, VecDeque},
    fmt,
    future::Future,
    io::{self, Write},
    marker::PhantomData,
    panic::{catch_unwind, AssertUnwindSafe},
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

const MAX_DEFINITIONS: usize = 128;
const MAX_WORKERS: usize = 256;
const MAX_RECORDS: usize = 65_536;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_RETAINED_BYTES: usize = 128 * 1024 * 1024;
const MAX_POLICY_MS: u64 = 3_600_000;
const MAX_DELAY: Duration = Duration::from_secs(365 * 24 * 60 * 60);

/// A compile-time input/output contract, resolved against one application catalog.
pub struct Job<I, O> {
    name: &'static str,
    marker: PhantomData<fn(I) -> O>,
}
impl<I, O> Copy for Job<I, O> {}
impl<I, O> Clone for Job<I, O> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<I, O> Job<I, O> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            marker: PhantomData,
        }
    }
    pub const fn name(&self) -> &'static str {
        self.name
    }
}
impl<I, O> fmt::Debug for Job<I, O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Job").field("name", &self.name).finish()
    }
}

/// Bounds apply to the whole application queue, not to each worker.
#[derive(Clone, Debug)]
pub struct JobConfig {
    pub workers: usize,
    /// All unfinished logical jobs, including running and periodic jobs.
    pub queue_capacity: usize,
    /// Terminal records retained in addition to unfinished work.
    pub history_capacity: usize,
    pub max_payload_bytes: usize,
    pub max_result_bytes: usize,
}
impl Default for JobConfig {
    fn default() -> Self {
        Self {
            workers: 4,
            queue_capacity: 128,
            history_capacity: 256,
            max_payload_bytes: 64 * 1024,
            max_result_bytes: 64 * 1024,
        }
    }
}
impl JobConfig {
    pub fn validate(&self) -> Result<(), JobError> {
        let budget = self
            .queue_capacity
            .checked_mul(self.max_payload_bytes)
            .and_then(|bytes| {
                self.queue_capacity
                    .checked_add(self.history_capacity)
                    .and_then(|count| count.checked_mul(self.max_result_bytes))
                    .and_then(|results| bytes.checked_add(results))
            });
        if !(1..=MAX_WORKERS).contains(&self.workers)
            || !(1..=MAX_RECORDS).contains(&self.queue_capacity)
            || !(1..=MAX_RECORDS).contains(&self.history_capacity)
            || !(1..=MAX_BYTES).contains(&self.max_payload_bytes)
            || !(1..=MAX_BYTES).contains(&self.max_result_bytes)
            || budget.is_none_or(|bytes| bytes > MAX_RETAINED_BYTES)
        {
            return Err(JobError::InvalidConfiguration);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobFailurePolicy {
    #[default]
    Continue,
    /// A failed execution stops admission and cancels other queue work.
    StopQueue,
}

#[derive(Clone, Debug)]
pub struct JobPolicy {
    pub max_concurrency: usize,
    /// Absolute budget from execution start, including attempts and backoff.
    pub timeout_ms: u64,
    pub attempt_timeout_ms: u64,
    /// Admission to execution budget measured from the scheduled due time.
    pub max_queue_wait_ms: u64,
    pub retry: RetryPolicy,
    /// Explicit assertion that retries after transient failures/timeouts are safe.
    pub repeatable: bool,
    pub failure: JobFailurePolicy,
}
impl Default for JobPolicy {
    fn default() -> Self {
        Self {
            max_concurrency: 1,
            timeout_ms: 30_000,
            attempt_timeout_ms: 10_000,
            max_queue_wait_ms: 60_000,
            retry: RetryPolicy::default(),
            repeatable: false,
            failure: JobFailurePolicy::Continue,
        }
    }
}
impl JobPolicy {
    pub fn validate(&self) -> Result<(), JobError> {
        self.dependency()
            .validate()
            .map_err(|_| JobError::InvalidConfiguration)?;
        if !(1..=MAX_WORKERS).contains(&self.max_concurrency)
            || !(1..=MAX_POLICY_MS).contains(&self.timeout_ms)
            || !(1..=MAX_POLICY_MS).contains(&self.max_queue_wait_ms)
            || self.attempt_timeout_ms > self.timeout_ms
            || (!self.repeatable && self.retry.max_attempts != 1)
        {
            return Err(JobError::InvalidConfiguration);
        }
        Ok(())
    }
    fn dependency(&self) -> DependencyPolicy {
        DependencyPolicy {
            max_in_flight: self.max_concurrency,
            attempt_timeout_ms: self.attempt_timeout_ms,
            retry: self.retry.clone(),
            circuit: None,
        }
    }
}

/// Application classifications. Raw domain/driver errors never enter reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JobFailure {
    #[error("transient job failure")]
    Transient,
    #[error("permanent job failure")]
    Permanent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JobError {
    #[error("invalid job configuration")]
    InvalidConfiguration,
    #[error("duplicate or invalid job registration")]
    InvalidRegistration,
    #[error("job input/output contract does not match registration")]
    TypeMismatch,
    #[error("unknown job or result no longer retained")]
    NotFound,
    #[error("job capacity exhausted")]
    Capacity,
    #[error("job queue closed")]
    Closed,
    #[error("invalid or oversized job payload")]
    InvalidPayload,
    #[error("invalid or oversized job result")]
    InvalidResult,
    #[error("invalid job delay or interval")]
    InvalidSchedule,
    #[error("job status wait deadline elapsed; execution was not cancelled")]
    ObserverTimeout,
    #[error("job identifier space exhausted")]
    IdentifiersExhausted,
    #[error("application task supervisor rejected a job worker")]
    Supervisor,
    #[error("job metrics catalog is invalid or full")]
    Metrics,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JobId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Queued,
    Scheduled,
    Running,
    Retrying,
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Panicked,
}
impl JobState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::TimedOut | Self::Cancelled | Self::Panicked
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobFailureCode {
    Transient,
    Permanent,
    AttemptTimeout,
    Deadline,
    QueueDeadline,
    Panicked,
    InvalidInput,
    InvalidOutput,
    Cancelled,
    WorkerStopped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobSnapshot {
    pub id: JobId,
    pub name: String,
    pub state: JobState,
    /// Attempts in the current/most recent execution, including the first.
    pub attempts: u32,
    /// Finished executions, including failures. Periodic schedules reuse one ID.
    pub runs: u64,
    pub failure: Option<JobFailureCode>,
    pub periodic: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct JobQueueSnapshot {
    pub registered: usize,
    pub workers: usize,
    pub queued: usize,
    pub running: usize,
    pub retained: usize,
    pub dropped_results: u64,
    pub accepted: u64,
    pub completed: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub closed: bool,
    pub jobs: Vec<JobSnapshot>,
}

#[derive(Clone, Debug, Serialize)]
pub struct JobContract {
    pub name: String,
    pub input_type: &'static str,
    pub output_type: &'static str,
    pub max_concurrency: usize,
    pub timeout_ms: u64,
    pub attempt_timeout_ms: u64,
    pub max_queue_wait_ms: u64,
    pub max_attempts: u8,
    pub repeatable: bool,
    pub failure_policy: JobFailurePolicy,
    pub delivery: &'static str,
}

#[derive(Clone)]
pub struct JobContext {
    id: JobId,
    attempt: u32,
    resources: Arc<Registry>,
    operation: OperationContext,
    cancellation: CancellationToken,
}
impl JobContext {
    pub const fn id(&self) -> JobId {
        self.id
    }
    pub const fn attempt(&self) -> u32 {
        self.attempt
    }
    pub fn resources(&self) -> &Registry {
        &self.resources
    }
    pub fn operation(&self) -> &OperationContext {
        &self.operation
    }
    pub fn cancellation(&self) -> CancellationToken {
        self.cancellation.clone()
    }
}

type JobFuture = Pin<Box<dyn Future<Output = Result<Vec<u8>, ExecutionFailure>> + Send>>;
type Handler = Arc<dyn Fn(JobContext, Arc<[u8]>, usize) -> JobFuture + Send + Sync>;
type InputValidator = Arc<dyn Fn(&[u8]) -> bool + Send + Sync>;
struct Definition {
    name: String,
    metric_name: String,
    input: TypeId,
    output: TypeId,
    input_name: &'static str,
    output_name: &'static str,
    policy: JobPolicy,
    handler: Handler,
    validate_input: InputValidator,
}
#[derive(Clone, Copy)]
enum ExecutionFailure {
    Transient,
    Permanent,
    Input,
    Output,
}

/// Registration performs no I/O and starts no tasks or schedules.
pub struct Jobs {
    config: JobConfig,
    definitions: BTreeMap<String, Arc<Definition>>,
    invalid: bool,
}
impl Jobs {
    pub fn new(config: JobConfig) -> Self {
        Self {
            config,
            definitions: BTreeMap::new(),
            invalid: false,
        }
    }
    pub fn register<I, O, F, Fut>(mut self, job: Job<I, O>, policy: JobPolicy, handler: F) -> Self
    where
        I: Serialize + DeserializeOwned + Send + Sync + 'static,
        O: Serialize + DeserializeOwned + Send + Sync + 'static,
        F: Fn(JobContext, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O, JobFailure>> + Send + 'static,
    {
        if !valid_name(job.name)
            || self.definitions.contains_key(job.name)
            || self.definitions.len() >= MAX_DEFINITIONS
        {
            self.invalid = true;
            return self;
        }
        let handler = Arc::new(handler);
        let erased: Handler = Arc::new(move |context, input, limit| {
            let handler = handler.clone();
            Box::pin(async move {
                let input =
                    serde_json::from_slice::<I>(&input).map_err(|_| ExecutionFailure::Input)?;
                let output = handler(context, input).await.map_err(|error| match error {
                    JobFailure::Transient => ExecutionFailure::Transient,
                    JobFailure::Permanent => ExecutionFailure::Permanent,
                })?;
                encode_bounded(&output, limit).map_err(|_| ExecutionFailure::Output)
            })
        });
        self.definitions.insert(
            job.name.to_owned(),
            Arc::new(Definition {
                name: job.name.to_owned(),
                metric_name: format!("jobs.{}", job.name),
                input: TypeId::of::<I>(),
                output: TypeId::of::<O>(),
                input_name: type_name::<I>(),
                output_name: type_name::<O>(),
                policy,
                handler: erased,
                validate_input: Arc::new(|input| serde_json::from_slice::<I>(input).is_ok()),
            }),
        );
        self
    }
    pub(crate) fn worker_count(&self) -> usize {
        self.config.workers
    }
    pub(crate) fn validate(&self) -> Result<(), JobError> {
        self.config.validate()?;
        if self.invalid || self.definitions.is_empty() {
            return Err(JobError::InvalidRegistration);
        }
        for definition in self.definitions.values() {
            definition.policy.validate()?;
        }
        Ok(())
    }
    pub(crate) fn validate_metrics(&self, metrics: Option<&Metrics>) -> Result<(), JobError> {
        if let Some(metrics) = metrics {
            for definition in self.definitions.values() {
                metrics
                    .operation(OperationKind::Resilience, &definition.metric_name)
                    .map_err(|_| JobError::Metrics)?;
            }
        }
        Ok(())
    }
    pub(crate) fn contracts(&self) -> Vec<JobContract> {
        self.definitions
            .values()
            .map(|definition| JobContract {
                name: definition.name.clone(),
                input_type: definition.input_name,
                output_type: definition.output_name,
                max_concurrency: definition.policy.max_concurrency,
                timeout_ms: definition.policy.timeout_ms,
                attempt_timeout_ms: definition.policy.attempt_timeout_ms,
                max_queue_wait_ms: definition.policy.max_queue_wait_ms,
                max_attempts: definition.policy.retry.max_attempts,
                repeatable: definition.policy.repeatable,
                failure_policy: definition.policy.failure,
                delivery: "volatile_best_effort",
            })
            .collect()
    }
    pub(crate) fn start(
        self,
        tasks: &AppTasks,
        resources: Arc<Registry>,
        metrics: Option<&Metrics>,
    ) -> Result<JobsHandle, JobError> {
        self.validate()?;
        let policies = self
            .definitions
            .values()
            .map(|definition| {
                (
                    definition.metric_name.clone(),
                    definition.policy.dependency(),
                )
            })
            .collect();
        let mut resilience =
            ResilienceManager::new(policies).map_err(|_| JobError::InvalidConfiguration)?;
        if let Some(metrics) = metrics {
            resilience = resilience
                .with_metrics(metrics)
                .map_err(|_| JobError::Metrics)?;
        }
        let shared = Arc::new(Shared {
            config: self.config,
            definitions: self.definitions,
            resources,
            resilience,
            admission_closed: tasks.admission_closed_token(),
            cancellation: CancellationToken::new(),
            state: Mutex::new(QueueState::default()),
            wake: Notify::new(),
            changed: Notify::new(),
        });
        let handle = JobsHandle { shared };
        for worker in 0..handle.shared.config.workers {
            let owned = WorkerGuard {
                shared: handle.shared.clone(),
            };
            if tasks
                .spawn_named(
                    format!("jobs.worker.{worker}"),
                    move |cancellation| async move {
                        owned.run(cancellation).await;
                        Ok(())
                    },
                )
                .is_err()
            {
                handle.close();
                return Err(JobError::Supervisor);
            }
        }
        Ok(handle)
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 120
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Clone)]
pub struct JobsHandle {
    shared: Arc<Shared>,
}
impl fmt::Debug for JobsHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobsHandle").finish_non_exhaustive()
    }
}
impl JobsHandle {
    pub fn submit<I, O>(&self, job: Job<I, O>, input: I) -> Result<JobHandle<O>, JobError>
    where
        I: Serialize + 'static,
        O: DeserializeOwned + 'static,
    {
        self.submit_typed(job, input, Duration::ZERO, None)
    }
    pub fn submit_after<I, O>(
        &self,
        job: Job<I, O>,
        input: I,
        delay: Duration,
    ) -> Result<JobHandle<O>, JobError>
    where
        I: Serialize + 'static,
        O: DeserializeOwned + 'static,
    {
        self.submit_typed(job, input, delay, None)
    }
    /// First execution is due after `interval`; subsequent executions use fixed delay.
    pub fn schedule<I, O>(
        &self,
        job: Job<I, O>,
        input: I,
        interval: Duration,
    ) -> Result<JobHandle<O>, JobError>
    where
        I: Serialize + 'static,
        O: DeserializeOwned + 'static,
    {
        if interval.is_zero() {
            return Err(JobError::InvalidSchedule);
        }
        self.submit_typed(job, input, interval, Some(interval))
    }
    fn submit_typed<I, O>(
        &self,
        job: Job<I, O>,
        input: I,
        delay: Duration,
        interval: Option<Duration>,
    ) -> Result<JobHandle<O>, JobError>
    where
        I: Serialize + 'static,
        O: DeserializeOwned + 'static,
    {
        self.shared.check_open()?;
        let definition = self
            .shared
            .definitions
            .get(job.name)
            .ok_or(JobError::NotFound)?;
        if definition.input != TypeId::of::<I>() || definition.output != TypeId::of::<O>() {
            return Err(JobError::TypeMismatch);
        }
        let payload = catch_unwind(AssertUnwindSafe(|| {
            encode_bounded(&input, self.shared.config.max_payload_bytes)
        }))
        .map_err(|_| JobError::InvalidPayload)?
        .map_err(|_| JobError::InvalidPayload)?;
        self.admit(definition, payload, delay, interval)
    }
    /// Bounded serialization boundary for CLI/adapters; the registered Rust input
    /// deserializer validates the payload before admission.
    pub fn submit_json(
        &self,
        name: &str,
        input: &str,
    ) -> Result<JobHandle<serde_json::Value>, JobError> {
        self.shared.check_open()?;
        let definition = self
            .shared
            .definitions
            .get(name)
            .ok_or(JobError::NotFound)?;
        if input.len() > self.shared.config.max_payload_bytes
            || !catch_unwind(AssertUnwindSafe(|| {
                (definition.validate_input)(input.as_bytes())
            }))
            .unwrap_or(false)
        {
            return Err(JobError::InvalidPayload);
        }
        self.admit(definition, input.as_bytes().to_vec(), Duration::ZERO, None)
    }
    fn admit<O>(
        &self,
        definition: &Definition,
        payload: Vec<u8>,
        delay: Duration,
        interval: Option<Duration>,
    ) -> Result<JobHandle<O>, JobError> {
        if delay > MAX_DELAY {
            return Err(JobError::InvalidSchedule);
        }
        let (due, expires) =
            schedule_window(Instant::now(), delay, definition.policy.max_queue_wait_ms)
                .ok_or(JobError::InvalidSchedule)?;
        let mut state = self.shared.lock();
        if state.closed || self.shared.admission_closed.is_cancelled() {
            return Err(JobError::Closed);
        }
        if state.records.len() - state.completed.len() >= self.shared.config.queue_capacity {
            return Err(JobError::Capacity);
        }
        let next = state
            .next_id
            .checked_add(1)
            .ok_or(JobError::IdentifiersExhausted)?;
        state.next_id = next;
        let id = JobId(next);
        state.records.insert(
            id,
            Record {
                snapshot: JobSnapshot {
                    id,
                    name: definition.name.clone(),
                    state: if delay.is_zero() {
                        JobState::Queued
                    } else {
                        JobState::Scheduled
                    },
                    attempts: 0,
                    runs: 0,
                    failure: None,
                    periodic: interval.is_some(),
                },
                input: Some(payload.into()),
                result: None,
                due,
                expires,
                interval,
                cancellation: self.shared.cancellation.child_token(),
                active: false,
            },
        );
        state.pending.push_back(id);
        state.accepted = state.accepted.saturating_add(1);
        drop(state);
        self.shared.notify();
        Ok(JobHandle {
            id,
            shared: self.shared.clone(),
            marker: PhantomData,
        })
    }
    pub fn snapshot(&self) -> JobQueueSnapshot {
        let state = self.shared.lock();
        JobQueueSnapshot {
            registered: self.shared.definitions.len(),
            workers: self.shared.config.workers,
            queued: state.pending.len(),
            running: state.running,
            retained: state.completed.len(),
            dropped_results: state.dropped_results,
            accepted: state.accepted,
            completed: state.succeeded,
            failed: state.failed,
            cancelled: state.cancelled,
            closed: state.closed || self.shared.admission_closed.is_cancelled(),
            jobs: state
                .records
                .values()
                .map(|record| record.snapshot.clone())
                .collect(),
        }
    }
    /// Reject further admission, cancel queued and active work, wake owned workers.
    /// Application shutdown joins those workers before stopping resources.
    pub fn close(&self) {
        self.shared.close();
    }
}

pub struct JobHandle<O> {
    id: JobId,
    shared: Arc<Shared>,
    marker: PhantomData<fn() -> O>,
}
impl<O> Clone for JobHandle<O> {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            shared: self.shared.clone(),
            marker: PhantomData,
        }
    }
}
impl<O> fmt::Debug for JobHandle<O> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobHandle")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}
impl<O> JobHandle<O> {
    pub const fn id(&self) -> JobId {
        self.id
    }
    pub fn status(&self) -> Result<JobSnapshot, JobError> {
        self.shared
            .lock()
            .records
            .get(&self.id)
            .map(|record| record.snapshot.clone())
            .ok_or(JobError::NotFound)
    }
    pub fn cancel(&self) -> Result<(), JobError> {
        let mut state = self.shared.lock();
        let record = state.records.get(&self.id).ok_or(JobError::NotFound)?;
        if record.snapshot.state.is_terminal() {
            return Ok(());
        }
        record.cancellation.cancel();
        if !record.active {
            state.pending.retain(|id| *id != self.id);
            self.shared.finish_locked(
                &mut state,
                self.id,
                JobState::Cancelled,
                Some(JobFailureCode::Cancelled),
                None,
            );
        }
        drop(state);
        self.shared.notify();
        Ok(())
    }
    /// Observer timeout does not cancel execution. A periodic schedule waits
    /// until cancelled or failed, not merely until its next successful run.
    pub async fn wait(&self, timeout: Duration) -> Result<JobSnapshot, JobError> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or(JobError::ObserverTimeout)?;
        loop {
            let changed = self.shared.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let status = self.status()?;
            if status.state.is_terminal() {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(JobError::ObserverTimeout);
            }
            tokio::select! { biased;
                _ = tokio::time::sleep_until(deadline) => return Err(JobError::ObserverTimeout),
                _ = changed => {}
            }
        }
    }
}
impl<O: DeserializeOwned> JobHandle<O> {
    /// Explicit access to application data. Debug/status/metrics omit it.
    /// Periodic jobs retain only their most recent successful output.
    pub fn result(&self) -> Result<Option<O>, JobError> {
        let bytes = self
            .shared
            .lock()
            .records
            .get(&self.id)
            .ok_or(JobError::NotFound)?
            .result
            .clone();
        bytes
            .map(|bytes| {
                catch_unwind(AssertUnwindSafe(|| serde_json::from_slice(&bytes)))
                    .map_err(|_| JobError::InvalidResult)?
                    .map_err(|_| JobError::InvalidResult)
            })
            .transpose()
    }
}

struct Shared {
    config: JobConfig,
    definitions: BTreeMap<String, Arc<Definition>>,
    resources: Arc<Registry>,
    resilience: ResilienceManager,
    admission_closed: CancellationToken,
    cancellation: CancellationToken,
    state: Mutex<QueueState>,
    wake: Notify,
    changed: Notify,
}
#[derive(Default)]
struct QueueState {
    records: BTreeMap<JobId, Record>,
    pending: VecDeque<JobId>,
    completed: VecDeque<JobId>,
    active_by_name: BTreeMap<String, usize>,
    running: usize,
    next_id: u64,
    closed: bool,
    dropped_results: u64,
    accepted: u64,
    succeeded: u64,
    failed: u64,
    cancelled: u64,
}
struct Record {
    snapshot: JobSnapshot,
    input: Option<Arc<[u8]>>,
    result: Option<Arc<[u8]>>,
    due: Instant,
    expires: Instant,
    interval: Option<Duration>,
    cancellation: CancellationToken,
    active: bool,
}
impl Shared {
    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
    fn notify(&self) {
        self.wake.notify_waiters();
        self.changed.notify_waiters();
    }
    fn check_open(&self) -> Result<(), JobError> {
        if self.admission_closed.is_cancelled() || self.lock().closed {
            Err(JobError::Closed)
        } else {
            Ok(())
        }
    }
    fn close(&self) {
        let mut state = self.lock();
        if state.closed {
            return;
        }
        self.close_locked(&mut state);
        drop(state);
        // A metrics sink is application code; do not invoke it under queue lock.
        self.resilience.close();
        self.notify();
    }
    fn close_locked(&self, state: &mut QueueState) {
        state.closed = true;
        self.cancellation.cancel();
        let pending = std::mem::take(&mut state.pending);
        for id in pending {
            self.finish_locked(
                state,
                id,
                JobState::Cancelled,
                Some(JobFailureCode::Cancelled),
                None,
            );
        }
    }
    fn finish_locked(
        &self,
        state: &mut QueueState,
        id: JobId,
        outcome: JobState,
        failure: Option<JobFailureCode>,
        output: Option<Vec<u8>>,
    ) -> JobState {
        let Some(record) = state.records.get_mut(&id) else {
            return outcome;
        };
        if record.snapshot.state.is_terminal() {
            return record.snapshot.state;
        }
        if record.active {
            record.active = false;
            state.running -= 1;
            if let Some(active) = state.active_by_name.get_mut(&record.snapshot.name) {
                *active -= 1;
            }
            record.snapshot.runs = record.snapshot.runs.saturating_add(1);
        }
        // Completion and explicit cancellation linearize at this lock. A
        // cancellation that won the race must not leave a periodic schedule
        // looking successfully completed merely because it cannot requeue.
        let (mut outcome, mut failure) = if outcome == JobState::Succeeded
            && (state.closed || record.cancellation.is_cancelled())
        {
            (JobState::Cancelled, Some(JobFailureCode::Cancelled))
        } else {
            (outcome, failure)
        };
        let next = if outcome == JobState::Succeeded {
            record.interval.and_then(|interval| {
                let next = schedule_window(
                    Instant::now(),
                    interval,
                    self.definitions[&record.snapshot.name]
                        .policy
                        .max_queue_wait_ms,
                );
                if next.is_none() {
                    outcome = JobState::TimedOut;
                    failure = Some(JobFailureCode::Deadline);
                }
                next
            })
        } else {
            None
        };
        record.snapshot.failure = failure;
        if outcome == JobState::Succeeded {
            if let Some(output) = output {
                record.result = Some(output.into());
            }
        }
        match outcome {
            JobState::Succeeded => state.succeeded = state.succeeded.saturating_add(1),
            JobState::Cancelled => state.cancelled = state.cancelled.saturating_add(1),
            _ => state.failed = state.failed.saturating_add(1),
        }
        if let Some((due, expires)) = next {
            record.due = due;
            record.expires = expires;
            record.snapshot.state = JobState::Scheduled;
            state.pending.push_back(id);
            return JobState::Scheduled;
        }
        record.snapshot.state = outcome;
        record.input = None;
        record.cancellation.cancel();
        state.completed.push_back(id);
        while state.completed.len() > self.config.history_capacity {
            if let Some(expired) = state.completed.pop_front() {
                state.records.remove(&expired);
                state.dropped_results = state.dropped_results.saturating_add(1);
            }
        }
        outcome
    }
    fn claim(self: &Arc<Self>) -> (Option<RunGuard>, Option<Instant>) {
        let mut state = self.lock();
        if state.closed {
            return (None, None);
        }
        let now = Instant::now();
        let mut next = None;
        let mut index = 0;
        let mut expired_any = false;
        while index < state.pending.len() {
            let id = state.pending[index];
            let record = &state.records[&id];
            if now >= record.expires || record.cancellation.is_cancelled() {
                let cancelled = record.cancellation.is_cancelled();
                let stop = !cancelled
                    && self.definitions[&record.snapshot.name].policy.failure
                        == JobFailurePolicy::StopQueue;
                state.pending.remove(index);
                self.finish_locked(
                    &mut state,
                    id,
                    if cancelled {
                        JobState::Cancelled
                    } else {
                        JobState::TimedOut
                    },
                    Some(if cancelled {
                        JobFailureCode::Cancelled
                    } else {
                        JobFailureCode::QueueDeadline
                    }),
                    None,
                );
                if stop {
                    self.close_locked(&mut state);
                    drop(state);
                    self.resilience.close();
                    self.notify();
                    return (None, None);
                }
                expired_any = true;
                continue;
            }
            let definition = &self.definitions[&record.snapshot.name];
            let available = state
                .active_by_name
                .get(&record.snapshot.name)
                .copied()
                .unwrap_or(0)
                < definition.policy.max_concurrency;
            let wake = if available {
                record.due
            } else {
                record.expires
            };
            next = Some(next.map_or(wake, |previous: Instant| previous.min(wake)));
            if available && now >= record.due {
                let definition = definition.clone();
                // Start one absolute budget at worker admission. Scheduling
                // delay before the first poll must not renew it.
                let deadline = now
                    .checked_add(Duration::from_millis(definition.policy.timeout_ms))
                    .unwrap_or(now);
                state.pending.remove(index);
                state.running += 1;
                *state
                    .active_by_name
                    .entry(definition.name.clone())
                    .or_default() += 1;
                let record = state.records.get_mut(&id).expect("pending job exists");
                record.active = true;
                record.snapshot.state = JobState::Running;
                record.snapshot.attempts = 0;
                record.snapshot.failure = None;
                let input = record
                    .input
                    .as_ref()
                    .expect("pending input retained")
                    .clone();
                let cancellation = record.cancellation.clone();
                drop(state);
                self.changed.notify_waiters();
                return (
                    Some(RunGuard {
                        shared: self.clone(),
                        definition,
                        id,
                        input,
                        cancellation,
                        deadline,
                        finished: false,
                    }),
                    None,
                );
            }
            index += 1;
        }
        drop(state);
        if expired_any {
            self.changed.notify_waiters();
        }
        (None, next)
    }
}

/// Constructed before the worker future is handed to TaskSupervisor. An abort
/// before first poll still closes admission and wakes/cancels the other workers.
struct WorkerGuard {
    shared: Arc<Shared>,
}
impl WorkerGuard {
    async fn run(&self, supervisor: CancellationToken) {
        loop {
            if supervisor.is_cancelled() || self.shared.admission_closed.is_cancelled() {
                self.shared.close();
            }
            let wake = self.shared.wake.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            if self.shared.lock().closed {
                return;
            }
            let (run, next) = self.shared.claim();
            if let Some(run) = run {
                tokio::select! { biased;
                    _ = supervisor.cancelled() => self.shared.close(),
                    _ = self.shared.admission_closed.cancelled() => self.shared.close(),
                    _ = run.execute() => {}
                }
                // Ready handlers and very short periodic intervals must not
                // monopolize a current-thread runtime or starve cancellation.
                tokio::task::yield_now().await;
                continue;
            }
            tokio::select! { biased;
                _ = supervisor.cancelled() => self.shared.close(),
                _ = self.shared.admission_closed.cancelled() => self.shared.close(),
                _ = self.shared.cancellation.cancelled() => return,
                _ = wake => {},
                _ = async { match next {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }} => {}
            }
        }
    }
}
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.shared.close();
    }
}

struct RunGuard {
    shared: Arc<Shared>,
    definition: Arc<Definition>,
    id: JobId,
    input: Arc<[u8]>,
    cancellation: CancellationToken,
    deadline: Instant,
    finished: bool,
}
impl RunGuard {
    async fn execute(mut self) {
        let deadline = self.deadline;
        let operation = OperationContext::new(deadline, self.cancellation.clone());
        let detail = Arc::new(Mutex::new(None::<JobFailureCode>));
        let mode = if self.definition.policy.repeatable {
            OperationMode::Repeatable
        } else {
            OperationMode::Once
        };
        let result = AssertUnwindSafe(self.shared.resilience.execute(
            &self.definition.metric_name,
            &operation,
            mode,
            || {
                let attempt = {
                    let mut state = self.shared.lock();
                    let record = state
                        .records
                        .get_mut(&self.id)
                        .expect("active job retained");
                    record.snapshot.attempts += 1;
                    record.snapshot.state = JobState::Running;
                    record.snapshot.attempts
                };
                self.shared.changed.notify_waiters();
                let cancellation = self.cancellation.child_token();
                let context = JobContext {
                    id: self.id,
                    attempt,
                    resources: self.shared.resources.clone(),
                    operation: OperationContext::new(
                        deadline.min(
                            Instant::now()
                                + Duration::from_millis(self.definition.policy.attempt_timeout_ms),
                        ),
                        cancellation.clone(),
                    ),
                    cancellation: cancellation.clone(),
                };
                let cancel_on_drop = cancellation.drop_guard();
                let future = (self.definition.handler)(
                    context,
                    self.input.clone(),
                    self.shared.config.max_result_bytes,
                );
                let detail = detail.clone();
                let shared = self.shared.clone();
                let id = self.id;
                async move {
                    let _cancel_on_drop = cancel_on_drop;
                    match future.await {
                        Ok(output) => Ok(output),
                        Err(error) => {
                            let code = match error {
                                ExecutionFailure::Transient => JobFailureCode::Transient,
                                ExecutionFailure::Permanent => JobFailureCode::Permanent,
                                ExecutionFailure::Input => JobFailureCode::InvalidInput,
                                ExecutionFailure::Output => JobFailureCode::InvalidOutput,
                            };
                            *detail.lock().unwrap_or_else(|error| error.into_inner()) = Some(code);
                            if matches!(error, ExecutionFailure::Transient) {
                                if let Some(record) = shared.lock().records.get_mut(&id) {
                                    record.snapshot.state = JobState::Retrying;
                                }
                                shared.changed.notify_waiters();
                                Err(AttemptError::Transient)
                            } else {
                                Err(AttemptError::Permanent)
                            }
                        }
                    }
                }
            },
        ))
        .catch_unwind()
        .await;
        let (state, failure, output) = match result {
            Ok(Ok(output)) => (JobState::Succeeded, None, Some(output)),
            Err(_) => (JobState::Panicked, Some(JobFailureCode::Panicked), None),
            Ok(Err(
                ResilienceError::Operation(OperationError::Cancelled) | ResilienceError::Closed,
            )) => (JobState::Cancelled, Some(JobFailureCode::Cancelled), None),
            Ok(Err(ResilienceError::Operation(OperationError::Deadline))) => {
                (JobState::TimedOut, Some(JobFailureCode::Deadline), None)
            }
            Ok(Err(ResilienceError::AttemptTimeout)) => (
                JobState::TimedOut,
                Some(JobFailureCode::AttemptTimeout),
                None,
            ),
            Ok(Err(_)) => (
                JobState::Failed,
                *detail.lock().unwrap_or_else(|error| error.into_inner()),
                None,
            ),
        };
        let (state, stop) = {
            let mut queue = self.shared.lock();
            let state = self
                .shared
                .finish_locked(&mut queue, self.id, state, failure, output);
            let stop = self.definition.policy.failure == JobFailurePolicy::StopQueue
                && matches!(
                    state,
                    JobState::Failed | JobState::TimedOut | JobState::Panicked
                );
            if stop {
                self.shared.close_locked(&mut queue);
            }
            (state, stop)
        };
        self.finished = true;
        tracing::debug!(job = %self.definition.name, job_id = self.id.0, outcome = ?state, "job_execution_finished");
        self.shared.notify();
        if stop {
            self.shared.resilience.close();
        }
    }
}
impl Drop for RunGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.cancellation.cancel();
            self.shared.finish_locked(
                &mut self.shared.lock(),
                self.id,
                JobState::Cancelled,
                Some(JobFailureCode::WorkerStopped),
                None,
            );
            self.shared.notify();
        }
    }
}

/// Initial and recurring schedules use the same checked monotonic arithmetic.
fn schedule_window(
    now: Instant,
    delay: Duration,
    queue_wait_ms: u64,
) -> Option<(Instant, Instant)> {
    let due = now.checked_add(delay)?;
    let expires = due.checked_add(Duration::from_millis(queue_wait_ms))?;
    Some((due, expires))
}

/// Bound serialization while writing, before an oversized allocation is retained.
fn encode_bounded<T: Serialize>(value: &T, limit: usize) -> Result<Vec<u8>, ()> {
    struct Bounded {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
                return Err(io::Error::other("job serialization limit"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Bounded {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut writer, value).map_err(|_| ())?;
    Ok(writer.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Api;
    use apikit_core::metrics::{MetricEvent, MetricSinkError, MetricsSink, OperationOutcome};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn invalid_limits_and_implicit_retries_are_rejected() {
        assert_eq!(
            JobConfig {
                workers: 0,
                ..JobConfig::default()
            }
            .validate(),
            Err(JobError::InvalidConfiguration)
        );
        assert_eq!(
            JobConfig {
                queue_capacity: MAX_RECORDS,
                max_payload_bytes: MAX_BYTES,
                ..JobConfig::default()
            }
            .validate(),
            Err(JobError::InvalidConfiguration)
        );
        assert_eq!(
            JobPolicy {
                retry: RetryPolicy {
                    max_attempts: 2,
                    ..RetryPolicy::default()
                },
                ..JobPolicy::default()
            }
            .validate(),
            Err(JobError::InvalidConfiguration)
        );
        assert_eq!(
            JobPolicy {
                attempt_timeout_ms: 50_000,
                ..JobPolicy::default()
            }
            .validate(),
            Err(JobError::InvalidConfiguration)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_first_poll_keeps_worker_admission_deadline() {
        let job = Job::<(), ()>::new("delayed-poll");
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = calls.clone();
        let api = Api::new("jobs")
            .jobs(Jobs::new(JobConfig::default()).register(
                job,
                JobPolicy {
                    timeout_ms: 10,
                    attempt_timeout_ms: 10,
                    ..JobPolicy::default()
                },
                move |_, _| {
                    counted.fetch_add(1, Ordering::SeqCst);
                    async { Ok(()) }
                },
            ))
            .build()
            .await
            .unwrap();
        let queue = api.jobs().unwrap();
        let handle = queue.submit(job, ()).unwrap();
        // Hold the admitted future unpolled, as when its worker is preempted.
        let admitted = queue.shared.claim().0.unwrap();
        tokio::time::advance(Duration::from_millis(11)).await;
        admitted.execute().await;
        assert_eq!(handle.status().unwrap().state, JobState::TimedOut);
        assert_eq!(handle.status().unwrap().attempts, 0);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        api.shutdown().await.unwrap();
    }

    struct CancelOnSuccess {
        handle: Mutex<Option<JobHandle<u32>>>,
        successes: AtomicUsize,
        cancel_after: usize,
    }
    impl MetricsSink for CancelOnSuccess {
        fn record(
            &self,
            _: OperationKind,
            name: &str,
            event: MetricEvent,
        ) -> Result<(), MetricSinkError> {
            if name == "jobs.cancel-race"
                && matches!(
                    event,
                    MetricEvent::Finished {
                        outcome: OperationOutcome::Success,
                        ..
                    }
                )
                && self.successes.fetch_add(1, Ordering::SeqCst) + 1 == self.cancel_after
            {
                self.handle
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .cancel()
                    .unwrap();
            }
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_winning_completion_keeps_only_previously_accepted_results() {
        for periodic in [false, true] {
            let sink = Arc::new(CancelOnSuccess {
                handle: Mutex::new(None),
                successes: AtomicUsize::new(0),
                cancel_after: if periodic { 2 } else { 1 },
            });
            let metrics = Metrics::with_sink(16, sink.clone()).unwrap();
            let runs = Arc::new(AtomicUsize::new(0));
            let job = Job::<(), u32>::new("cancel-race");
            let api = Api::new("jobs")
                .metrics(metrics)
                .jobs(Jobs::new(JobConfig::default()).register(
                    job,
                    JobPolicy::default(),
                    move |_, _| {
                        let result = runs.fetch_add(1, Ordering::SeqCst) as u32 + 1;
                        async move { Ok(result) }
                    },
                ))
                .build()
                .await
                .unwrap();
            let queue = api.jobs().unwrap();
            let handle = if periodic {
                queue.schedule(job, (), Duration::from_millis(1)).unwrap()
            } else {
                queue.submit(job, ()).unwrap()
            };
            *sink.handle.lock().unwrap() = Some(handle.clone());
            assert_eq!(
                handle.wait(Duration::from_secs(1)).await.unwrap().state,
                JobState::Cancelled
            );
            assert_eq!(handle.result().unwrap(), periodic.then_some(1));
            // Release the intentionally retained handle before application drop.
            sink.handle.lock().unwrap().take();
            api.shutdown().await.unwrap();
        }
    }

    #[test]
    fn schedule_arithmetic_rejects_overflow_without_panicking() {
        assert!(schedule_window(Instant::now(), Duration::MAX, 1).is_none());
    }

    #[tokio::test]
    async fn ready_periodic_work_yields_to_its_owner_on_current_thread_runtime() {
        let job = Job::<(), ()>::new("ready-periodic");
        let api = Api::new("jobs")
            .jobs(Jobs::new(JobConfig::default()).register(
                job,
                JobPolicy::default(),
                |_, _| async { Ok(()) },
            ))
            .build()
            .await
            .unwrap();
        let handle = api
            .jobs()
            .unwrap()
            .schedule(job, (), Duration::from_nanos(1))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(2)).await;
        tokio::task::yield_now().await;
        assert!(handle.status().unwrap().runs > 0);
        handle.cancel().unwrap();
        assert_eq!(
            handle.wait(Duration::from_secs(1)).await.unwrap().state,
            JobState::Cancelled
        );
        api.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn validates_typed_and_json_inputs_before_admission() {
        let job = Job::<String, String>::new("echo");
        let api = Api::new("jobs")
            .jobs(
                Jobs::new(JobConfig {
                    max_payload_bytes: 16,
                    max_result_bytes: 16,
                    ..JobConfig::default()
                })
                .register(job, JobPolicy::default(), |_, value| async { Ok(value) }),
            )
            .build()
            .await
            .unwrap();
        let jobs = api.jobs().unwrap();
        assert_eq!(
            jobs.submit(Job::<u32, u32>::new("echo"), 1).unwrap_err(),
            JobError::TypeMismatch
        );
        assert_eq!(
            jobs.submit_json("echo", "123").unwrap_err(),
            JobError::InvalidPayload
        );
        assert_eq!(
            jobs.submit(job, "large".repeat(20)).unwrap_err(),
            JobError::InvalidPayload
        );
        assert_eq!(jobs.snapshot().accepted, 0);
        let handle = jobs.submit(job, "ok".to_owned()).unwrap();
        assert_eq!(
            handle.wait(Duration::from_secs(1)).await.unwrap().state,
            JobState::Succeeded
        );
        assert_eq!(handle.result().unwrap(), Some("ok".to_owned()));
        api.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn callback_panic_and_output_overflow_do_not_kill_worker_or_leak_output() {
        let panics = Job::<(), ()>::new("panics");
        let output = Job::<(), String>::new("output");
        let healthy = Job::<u32, u32>::new("healthy");
        let api = Api::new("jobs")
            .jobs(
                Jobs::new(JobConfig {
                    workers: 1,
                    max_result_bytes: 16,
                    ..JobConfig::default()
                })
                .register(
                    panics,
                    JobPolicy::default(),
                    |_, _| -> std::future::Ready<Result<(), JobFailure>> {
                        panic!("application callback panic");
                    },
                )
                .register(output, JobPolicy::default(), |_, _| async {
                    Ok("sensitive-output".repeat(20))
                })
                .register(healthy, JobPolicy::default(), |_, value| async move {
                    Ok(value + 1)
                }),
            )
            .build()
            .await
            .unwrap();
        let jobs = api.jobs().unwrap();
        let panic = jobs.submit(panics, ()).unwrap();
        assert_eq!(
            panic.wait(Duration::from_secs(1)).await.unwrap().state,
            JobState::Panicked
        );
        let large = jobs.submit(output, ()).unwrap();
        let status = large.wait(Duration::from_secs(1)).await.unwrap();
        assert_eq!(status.state, JobState::Failed);
        assert_eq!(status.failure, Some(JobFailureCode::InvalidOutput));
        assert_eq!(large.result().unwrap(), None);
        assert!(!serde_json::to_string(&jobs.snapshot())
            .unwrap()
            .contains("sensitive-output"));
        let success = jobs.submit(healthy, 41).unwrap();
        success.wait(Duration::from_secs(1)).await.unwrap();
        assert_eq!(success.result().unwrap(), Some(42));
        assert_eq!(jobs.snapshot().failed, 2);
        api.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn transient_retry_reuses_resilience_and_cancels_each_attempt_scope() {
        let saved = Arc::new(Mutex::new(None::<CancellationToken>));
        let captured = saved.clone();
        let job = Job::<(), u32>::new("retry");
        let api = Api::new("jobs")
            .jobs(Jobs::new(JobConfig::default()).register(
                job,
                JobPolicy {
                    repeatable: true,
                    retry: RetryPolicy {
                        max_attempts: 2,
                        initial_backoff_ms: 1,
                        max_backoff_ms: 1,
                    },
                    ..JobPolicy::default()
                },
                move |context, _| {
                    let saved = captured.clone();
                    async move {
                        if context.attempt() == 1 {
                            *saved.lock().unwrap() = Some(context.cancellation());
                            Err(JobFailure::Transient)
                        } else {
                            assert!(saved.lock().unwrap().as_ref().unwrap().is_cancelled());
                            Ok(context.attempt())
                        }
                    }
                },
            ))
            .build()
            .await
            .unwrap();
        let handle = api.jobs().unwrap().submit(job, ()).unwrap();
        let status = handle.wait(Duration::from_secs(1)).await.unwrap();
        assert_eq!(status.state, JobState::Succeeded);
        assert_eq!(status.attempts, 2);
        assert_eq!(handle.result().unwrap(), Some(2));
        api.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_repeatability_can_retry_attempt_timeout_but_whole_budget_bounds_it() {
        let job = Job::<(), ()>::new("timeout");
        let api = Api::new("jobs")
            .jobs(Jobs::new(JobConfig::default()).register(
                job,
                JobPolicy {
                    timeout_ms: 100,
                    attempt_timeout_ms: 5,
                    repeatable: true,
                    retry: RetryPolicy {
                        max_attempts: 2,
                        initial_backoff_ms: 1,
                        max_backoff_ms: 1,
                    },
                    ..JobPolicy::default()
                },
                |_, _| async { std::future::pending().await },
            ))
            .build()
            .await
            .unwrap();
        let handle = api.jobs().unwrap().submit(job, ()).unwrap();
        let status = handle.wait(Duration::from_secs(1)).await.unwrap();
        assert_eq!(status.state, JobState::TimedOut);
        assert_eq!(status.failure, Some(JobFailureCode::AttemptTimeout));
        assert_eq!(status.attempts, 2);
        api.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn observer_timeout_does_not_cancel_and_cancel_interrupts_retry_backoff() {
        let count = Arc::new(AtomicUsize::new(0));
        let observed = count.clone();
        let job = Job::<(), ()>::new("backoff");
        let api = Api::new("jobs")
            .jobs(Jobs::new(JobConfig::default()).register(
                job,
                JobPolicy {
                    repeatable: true,
                    retry: RetryPolicy {
                        max_attempts: 8,
                        initial_backoff_ms: 1000,
                        max_backoff_ms: 1000,
                    },
                    ..JobPolicy::default()
                },
                move |_, _| {
                    observed.fetch_add(1, Ordering::SeqCst);
                    async { Err(JobFailure::Transient) }
                },
            ))
            .build()
            .await
            .unwrap();
        let handle = api.jobs().unwrap().submit(job, ()).unwrap();
        assert_eq!(
            handle.wait(Duration::from_millis(1)).await.unwrap_err(),
            JobError::ObserverTimeout
        );
        assert_eq!(handle.status().unwrap().state, JobState::Retrying);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        handle.cancel().unwrap();
        assert_eq!(
            handle.wait(Duration::from_secs(1)).await.unwrap().state,
            JobState::Cancelled
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);
        api.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn idle_workers_receive_submissions_and_stop_queue_cancels_siblings() {
        let failing = Job::<(), ()>::new("failing");
        let queued = Job::<(), ()>::new("queued");
        let api = Api::new("jobs")
            .jobs(
                Jobs::new(JobConfig {
                    workers: 1,
                    ..JobConfig::default()
                })
                .register(
                    failing,
                    JobPolicy {
                        failure: JobFailurePolicy::StopQueue,
                        ..JobPolicy::default()
                    },
                    |_, _| async { Err(JobFailure::Permanent) },
                )
                .register(queued, JobPolicy::default(), |_, _| async { Ok(()) }),
            )
            .build()
            .await
            .unwrap();
        tokio::task::yield_now().await;
        let jobs = api.jobs().unwrap();
        let failure = jobs.submit(failing, ()).unwrap();
        let sibling = jobs
            .submit_after(queued, (), Duration::from_secs(60))
            .unwrap();
        assert_eq!(
            failure.wait(Duration::from_secs(1)).await.unwrap().state,
            JobState::Failed
        );
        assert_eq!(
            sibling.wait(Duration::from_secs(1)).await.unwrap().state,
            JobState::Cancelled
        );
        assert_eq!(jobs.submit(queued, ()).unwrap_err(), JobError::Closed);
        api.shutdown().await.unwrap();
    }
}
