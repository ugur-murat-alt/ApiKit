use crate::{Access, ApiError, RequestContext, TraceCapture};
use axum::{
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

/// Explicit policy, shared by all endpoints referring to its name.
/// Access must match the endpoint declaration. Limits can only tighten the app budget.
#[derive(Clone, Debug)]
pub struct PolicyProfile {
    pub access: Access,
    pub timeout: Duration,
    pub concurrency: usize,
}

impl PolicyProfile {
    pub fn new(access: Access, timeout: Duration, concurrency: usize) -> Self {
        Self {
            access,
            timeout,
            concurrency,
        }
    }
}

#[derive(Clone)]
pub(crate) struct PolicyRuntime {
    pub profile: PolicyProfile,
    pub permits: Arc<Semaphore>,
}

pub(crate) async fn apply(
    State(policy): State<PolicyRuntime>,
    mut request: Request,
    next: Next,
) -> Response {
    let trace = request.extensions().get::<TraceCapture>().cloned();
    let Ok(_permit) = policy.permits.try_acquire() else {
        if let Some(t) = &trace {
            t.record("policy_budget", "rejected");
        }
        return ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "policy_capacity_exceeded",
            "Policy capacity exceeded.",
        )
        .into_response();
    };
    if let Some(t) = &trace {
        t.record("policy_budget", "accepted");
    }
    let now = Instant::now();
    let mut budget = policy.profile.timeout;
    if let Some(context) = request.extensions_mut().get_mut::<RequestContext>() {
        budget = budget.min(context.remaining());
        context.deadline = now + budget;
    }
    match tokio::time::timeout(budget, next.run(request)).await {
        Ok(response) => response,
        Err(_) => {
            if let Some(t) = &trace {
                t.record("policy_deadline", "exceeded");
            }
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "policy_deadline_exceeded",
                "Policy deadline exceeded.",
            )
            .into_response()
        }
    }
}
