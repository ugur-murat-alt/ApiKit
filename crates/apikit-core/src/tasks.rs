use serde::Serialize;
use std::{future::Future, time::Duration};
use tokio::task::{JoinError, JoinSet};
use tokio_util::sync::CancellationToken;

/// Owner of cooperative async jobs. No detached tasks; completed jobs are
/// reaped before accepting more work. Do not use for blocking/CPU-bound jobs.
pub struct TaskSupervisor {
    tasks: JoinSet<Result<(), TaskFailure>>,
    cancellation: CancellationToken,
    capacity: usize,
    report: TaskReport,
}

#[derive(Debug, thiserror::Error)]
#[error("background task failed")]
pub struct TaskFailure;

#[derive(Debug, Clone, Default, Serialize)]
pub struct TaskReport {
    pub completed: u64,
    pub failed: u64,
    pub panicked: u64,
    pub cancelled: u64,
    pub unfinished: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    #[error("invalid task capacity")]
    InvalidCapacity,
    #[error("task capacity exhausted")]
    Capacity,
    #[error("task supervisor is closing")]
    Closed,
}

impl TaskSupervisor {
    pub fn new(capacity: usize) -> Result<Self, SpawnError> {
        if capacity == 0 {
            return Err(SpawnError::InvalidCapacity);
        }
        Ok(Self {
            tasks: JoinSet::new(),
            cancellation: CancellationToken::new(),
            capacity,
            report: TaskReport::default(),
        })
    }

    fn record(&mut self, result: Result<Result<(), TaskFailure>, JoinError>) {
        let counter = match result {
            Ok(Ok(())) => &mut self.report.completed,
            Ok(Err(_)) => &mut self.report.failed,
            Err(error) if error.is_panic() => &mut self.report.panicked,
            Err(_) => &mut self.report.cancelled,
        };
        *counter = counter.saturating_add(1);
    }

    pub fn reap(&mut self) -> TaskReport {
        while let Some(result) = self.tasks.try_join_next() {
            self.record(result);
        }
        let mut report = self.report.clone();
        report.unfinished = self.tasks.len();
        report
    }

    pub fn spawn<F, Fut>(&mut self, job: F) -> Result<(), SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.reap();
        if self.cancellation.is_cancelled() {
            return Err(SpawnError::Closed);
        }
        if self.tasks.len() >= self.capacity {
            return Err(SpawnError::Capacity);
        }
        self.tasks.spawn(job(self.cancellation.child_token()));
        Ok(())
    }

    /// Cooperative cancellation, then forced abort after the grace period.
    /// Abort is not proof of rollback or termination of blocking native work.
    pub async fn shutdown(mut self, grace: Duration, abort_grace: Duration) -> TaskReport {
        self.cancellation.cancel();
        if tokio::time::timeout(grace, self.drain()).await.is_err() {
            self.tasks.abort_all();
            let _ = tokio::time::timeout(abort_grace, self.drain()).await;
        }
        self.reap()
    }

    async fn drain(&mut self) {
        while let Some(result) = self.tasks.join_next().await {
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
    #[tokio::test]
    async fn capacity_and_cooperative_shutdown() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        supervisor
            .spawn(|token| async move {
                token.cancelled().await;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            supervisor.spawn(|_| async { Ok(()) }),
            Err(SpawnError::Capacity)
        ));
        let report = supervisor
            .shutdown(Duration::from_secs(1), Duration::from_secs(1))
            .await;
        assert_eq!(report.completed, 1);
        assert_eq!(report.unfinished, 0);
    }
    #[tokio::test]
    async fn noncooperative_async_job_is_aborted() {
        let mut supervisor = TaskSupervisor::new(1).unwrap();
        supervisor
            .spawn(|_| async { std::future::pending::<Result<(), TaskFailure>>().await })
            .unwrap();
        let report = supervisor
            .shutdown(Duration::from_millis(5), Duration::from_secs(1))
            .await;
        assert_eq!(report.cancelled, 1);
        assert_eq!(report.unfinished, 0);
    }
}
