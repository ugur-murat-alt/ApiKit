//! A shared adapter boundary; no retry or independent request lifecycle.
use crate::{RequestCancellation, RequestContext};
use std::{
    future::Future,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OperationError {
    #[error("dependency deadline exceeded")]
    Deadline,
    #[error("dependency operation cancelled")]
    Cancelled,
}

/// Absolute monotonic deadline. An optional adapter limit can only shorten it.
#[derive(Clone)]
pub struct OperationBudget {
    deadline: Instant,
    cancellation: RequestCancellation,
}

impl OperationBudget {
    pub fn new(deadline: Instant, cancellation: RequestCancellation) -> Self {
        Self {
            deadline,
            cancellation,
        }
    }

    pub fn from_request(context: &RequestContext, cancellation: &RequestCancellation) -> Self {
        Self::new(context.deadline, cancellation.clone())
    }

    /// An explicit budget for offline jobs such as migrations.
    pub fn standalone(duration: Duration) -> Result<Self, OperationError> {
        let deadline = Instant::now()
            .checked_add(duration)
            .ok_or(OperationError::Deadline)?;
        Ok(Self::new(deadline, RequestCancellation::new()))
    }

    pub fn tightened(&self, limit: Duration) -> Self {
        let deadline = Instant::now()
            .checked_add(limit)
            .map_or(self.deadline, |d| d.min(self.deadline));
        Self::new(deadline, self.cancellation.clone())
    }

    pub fn check(&self) -> Result<(), OperationError> {
        if self.cancellation.is_cancelled() {
            return Err(OperationError::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(OperationError::Deadline);
        }
        Ok(())
    }

    /// Bounds the awaited future, not the external side effects of a command.
    pub async fn run<T>(&self, future: impl Future<Output = T>) -> Result<T, OperationError> {
        self.check()?;
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(OperationError::Cancelled),
            _ = tokio::time::sleep_until(self.deadline.into()) => Err(OperationError::Deadline),
            result = future => Ok(result),
        }
    }
}
