use crate::{
    endpoint::{matches_path, route_priority, route_shape},
    policy::{resolve_limits, RequestBudget},
    request::{self, RequestRuntime},
    Access, ApiError, Authorizer, Endpoint, PolicyProfile, RequestLimits,
};
use apikit_core::{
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
    #[error("API initialization failed: {initial}; cleanup also failed: {cleanup}")]
    BuildCleanup {
        initial: Box<AppError>,
        cleanup: Box<AppError>,
    },
}

#[derive(Clone)]
pub struct AppState {
    registry: Registry,
    #[cfg(feature = "traffic")]
    traffic: Arc<crate::traffic::TrafficHandles>,
}
impl AppState {
    pub fn resources(&self) -> &Registry {
        &self.registry
    }
    #[cfg(feature = "traffic")]
    pub fn traffic(&self) -> &crate::traffic::TrafficHandles {
        &self.traffic
    }
}

struct Registered {
    endpoint: Endpoint,
    limits: RequestLimits,
    router: MethodRouter<AppState>,
    #[cfg(feature = "traffic")]
    traffic: crate::traffic::TrafficPolicy,
}

pub struct Api {
    name: String,
    version: String,
    config: Config,
    graph: ResourceGraph,
    routes: Vec<Registered>,
    authorizer: Option<Arc<dyn Authorizer>>,
    isolated_test: bool,
    policies: Vec<(String, PolicyProfile)>,
    #[cfg(feature = "traffic")]
    traffic: Option<crate::traffic::TrafficConfig>,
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
            isolated_test: false,
            policies: Vec::new(),
            #[cfg(feature = "traffic")]
            traffic: None,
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
    /// Install explicit traffic policies. No resource is started here.
    #[cfg(feature = "traffic")]
    pub fn traffic(mut self, config: crate::traffic::TrafficConfig) -> Self {
        self.traffic = Some(config);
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
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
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
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
        });
        self
    }
    #[cfg(feature = "traffic")]
    pub fn route_with_traffic<H, T>(
        self,
        endpoint: Endpoint,
        traffic: crate::traffic::TrafficPolicy,
        handler: H,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.route_with_limits_and_traffic(endpoint, RequestLimits::default(), traffic, handler)
    }

    #[cfg(feature = "traffic")]
    pub fn route_with_limits_and_traffic<H, T>(
        mut self,
        endpoint: Endpoint,
        limits: RequestLimits,
        traffic: crate::traffic::TrafficPolicy,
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
            traffic,
        });
        self
    }
    pub fn endpoints(&self) -> Vec<Endpoint> {
        self.routes.iter().map(|r| r.endpoint.clone()).collect()
    }

    /// Does not start resources or send requests.
    pub fn check(&self) -> Result<(), AppError> {
        self.config.check()?;
        let _resource_order = self.graph.order()?;
        #[cfg(feature = "traffic")]
        if let Some(traffic) = &self.traffic {
            traffic.check(
                &_resource_order,
                &self
                    .policies
                    .iter()
                    .map(|(name, _)| name.clone())
                    .collect::<Vec<_>>(),
            )?;
        }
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
            #[cfg(feature = "traffic")]
            {
                if route.traffic.enabled() && self.traffic.is_none() {
                    return Err(AppError::Invalid(
                        "endpoint traffic requires an explicit TrafficConfig namespace".into(),
                    ));
                }
                route.traffic.check(e, &_resource_order)?;
            }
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
            if e.access != Access::Public && self.authorizer.is_none() {
                return Err(AppError::Invalid(format!(
                    "protected endpoint without authorizer: {}",
                    e.path
                )));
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
        let default_limits = resolve_limits(&self.config, None, RequestLimits::default())?;
        // Policy/graph checks precede I/O. The owner retains cleanup through
        // typed traffic-store resolution and all subsequent router construction.
        let resources = OwnedResources::new(self.graph.start().await?);
        #[cfg(feature = "traffic")]
        let traffic = match self
            .traffic
            .as_ref()
            .map(|config| config.build(&resources.get().registry()))
            .transpose()
        {
            Ok(traffic) => traffic,
            Err(error) => return Err(build_failure(resources, error).await),
        };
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
            limits: default_limits,
            budget: RequestBudget::new(permits.clone(), None, None),
            access: Access::Public,
            authorizer: None,
            #[cfg(feature = "traffic")]
            traffic: traffic
                .as_ref()
                .map(crate::traffic::TrafficRuntime::fallback),
        };
        let mut router = Router::<AppState>::new();
        #[cfg(feature = "traffic")]
        let mut traffic_handles = crate::traffic::TrafficHandles::default();
        for route in self.routes {
            let endpoint = route.endpoint;
            #[cfg(feature = "traffic")]
            let route_traffic = match traffic
                .as_ref()
                .map(|traffic| {
                    traffic.route(&endpoint, &route.traffic, &resources.get().registry())
                })
                .transpose()
            {
                Ok(traffic) => traffic,
                Err(error) => return Err(build_failure(resources, error).await),
            };
            #[cfg(feature = "traffic")]
            if let Some(traffic) = &route_traffic {
                traffic.register_handles(&endpoint, &mut traffic_handles);
            }
            let profile = endpoint.policy.as_ref().map(|name| &profiles[name]);
            let limits = match resolve_limits(
                &self.config,
                profile.map(|(profile, _)| profile),
                route.limits,
            ) {
                Ok(limits) => limits,
                Err(error) => return Err(build_failure(resources, error).await),
            };
            let runtime = RequestRuntime {
                limits,
                budget: RequestBudget::new(
                    permits.clone(),
                    profile.map(|(_, permits)| permits.clone()),
                    limits.endpoint_concurrency,
                ),
                #[cfg(feature = "traffic")]
                traffic: route_traffic,
                access: endpoint.access,
                authorizer: self.authorizer.clone(),
            };
            router = router.route(&endpoint.path, managed_route(route.router, runtime));
        }
        // All configuration and HTTP policy resolution precede resource I/O.
        // Keep ownership through every later facade/CLI cancellation point,
        // including a panic while finishing the router after startup succeeds.
        let health = resources.get().health_view();
        #[cfg(feature = "traffic")]
        let traffic_handles = Arc::new(traffic_handles);
        let state = AppState {
            registry: resources.get().registry(),
            #[cfg(feature = "traffic")]
            traffic: traffic_handles.clone(),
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
        let router: Router = router.with_state(state);
        Ok(RunningApi {
            router,
            resources,
            #[cfg(feature = "traffic")]
            traffic: traffic_handles,
        })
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

async fn build_failure(resources: OwnedResources, initial: AppError) -> AppError {
    let cleanup = match resources.shutdown().await {
        Ok(failures) if failures.is_empty() => return initial,
        Ok(failures) => AppError::Shutdown(failures),
        Err(error) => error,
    };
    AppError::BuildCleanup {
        initial: Box::new(initial),
        cleanup: Box::new(cleanup),
    }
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
    #[cfg(feature = "traffic")]
    traffic: Arc<crate::traffic::TrafficHandles>,
}

impl RunningApi {
    /// A clone for in-process testing. Drop all clones before shutdown.
    pub fn router(&self) -> Router {
        self.router.clone()
    }
    #[cfg(feature = "traffic")]
    pub fn traffic(&self) -> &crate::traffic::TrafficHandles {
        &self.traffic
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
