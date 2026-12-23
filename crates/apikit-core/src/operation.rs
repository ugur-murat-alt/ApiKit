use crate::trace_context::TraceContext;
use pin_project_lite::pin_project;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::time::{Instant, Sleep};
use tokio_util::sync::{CancellationToken, WaitForCancellationFuture};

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

    /// Completes when the caller stops waiting. Work driven by [`Self::run`] is
    /// dropped instead and never needs this; use it to tell work that outlives
    /// a dropped future, such as a blocking thread or a child process.
    pub async fn cancelled(&self) {
        self.cancellation.cancelled().await;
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

    pub fn run<'a, T>(
        &'a self,
        future: impl Future<Output = T> + 'a,
    ) -> impl Future<Output = Result<T, OperationError>> + 'a {
        OperationFuture {
            context: self,
            future: Some(future),
            waiters: OperationWaiters {
                cancelled: None,
                deadline: None,
            },
        }
    }
}

pin_project! {
    // Keep the operation in one pinned slot. An async wrapper that moves an
    // already captured operation into pin! retains space for both copies of
    // its state, including every nested request/adapter future.
    struct OperationFuture<'a, F> {
        context: &'a OperationContext,
        #[pin]
        future: Option<F>,
        #[pin]
        waiters: OperationWaiters<'a>,
    }
}

pin_project! {
    // Native waiter bookkeeping is independent of the producer's future type.
    // Keep its pinned storage inline while sharing the pending path's code.
    struct OperationWaiters<'a> {
        #[pin]
        cancelled: Option<WaitForCancellationFuture<'a>>,
        #[pin]
        deadline: Option<Sleep>,
    }
}

impl<'a> OperationWaiters<'a> {
    #[inline]
    fn registered(&self) -> bool {
        self.cancelled.is_some()
    }

    #[inline(never)]
    fn poll_before_operation(
        self: Pin<&mut Self>,
        context: &'a OperationContext,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), OperationError>> {
        let mut this = self.project();
        if this.cancelled.is_none() {
            // A pending first poll may itself cancel or exhaust the budget.
            context.check()?;
            this.cancelled.set(Some(context.cancellation.cancelled()));
            this.deadline
                .set(Some(tokio::time::sleep_until(context.deadline)));
        }
        // Preserve biased cancellation, deadline, then operation polling.
        // Both native waiters are created only for a pending operation.
        drop(std::task::ready!(tokio::task::coop::poll_proceed(cx)));
        if this
            .cancelled
            .as_mut()
            .as_pin_mut()
            .unwrap()
            .poll(cx)
            .is_ready()
        {
            return Poll::Ready(Err(OperationError::Cancelled));
        }
        if this
            .deadline
            .as_mut()
            .as_pin_mut()
            .unwrap()
            .poll(cx)
            .is_ready()
        {
            return Poll::Ready(Err(OperationError::Deadline));
        }
        Poll::Ready(Ok(()))
    }

    #[inline(never)]
    fn clear(self: Pin<&mut Self>) {
        let mut this = self.project();
        this.cancelled.set(None);
        this.deadline.set(None);
    }
}

impl<F: Future> Future for OperationFuture<'_, F> {
    type Output = Result<F::Output, OperationError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut this = self.project();
        assert!(this.future.is_some(), "operation polled after completion");
        let result = (|| {
            if !this.waiters.as_ref().registered() {
                this.context.check()?;
                // Match select!'s cooperative boundary without retaining a
                // charge across the operation's own cooperative work.
                drop(std::task::ready!(tokio::task::coop::poll_proceed(cx)));
                if let Poll::Ready(output) = this.future.as_mut().as_pin_mut().unwrap().poll(cx) {
                    this.context.check()?;
                    return Poll::Ready(Ok(output));
                }
            }
            std::task::ready!(this
                .waiters
                .as_mut()
                .poll_before_operation(this.context, cx))?;
            match this.future.as_mut().as_pin_mut().unwrap().poll(cx) {
                Poll::Ready(output) => {
                    this.context.check()?;
                    Poll::Ready(Ok(output))
                }
                Poll::Pending => Poll::Pending,
            }
        })();
        if result.is_ready() {
            // Drop the producer and unregister waiters before publishing a
            // terminal result, even if the caller retains the completed future.
            this.future.set(None);
            if this.waiters.as_ref().registered() {
                this.waiters.clear();
            }
        }
        result
    }
}
