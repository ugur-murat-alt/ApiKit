//! Work a function hands over: it keeps the call's admission until it ends, so
//! capacity stays honest and an application drain waits for it.
use super::{guarded, notify, outcome, panicked, Call, OperationEvent, Runtime};
use crate::{error::Interruption, request::CallLease, ApiError, ApiResult};
use apikit_core::metrics::OperationOutcome;
use axum::http::StatusCode;
use std::{
    future::Future,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::oneshot, time::Instant};
use tracing::Instrument;

impl Call {
    /// Run work that must not stop halfway once it has begun, such as writing a
    /// file and then recording it.
    ///
    /// The call is checked as by [`Call::check`]; if it may still act, `work`
    /// starts and from then on no longer depends on the caller. A lost
    /// connection, a cancellation or the operation's deadline ends the wait for
    /// it, not the work. It ends on its own, at `limit`, or when an application
    /// shutdown has used up `LifecycleConfig::drain_timeout`, which waits for
    /// it. A caller that was told "cancelled" or "deadline exceeded" therefore
    /// does not know whether the effect happened.
    ///
    /// An error nobody waits for any more goes to [`super::Operations::observe`]
    /// as an [`OperationEvent::abandoned`] event.
    pub async fn finish<T: Send + 'static>(
        &self,
        limit: Duration,
        work: impl Future<Output = ApiResult<T>> + Send + 'static,
    ) -> ApiResult<T> {
        let (runtime, lease) = self.hand_over()?;
        let started = Instant::now();
        let deadline = started
            .checked_add(limit)
            .ok_or_else(|| ApiError::unexpected("the limit of finish is out of range"))?;
        let (sender, receiver) = oneshot::channel();
        let call = self.clone();
        // Owned by the lease: a drain waits for it and the forced phase of the
        // same drain ends it, so the detached handle is never the only owner.
        tokio::spawn(
            async move {
                let result = tokio::select! {
                    biased;
                    result = guarded(work) => result,
                    _ = tokio::time::sleep_until(deadline) => Err(unfinished()),
                    _ = runtime.control.forced_waiter() => Err(unfinished()),
                };
                if let Err(Err(error)) = sender.send(result) {
                    abandoned(&runtime, &call, started, &error);
                }
                drop(lease);
            }
            .in_current_span(),
        );
        delivered(receiver).await
    }

    /// Run a blocking function, such as a synchronous database driver, a file
    /// system walk or a heavy computation, away from the async threads.
    ///
    /// It waits for one of [`super::Operations::blocking_threads`] within the
    /// call's own deadline. A running blocking function cannot be stopped: when
    /// the caller is gone it runs on, still counted against every concurrency
    /// limit of the call. A long one asks [`Call::check`] between its steps.
    pub async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> ApiResult<T> + Send + 'static,
    ) -> ApiResult<T> {
        let (runtime, lease) = self.hand_over()?;
        let thread = runtime
            .blocking
            .clone()
            .acquire_owned()
            .await
            .map_err(ApiError::unexpected)?;
        let (sender, receiver) = oneshot::channel();
        let call = self.clone();
        let span = tracing::Span::current();
        tokio::task::spawn_blocking(move || {
            // Declared first, released last.
            let _held = (lease, thread);
            // The caller may have left while this waited for a thread.
            if sender.is_closed() {
                return;
            }
            let started = Instant::now();
            let result = span.in_scope(|| {
                catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|panic| Err(panicked(panic)))
            });
            if let Err(Err(error)) = sender.send(result) {
                // Stopping early because the caller left is the expected end.
                if outcome(Some(&error)) == OperationOutcome::ServerError {
                    abandoned(&runtime, &call, started, &error);
                }
            }
        });
        delivered(receiver).await
    }

    // The transport stops holding the lease when the call ends. A `Call` kept
    // beyond that point can start nothing new.
    fn hand_over(&self) -> ApiResult<(Arc<Runtime>, Arc<CallLease>)> {
        self.check()?;
        let lease = self
            .0
            .lease
            .upgrade()
            .ok_or(apikit_core::OperationError::Cancelled)?;
        Ok((self.0.state.operations_runtime()?.clone(), lease))
    }
}

fn unfinished() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "completion_deadline_exceeded",
        "The work did not finish in time. Its effect is unknown.",
    )
    .interrupted(Interruption::Deadline)
}

async fn delivered<T>(receiver: oneshot::Receiver<ApiResult<T>>) -> ApiResult<T> {
    receiver
        .await
        .unwrap_or_else(|_| Err(ApiError::unexpected("the runtime dropped handed-over work")))
}

pub(super) fn abandoned(runtime: &Runtime, call: &Call, started: Instant, error: &ApiError) {
    match &runtime.observer {
        Some(observer) => notify(
            observer,
            &OperationEvent {
                name: call.name(),
                operation: Some(&call.0.operation),
                principal: call.principal(),
                elapsed: started.elapsed(),
                outcome: outcome(Some(error)),
                error: Some(error),
                abandoned: true,
            },
        ),
        None => tracing::error!(
            operation = &*call.0.operation.name,
            code = error.code(),
            "operation_work_failed_after_its_call"
        ),
    }
}
