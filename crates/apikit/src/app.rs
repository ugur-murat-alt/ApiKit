use crate::{
    auth::Authenticator,
    endpoint::{matches_path, route_priority, route_shape},
    policy::{resolve_limits, RequestBudget},
    request::{self, RequestRuntime},
    Access, ApiError, Authorizer, CorsPolicy, Endpoint, PolicyProfile, RequestLimits,
};
use apikit_core::{
    identity::{AuthorizationPolicy, Permission},
    LifecycleError, Registry, ResourceGraph, ResourceReport, ResourceSpec, RunningResources,
    StopFailure,
};
use axum::{
    extract::DefaultBodyLimit,
    handler::Handler,
    http::StatusCode,
    middleware,
    response::IntoResponse,
    routing::{on, MethodRouter},
    Json, Router,
};
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    net::SocketAddr,
    sync::Arc,
    time::Duration,
};
use thiserror::Error;
use tokio::sync::Semaphore;
use tower_http::limit::RequestBodyLimitLayer;

#[derive(Clone, Debug)]
pub struct Config {
    pub request_timeout: Duration,
    pub max_concurrent_requests: usize,
    pub max_body_bytes: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(10),
            max_concurrent_requests: 128,
            max_body_bytes: 2 * 1024 * 1024,
        }
    }
}

impl Config {
    fn check(&self) -> Result<(), AppError> {
        if self.request_timeout.is_zero()
            || self.request_timeout > Duration::from_secs(3600)
            || self.max_concurrent_requests == 0
            || self.max_concurrent_requests > Semaphore::MAX_PERMITS
            || self.max_body_bytes == 0
        {
            return Err(AppError::Invalid("invalid request resource limits".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum AppError {
    #[error("invalid API configuration: {0}")]
    Invalid(String),
    #[error(transparent)]
    Lifecycle(#[from] LifecycleError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("resource shutdown failures: {0:?}")]
    Shutdown(Vec<StopFailure>),
}

#[derive(Clone)]
pub struct AppState {
    registry: Registry,
}
impl AppState {
    pub fn resources(&self) -> &Registry {
        &self.registry
    }
}

struct Registered {
    endpoint: Endpoint,
    limits: RequestLimits,
    authorization: Option<AuthorizationPolicy>,
    router: MethodRouter<AppState>,
}

pub struct Api {
    name: String,
    version: String,
    config: Config,
    graph: ResourceGraph,
    routes: Vec<Registered>,
    authorizer: Option<Arc<dyn Authorizer>>,
    authenticator: Option<Arc<dyn Authenticator>>,
    cors: Option<CorsPolicy>,
    isolated_test: bool,
    policies: Vec<(String, PolicyProfile)>,
}

impl Api {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: "0.1.0".into(),
            config: Config::default(),
            graph: ResourceGraph::default(),
            routes: Vec::new(),
            authorizer: None,
            authenticator: None,
            cors: None,
            isolated_test: false,
            policies: Vec::new(),
        }
    }
    pub fn config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }
    pub fn resource(mut self, resource: ResourceSpec) -> Self {
        self.graph.add(resource);
        self
    }
    pub fn resource_parallelism(mut self, count: usize) -> Self {
        self.graph.set_parallelism(count);
        self
    }
    pub fn policy(mut self, name: impl Into<String>, profile: PolicyProfile) -> Self {
        self.policies.push((name.into(), profile));
        self
    }
    pub fn authorizer(mut self, authorizer: impl Authorizer) -> Self {
        self.authorizer = Some(Arc::new(authorizer));
        self
    }
    /// Install one credential verifier for protected routes. Its verified
    /// PrincipalContext is shared with authorization and handler extensions.
    /// A separately configured Authorizer adds checks; it cannot bypass this
    /// verifier or the route's declared permission requirements.
    pub fn authenticator(mut self, authenticator: impl Authenticator) -> Self {
        self.authenticator = Some(Arc::new(authenticator));
        self
    }
    /// Enable explicit CORS allowlists. No CORS headers are emitted by default.
    pub fn cors(mut self, policy: CorsPolicy) -> Self {
        self.cors = Some(policy);
        self
    }
    /// Application attestation, not a sandbox: only set after selecting test-only resources.
    pub fn isolated_test_environment(mut self, isolated: bool) -> Self {
        self.isolated_test = isolated;
        self
    }
    pub fn is_isolated_test(&self) -> bool {
        self.isolated_test
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }
    pub fn api_version(&self) -> &str {
        &self.version
    }
    pub fn route<H, T>(mut self, endpoint: Endpoint, handler: H) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.routes.push(Registered {
            router: on(endpoint.method.filter(), handler),
            endpoint,
            limits: RequestLimits::default(),
            authorization: None,
        });
        self
    }
    /// Register a route with limits that only tighten its application/profile budget.
    /// Existing endpoint metadata and access declarations remain unchanged.
    pub fn route_with_limits<H, T>(
        mut self,
        endpoint: Endpoint,
        limits: RequestLimits,
        handler: H,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.routes.push(Registered {
            router: on(endpoint.method.filter(), handler),
            endpoint,
            limits,
            authorization: None,
        });
        self
    }
    /// Add typed role/permission/tenant requirements to a protected endpoint.
    /// Requires an Authenticator; legacy header-only authorizers cannot supply
    /// verified identity. Resource-dependent rules require domain code with an
    /// authoritative ResourceContext and are rejected at route registration.
    pub fn route_authorized<H, T>(
        self,
        endpoint: Endpoint,
        authorization: AuthorizationPolicy,
        handler: H,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.route_authorized_with_limits(
            endpoint,
            RequestLimits::default(),
            authorization,
            handler,
        )
    }

    pub fn route_authorized_with_limits<H, T>(
        mut self,
        endpoint: Endpoint,
        limits: RequestLimits,
        authorization: AuthorizationPolicy,
        handler: H,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.routes.push(Registered {
            router: on(endpoint.method.filter(), handler),
            endpoint,
            limits,
            authorization: Some(authorization),
        });
        self
    }

    pub fn endpoints(&self) -> Vec<Endpoint> {
        self.routes
            .iter()
            .map(|route| {
                let mut endpoint = route.endpoint.clone();
                if endpoint.access != Access::Public {
                    if let Some(authenticator) = &self.authenticator {
                        let actual = authenticator.security_scheme();
                        if endpoint
                            .contract
                            .security
                            .as_ref()
                            .is_none_or(|declared| declared.matches_runtime(&actual))
                        {
                            endpoint.contract.security = Some(actual);
                        }
                    }
                }
                endpoint
            })
            .collect()
    }

    pub(crate) fn has_verified_authentication(&self) -> bool {
        self.authenticator.is_some()
    }

    pub(crate) fn authorization_for(&self, endpoint: &Endpoint) -> Option<&AuthorizationPolicy> {
        self.routes
            .iter()
            .find(|route| {
                route.endpoint.method == endpoint.method && route.endpoint.path == endpoint.path
            })
            .and_then(|route| route.authorization.as_ref())
    }

    /// Does not start resources or send requests.
    pub fn check(&self) -> Result<(), AppError> {
        self.config.check()?;
        if let Some(authenticator) = &self.authenticator {
            authenticator.check()?;
            if !authenticator.security_scheme().valid() {
                return Err(AppError::Invalid(
                    "invalid authenticator security scheme".into(),
                ));
            }
        }
        if let Some(cors) = &self.cors {
            cors.check()?;
        }
        self.graph.order()?;
        if self.name.trim().is_empty() || self.version.trim().is_empty() {
            return Err(AppError::Invalid("empty API name or version".into()));
        }
        let mut profiles = BTreeMap::new();
        for (name, profile) in &self.policies {
            if name.trim().is_empty() || profiles.insert(name.as_str(), profile).is_some() {
                return Err(AppError::Invalid("empty or duplicate policy name".into()));
            }
            profile.check(&self.config)?;
        }
        let mut pairs = HashSet::new();
        let mut shapes = BTreeMap::<String, String>::new();
        for route in &self.routes {
            let e = &route.endpoint;
            let profile = if let Some(name) = &e.policy {
                let profile = profiles
                    .get(name.as_str())
                    .ok_or_else(|| AppError::Invalid(format!("unknown policy: {name}")))?;
                if profile.access != e.access {
                    return Err(AppError::Invalid(format!(
                        "access mismatch for policy {name}"
                    )));
                }
                Some(*profile)
            } else {
                None
            };
            resolve_limits(&self.config, profile, route.limits)?;
            let shape = route_shape(&e.path)
                .ok_or_else(|| AppError::Invalid(format!("unsupported route path: {}", e.path)))?;
            if matches!(e.path.as_str(), "/health/live" | "/health/ready") {
                return Err(AppError::Invalid(format!("reserved route: {}", e.path)));
            }
            if let Some(previous) = shapes.insert(shape, e.path.clone()) {
                if previous != e.path {
                    return Err(AppError::Invalid(format!(
                        "conflicting route shapes: {previous} and {}",
                        e.path
                    )));
                }
            }
            if !pairs.insert((e.method, &e.path)) {
                return Err(AppError::Invalid(format!(
                    "duplicate endpoint: {} {}",
                    e.method.as_str(),
                    e.path
                )));
            }
            if !(200..300).contains(&e.success) {
                return Err(AppError::Invalid(format!(
                    "expected success must be 2xx: {}",
                    e.path
                )));
            }
            if e.access != Access::Public
                && self.authorizer.is_none()
                && self.authenticator.is_none()
            {
                return Err(AppError::Invalid(format!(
                    "protected endpoint without authorizer: {}",
                    e.path
                )));
            }
            if route.authorization.is_some()
                && (e.access == Access::Public || self.authenticator.is_none())
            {
                return Err(AppError::Invalid(
                    "principal policy requires a protected endpoint and authenticator".into(),
                ));
            }
            if route
                .authorization
                .as_ref()
                .is_some_and(AuthorizationPolicy::requires_resource)
            {
                return Err(AppError::Invalid(
                    "resource policy requires authoritative domain resource context".into(),
                ));
            }
            if e.access != Access::Public {
                if let Some(authenticator) = &self.authenticator {
                    if let Some(scheme) = &e.contract.security {
                        if !scheme.matches_runtime(&authenticator.security_scheme()) {
                            return Err(AppError::Invalid(
                                "endpoint security scheme does not match its authenticator".into(),
                            ));
                        }
                    }
                    if let Access::Permission(permission) = &e.access {
                        Permission::new(permission.clone()).map_err(|_| {
                            AppError::Invalid("invalid verified permission requirement".into())
                        })?;
                    }
                }
            }
            if matches!(&e.access, Access::Permission(p) if p.trim().is_empty()) {
                return Err(AppError::Invalid("empty permission".into()));
            }
            if let Some(smoke) = &e.smoke {
                if !matches_path(&e.path, &smoke.path) {
                    return Err(AppError::Invalid(format!(
                        "smoke fixture does not match {}",
                        e.path
                    )));
                }
                let priority = route_priority(&e.path);
                let shadowed = self
                    .routes
                    .iter()
                    .map(|r| r.endpoint.path.as_str())
                    .chain(["/health/live", "/health/ready"])
                    .any(|other| {
                        other != e.path.as_str()
                            && matches_path(other, &smoke.path)
                            && route_priority(other) > priority
                    });
                if shadowed {
                    return Err(AppError::Invalid(format!(
                        "smoke fixture targets a more specific route than {}",
                        e.path
                    )));
                }
            }
        }
        crate::contract::check_contracts(self.endpoints())?;
        Ok(())
    }

    pub async fn build(self) -> Result<RunningApi, AppError> {
        self.check()?;
        let cors_layer = self.cors.as_ref().map(CorsPolicy::layer).transpose()?;
        let permits = Arc::new(Semaphore::new(self.config.max_concurrent_requests));
        let profiles: BTreeMap<_, _> = self
            .policies
            .into_iter()
            .map(|(name, profile)| {
                let permits = Arc::new(Semaphore::new(profile.concurrency));
                (name, (profile, permits))
            })
            .collect();
        let default_runtime = RequestRuntime {
            limits: resolve_limits(&self.config, None, RequestLimits::default())?,
            budget: RequestBudget::new(permits.clone(), None, None),
            access: Access::Public,
            authorizer: None,
            authenticator: None,
            authorization: None,
        };
        let mut router = Router::<AppState>::new();
        for route in self.routes {
            let endpoint = route.endpoint;
            let profile = endpoint.policy.as_ref().map(|name| &profiles[name]);
            let limits = resolve_limits(
                &self.config,
                profile.map(|(profile, _)| profile),
                route.limits,
            )?;
            let runtime = RequestRuntime {
                limits,
                budget: RequestBudget::new(
                    permits.clone(),
                    profile.map(|(_, permits)| permits.clone()),
                    limits.endpoint_concurrency,
                ),
                access: endpoint.access,
                authorizer: self.authorizer.clone(),
                authenticator: self.authenticator.clone(),
                authorization: route.authorization,
            };
            router = router.route(&endpoint.path, managed_route(route.router, runtime));
        }
        // All configuration and HTTP policy resolution precede resource I/O.
        // Keep ownership through every later facade/CLI cancellation point,
        // including a panic while finishing the router after startup succeeds.
        let resources = OwnedResources::new(self.graph.start().await?);
        let health = resources.get().health_view();
        let state = AppState {
            registry: resources.get().registry(),
        };
        router = router
            .route("/health/live", managed_route(axum::routing::get(|| async { Json(json!({"status": "alive"})) }), default_runtime.clone()))
            .route("/health/ready", managed_route(axum::routing::get(move || {
                let health = health.clone();
                async move {
                    let mut response = if let Some(reports) = health.probe().await {
                        let unavailable = reports.iter().any(|r| r.required && !r.available());
                        let degraded = reports.iter().any(|r| !r.available());
                        let unprobed = reports.iter().filter(|r| r.status == apikit_core::ProbeStatus::Unprobed).count();
                        let status = if unavailable { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK };
                        (status, Json(json!({"status": if unavailable { "unavailable" } else if degraded { "degraded" } else { "ready" }, "basis": "on_demand", "unprobed": unprobed}))).into_response()
                    } else {
                        (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"status": "probe_busy_or_stopped"}))).into_response()
                    };
                    // Readiness is an intentional resource representation, including 503.
                    response.extensions_mut().insert(crate::error::PreserveErrorResponse);
                    response
                }
            }), default_runtime.clone()))
            .fallback(not_found
                .layer(DefaultBodyLimit::max(self.config.max_body_bytes))
                .layer(RequestBodyLimitLayer::new(self.config.max_body_bytes))
                .layer(middleware::from_fn_with_state(default_runtime.clone(), request::manage)))
            // Set after every method has been registered/merged. Axum retains
            // native Allow and HEAD semantics outside our managed fallback.
            .method_not_allowed_fallback(method_not_allowed
                .layer(DefaultBodyLimit::max(self.config.max_body_bytes))
                .layer(RequestBodyLimitLayer::new(self.config.max_body_bytes))
                .layer(middleware::from_fn_with_state(default_runtime, request::manage)));
        let mut router: Router = router.with_state(state);
        if let Some(cors_layer) = cors_layer {
            // Browser preflights carry no credentials. The CORS layer handles
            // them outside protected dispatch; actual requests still verify.
            router = router.layer(cors_layer);
        }
        Ok(RunningApi { router, resources })
    }
}

fn managed_route(
    router: MethodRouter<AppState>,
    runtime: RequestRuntime,
) -> MethodRouter<AppState> {
    router
        .route_layer(DefaultBodyLimit::max(runtime.limits.max_body_bytes))
        .route_layer(RequestBodyLimitLayer::new(runtime.limits.max_body_bytes))
        .route_layer(middleware::from_fn_with_state(runtime, request::manage))
}

async fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "No matching route.")
}

async fn method_not_allowed() -> ApiError {
    ApiError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Method is not allowed for this route.",
    )
}

/// The facade keeps the core's explicit cleanup owner until shutdown starts.
/// A dropped command must not silently discard successfully initialized handles.
struct OwnedResources {
    resources: Option<RunningResources>,
    runtime: tokio::runtime::Handle,
}

impl OwnedResources {
    fn new(resources: RunningResources) -> Self {
        Self {
            resources: Some(resources),
            runtime: tokio::runtime::Handle::current(),
        }
    }

    fn get(&self) -> &RunningResources {
        self.resources.as_ref().expect("running API owns resources")
    }

    async fn shutdown(mut self) -> Result<Vec<StopFailure>, AppError> {
        let resources = self.resources.take().expect("running API owns resources");
        let (sender, receiver) = tokio::sync::oneshot::channel();
        // Retain a completion observer even when the explicit shutdown caller
        // disappears. Core owns the bounded cleanup; this owner keeps its late
        // failure evidence from being lost with the caller's response channel.
        drop(self.runtime.spawn(async move {
            let failures = resources.shutdown().await;
            if let Err(failures) = sender.send(failures) {
                if !failures.is_empty() {
                    tracing::error!(?failures, "resource_cleanup_failed");
                }
            }
        }));
        receiver
            .await
            .map_err(|_| std::io::Error::other("resource cleanup coordinator unavailable").into())
    }
}

impl Drop for OwnedResources {
    fn drop(&mut self) {
        if let Some(resources) = self.resources.take() {
            // Capture the owning runtime so a drop on another thread can still
            // schedule cleanup. A live runtime/cooperative adapters are required.
            drop(self.runtime.spawn(async move {
                let failures = resources.shutdown().await;
                if !failures.is_empty() {
                    tracing::error!(?failures, "resource_cleanup_failed");
                }
            }));
        }
    }
}

#[must_use = "await serve or shutdown to inspect resource cleanup failures"]
pub struct RunningApi {
    router: Router,
    resources: OwnedResources,
}

impl RunningApi {
    /// A clone for in-process testing. Drop all clones before shutdown.
    pub fn router(&self) -> Router {
        self.router.clone()
    }
    pub fn resource_reports(&self) -> &[ResourceReport] {
        self.resources.get().reports()
    }
    pub async fn probe_resources(&self) -> Option<Vec<apikit_core::HealthReport>> {
        self.resources.get().health_view().probe().await
    }
    pub async fn shutdown(self) -> Result<(), AppError> {
        drop(self.router);
        let failures = self.resources.shutdown().await?;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AppError::Shutdown(failures))
        }
    }
    pub async fn serve(self, addr: SocketAddr) -> Result<(), AppError> {
        let cancellation = tokio_util::sync::CancellationToken::new();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        // Keep the API owner while Axum drains accepted connections. Dropping
        // the caller only signals graceful shutdown; it must not stop adapters
        // underneath an in-flight handler. Streaming drain remains unbounded.
        drop(tokio::spawn(async move {
            let result = self.serve_owned(addr, cancellation).await;
            if let Err(Err(error)) = sender.send(result) {
                tracing::error!(%error, "api_shutdown_failed");
            }
        }));
        receiver
            .await
            .map_err(|_| std::io::Error::other("HTTP server coordinator unavailable"))?
    }

    async fn serve_owned(
        self,
        addr: SocketAddr,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<(), AppError> {
        let listener = tokio::select! {
            biased;
            _ = cancellation.cancelled() => None,
            result = tokio::net::TcpListener::bind(addr) => Some(result),
        };
        let result = match listener {
            Some(Ok(listener)) => {
                tracing::info!(address = %listener.local_addr().unwrap_or(addr), "api_listening");
                axum::serve(listener, self.router())
                    .with_graceful_shutdown(async move {
                        tokio::select! {
                            _ = cancellation.cancelled() => {},
                            _ = shutdown_signal() => {},
                        }
                    })
                    .await
            }
            Some(Err(error)) => Err(error),
            None => Ok(()),
        };
        let cleanup = self.shutdown().await;
        if let Err(error) = result {
            if let Err(cleanup_error) = cleanup {
                tracing::error!(%cleanup_error, "resource_cleanup_failed");
            }
            return Err(error.into());
        }
        cleanup
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        if let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
