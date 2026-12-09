use crate::{
    endpoint::{matches_path, route_priority, route_shape},
    policy::{self, PolicyRuntime},
    request::{self, AccessState, RequestRuntime},
    Access, ApiError, Authorizer, Endpoint, PolicyProfile,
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
    router: MethodRouter<AppState>,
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
        let router = on(endpoint.method.filter(), handler);
        self.routes.push(Registered { endpoint, router });
        self
    }
    pub fn endpoints(&self) -> Vec<Endpoint> {
        self.routes.iter().map(|r| r.endpoint.clone()).collect()
    }

    /// Does not start resources or send requests.
    pub fn check(&self) -> Result<(), AppError> {
        self.config.check()?;
        self.graph.order()?;
        if self.name.trim().is_empty() || self.version.trim().is_empty() {
            return Err(AppError::Invalid("empty API name or version".into()));
        }
        let mut profiles = BTreeMap::new();
        for (name, profile) in &self.policies {
            if name.trim().is_empty() || profiles.insert(name.as_str(), profile).is_some() {
                return Err(AppError::Invalid("empty or duplicate policy name".into()));
            }
            if profile.timeout.is_zero()
                || profile.timeout > self.config.request_timeout
                || profile.concurrency == 0
                || profile.concurrency > self.config.max_concurrent_requests
            {
                return Err(AppError::Invalid(format!(
                    "invalid limits for policy {name}"
                )));
            }
        }
        let mut pairs = HashSet::new();
        let mut shapes = BTreeMap::<String, String>::new();
        for route in &self.routes {
            let e = &route.endpoint;
            if let Some(name) = &e.policy {
                let profile = profiles
                    .get(name.as_str())
                    .ok_or_else(|| AppError::Invalid(format!("unknown policy: {name}")))?;
                if profile.access != e.access {
                    return Err(AppError::Invalid(format!(
                        "access mismatch for policy {name}"
                    )));
                }
            }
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
        let resources = self.graph.start().await?;
        let health = resources.health_view();
        let state = AppState {
            registry: resources.registry(),
        };
        let mut router = Router::<AppState>::new();
        let profiles: BTreeMap<_, _> = self
            .policies
            .into_iter()
            .map(|(name, profile)| {
                let permits = Arc::new(Semaphore::new(profile.concurrency));
                (name, PolicyRuntime { profile, permits })
            })
            .collect();
        for route in self.routes {
            let endpoint = route.endpoint;
            let mut method_router = route.router;
            if endpoint.access != Access::Public {
                let access_state = AccessState {
                    access: endpoint.access,
                    authorizer: self.authorizer.clone().expect("checked authorizer"),
                };
                method_router = method_router.route_layer(middleware::from_fn_with_state(
                    access_state,
                    request::authorize,
                ));
            }
            if let Some(name) = &endpoint.policy {
                method_router = method_router.route_layer(middleware::from_fn_with_state(
                    profiles[name].clone(),
                    policy::apply,
                ));
            }
            router = router.route(&endpoint.path, method_router);
        }
        router = router
            .route("/health/live", axum::routing::get(|| async { Json(json!({"status": "alive"})) }))
            .route("/health/ready", axum::routing::get(move || {
                let health = health.clone();
                async move {
                    let Some(reports) = health.probe().await else {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"status": "probe_busy_or_stopped"})));
                    };
                    let unavailable = reports.iter().any(|r| r.required && !r.available());
                    let degraded = reports.iter().any(|r| !r.available());
                    let unprobed = reports.iter().filter(|r| r.status == apikit_core::ProbeStatus::Unprobed).count();
                    let status = if unavailable { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK };
                    (status, Json(json!({"status": if unavailable { "unavailable" } else if degraded { "degraded" } else { "ready" }, "basis": "on_demand", "unprobed": unprobed})))
                }
            }))
            .fallback(|| async { ApiError::new(StatusCode::NOT_FOUND, "not_found", "No matching route.") });
        let runtime = RequestRuntime {
            permits: Arc::new(Semaphore::new(self.config.max_concurrent_requests)),
            config: self.config.clone(),
        };
        let router: Router = router
            .layer(DefaultBodyLimit::max(self.config.max_body_bytes))
            .layer(RequestBodyLimitLayer::new(self.config.max_body_bytes))
            .layer(middleware::from_fn_with_state(runtime, request::manage))
            .with_state(state);
        Ok(RunningApi { router, resources })
    }
}

#[must_use = "serve or shutdown to release resources"]
pub struct RunningApi {
    router: Router,
    resources: RunningResources,
}

impl RunningApi {
    /// A clone for in-process testing. Drop all clones before shutdown.
    pub fn router(&self) -> Router {
        self.router.clone()
    }
    pub fn resource_reports(&self) -> &[ResourceReport] {
        self.resources.reports()
    }
    pub async fn probe_resources(&self) -> Option<Vec<apikit_core::HealthReport>> {
        self.resources.health_view().probe().await
    }
    pub async fn shutdown(self) -> Result<(), AppError> {
        drop(self.router);
        let failures = self.resources.shutdown().await;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AppError::Shutdown(failures))
        }
    }
    pub async fn serve(self, addr: SocketAddr) -> Result<(), AppError> {
        let result = match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => {
                tracing::info!(address = %listener.local_addr().unwrap_or(addr), "api_listening");
                axum::serve(listener, self.router())
                    .with_graceful_shutdown(shutdown_signal())
                    .await
            }
            Err(error) => Err(error),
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
