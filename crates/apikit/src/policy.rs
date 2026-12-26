use crate::{error::Interruption, Access, ApiError, AppError, Config, TraceCapture};
use axum::http::StatusCode;
use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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

    pub(crate) fn check(&self, config: &Config) -> Result<(), AppError> {
        if self.timeout.is_zero() || self.timeout > config.request_timeout {
            return Err(AppError::Invalid(
                "policy timeout must be nonzero and no greater than the application timeout".into(),
            ));
        }
        if self.concurrency == 0 || self.concurrency > config.max_concurrent_requests {
            return Err(AppError::Invalid(
                "policy concurrency must be nonzero and no greater than application capacity"
                    .into(),
            ));
        }
        if matches!(&self.access, Access::Permission(permission) if permission.trim().is_empty()) {
            return Err(AppError::Invalid("empty policy permission".into()));
        }
        Ok(())
    }
}

/// Optional endpoint limits applied by [`crate::Api::route_with_limits`].
///
/// `None` inherits its parent limit. An override must be nonzero and must not
/// exceed the named profile (or application limit when no profile is selected).
/// Body size inherits the application limit because profiles do not change it.
/// Access is intentionally not overridable here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestLimits {
    pub timeout: Option<Duration>,
    pub concurrency: Option<usize>,
    pub max_body_bytes: Option<usize>,
}

impl RequestLimits {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Cap this endpoint independently while retaining application and shared
    /// profile capacity checks. Requests never queue for a permit.
    pub fn concurrency(mut self, concurrency: usize) -> Self {
        self.concurrency = Some(concurrency);
        self
    }

    pub fn max_body_bytes(mut self, max_body_bytes: usize) -> Self {
        self.max_body_bytes = Some(max_body_bytes);
        self
    }
}

/// Reusable route configuration resolved by the existing request coordinator.
/// Endpoint access remains explicit; authorization cannot make a public route
/// protected implicitly or relax an existing profile. Cloning occurs at build
/// time and does not introduce a policy resolver on the request path.
#[derive(Clone, Default)]
pub struct RoutePolicy {
    pub(crate) limits: RequestLimits,
    pub(crate) authorization: Option<apikit_core::identity::AuthorizationPolicy>,
    #[cfg(feature = "traffic")]
    pub(crate) traffic: crate::traffic::TrafficPolicy,
}

impl RoutePolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn limits(mut self, limits: RequestLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn authorization(
        mut self,
        authorization: apikit_core::identity::AuthorizationPolicy,
    ) -> Self {
        self.authorization = Some(authorization);
        self
    }

    #[cfg(feature = "traffic")]
    pub fn traffic(mut self, traffic: crate::traffic::TrafficPolicy) -> Self {
        self.traffic = traffic;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BudgetScope {
    Global,
    Policy,
    Endpoint,
    Upstream,
}

impl BudgetScope {
    pub(crate) fn deadline_stage(self) -> &'static str {
        match self {
            Self::Global => "global_deadline",
            Self::Policy => "policy_deadline",
            Self::Endpoint => "endpoint_deadline",
            Self::Upstream => "upstream_deadline",
        }
    }

    pub(crate) fn deadline_error(self) -> ApiError {
        let (code, detail) = match self {
            Self::Global | Self::Upstream => {
                ("request_deadline_exceeded", "Request deadline exceeded.")
            }
            Self::Policy => ("policy_deadline_exceeded", "Policy deadline exceeded."),
            Self::Endpoint => ("endpoint_deadline_exceeded", "Endpoint deadline exceeded."),
        };
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, code, detail)
            .interrupted(Interruption::Deadline)
    }

    fn capacity_stage(self) -> &'static str {
        match self {
            Self::Global | Self::Upstream => "global_budget",
            Self::Policy => "policy_budget",
            Self::Endpoint => "endpoint_budget",
        }
    }

    fn capacity_error(self) -> ApiError {
        let (code, detail) = match self {
            Self::Global | Self::Upstream => ("capacity_exceeded", "Service capacity exceeded."),
            Self::Policy => ("policy_capacity_exceeded", "Policy capacity exceeded."),
            Self::Endpoint => ("endpoint_capacity_exceeded", "Endpoint capacity exceeded."),
        };
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, code, detail)
            .interrupted(Interruption::Capacity)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedLimits {
    pub timeout: Duration,
    pub max_body_bytes: usize,
    pub endpoint_concurrency: Option<usize>,
    pub deadline_scope: BudgetScope,
}

/// Resolve once during configuration, before any resource I/O. Lower-priority
/// settings may tighten limits but cannot silently widen an inherited budget.
pub(crate) fn resolve_limits(
    config: &Config,
    profile: Option<&PolicyProfile>,
    limits: RequestLimits,
) -> Result<ResolvedLimits, AppError> {
    let mut timeout = config.request_timeout;
    let mut concurrency = config.max_concurrent_requests;
    let mut deadline_scope = BudgetScope::Global;
    if let Some(profile) = profile {
        profile.check(config)?;
        if profile.timeout < timeout {
            timeout = profile.timeout;
            deadline_scope = BudgetScope::Policy;
        }
        concurrency = profile.concurrency;
    }
    if let Some(value) = limits.timeout {
        if value.is_zero() || value > timeout {
            return Err(AppError::Invalid(
                "endpoint timeout must be nonzero and no greater than its inherited timeout".into(),
            ));
        }
        if value < timeout {
            timeout = value;
            deadline_scope = BudgetScope::Endpoint;
        }
    }
    if let Some(value) = limits.concurrency {
        if value == 0 || value > concurrency {
            return Err(AppError::Invalid(
                "endpoint concurrency must be nonzero and no greater than its inherited capacity"
                    .into(),
            ));
        }
    }
    let max_body_bytes = limits.max_body_bytes.unwrap_or(config.max_body_bytes);
    if max_body_bytes == 0 || max_body_bytes > config.max_body_bytes {
        return Err(AppError::Invalid(
            "endpoint body limit must be nonzero and no greater than the application body limit"
                .into(),
        ));
    }
    Ok(ResolvedLimits {
        timeout,
        max_body_bytes,
        endpoint_concurrency: limits.concurrency,
        deadline_scope,
    })
}

/// Runtime capacities selected after Axum has matched the route and method.
/// All endpoint instances share the same application semaphore; references to a
/// named profile additionally share its semaphore.
#[derive(Clone)]
pub(crate) struct RequestBudget {
    global: Arc<Semaphore>,
    policy: Option<Arc<Semaphore>>,
    endpoint: Option<Arc<Semaphore>>,
    /// The route serves an operation, whose work may outlive the request.
    #[cfg(feature = "operations")]
    pub(crate) shares_lease: bool,
}

impl RequestBudget {
    pub(crate) fn new(
        global: Arc<Semaphore>,
        policy: Option<Arc<Semaphore>>,
        endpoint_concurrency: Option<usize>,
    ) -> Self {
        Self {
            global,
            policy,
            endpoint: endpoint_concurrency.map(|count| Arc::new(Semaphore::new(count))),
            #[cfg(feature = "operations")]
            shares_lease: false,
        }
    }

    /// The operation's own limit alone, for a transport whose route already
    /// holds the application and profile permits.
    #[cfg(feature = "operations")]
    pub(crate) fn try_acquire_endpoint(&self) -> Result<Option<OwnedSemaphorePermit>, ApiError> {
        self.endpoint
            .as_ref()
            .map(|semaphore| acquire(semaphore, BudgetScope::Endpoint, None))
            .transpose()
    }

    /// Acquire in precedence order without waiting. A later rejection drops
    /// earlier permits automatically, including when the caller is cancelled.
    pub(crate) fn try_acquire(
        &self,
        trace: Option<&TraceCapture>,
    ) -> Result<BudgetLease, ApiError> {
        let global = acquire(&self.global, BudgetScope::Global, trace)?;
        let policy = self
            .policy
            .as_ref()
            .map(|semaphore| acquire(semaphore, BudgetScope::Policy, trace))
            .transpose()?;
        let endpoint = self
            .endpoint
            .as_ref()
            .map(|semaphore| acquire(semaphore, BudgetScope::Endpoint, trace))
            .transpose()?;
        Ok(BudgetLease {
            _global: global,
            _policy: policy,
            _endpoint: endpoint,
        })
    }
}

fn acquire(
    semaphore: &Arc<Semaphore>,
    scope: BudgetScope,
    trace: Option<&TraceCapture>,
) -> Result<OwnedSemaphorePermit, ApiError> {
    match semaphore.clone().try_acquire_owned() {
        Ok(permit) => {
            if let Some(trace) = trace {
                trace.record(scope.capacity_stage(), "accepted");
            }
            Ok(permit)
        }
        Err(_) => {
            if let Some(trace) = trace {
                trace.record(scope.capacity_stage(), "rejected");
            }
            Err(scope.capacity_error())
        }
    }
}

/// Held through response-body completion, failure or drop.
pub(crate) struct BudgetLease {
    _global: OwnedSemaphorePermit,
    _policy: Option<OwnedSemaphorePermit>,
    _endpoint: Option<OwnedSemaphorePermit>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        Config {
            request_timeout: Duration::from_secs(10),
            max_concurrent_requests: 8,
            max_body_bytes: 1024,
        }
    }

    #[test]
    fn limits_inherit_and_only_tighten() {
        let config = config();
        let profile = PolicyProfile::new(Access::Public, Duration::from_secs(3), 4);
        let inherited = resolve_limits(&config, Some(&profile), RequestLimits::new()).unwrap();
        assert_eq!(inherited.timeout, profile.timeout);
        assert_eq!(inherited.deadline_scope, BudgetScope::Policy);
        assert_eq!(inherited.max_body_bytes, config.max_body_bytes);
        assert_eq!(inherited.endpoint_concurrency, None);
        let limits = RequestLimits::new()
            .timeout(Duration::from_secs(1))
            .concurrency(2)
            .max_body_bytes(32);
        let resolved = resolve_limits(&config, Some(&profile), limits).unwrap();
        assert_eq!(resolved.timeout, Duration::from_secs(1));
        assert_eq!(resolved.deadline_scope, BudgetScope::Endpoint);
        assert_eq!(resolved.endpoint_concurrency, Some(2));
        assert_eq!(resolved.max_body_bytes, 32);
    }

    #[test]
    fn widening_and_zero_overrides_are_rejected() {
        let config = config();
        let profile = PolicyProfile::new(Access::Public, Duration::from_secs(3), 4);
        for invalid in [
            RequestLimits::new().timeout(Duration::ZERO),
            RequestLimits::new().timeout(Duration::from_secs(4)),
            RequestLimits::new().concurrency(0),
            RequestLimits::new().concurrency(5),
            RequestLimits::new().max_body_bytes(0),
            RequestLimits::new().max_body_bytes(1025),
        ] {
            assert!(resolve_limits(&config, Some(&profile), invalid).is_err());
        }
        for invalid in [
            RequestLimits::new().timeout(Duration::from_secs(11)),
            RequestLimits::new().concurrency(9),
        ] {
            assert!(resolve_limits(&config, None, invalid).is_err());
        }
    }

    #[test]
    fn equal_deadlines_keep_the_higher_priority_scope() {
        let config = config();
        let profile = PolicyProfile::new(Access::Public, config.request_timeout, 4);
        let resolved = resolve_limits(
            &config,
            Some(&profile),
            RequestLimits::new().timeout(config.request_timeout),
        )
        .unwrap();
        assert_eq!(resolved.deadline_scope, BudgetScope::Global);
        let profile = PolicyProfile::new(Access::Public, Duration::from_secs(3), 4);
        let resolved = resolve_limits(
            &config,
            Some(&profile),
            RequestLimits::new().timeout(profile.timeout),
        )
        .unwrap();
        assert_eq!(resolved.deadline_scope, BudgetScope::Policy);
    }

    #[test]
    fn invalid_profiles_are_rejected_without_a_route() {
        let config = config();
        for invalid in [
            PolicyProfile::new(Access::Public, Duration::ZERO, 1),
            PolicyProfile::new(Access::Public, Duration::from_secs(11), 1),
            PolicyProfile::new(Access::Public, Duration::from_secs(1), 0),
            PolicyProfile::new(Access::Public, Duration::from_secs(1), 9),
            PolicyProfile::new(Access::Permission(" ".into()), Duration::from_secs(1), 1),
        ] {
            assert!(invalid.check(&config).is_err());
        }
    }
}
