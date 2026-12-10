use crate::trace_context::TraceContext;
use std::future::Future;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// A caller-owned absolute deadline and cooperative cancellation signal.
/// No new task or renewed timeout is created when a child operation starts.
#[derive(Clone, Debug)]
pub struct OperationContext {
    deadline: Instant,
    cancellation: CancellationToken,
    trace: Option<TraceContext>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OperationError {
    #[error("operation cancelled")]
    Cancelled,
    #[error("operation deadline elapsed")]
    Deadline,
}

impl OperationContext {
    pub fn new(deadline: Instant, cancellation: CancellationToken) -> Self {
        Self {
            deadline,
            cancellation,
            trace: None,
        }
    }

    /// Attach validated correlation metadata to the same operation budget.
    /// Trace data never changes identity, authorization or the deadline.
    pub fn with_trace_context(mut self, trace: TraceContext) -> Self {
        self.trace = Some(trace);
        self
    }

    pub fn trace_context(&self) -> Option<&TraceContext> {
        self.trace.as_ref()
    }

    pub fn deadline(&self) -> Instant {
        self.deadline
    }

    pub fn child(&self, deadline: Instant) -> Self {
        Self {
            deadline: self.deadline.min(deadline),
            cancellation: self.cancellation.child_token(),
            trace: self.trace.clone(),
        }
    }

    pub fn check(&self) -> Result<(), OperationError> {
        if self.cancellation.is_cancelled() {
            Err(OperationError::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(OperationError::Deadline)
        } else {
            Ok(())
        }
    }

    pub async fn run<T>(&self, future: impl Future<Output = T>) -> Result<T, OperationError> {
        self.check()?;
        tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => Err(OperationError::Cancelled),
            _ = tokio::time::sleep_until(self.deadline) => Err(OperationError::Deadline),
            result = future => {
                self.check()?;
                Ok(result)
            }
        }
    }
}
