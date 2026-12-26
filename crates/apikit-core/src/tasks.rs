use futures_util::FutureExt;
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    panic::{catch_unwind, AssertUnwindSafe},
    time::Duration,
};
use tokio::{
    task::{Id, JoinError, JoinSet},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

/// Owner of cooperative async jobs. Completed jobs are reaped before admission.
/// Job futures must yield; blocking work and committed side effects cannot be
/// undone by cancellation. Dropping the owner cancels and aborts its jobs.
pub struct TaskSupervisor {
    tasks: JoinSet<TaskOutcome>,
    metadata: HashMap<Id, TaskMetadata>,
    cancellation: CancellationToken,
    owner: String,
    capacity: usize,
    /// Jobs that use the capacity.
    counted: usize,
    next_id: u64,
    closed: bool,
    failure_policy: TaskFailurePolicy,
    completions: VecDeque<TaskCompletion>,
    report: TaskReport,
}

#[derive(Debug, thiserror::Error)]
#[error("background task failed")]
pub struct TaskFailure;

/// Monotonic identifier scoped to one supervisor, not a process-wide ID.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct TaskId(pub u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskFailurePolicy {
    /// Record failures and let unrelated jobs continue.
    #[default]
    Continue,
    /// Cooperatively cancel the group and reject new jobs on failure, panic or
    /// timeout. The owner must still drain it with `shutdown`/`shutdown_until`.
    CancelSiblings,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    Completed,
    Failed,
    Panicked,
    Cancelled,
    TimedOut,
}

#[derive(Debug, Clone, Serialize)]
pub struct TaskCompletion {
    pub id: TaskId,
    pub owner: String,
    pub name: String,
    pub outcome: TaskOutcome,
}

struct TaskMetadata {
    id: TaskId,
    name: String,
    counted: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TaskReport {
    pub completed: u64,
    pub failed: u64,
    pub panicked: u64,
    /// Forced cancellation; a job that handles cancellation and returns `Ok`
    /// is counted as completed.
    pub cancelled: u64,
    pub timed_out: u64,
    pub unfinished: usize,
    /// Old completion details evicted from the bounded buffer. Cumulative
    /// outcome counters are retained even when details are evicted.
    pub dropped_completions: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("task capacity must be between 1 and 65536")]
    InvalidCapacity,
    #[error(
        "task owner/name must be nonempty, at most 128 bytes and contain no control characters"
    )]
    InvalidName,
    #[error("task capacity exhausted")]
    Capacity,
    #[error("task supervisor is closing")]
    Closed,
    #[error("task deadline has elapsed")]
    DeadlineElapsed,
    #[error("task identifier space exhausted")]
    IdentifiersExhausted,
    #[error("task factory panicked")]
    FactoryPanicked,
    #[error("task spawning requires a Tokio runtime")]
    RuntimeUnavailable,
}

impl TaskSupervisor {
    pub const MAX_CAPACITY: usize = 65_536;
    pub const MAX_NAME_BYTES: usize = 128;

    pub fn new(capacity: usize) -> Result<Self, SpawnError> {
        Self::with_owner("application", capacity)
    }

    pub fn with_owner(owner: impl Into<String>, capacity: usize) -> Result<Self, SpawnError> {
        Self::with_policy(owner, capacity, TaskFailurePolicy::Continue)
    }

    /// Configure policy before accepting jobs. There is no implicit restart or
    /// retry policy; application code decides whether work is repeatable.
    pub fn with_policy(
        owner: impl Into<String>,
        capacity: usize,
        failure_policy: TaskFailurePolicy,
    ) -> Result<Self, SpawnError> {
        if !(1..=Self::MAX_CAPACITY).contains(&capacity) {
            return Err(SpawnError::InvalidCapacity);
        }
        let owner = owner.into();
        Self::validate_name(&owner)?;
        Ok(Self {
            tasks: JoinSet::new(),
            metadata: HashMap::new(),
            cancellation: CancellationToken::new(),
            owner,
            capacity,
            counted: 0,
            next_id: 1,
            closed: false,
            failure_policy,
            completions: VecDeque::new(),
            report: TaskReport::default(),
        })
    }

    fn validate_name(name: &str) -> Result<(), SpawnError> {
        if name.trim().is_empty()
            || name.len() > Self::MAX_NAME_BYTES
            || name.chars().any(char::is_control)
        {
            return Err(SpawnError::InvalidName);
        }
        Ok(())
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Stop admission without interrupting accepted jobs.
    pub fn close(&mut self) {
        self.closed = true;
    }

    /// Stop admission and request cooperative cancellation of every job.
    pub fn cancel(&mut self) {
        self.close();
        self.cancellation.cancel();
    }

    pub fn is_closed(&self) -> bool {
        self.closed || self.cancellation.is_cancelled()
    }

    fn record(&mut self, result: Result<(Id, TaskOutcome), JoinError>) {
        let (id, outcome) = match result {
            Ok(result) => result,
            Err(error) => (
                error.id(),
                if error.is_panic() {
                    TaskOutcome::Panicked
                } else {
                    TaskOutcome::Cancelled
                },
            ),
        };
        let metadata = self.metadata.remove(&id).expect("owned task metadata");
        self.counted -= usize::from(metadata.counted);
        self.record_completion(metadata, outcome);
    }

    fn record_completion(&mut self, metadata: TaskMetadata, outcome: TaskOutcome) {
        let counter = match outcome {
            TaskOutcome::Completed => &mut self.report.completed,
            TaskOutcome::Failed => &mut self.report.failed,
            TaskOutcome::Panicked => &mut self.report.panicked,
            TaskOutcome::Cancelled => &mut self.report.cancelled,
            TaskOutcome::TimedOut => &mut self.report.timed_out,
        };
        *counter = counter.saturating_add(1);
        if self.failure_policy == TaskFailurePolicy::CancelSiblings
            && matches!(
                outcome,
                TaskOutcome::Failed | TaskOutcome::Panicked | TaskOutcome::TimedOut
            )
        {
            self.cancel();
        }
        if !metadata.counted && outcome == TaskOutcome::Completed {
            // Their number is not bounded by the capacity: a busy server's
            // finished connections would evict every other detail.
            return;
        }
        if self.completions.len() == self.capacity {
            self.completions.pop_front();
            self.report.dropped_completions = self.report.dropped_completions.saturating_add(1);
        }
        self.completions.push_back(TaskCompletion {
            id: metadata.id,
            owner: self.owner.clone(),
            name: metadata.name,
            outcome,
        });
    }

    /// Cumulative counters are never reset by reaping or new admissions.
    pub fn reap(&mut self) -> TaskReport {
        while let Some(result) = self.tasks.try_join_next_with_id() {
            self.record(result);
        }
        let mut report = self.report.clone();
        report.unfinished = self.tasks.len();
        report
    }

    /// Return available completion details, oldest first. The buffer holds at
    /// most `capacity` entries; evictions are visible in `TaskReport`. Labels
    /// must not contain secrets. Panic payloads and arbitrary errors are omitted.
    pub fn take_completions(&mut self) -> Vec<TaskCompletion> {
        self.reap();
        self.completions.drain(..).collect()
    }

    pub fn spawn<F, Fut>(&mut self, job: F) -> Result<(), SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.spawn_named("task", job).map(|_| ())
    }

    /// Names are diagnostic labels; IDs distinguish repeated instances. The
    /// factory runs synchronously after admission checks and must be short and
    /// nonblocking: cancellation/deadlines cannot preempt factory side effects.
    pub fn spawn_named<F, Fut>(
        &mut self,
        name: impl Into<String>,
        job: F,
    ) -> Result<TaskId, SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.spawn_inner(name.into(), None, true, job)
    }

    /// Own a job whose number something else bounds already, such as admitted
    /// connections. It does not use the capacity and is otherwise like any
    /// other: counted in the report, cancelled and joined on shutdown. Its
    /// details are kept only when it did not complete.
    pub fn spawn_admitted<F, Fut>(
        &mut self,
        name: impl Into<String>,
        job: F,
    ) -> Result<TaskId, SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.spawn_inner(name.into(), None, false, job)
    }

    /// The deadline includes scheduler delay. An already expired deadline is
    /// rejected before invoking the factory. Timeout drops the job future; it
    /// does not establish rollback of external work. As with `spawn_named`, the
    /// synchronous factory cannot be preempted by the deadline.
    pub fn spawn_until<F, Fut>(
        &mut self,
        name: impl Into<String>,
        deadline: Instant,
        job: F,
    ) -> Result<TaskId, SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.spawn_inner(name.into(), Some(deadline), true, job)
    }

    fn spawn_inner<F, Fut>(
        &mut self,
        name: String,
        deadline: Option<Instant>,
        counted: bool,
        job: F,
    ) -> Result<TaskId, SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.reap();
        if self.is_closed() {
            return Err(SpawnError::Closed);
        }
        Self::validate_name(&name)?;
        if counted && self.counted >= self.capacity {
            return Err(SpawnError::Capacity);
        }
        if deadline.is_some_and(|deadline| deadline <= Instant::now()) {
            return Err(SpawnError::DeadlineElapsed);
        }
        let runtime =
            tokio::runtime::Handle::try_current().map_err(|_| SpawnError::RuntimeUnavailable)?;
        let next_id = self
            .next_id
            .checked_add(1)
            .ok_or(SpawnError::IdentifiersExhausted)?;
        let metadata = TaskMetadata {
            id: TaskId(self.next_id),
            name,
            counted,
        };
        self.next_id = next_id;
        let token = self.cancellation.child_token();
        // The job owns this child cancellation scope. Escaped clones also get
        // cancellation when its owner finishes, panics, times out or is aborted,
        // including an abort before the future's first poll.
        let cancellation_guard = token.clone().drop_guard();
        let future = match catch_unwind(AssertUnwindSafe(|| job(token))) {
            Ok(future) => future,
            Err(_) => {
                self.record_completion(metadata, TaskOutcome::Panicked);
                return Err(SpawnError::FactoryPanicked);
            }
        };
        let cancellation = self.cancellation.clone();
        let failure_policy = self.failure_policy;
        let handle = self.tasks.spawn_on(
            async move {
                let _cancellation_guard = cancellation_guard;
                let future = AssertUnwindSafe(future).catch_unwind();
                tokio::pin!(future);
                let result = if let Some(deadline) = deadline {
                    // A ready job must not win a tie with its deadline. Recheck
                    // before every poll as well, since timer resolution can be
                    // coarser than the monotonic clock.
                    tokio::select! {
                        biased;
                        _ = tokio::time::sleep_until(deadline) => None,
                        result = std::future::poll_fn(|cx| {
                            if deadline <= Instant::now() {
                                std::task::Poll::Ready(None)
                            } else {
                                future.as_mut().poll(cx).map(Some)
                            }
                        }) => result,
                    }
                } else {
                    Some(future.await)
                };
                let outcome = match result {
                    Some(Ok(Ok(()))) => TaskOutcome::Completed,
                    Some(Ok(Err(_))) => TaskOutcome::Failed,
                    Some(Err(_)) => TaskOutcome::Panicked,
                    None => TaskOutcome::TimedOut,
                };
                if failure_policy == TaskFailurePolicy::CancelSiblings
                    && outcome != TaskOutcome::Completed
                {
                    // Failure policy is applied immediately by the job, without
                    // waiting for the owner to call reap or attempt another spawn.
                    cancellation.cancel();
                }
                outcome
            },
            &runtime,
        );
        let id = metadata.id;
        self.counted += usize::from(counted);
        self.metadata.insert(handle.id(), metadata);
        Ok(id)
    }

    /// Legacy relative grace + abort grace. The final cutoff is fixed when this
    /// future is first polled, so scheduling delay never extends either phase.
    /// Durations that overflow the monotonic clock fail closed with immediate
    /// cancellation/abort; use `shutdown_until` to share an existing deadline.
    /// Use the borrowed method followed by `take_completions` when named
    /// outcomes are needed after draining; this consuming method returns counts.
    pub async fn shutdown(mut self, grace: Duration, abort_grace: Duration) -> TaskReport {
        let now = Instant::now();
        let graceful_deadline = now.checked_add(grace).unwrap_or(now);
        let deadline = graceful_deadline.checked_add(abort_grace).unwrap_or(now);
        self.shutdown_until(graceful_deadline, deadline).await
    }

    /// Cancel, drain until `graceful_deadline`, then abort and join until the
    /// absolute final `deadline`. Grace is clamped to that final deadline.
    ///
    /// This borrowed operation is cancellation-safe: dropping its future keeps
    /// jobs, metadata and recorded outcomes owned by the supervisor. Call again
    /// with the original deadlines to resume without extending the budget.
    /// `unfinished` truthfully reports jobs not joined at the cutoff. Drop still
    /// requests abort, but cannot promise termination of non-yielding native work.
    pub async fn shutdown_until(
        &mut self,
        graceful_deadline: Instant,
        deadline: Instant,
    ) -> TaskReport {
        self.cancel();
        let graceful_deadline = graceful_deadline.min(deadline);
        if !self.tasks.is_empty() && Instant::now() < graceful_deadline {
            let _ = tokio::time::timeout_at(graceful_deadline, self.drain()).await;
        }
        if !self.tasks.is_empty() {
            self.tasks.abort_all();
            if Instant::now() < deadline {
                let _ = tokio::time::timeout_at(deadline, self.drain()).await;
            }
        }
        self.reap()
    }

    async fn drain(&mut self) {
        while let Some(result) = self.tasks.join_next_with_id().await {
            self.record(result);
        }
    }
}

impl Drop for TaskSupervisor {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.tasks.abort_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn capacity_and_cooperative_shutdown() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        supervisor
            .spawn(|token| async move {
                token.cancelled().await;
                Ok(())
            })
            .unwrap();
        let invoked = AtomicBool::new(false);
        assert!(matches!(
            supervisor.spawn(|_| {
                invoked.store(true, Ordering::SeqCst);
                async { Ok(()) }
            }),
            Err(SpawnError::Capacity)
        ));
        assert!(!invoked.load(Ordering::SeqCst));
        let report = supervisor
            .shutdown(Duration::from_secs(1), Duration::from_secs(1))
            .await;
        assert_eq!(report.completed, 1);
        assert_eq!(report.unfinished, 0);
    }

    #[tokio::test]
    async fn admitted_jobs_are_owned_but_do_not_use_the_capacity() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let wait = |token: CancellationToken| async move {
            token.cancelled().await;
            Ok(())
        };
        for _ in 0..3 {
            supervisor.spawn_admitted("connection", wait).unwrap();
        }
        supervisor.spawn_named("worker", wait).unwrap();
        assert!(matches!(
            supervisor.spawn_named("another", wait),
            Err(SpawnError::Capacity)
        ));
        supervisor
            .spawn_admitted("failing", |_| async { Err(TaskFailure) })
            .unwrap();
        assert_eq!(supervisor.reap().unfinished, 5);
        let deadline = Instant::now() + Duration::from_secs(1);
        let report = supervisor.shutdown_until(deadline, deadline).await;
        assert_eq!((report.completed, report.failed), (4, 1));
        assert_eq!(report.unfinished, 0);
        let details = supervisor.take_completions();
        assert!(details.iter().all(|detail| detail.name != "connection"));
        assert!(supervisor.closed);
        assert_eq!(supervisor.counted, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn noncooperative_async_job_is_aborted_at_grace_deadline() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        supervisor
            .spawn(|_| std::future::pending::<Result<(), TaskFailure>>())
            .unwrap();
        let now = Instant::now();
        let report = supervisor
            .shutdown(Duration::from_secs(2), Duration::from_secs(1))
            .await;
        assert_eq!(Instant::now() - now, Duration::from_secs(2));
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.unfinished, 0);
    }

    #[test]
    fn validates_capacity_and_owner_without_allocating_large_buffers() {
        assert!(matches!(
            TaskSupervisor::new(0),
            Err(SpawnError::InvalidCapacity)
        ));
        assert!(matches!(
            TaskSupervisor::new(TaskSupervisor::MAX_CAPACITY + 1),
            Err(SpawnError::InvalidCapacity)
        ));
        for owner in [" ".to_owned(), "bad\nowner".to_owned(), "x".repeat(129)] {
            assert!(matches!(
                TaskSupervisor::with_owner(owner, 1),
                Err(SpawnError::InvalidName)
            ));
        }
    }

    #[test]
    fn missing_runtime_rejects_before_invoking_factory() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let invoked = AtomicBool::new(false);
        assert!(matches!(
            supervisor.spawn(|_| {
                invoked.store(true, Ordering::SeqCst);
                async { Ok(()) }
            }),
            Err(SpawnError::RuntimeUnavailable)
        ));
        assert!(!invoked.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn completed_failure_releases_capacity_without_losing_report() {
        let mut supervisor = TaskSupervisor::with_owner("cache", 1).unwrap();
        let (done, wait) = oneshot::channel();
        let failed_id = supervisor
            .spawn_named("refresh", |_| async move {
                done.send(()).unwrap();
                Err(TaskFailure)
            })
            .unwrap();
        wait.await.unwrap();
        supervisor
            .spawn_named("replacement", |_| std::future::pending())
            .unwrap();
        let report = supervisor.reap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.unfinished, 1);
        let completions = supervisor.take_completions();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].id, failed_id);
        assert_eq!(completions[0].owner, "cache");
        assert_eq!(completions[0].name, "refresh");
        assert_eq!(completions[0].outcome, TaskOutcome::Failed);
        assert_eq!(supervisor.reap().failed, 1);
    }

    #[tokio::test]
    async fn panic_and_factory_panic_are_owned_and_reported() {
        let mut supervisor = TaskSupervisor::new(2).unwrap();
        supervisor
            .spawn_named("poll-panic", |_| async { panic!("poll panic") })
            .unwrap();
        assert!(matches!(
            supervisor.spawn_named(
                "factory-panic",
                |_| -> std::future::Ready<Result<(), TaskFailure>> { panic!("factory panic") }
            ),
            Err(SpawnError::FactoryPanicked)
        ));
        let deadline = Instant::now() + Duration::from_secs(1);
        let report = supervisor.shutdown_until(deadline, deadline).await;
        assert_eq!(report.panicked, 2);
        assert_eq!(report.unfinished, 0);
        let completions = supervisor.take_completions();
        assert_eq!(completions.len(), 2);
        assert!(completions
            .iter()
            .all(|completion| completion.outcome == TaskOutcome::Panicked));
        assert_ne!(completions[0].id, completions[1].id);
    }

    #[tokio::test]
    async fn fail_fast_cancels_sibling_before_owner_reaps() {
        let mut supervisor =
            TaskSupervisor::with_policy("workers", 2, TaskFailurePolicy::CancelSiblings).unwrap();
        let (cancelled, wait) = oneshot::channel();
        supervisor
            .spawn(|token| async move {
                token.cancelled().await;
                cancelled.send(()).unwrap();
                Ok(())
            })
            .unwrap();
        supervisor.spawn(|_| async { Err(TaskFailure) }).unwrap();
        tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .unwrap()
            .unwrap();
        assert!(supervisor.is_closed());
        assert!(matches!(
            supervisor.spawn(|_| async { Ok(()) }),
            Err(SpawnError::Closed)
        ));
        let report = supervisor
            .shutdown(Duration::from_secs(1), Duration::from_secs(1))
            .await;
        assert_eq!(report.failed, 1);
        assert_eq!(report.completed, 1);
    }

    #[tokio::test]
    async fn close_preserves_running_work_and_rejects_factories() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let (finish, wait) = oneshot::channel();
        let (done, completed) = oneshot::channel();
        supervisor
            .spawn(|token| async move {
                wait.await.unwrap();
                assert!(!token.is_cancelled());
                done.send(()).unwrap();
                Ok(())
            })
            .unwrap();
        supervisor.close();
        assert!(matches!(
            supervisor.spawn(|_| -> std::future::Ready<Result<(), TaskFailure>> {
                panic!("closed factory must not be called")
            }),
            Err(SpawnError::Closed)
        ));
        finish.send(()).unwrap();
        completed.await.unwrap();
        assert_eq!(supervisor.reap().completed, 1);
    }

    #[tokio::test]
    async fn completion_cancels_escaped_child_without_closing_supervisor() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let mut escaped = None;
        let (done, wait) = oneshot::channel();
        supervisor
            .spawn(|token| {
                escaped = Some(token.clone());
                async move {
                    done.send(()).unwrap();
                    Ok(())
                }
            })
            .unwrap();
        wait.await.unwrap();
        assert!(escaped.unwrap().is_cancelled());
        assert!(!supervisor.is_closed());
        assert_eq!(supervisor.reap().completed, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn timeout_cancels_escaped_child_without_closing_supervisor() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let mut escaped = None;
        supervisor
            .spawn_until(
                "deadline",
                Instant::now() + Duration::from_secs(1),
                |token| {
                    escaped = Some(token);
                    std::future::pending()
                },
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), escaped.unwrap().cancelled())
            .await
            .unwrap();
        assert!(!supervisor.is_closed());
        assert_eq!(supervisor.reap().timed_out, 1);
    }

    #[tokio::test]
    async fn abort_before_first_poll_cancels_escaped_child() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let mut escaped = None;
        supervisor
            .spawn(|token| {
                escaped = Some(token);
                std::future::pending()
            })
            .unwrap();
        // Isolate per-job scope cleanup from group cancellation; normal group
        // shutdown also cancels the parent token and would hide a missing guard.
        supervisor.tasks.abort_all();
        tokio::time::timeout(Duration::from_secs(1), escaped.unwrap().cancelled())
            .await
            .unwrap();
        assert!(!supervisor.is_closed());
        assert_eq!(supervisor.reap().cancelled, 1);
    }

    #[tokio::test]
    async fn factory_panic_cancels_escaped_child_without_closing_supervisor() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let mut escaped = None;
        assert!(matches!(
            supervisor.spawn(|token| -> std::future::Ready<Result<(), TaskFailure>> {
                escaped = Some(token);
                panic!("factory panic")
            }),
            Err(SpawnError::FactoryPanicked)
        ));
        assert!(escaped.unwrap().is_cancelled());
        assert!(!supervisor.is_closed());
        assert_eq!(supervisor.reap().panicked, 1);
    }

    #[tokio::test]
    async fn poll_panic_cancels_escaped_child_without_closing_supervisor() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let mut escaped = None;
        supervisor
            .spawn(|token| {
                escaped = Some(token);
                async { panic!("poll panic") }
            })
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), escaped.unwrap().cancelled())
            .await
            .unwrap();
        assert!(!supervisor.is_closed());
        assert_eq!(supervisor.reap().panicked, 1);
    }

    #[tokio::test]
    async fn completion_storage_is_bounded_and_overflow_is_visible() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let mut last_id = TaskId(0);
        for _ in 0..4 {
            let (done, wait) = oneshot::channel();
            last_id = supervisor
                .spawn_named("repeat", |_| async move {
                    done.send(()).unwrap();
                    Ok(())
                })
                .unwrap();
            wait.await.unwrap();
        }
        let report = supervisor.reap();
        assert_eq!(report.completed, 4);
        assert_eq!(report.dropped_completions, 3);
        let completions = supervisor.take_completions();
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].id, last_id);
        assert!(supervisor.take_completions().is_empty());
        assert_eq!(supervisor.reap().completed, 4);
    }

    #[tokio::test(start_paused = true)]
    async fn task_deadline_is_absolute_and_factory_is_not_called_when_expired() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let now = Instant::now();
        assert!(matches!(
            supervisor.spawn_until(
                "expired",
                now,
                |_| -> std::future::Ready<Result<(), TaskFailure>> {
                    panic!("expired factory must not be called")
                }
            ),
            Err(SpawnError::DeadlineElapsed)
        ));
        supervisor
            .spawn_until("pending", now + Duration::from_secs(2), |_| {
                std::future::pending()
            })
            .unwrap();
        let report = supervisor
            .shutdown_until(now + Duration::from_secs(10), now + Duration::from_secs(20))
            .await;
        assert_eq!(report.timed_out, 1);
        assert_eq!(report.cancelled, 0);
        assert_eq!(Instant::now() - now, Duration::from_secs(2));
    }

    #[tokio::test(start_paused = true)]
    async fn scheduler_delay_cannot_start_an_expired_job() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let polled = Arc::new(AtomicBool::new(false));
        let job_polled = polled.clone();
        let now = Instant::now();
        supervisor
            .spawn_until("delayed", now + Duration::from_secs(1), |_| async move {
                job_polled.store(true, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        // advance moves the clock before yielding to the newly spawned task.
        tokio::time::advance(Duration::from_secs(2)).await;
        let deadline = Instant::now() + Duration::from_secs(1);
        let report = supervisor.shutdown_until(deadline, deadline).await;
        assert_eq!(report.timed_out, 1);
        assert!(!polled.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn ready_job_cannot_perform_work_at_its_exact_deadline() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        let performed_work = Arc::new(AtomicBool::new(false));
        let job_work = performed_work.clone();
        let now = Instant::now();
        let deadline = now + Duration::from_secs(1);
        supervisor
            .spawn_until("deadline-tie", deadline, |_| async move {
                tokio::time::sleep_until(deadline).await;
                job_work.store(true, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        let report = supervisor
            .shutdown_until(now + Duration::from_secs(2), now + Duration::from_secs(3))
            .await;
        assert_eq!(report.timed_out, 1);
        assert_eq!(report.completed, 0);
        assert!(!performed_work.load(Ordering::SeqCst));
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_shutdown_can_resume_without_extending_deadline() {
        let mut supervisor = TaskSupervisor::new(2).unwrap();
        supervisor.spawn(|_| async { Err(TaskFailure) }).unwrap();
        supervisor.spawn(|_| std::future::pending()).unwrap();
        let now = Instant::now();
        let graceful = now + Duration::from_secs(5);
        let deadline = now + Duration::from_secs(8);
        assert!(tokio::time::timeout(
            Duration::from_secs(2),
            supervisor.shutdown_until(graceful, deadline),
        )
        .await
        .is_err());
        assert!(supervisor.is_closed());
        assert_eq!(supervisor.reap().failed, 1);
        let report = supervisor.shutdown_until(graceful, deadline).await;
        assert_eq!(Instant::now() - now, Duration::from_secs(5));
        assert_eq!(report.failed, 1);
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.unfinished, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn final_cutoff_clamps_grace_and_retains_unjoined_ownership() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        supervisor.spawn(|_| std::future::pending()).unwrap();
        let now = Instant::now();
        let report = supervisor
            .shutdown_until(now + Duration::from_secs(20), now + Duration::from_secs(2))
            .await;
        assert_eq!(Instant::now() - now, Duration::from_secs(2));
        assert_eq!(report.cancelled as usize + report.unfinished, 1);
        // A later caller may observe the already requested abort. This does not
        // retroactively claim the job had terminated at the earlier cutoff.
        let deadline = Instant::now() + Duration::from_secs(1);
        let final_report = supervisor.shutdown_until(deadline, deadline).await;
        assert_eq!(final_report.cancelled, 1);
        assert_eq!(final_report.unfinished, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn overflowing_legacy_grace_fails_closed_without_panicking() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        supervisor.spawn(|_| std::future::pending()).unwrap();
        let now = Instant::now();
        let report = supervisor.shutdown(Duration::MAX, Duration::MAX).await;
        assert_eq!(Instant::now(), now);
        assert_eq!(report.cancelled as usize + report.unfinished, 1);
    }

    #[tokio::test]
    async fn dropping_owner_aborts_owned_future() {
        struct DropSignal(Option<oneshot::Sender<()>>);
        impl Drop for DropSignal {
            fn drop(&mut self) {
                let _ = self.0.take().unwrap().send(());
            }
        }
        let (dropped, wait) = oneshot::channel();
        let signal = DropSignal(Some(dropped));
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        supervisor
            .spawn(|_| async move {
                let _signal = signal;
                std::future::pending().await
            })
            .unwrap();
        drop(supervisor);
        tokio::time::timeout(Duration::from_secs(1), wait)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn rejects_invalid_names_and_identifier_exhaustion_without_running_factory() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        assert!(matches!(
            supervisor.spawn_named("bad\nname", |_| async { Ok(()) }),
            Err(SpawnError::InvalidName)
        ));
        supervisor.next_id = u64::MAX;
        assert!(matches!(
            supervisor.spawn(|_| -> std::future::Ready<Result<(), TaskFailure>> {
                panic!("exhausted factory must not be called")
            }),
            Err(SpawnError::IdentifiersExhausted)
        ));
        assert_eq!(supervisor.reap().unfinished, 0);
    }
}
