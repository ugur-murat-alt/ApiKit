//! A shared adapter boundary; no retry or independent request lifecycle.
use crate::{core::OperationContext, RequestCancellation, RequestContext};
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
    context: OperationContext,
    #[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql"))]
    sql_metrics: Option<apikit_core::metrics::OperationMetrics>,
}

impl OperationBudget {
    pub fn new(deadline: Instant, cancellation: RequestCancellation) -> Self {
        Self {
            context: OperationContext::new(deadline.into(), cancellation.child_token()),
            #[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql"))]
            sql_metrics: None,
        }
    }

    pub fn from_request(context: &RequestContext, cancellation: &RequestCancellation) -> Self {
        Self::from_context(&context.operation_context(cancellation))
    }

    /// Reuse a resilience, secret-resolution or supervisor operation's exact
    /// deadline and cancellation. Constructing an adapter budget never renews it.
    pub fn from_context(context: &OperationContext) -> Self {
        Self {
            context: context.clone(),
            #[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql"))]
            sql_metrics: None,
        }
    }

    /// An explicit budget for offline jobs such as migrations.
    pub fn standalone(duration: Duration) -> Result<Self, OperationError> {
        let deadline = tokio::time::Instant::now()
            .checked_add(duration)
            .ok_or(OperationError::Deadline)?;
        Ok(Self::new(deadline.into_std(), RequestCancellation::new()))
    }

    pub fn tightened(&self, limit: Duration) -> Self {
        let deadline = tokio::time::Instant::now()
            .checked_add(limit)
            .unwrap_or(self.context.deadline());
        Self {
            context: self.context.child(deadline),
            #[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql"))]
            sql_metrics: self.sql_metrics.clone(),
        }
    }

    /// Attach an already registered SQL series to existing native helpers.
    /// This preserves the same absolute deadline and cancellation ownership.
    #[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql"))]
    pub fn with_sql_metrics(
        mut self,
        metrics: apikit_core::metrics::OperationMetrics,
    ) -> Result<Self, apikit_core::metrics::MetricsError> {
        if metrics.kind() != apikit_core::metrics::OperationKind::Sql {
            return Err(apikit_core::metrics::MetricsError::WrongKind);
        }
        self.sql_metrics = Some(metrics);
        Ok(self)
    }

    #[cfg(any(feature = "postgres", feature = "sqlite", feature = "mysql"))]
    pub(crate) fn sql_metrics(&self) -> Option<&apikit_core::metrics::OperationMetrics> {
        self.sql_metrics.as_ref()
    }

    pub fn check(&self) -> Result<(), OperationError> {
        self.context.check().map_err(Into::into)
    }

    /// The original context, for explicit dependency resilience without a new deadline.
    pub fn operation_context(&self) -> &OperationContext {
        &self.context
    }

    /// Bounds the awaited future, not the external side effects of a command.
    pub async fn run<T>(&self, future: impl Future<Output = T>) -> Result<T, OperationError> {
        self.context.run(future).await.map_err(Into::into)
    }
}

impl From<crate::core::OperationError> for OperationError {
    fn from(error: crate::core::OperationError) -> Self {
        match error {
            crate::core::OperationError::Deadline => Self::Deadline,
            crate::core::OperationError::Cancelled => Self::Cancelled,
        }
    }
}
