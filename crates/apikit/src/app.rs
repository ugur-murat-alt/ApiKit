use crate::{
    auth::Authenticator,
    endpoint::{matches_path, route_priority, route_shape},
    policy::{resolve_limits, RequestBudget},
    request::{self, RequestControl, RequestMetricHandles, RequestRuntime},
    Access, ApiError, Authorizer, CorsPolicy, Endpoint, PolicyProfile, RequestLimits,
};
use apikit_core::{
    identity::{AuthorizationPolicy, Permission},
    metrics::{Metrics, OperationKind},
    HealthPollingPolicy, LifecycleError, Registry, ResourceGraph, ResourceReport, ResourceSpec,
    RunningResources, SpawnError, StopFailure, TaskFailure, TaskId, TaskReport, TaskSupervisor,
};
#[cfg(feature = "schema-validation")]
use axum::middleware;
use axum::{
    handler::Handler,
    http::StatusCode,
    response::IntoResponse,
    routing::{on, MethodRouter},
    Json, Router,
};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use thiserror::Error;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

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

/// Application ownership budgets, independent of per-request policy limits.
/// All durations bound cooperative async work, not blocking/native work.
#[derive(Clone, Debug)]
pub struct LifecycleConfig {
    pub startup_timeout: Duration,
    pub shutdown_timeout: Duration,
    pub drain_timeout: Duration,
    pub abort_timeout: Duration,
    pub task_grace_timeout: Duration,
    pub task_abort_timeout: Duration,
    pub max_connections: usize,
    /// How long a client may take nothing of what is ready for it before its
    /// connection is closed, on every connection that `serve` or
    /// [`RunningApi::listener`] accepted. A slow network does not count as
    /// nothing. A program that reads slowly does if its system says nothing of it
    /// for so long: one that has megabytes of buffer tells only once a good part
    /// is free. Over HTTP/2 a client that does not open its window takes nothing,
    /// on connections of `serve` and of [`RunningApi::make_service`]; that ends the
    /// connection when no answer on it goes on.
    pub stall_timeout: Duration,
    /// How long the head of a request may take from its first byte, on connections
    /// of `serve` and of [`RunningApi::make_service`]. Over HTTP/2, where not every
    /// byte belongs to a request, `idle_timeout` bounds it.
    pub head_timeout: Duration,
    /// How long a connection without a request is kept there, also a new one. What
    /// is under way does not end by it: a request that is worked on, a body, an
    /// event stream, a WebSocket. A proxy that keeps connections to this server
    /// has to give them up sooner, or it will send a request into a closed one:
    /// many do after 60 to 120 seconds, some only after ten minutes.
    pub idle_timeout: Duration,
    /// Files larger than 64 KiB that are sent at the same time (feature `files`).
    /// They do not count as requests, so that slow clients do not keep others out.
    pub max_file_transfers: usize,
    pub max_background_tasks: usize,
}

impl Default for LifecycleConfig {
    fn default() -> Self {
        Self {
            startup_timeout: Duration::from_secs(30),
            shutdown_timeout: Duration::from_secs(30),
            drain_timeout: Duration::from_secs(10),
            abort_timeout: Duration::from_secs(1),
            task_grace_timeout: Duration::from_secs(5),
            task_abort_timeout: Duration::from_secs(1),
            max_connections: 1024,
            stall_timeout: Duration::from_secs(300),
            head_timeout: Duration::from_secs(30),
            idle_timeout: Duration::from_secs(130),
            max_file_transfers: 256,
            max_background_tasks: 64,
        }
    }
}

impl LifecycleConfig {
    fn check(&self) -> Result<(), AppError> {
        let invalid_duration = [
            self.startup_timeout,
            self.shutdown_timeout,
            self.drain_timeout,
            self.abort_timeout,
            self.task_grace_timeout,
            self.task_abort_timeout,
            self.stall_timeout,
            self.head_timeout,
            self.idle_timeout,
        ]
        .into_iter()
        .any(|value| value.is_zero() || value > Duration::from_secs(3600));
        if invalid_duration
            || self.max_connections == 0
            || self.max_connections > Semaphore::MAX_PERMITS
            || self.max_file_transfers == 0
            || self.max_file_transfers > Semaphore::MAX_PERMITS
            || self.max_background_tasks == 0
            || self.max_background_tasks > TaskSupervisor::MAX_CAPACITY
        {
            return Err(AppError::Invalid(
                "invalid application lifecycle limits".into(),
            ));
        }
        Ok(())
    }
}

/// A cloneable admission handle to the one application-owned TaskSupervisor.
/// Clones cannot keep admission open after the application starts task shutdown.
#[derive(Clone)]
pub struct AppTasks {
    inner: Arc<Mutex<AppTaskState>>,
}

struct AppTaskState {
    supervisor: Option<TaskSupervisor>,
    report: TaskReport,
    #[cfg(any(feature = "jobs", feature = "outbox"))]
    admission_closed: Option<CancellationToken>,
}

impl AppTasks {
    fn new(capacity: usize) -> Result<Self, SpawnError> {
        Ok(Self {
            inner: Arc::new(Mutex::new(AppTaskState {
                supervisor: Some(TaskSupervisor::with_owner("application", capacity)?),
                report: TaskReport::default(),
                #[cfg(any(feature = "jobs", feature = "outbox"))]
                admission_closed: None,
            })),
        })
    }

    /// Factories run synchronously under the short admission lock and must not
    /// block or reenter this handle. Work itself runs in the existing supervisor.
    pub fn spawn_named<F, Fut>(&self, name: impl Into<String>, job: F) -> Result<TaskId, SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .supervisor
            .as_mut()
            .ok_or(SpawnError::Closed)?
            .spawn_named(name, job)
    }

    /// Own work whose number something else bounds already, such as an admitted
    /// call that moves into it. It takes no place of
    /// `LifecycleConfig::max_background_tasks`.
    pub fn spawn_admitted<F, Fut>(
        &self,
        name: impl Into<String>,
        job: F,
    ) -> Result<TaskId, SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .supervisor
            .as_mut()
            .ok_or(SpawnError::Closed)?
            .spawn_admitted(name, job)
    }

    pub fn spawn_until<F, Fut>(
        &self,
        name: impl Into<String>,
        deadline: tokio::time::Instant,
        job: F,
    ) -> Result<TaskId, SpawnError>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<(), TaskFailure>> + Send + 'static,
    {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .supervisor
            .as_mut()
            .ok_or(SpawnError::Closed)?
            .spawn_until(name, deadline, job)
    }

    pub(crate) fn close_admission(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        #[cfg(any(feature = "jobs", feature = "outbox"))]
        if let Some(admission_closed) = &inner.admission_closed {
            admission_closed.cancel();
        }
        if let Some(supervisor) = &mut inner.supervisor {
            supervisor.close();
        }
    }

    #[cfg(any(feature = "jobs", feature = "outbox"))]
    pub(crate) fn admission_closed_token(&self) -> CancellationToken {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        // Compiled but unused jobs/outbox need no separate token. Creation and
        // closure share the admission lock, including a first lookup after the
        // supervisor has closed or transferred to its shutdown owner.
        let closed = inner
            .supervisor
            .as_ref()
            .is_none_or(TaskSupervisor::is_closed);
        inner
            .admission_closed
            .get_or_insert_with(|| {
                let token = CancellationToken::new();
                if closed {
                    token.cancel();
                }
                token
            })
            .clone()
    }

    pub fn report(&self) -> TaskReport {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(supervisor) = &mut inner.supervisor {
            supervisor.reap()
        } else {
            inner.report.clone()
        }
    }

    fn supervise(
        &self,
        health: apikit_core::HealthView,
        policy: HealthPollingPolicy,
    ) -> Result<(), AppError> {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        health
            .supervise(
                inner
                    .supervisor
                    .as_mut()
                    .expect("application supervisor is open"),
                policy,
            )
            .map_err(|error| AppError::Invalid(format!("health supervision: {error}")))?;
        Ok(())
    }

    async fn shutdown(&self, grace: Duration, abort: Duration) -> TaskReport {
        let supervisor = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            if let Some(supervisor) = &mut inner.supervisor {
                inner.report = supervisor.reap();
            }
            inner.supervisor.take()
        };
        if let Some(supervisor) = supervisor {
            let report = supervisor.shutdown(grace, abort).await;
            self.inner
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .report = report.clone();
            report
        } else {
            self.report()
        }
    }
}

#[derive(Debug, Error)]
pub enum AppError {
    #[error("invalid API configuration: {0}")]
    Invalid(String),
    /// An invalid registration and the route or operation it belongs to.
    #[error("invalid API configuration: {subject}: {reason}")]
    InvalidAt { subject: String, reason: String },
    #[error(transparent)]
    Lifecycle(#[from] LifecycleError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("resource shutdown failures: {0:?}")]
    Shutdown(Vec<StopFailure>),
    #[error("application drain deadline exceeded: {active_requests} requests, {active_connections} connections remain")]
    DrainTimeout {
        active_requests: usize,
        active_connections: usize,
    },
    #[error("application tasks failed or required forced shutdown: {0:?}")]
    TaskShutdown(TaskReport),
    #[error("application shutdown failed: {initial}; cleanup also failed: {cleanup}")]
    ShutdownCleanup {
        initial: Box<AppError>,
        cleanup: Box<AppError>,
    },
    #[error("API initialization failed: {initial}; cleanup also failed: {cleanup}")]
    BuildCleanup {
        initial: Box<AppError>,
        cleanup: Box<AppError>,
    },
}

impl AppError {
    /// Name the registration a reason written by this crate belongs to.
    pub(crate) fn at(self, subject: String) -> Self {
        match self {
            Self::Invalid(reason) => Self::InvalidAt { subject, reason },
            error => error,
        }
    }

    /// Which part of the application an error of [`Api::build`] is about, if it is about
    /// one: `uploads /files`, `folder /`, the name of a resource, a route such as
    /// `GET /items`, or `operation items.add`. A program that can do without that part
    /// builds the application again without it. Why the part failed is in the text of
    /// the error, or in the log if it is a resource. `None` if it is about the
    /// application as a whole; errors in the configuration of a route do not all tell
    /// which one it is.
    pub fn part(&self) -> Option<&str> {
        match self {
            Self::InvalidAt { subject, .. } => Some(subject),
            Self::Lifecycle(LifecycleError::Startup { name, .. }) => Some(name),
            Self::BuildCleanup { initial, .. } => initial.part(),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateData>,
}

// Axum clones application state while dispatching requests. Keep one immutable
// set of handles; the resource/task owners still control their live lifetime.
struct AppStateData {
    registry: Registry,
    tasks: AppTasks,
    #[cfg(feature = "jobs")]
    jobs: Option<crate::jobs::JobsHandle>,
    #[cfg(feature = "events")]
    events: Option<crate::events::LocalEventBus>,
    #[cfg(feature = "outbox")]
    outbox: Option<crate::outbox::OutboxHandle>,
    #[cfg(feature = "traffic")]
    traffic: Arc<crate::traffic::TrafficHandles>,
    #[cfg(feature = "operations")]
    operations: Option<Arc<crate::operations::Runtime>>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    connections: crate::realtime::Connections,
}
impl AppState {
    /// The open WebSocket and SSE connections of this process, to end those of
    /// a caller whose access was taken away.
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub fn connections(&self) -> &crate::realtime::Connections {
        &self.inner.connections
    }
    #[cfg(feature = "operations")]
    pub(crate) fn operations_runtime(&self) -> crate::ApiResult<&Arc<crate::operations::Runtime>> {
        self.inner
            .operations
            .as_ref()
            .ok_or_else(ApiError::internal)
    }
    /// The registered operations, callable from any handler or task.
    #[cfg(feature = "operations")]
    pub fn operations(&self) -> Option<crate::operations::OperationsHandle> {
        let runtime = self.inner.operations.clone()?;
        Some(crate::operations::OperationsHandle {
            runtime,
            state: self.clone(),
            session: None,
        })
    }
    #[cfg(feature = "outbox")]
    pub fn outbox(&self) -> Option<&crate::outbox::OutboxHandle> {
        self.inner.outbox.as_ref()
    }
    /// Explicit application-owned activation, for example from an authorized
    /// isolated fixture operation. Merely extracting state never starts workers.
    #[cfg(feature = "outbox")]
    pub fn start_outbox(&self) -> Result<(), crate::outbox::OutboxError> {
        self.inner
            .outbox
            .as_ref()
            .ok_or(crate::outbox::OutboxError::NotStarted)?
            .start(&self.inner.tasks)
    }
    /// The optional process-local queue shares this application's task owner.
    #[cfg(feature = "jobs")]
    pub fn jobs(&self) -> Option<&crate::jobs::JobsHandle> {
        self.inner.jobs.as_ref()
    }
    pub fn tasks(&self) -> &AppTasks {
        &self.inner.tasks
    }
    pub fn resources(&self) -> &Registry {
        &self.inner.registry
    }
    /// Retrieve a typed resource required by this handler, with the ordinary
    /// redacted internal API error when the handle is absent or has a different
    /// type. This does not register a dependency, start a resource or authorize
    /// access. Use `key.get(state.resources())` for genuinely optional handles.
    pub fn require<T: Send + Sync + 'static>(
        &self,
        key: &apikit_core::ResourceKey<T>,
    ) -> crate::ApiResult<Arc<T>> {
        key.require(self.resources())
            .map_err(|_| ApiError::internal())
    }
    /// The configured, application-owned local event bus, if installed.
    #[cfg(feature = "events")]
    pub fn events(&self) -> Option<&crate::events::LocalEventBus> {
        self.inner.events.as_ref()
    }
    #[cfg(feature = "traffic")]
    pub fn traffic(&self) -> &crate::traffic::TrafficHandles {
        &self.inner.traffic
    }
}

struct Registered {
    endpoint: Endpoint,
    headers: Vec<crate::headers::RegisteredHeader>,
    #[cfg(feature = "grpc")]
    grpc: Option<crate::grpc::Registration>,
    limits: RequestLimits,
    authorization: Option<AuthorizationPolicy>,
    router: RegisteredRoute,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    connection: Option<ConnectionRegistration>,
    #[cfg(feature = "traffic")]
    traffic: crate::traffic::TrafficPolicy,
}

#[cfg(any(feature = "websocket", feature = "sse"))]
#[derive(Clone, Copy)]
enum ConnectionTransport {
    #[cfg(feature = "websocket")]
    WebSocket,
    #[cfg(feature = "sse")]
    Sse,
}

#[cfg(any(feature = "websocket", feature = "sse"))]
impl ConnectionTransport {
    fn name(self) -> &'static str {
        match self {
            #[cfg(feature = "websocket")]
            Self::WebSocket => "websocket",
            #[cfg(feature = "sse")]
            Self::Sse => "sse",
        }
    }

    fn success(self) -> u16 {
        match self {
            #[cfg(feature = "websocket")]
            Self::WebSocket => 101,
            #[cfg(feature = "sse")]
            Self::Sse => 200,
        }
    }
}

#[cfg(any(feature = "websocket", feature = "sse"))]
struct ConnectionRegistration {
    transport: ConnectionTransport,
    policy: crate::realtime::ConnectionPolicy,
    codec: &'static str,
    framing: &'static str,
    incoming_type: Option<&'static str>,
    outgoing_type: &'static str,
    #[cfg(all(feature = "websocket", feature = "operations"))]
    operations: Option<Arc<crate::operations::OperationSocket>>,
}

#[cfg(any(feature = "websocket", feature = "sse"))]
impl ConnectionRegistration {
    fn share(&self) -> crate::realtime::Share {
        #[cfg(all(feature = "websocket", feature = "operations"))]
        if let Some(socket) = &self.operations {
            return socket.share();
        }
        crate::realtime::Share::queues(&self.policy)
    }
}

/// Connection metadata from the same canonical route registry as HTTP endpoints.
/// Rust type names identify the compile-time contract; they are not wire schemas.
#[cfg(any(feature = "websocket", feature = "sse"))]
#[derive(Clone, Debug, serde::Serialize)]
pub struct ConnectionContract {
    pub endpoint: Endpoint,
    pub transport: &'static str,
    pub codec: &'static str,
    pub framing: &'static str,
    pub max_message_bytes: usize,
    pub max_buffered_bytes: usize,
    pub capacity: crate::realtime::RealtimeCapacity,
    pub incoming_type: Option<&'static str>,
    pub outgoing_type: &'static str,
    /// The operation the first message must call; see `SignIn`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<String>,
    /// A credential in the handshake serves instead of `sign_in`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub or_headers: bool,
    /// Clients may agree to compressed messages; see
    /// `OperationSocket::compression`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compression: bool,
}

// Keep the native CORS service entry point reachable only from explicit
// registration, while preparing its validated layer before resource I/O.
struct InstalledCors {
    policy: CorsPolicy,
    apply: fn(Router, tower_http::cors::CorsLayer) -> Router,
}

// Install the worker entry point only when the application selects polling.
// Merely building an API must not retain the optional supervision/recovery
// worker and its task state machines in the linked request-server binary.
struct InstalledHealthPolling {
    policy: HealthPollingPolicy,
    start: fn(&AppTasks, apikit_core::HealthView, HealthPollingPolicy) -> Result<(), AppError>,
}

#[cfg(feature = "jobs")]
type StartJobs = fn(
    crate::jobs::Jobs,
    &AppTasks,
    Arc<Registry>,
    Option<&Metrics>,
) -> Result<crate::jobs::JobsHandle, crate::jobs::JobError>;

#[cfg(feature = "jobs")]
struct InstalledJobs {
    definitions: crate::jobs::Jobs,
    start: StartJobs,
}

#[cfg(feature = "events")]
struct InstalledEvents {
    bus: crate::events::LocalEventBus,
    start: fn(
        &crate::events::LocalEventBus,
        &AppTasks,
        Arc<Registry>,
    ) -> Result<(), crate::events::EventError>,
}

// Binding constructs the delivery runtime even before workers are explicitly
// started. Keep that entry point reachable through explicit registration only.
#[cfg(feature = "outbox")]
type BindOutbox = fn(
    crate::outbox::Outbox,
    &AppTasks,
    &Registry,
    Option<&Metrics>,
) -> Result<crate::outbox::OutboxHandle, crate::outbox::OutboxError>;

#[cfg(feature = "outbox")]
struct InstalledOutbox {
    definition: crate::outbox::Outbox,
    bind: BindOutbox,
}

struct AuthenticatorResource {
    name: String,
    scheme: crate::SecurityScheme,
    check: fn(&ResourceGraph, &str) -> Result<(), AppError>,
    bind: fn(&Registry, &str) -> Option<Arc<dyn Authenticator>>,
}

pub struct Api {
    name: String,
    version: String,
    path_versioning: bool,
    config: Config,
    lifecycle: LifecycleConfig,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    realtime_capacity: crate::realtime::RealtimeCapacity,
    health_polling: Option<InstalledHealthPolling>,
    graph: ResourceGraph,
    routes: Vec<Registered>,
    #[cfg(feature = "uploads")]
    uploads: Vec<(String, crate::uploads::Wire)>,
    header_registration_error: Option<&'static str>,
    #[cfg(feature = "operations")]
    operations: Option<crate::operations::Operations>,
    #[cfg(feature = "operations")]
    operation_error: Option<String>,
    // Operation names by index into `routes`, which is append-only.
    #[cfg(feature = "operations")]
    operation_routes: HashMap<usize, String>,
    authorizer: Option<Arc<dyn Authorizer>>,
    authenticator: Option<Arc<dyn Authenticator>>,
    authenticator_resource: Option<AuthenticatorResource>,
    clients: Option<crate::TrustedProxies>,
    hosts: Option<crate::AllowedHosts>,
    errors: Option<crate::ErrorFormat>,
    cors: Option<InstalledCors>,
    isolated_test: bool,
    policies: Vec<(String, PolicyProfile)>,
    metrics: Option<Metrics>,
    #[cfg(feature = "plugins")]
    plugins: Vec<crate::plugins::PluginDescription>,
    #[cfg(feature = "plugins")]
    plugin_error: Option<crate::plugins::PluginError>,
    #[cfg(feature = "jobs")]
    jobs: Option<InstalledJobs>,
    #[cfg(feature = "events")]
    events: Option<InstalledEvents>,
    #[cfg(feature = "outbox")]
    outbox: Option<InstalledOutbox>,
    #[cfg(feature = "webhooks")]
    webhooks: Vec<crate::webhooks::WebhookContract>,
    #[cfg(feature = "schema-validation")]
    schema_validation: Option<crate::schema_validation::InstalledValidation>,
    #[cfg(feature = "byte-streams")]
    byte_capacity: Option<crate::byte_streams::ByteCapacityPolicy>,
    #[cfg(feature = "traffic")]
    traffic: Option<crate::traffic::TrafficConfig>,
}

impl Api {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: "0.1.0".into(),
            path_versioning: false,
            config: Config::default(),
            lifecycle: LifecycleConfig::default(),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            realtime_capacity: crate::realtime::RealtimeCapacity::default(),
            health_polling: None,
            graph: ResourceGraph::default(),
            routes: Vec::new(),
            #[cfg(feature = "uploads")]
            uploads: Vec::new(),
            header_registration_error: None,
            #[cfg(feature = "operations")]
            operations: None,
            #[cfg(feature = "operations")]
            operation_error: None,
            #[cfg(feature = "operations")]
            operation_routes: HashMap::new(),
            authorizer: None,
            authenticator: None,
            authenticator_resource: None,
            clients: None,
            hosts: None,
            errors: None,
            cors: None,
            isolated_test: false,
            policies: Vec::new(),
            metrics: None,
            #[cfg(feature = "plugins")]
            plugins: Vec::new(),
            #[cfg(feature = "plugins")]
            plugin_error: None,
            #[cfg(feature = "jobs")]
            jobs: None,
            #[cfg(feature = "events")]
            events: None,
            #[cfg(feature = "outbox")]
            outbox: None,
            #[cfg(feature = "webhooks")]
            webhooks: Vec::new(),
            #[cfg(feature = "schema-validation")]
            schema_validation: None,
            #[cfg(feature = "byte-streams")]
            byte_capacity: None,
            #[cfg(feature = "traffic")]
            traffic: None,
        }
    }
    pub fn config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }
    /// Install one finite HTTP byte pool shared by all byte routes. No worker,
    /// timer or per-request work is installed on routes without a byte contract.
    #[cfg(feature = "byte-streams")]
    pub fn byte_capacity(mut self, policy: crate::byte_streams::ByteCapacityPolicy) -> Self {
        self.byte_capacity = Some(policy);
        self
    }
    /// Shared logical connection/buffer admission across all realtime routes.
    /// Verified tenant quotas share this pool; HTTP byte routes use their own pool.
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub fn realtime_capacity(mut self, capacity: crate::realtime::RealtimeCapacity) -> Self {
        self.realtime_capacity = capacity;
        self
    }
    /// Find out where requests and connections come from:
    /// [`OperationContext::client`](crate::core::OperationContext::client) then
    /// tells it to the authenticator, whether the credential comes with a header
    /// or with the first message of a connection, to handlers and to operations,
    /// and `ConnectionContext::client` for open connections.
    ///
    /// `proxies` are those whose `X-Forwarded-For` is believed. A header of
    /// anybody else changes nothing.
    ///
    /// The `serve` functions of [`RunningApi`] know the address of a socket. A
    /// program that serves [`RunningApi::router`] itself has to pass it on, with
    /// `router.into_make_service_with_connect_info::<SocketAddr>()` or by
    /// inserting `axum::extract::ConnectInfo<SocketAddr>` into each request;
    /// without that nothing is known, and a warning is logged once.
    pub fn client_info(mut self, proxies: crate::TrustedProxies) -> Self {
        self.clients = Some(proxies);
        self
    }
    /// Answer only requests for these names. Without it every name is fine.
    ///
    /// A server on a private address or on `127.0.0.1` is reached by the browsers
    /// next to it. Whoever owns a domain can point it at that address (DNS
    /// rebinding); to the browser the server then belongs to their page, which
    /// may read every answer. Such a request still names the foreign domain.
    ///
    /// The `Host` of every request is checked before anything else of the
    /// application, a credential included: on routes, on paths and methods there
    /// are none for, on health checks, CORS preflights and WebSocket handshakes.
    /// Another name gets 421 `host_not_allowed`; none, two or a malformed one 400
    /// `invalid_host`. `X-Forwarded-Host` is never read: list what the proxy in
    /// front sends as `Host`, and what a health check sends. Routes a program
    /// merges with [`RunningApi::router`] ask with
    /// [`AllowedHosts::check`](crate::AllowedHosts::check).
    pub fn allowed_hosts(mut self, hosts: crate::AllowedHosts) -> Self {
        self.hosts = Some(hosts);
        self
    }
    /// The form of all errors that are not a handler's own answer, also for unknown
    /// paths, methods a path does not have and names of [`Self::allowed_hosts`]. A
    /// route may have [another one](crate::Contract::errors). gRPC and the report of
    /// readiness keep theirs.
    pub fn errors(mut self, format: crate::ErrorFormat) -> Self {
        self.errors = Some(format);
        self
    }
    pub fn lifecycle(mut self, config: LifecycleConfig) -> Self {
        self.graph.set_startup_timeout(config.startup_timeout);
        self.graph.set_shutdown_timeout(config.shutdown_timeout);
        self.lifecycle = config;
        self
    }
    /// Start one bounded health worker in the application TaskSupervisor.
    pub fn health_polling(mut self, policy: HealthPollingPolicy) -> Self {
        self.health_polling = Some(InstalledHealthPolling {
            policy,
            start: AppTasks::supervise,
        });
        self
    }
    /// Install a bounded bus. Consumers start only during build and run in the
    /// existing application TaskSupervisor, before resource shutdown.
    #[cfg(feature = "events")]
    pub fn events(mut self, bus: crate::events::LocalEventBus) -> Self {
        self.events = Some(InstalledEvents {
            bus,
            start: crate::events::LocalEventBus::start,
        });
        self
    }

    /// Bind an outbox store and its delivery contracts. Build/discovery perform
    /// no claims or dispatch; explicitly call `RunningApi::start_outbox` to run
    /// the bounded workers under this application's TaskSupervisor.
    #[cfg(feature = "outbox")]
    pub fn outbox(mut self, outbox: crate::outbox::Outbox) -> Self {
        self.outbox = Some(InstalledOutbox {
            definition: outbox,
            bind: crate::outbox::Outbox::bind,
        });
        self
    }

    /// Declare the static contract generated by a configured webhook endpoint.
    /// This publishes metadata only; route registration and delivery remain
    /// explicit. Secret references, destination URLs and payloads are omitted.
    #[cfg(feature = "webhooks")]
    pub fn webhook(mut self, contract: crate::webhooks::WebhookContract) -> Self {
        self.webhooks.push(contract);
        self
    }
    pub fn resource(mut self, resource: ResourceSpec) -> Self {
        self.graph.add(resource);
        self
    }

    /// Explicit static registration, in dependency-first order. Invalid metadata
    /// is rejected before invoking the plugin. A failed contribution poisons this
    /// builder: check/build cannot start any resource, even if its error was ignored.
    /// Neither plugin object nor a callback is retained in the running API.
    #[cfg(feature = "plugins")]
    pub fn plugin<P: crate::plugins::Plugin>(mut self, plugin: P) -> Self {
        if self.plugin_error.is_some() {
            return self;
        }
        let manifest = plugin.manifest();
        if let Err(error) = manifest.validate(&self.plugins) {
            self.plugin_error = Some(error);
            return self;
        }
        let resources = self
            .graph
            .inventory()
            .into_iter()
            .map(|entry| entry.name)
            .collect::<HashSet<_>>();
        let route_count = self.routes.len();
        let policy_count = self.policies.len();
        let mut registration = crate::plugins::PluginRegistrar::new(self, manifest);
        let result = plugin.register(&mut registration);
        let (mut api, manifest, error) = registration.finish();
        if let Some(error) = error.or_else(|| result.err()) {
            api.plugin_error = Some(error);
            return api;
        }
        let resources = api
            .graph
            .inventory()
            .into_iter()
            .filter(|entry| !resources.contains(&entry.name))
            .map(|entry| entry.name)
            .collect();
        let endpoints = api.routes[route_count..]
            .iter()
            .map(|route| json!({"method": route.endpoint.method, "path": route.endpoint.path}))
            .collect();
        let policies = api.policies[policy_count..]
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        api.plugins.push(crate::plugins::PluginDescription {
            manifest,
            resources,
            endpoints,
            policies,
        });
        api
    }

    /// Static successful-registration metadata, not health or permission proof.
    /// Call check first when inspecting an unvalidated application builder.
    pub fn plugin_inventory(&self) -> serde_json::Value {
        #[cfg(feature = "plugins")]
        {
            json!(self.plugins)
        }
        #[cfg(not(feature = "plugins"))]
        {
            json!([])
        }
    }

    #[cfg(feature = "plugins")]
    pub(crate) fn plugin_slot_occupied(
        &self,
        capability: crate::plugins::PluginCapability,
    ) -> bool {
        use crate::plugins::PluginCapability;
        match capability {
            PluginCapability::Authentication => self.has_verified_authentication(),
            PluginCapability::Authorization => self.authorizer.is_some(),
            PluginCapability::Observability => self.metrics.is_some(),
            #[cfg(feature = "jobs")]
            PluginCapability::Jobs => self.jobs.is_some(),
            #[cfg(feature = "outbox")]
            PluginCapability::Outbox => self.outbox.is_some(),
            #[cfg(feature = "events")]
            PluginCapability::Events => self.events.is_some(),
            _ => false,
        }
    }
    /// Register a resource using the same typed key used by its consumers.
    /// Use `key.spec(adapter)` with `resource` for dependency/recovery options.
    pub fn resource_key<R: apikit_core::Resource>(
        self,
        key: &apikit_core::ResourceKey<R::Handle>,
        adapter: R,
    ) -> Self {
        self.resource(key.spec(adapter))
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
        self.authenticator_resource = None;
        self
    }
    /// Bind the authenticator to one typed resource in the existing graph.
    /// Offline check verifies its key/type and declared public scheme. After
    /// startup, build binds the same Arc handle and verifies the actual adapter
    /// before serving or starting background workers; failed binding awaits the
    /// ordinary resource cleanup owner. No pool, cell or lifecycle is added.
    pub fn authenticator_resource<T: Authenticator>(
        mut self,
        key: &apikit_core::ResourceKey<T>,
        scheme: crate::SecurityScheme,
    ) -> Self {
        self.authenticator = None;
        self.authenticator_resource = Some(AuthenticatorResource {
            name: key.name().to_owned(),
            scheme,
            check: |graph, name| {
                graph
                    .check_key(&apikit_core::ResourceKey::<T>::named(name))
                    .map_err(AppError::from)
            },
            bind: |registry, name| {
                registry
                    .get::<T>(name)
                    .map(|handle| handle as Arc<dyn Authenticator>)
            },
        });
        self
    }

    fn authenticator_scheme(&self) -> Option<crate::SecurityScheme> {
        self.authenticator
            .as_ref()
            .map(|authenticator| authenticator.security_scheme())
            .or_else(|| {
                self.authenticator_resource
                    .as_ref()
                    .map(|binding| binding.scheme.clone())
            })
    }
    /// Enable explicit CORS allowlists. No CORS headers are emitted by default.
    pub fn cors(mut self, policy: CorsPolicy) -> Self {
        self.cors = Some(InstalledCors {
            policy,
            apply: |router, layer| router.layer(layer),
        });
        self
    }
    /// Opt in to a bounded metrics registry. Routes are registered before resource
    /// startup; no metric labels are constructed from request paths or identities.
    /// Clone the registry to inspect snapshots or expose an authenticated exporter.
    pub fn metrics(mut self, metrics: Metrics) -> Self {
        self.metrics = Some(metrics);
        self
    }
    /// Register typed job definitions. Building starts only bounded supervised
    /// workers; work is submitted explicitly through the running queue.
    #[cfg(feature = "jobs")]
    pub fn jobs(mut self, jobs: crate::jobs::Jobs) -> Self {
        self.jobs = Some(InstalledJobs {
            definitions: jobs,
            start: crate::jobs::Jobs::start,
        });
        self
    }

    /// Static metadata only: no payload, resource I/O or job execution.
    #[cfg(feature = "jobs")]
    pub fn job_contracts(&self) -> Vec<crate::jobs::JobContract> {
        self.jobs
            .as_ref()
            .map(|jobs| jobs.definitions.contracts())
            .unwrap_or_default()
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
    /// Require every registered application endpoint to declare a matching
    /// `/vN` major version. Built-in health routes remain unversioned.
    pub fn path_versioning(mut self) -> Self {
        self.path_versioning = true;
        self
    }
    /// Opt in to offline, precompiled registered body-schema validation.
    #[cfg(feature = "schema-validation")]
    pub fn schema_validation(mut self, policy: crate::SchemaValidation) -> Self {
        self.schema_validation = Some(crate::schema_validation::InstalledValidation::new(policy));
        self
    }
    /// Take uploads that go on where they stopped at `path`: `POST` begins one,
    /// `HEAD`, `PATCH` and `DELETE` below it ask for, continue and cancel it. With
    /// [`Access::Public`] whoever knows the address of an upload may do all of
    /// that; otherwise only its owner. See [`crate::uploads`].
    #[cfg(feature = "uploads")]
    pub fn uploads(mut self, path: &str, access: Access, uploads: crate::uploads::Uploads) -> Self {
        use crate::HttpMethod::{Delete, Get, Patch, Post};
        let contract = |summary: &str| {
            let contract = crate::Contract {
                summary: Some(summary.into()),
                ..crate::Contract::default().version_of(path)
            };
            match uploads.csrf() {
                Some(header) => contract.csrf(header),
                None => contract,
            }
        };
        let below = format!("{path}/{{upload}}");
        let endpoint = |method, path: &str, success, summary: &str| {
            Endpoint::new(method, path, access.clone(), success).contract(contract(summary))
        };
        let begin = endpoint(Post, path, 201, "Begin an upload (tus 1.0)");
        let append = endpoint(Patch, &below, 204, "Continue an upload (tus 1.0)");
        let cancel = endpoint(Delete, &below, 204, "Cancel an upload (tus 1.0)");
        let mut status = endpoint(Get, &below, 200, "How much of an upload arrived (tus 1.0)");
        // Nothing but a question.
        status.contract.csrf_header = None;
        let wire = crate::uploads::Wire {
            uploads: uploads.clone(),
            name: path.rsplit('/').next().unwrap_or_default().into(),
            anybody: access == Access::Public,
        };
        let name = format!("uploads {path}");
        self.graph.add(ResourceSpec::new(
            name,
            crate::uploads::UploadsResource(uploads),
        ));
        self.uploads.push((path.to_owned(), wire.clone()));
        let (created, asked, cancelled) = (wire.clone(), wire.clone(), wire.clone());
        self = self
            .route(begin, move |state, caller, headers| {
                created.clone().create(state, caller, headers)
            })
            .route(status, move |state, caller, id, headers| {
                asked.clone().status(state, caller, id, headers)
            })
            .route(cancel, move |state, caller, id, headers| {
                cancelled.clone().cancel(state, caller, id, headers)
            });
        self.register_policy_route(
            append,
            &crate::RoutePolicy::new(),
            RegisteredRoute::Receives(SharedHandler::new(
                move |state, caller, id, request: axum::extract::Request| {
                    wire.clone().append(state, caller, id, request)
                },
            )),
        )
    }

    /// Answer for the addresses that `links` gave out, at `path` and one more part.
    /// Nobody proves who they are here, the address is enough: a browser can show
    /// it in `<img>` and `<video>`. `open` gets who asked for the address and what
    /// it is for, and has to **decide again** whether they may still read it. See
    /// [`ReadLinks`](crate::files::ReadLinks).
    #[cfg(feature = "files")]
    pub fn read_links<F, R>(
        self,
        path: &str,
        links: crate::files::ReadLinks,
        open: impl Fn(AppState, crate::files::ReadLink) -> F + Clone + Send + Sync + 'static,
    ) -> Self
    where
        F: Future<Output = crate::ApiResult<R>> + Send + 'static,
        R: IntoResponse + 'static,
    {
        let path = format!("{path}/{{link}}");
        let contract = crate::Contract::default()
            .response_file()
            .private_no_store()
            .version_of(&path);
        let endpoint =
            Endpoint::new(crate::HttpMethod::Get, path, Access::Public, 200).contract(contract);
        let answer =
            move |axum::extract::State(state): axum::extract::State<AppState>,
                  axum::extract::Path(link): axum::extract::Path<String>| {
                let (links, open) = (links.clone(), open.clone());
                async move { links.answer(&link, |link| open(state, link)).await }
            };
        self.route(endpoint, answer)
    }

    /// Serve the files of a folder at `path` and below it, such as a built web
    /// interface at `/`. Routes of the application go before it. A path that is
    /// neither is 404, or 401 where `access` asks for a caller. The folder has to
    /// be there when the application is built. It is not part of the OpenAPI
    /// document, which cannot describe it.
    #[cfg(feature = "files")]
    pub fn folder(
        mut self,
        path: &str,
        access: Access,
        folder: crate::files::StaticFolder,
    ) -> Self {
        let mount = if path == "/" { "" } else { path };
        let below = format!("{mount}{BELOW_FOLDER}");
        let public = access == Access::Public;
        let folder = Arc::new(folder);
        let (files, mount) = (folder.clone(), Arc::<str>::from(mount));
        let handler = move |uri: axum::http::Uri, headers: axum::http::HeaderMap| {
            let (files, mount) = (files.clone(), mount.clone());
            async move { files.answer(&mount, public, &uri, &headers).await }
        };
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::Folder(folder, SharedHandler::new(handler)),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            endpoint: Endpoint::new(crate::HttpMethod::Get, below, access, 200)
                .contract(crate::Contract::default().response_file()),
            limits: RequestLimits::default(),
            authorization: None,
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
        });
        self
    }

    /// The router cannot tell a capture from what is in a folder at the same place.
    #[cfg(feature = "files")]
    fn check_folders(&self) -> Result<(), AppError> {
        for folder in &self.routes {
            if !matches!(folder.router, RegisteredRoute::Folder(..)) {
                continue;
            }
            let folder = &folder.endpoint.path;
            let mount = folder.strip_suffix(BELOW_FOLDER).unwrap_or(folder);
            let beside = self.routes.iter().map(|route| &route.endpoint.path);
            let captures = |path: &&String| {
                let below = path.strip_prefix(mount).unwrap_or_default();
                *path != folder && below.starts_with("/{")
            };
            if let Some(path) = beside.into_iter().find(captures) {
                return Err(AppError::Invalid(format!(
                    "{path} could be a file of the folder at {mount}/; give one of them another path"
                )));
            }
        }
        Ok(())
    }

    pub fn route<H, T>(mut self, endpoint: Endpoint, handler: H) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            endpoint,
            limits: RequestLimits::default(),
            authorization: None,
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
        });
        self
    }
    /// Apply reusable limits, authorization and optional traffic configuration.
    /// Validation and execution are identical to the existing route methods.
    pub fn route_with_policy<H, T>(
        self,
        endpoint: Endpoint,
        policy: &crate::RoutePolicy,
        handler: H,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        let router = RegisteredRoute::http(endpoint.method, handler);
        self.register_policy_route(endpoint, policy, router)
    }

    /// Install the application's typed operations, once. Those declared with
    /// `Operation::http` also become ordinary managed endpoints here.
    #[cfg(feature = "operations")]
    pub fn operations(mut self, mut operations: crate::operations::Operations) -> Self {
        if self.operations.is_some() {
            self.operation_error = Some("operations were installed twice".into());
            return self;
        }
        operations.apply_defaults();
        for route in operations.http_routes().collect::<Vec<_>>() {
            match route {
                Ok(route) => {
                    self.operation_routes.insert(self.routes.len(), route.name);
                    #[cfg(feature = "live")]
                    if let Some(stream) = route.stream {
                        let handler = crate::operations::sse_handler(route.index);
                        self.routes.push(Registered {
                            headers: Vec::new(),
                            #[cfg(feature = "grpc")]
                            grpc: None,
                            router: RegisteredRoute::http(route.endpoint.method, handler),
                            endpoint: route.endpoint,
                            limits: route.policy.limits,
                            authorization: route.policy.authorization.clone(),
                            connection: Some(ConnectionRegistration {
                                transport: ConnectionTransport::Sse,
                                policy: stream,
                                codec: "operations",
                                framing: "text/event-stream",
                                incoming_type: None,
                                outgoing_type: "apikit_rs::operations::Followed",
                                #[cfg(feature = "websocket")]
                                operations: None,
                            }),
                            #[cfg(feature = "traffic")]
                            traffic: route.policy.traffic.clone(),
                        });
                        continue;
                    }
                    let handler = crate::operations::handler(route.index, &route.endpoint);
                    self = self.route_with_policy(route.endpoint, &route.policy, handler);
                }
                Err(error) => {
                    self.operation_error.get_or_insert(error);
                }
            }
        }
        self.operations = Some(operations);
        self
    }

    /// Serve the installed operations over a WebSocket route. The endpoint is a
    /// GET with success status 101; its access guards the handshake and every
    /// operation still checks its own.
    ///
    /// ```
    /// # use apikit_rs::{operations::{Operations, OperationSocket}, prelude::*, realtime::ConnectionPolicy};
    /// # let operations = Operations::new();
    /// let api = Api::new("chat").operations(operations).operation_socket(
    ///     Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
    ///     OperationSocket::new(ConnectionPolicy::default()),
    /// );
    /// # api.check().unwrap();
    /// ```
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub fn operation_socket(
        mut self,
        endpoint: Endpoint,
        socket: crate::operations::OperationSocket,
    ) -> Self {
        let socket = Arc::new(socket);
        let serve = socket.clone();
        let handler = move |axum::extract::State(state): axum::extract::State<AppState>,
                            axum::Extension(admission): axum::Extension<
            crate::realtime::ConnectionAdmission,
        >,
                            upgrade: crate::realtime::wire::Handshake| {
            let socket = serve.clone();
            async move { crate::operations::socket::upgrade(upgrade, state, admission, socket) }
        };
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            endpoint,
            limits: socket.handshake.limits,
            authorization: socket.handshake.authorization.clone(),
            connection: Some(ConnectionRegistration {
                transport: ConnectionTransport::WebSocket,
                policy: socket.policy.clone(),
                codec: "operations",
                framing: crate::realtime::WebSocketCodec::Json.framing(),
                incoming_type: Some("apikit_rs::operations::Incoming"),
                outgoing_type: "apikit_rs::operations::Reply",
                operations: Some(socket.clone()),
            }),
            #[cfg(feature = "traffic")]
            traffic: socket.handshake.traffic.clone(),
        });
        self
    }

    /// What the relays of the sockets are declared with.
    #[cfg(feature = "operations")]
    fn relays(&self) -> impl Iterator<Item = &crate::operations::Definition> {
        #[cfg(feature = "websocket")]
        return self.routes.iter().filter_map(|route| {
            let socket = route.connection.as_ref()?.operations.as_ref()?;
            Some(&*socket.relay.as_ref()?.definition)
        });
        #[cfg(not(feature = "websocket"))]
        std::iter::empty()
    }

    // A live operation nobody can call is a mistake, not a choice.
    #[cfg(all(feature = "live", feature = "websocket"))]
    fn check_event_transports(
        &self,
        operations: &crate::operations::Operations,
    ) -> Result<(), AppError> {
        let mut sockets = self
            .routes
            .iter()
            .filter_map(|route| route.connection.as_ref()?.operations.as_ref())
            .peekable();
        if sockets.peek().is_none() || sockets.any(|socket| socket.carries_events()) {
            return Ok(());
        }
        let served = |name: &str| self.operation_routes.values().any(|known| known == name);
        match operations.live_names().find(|name| !served(name)) {
            Some(name) => Err(AppError::InvalidAt {
                subject: format!("operation {name}"),
                reason: "it sends events, but the envelope of the operation socket has no `live`"
                    .into(),
            }),
            None => Ok(()),
        }
    }

    /// Every registered operation with its input and output schemas. Nothing
    /// is started.
    #[cfg(feature = "operations")]
    pub fn operation_contracts(&self) -> Vec<crate::operations::OperationContract> {
        use crate::operations::OperationTransport;
        let Some(operations) = &self.operations else {
            return Vec::new();
        };
        let mut contracts = operations.contracts(&self.config);
        for (index, name) in &self.operation_routes {
            let route = &self.routes[*index];
            let endpoint = &route.endpoint;
            if let Some(contract) = contracts.iter_mut().find(|contract| contract.name == *name) {
                #[cfg(feature = "live")]
                if route.connection.is_some() {
                    contract.transports.push(OperationTransport::Sse {
                        path: endpoint.path.clone(),
                    });
                    continue;
                }
                contract.transports.push(OperationTransport::Http {
                    method: endpoint.method,
                    path: endpoint.path.clone(),
                    success: endpoint.success,
                });
            }
        }
        #[cfg(feature = "websocket")]
        for route in &self.routes {
            let socket = route
                .connection
                .as_ref()
                .and_then(|connection| connection.operations.as_ref());
            if let Some(socket) = socket {
                for contract in &mut contracts {
                    #[cfg(feature = "live")]
                    if contract.events.is_some() && !socket.carries_events() {
                        continue;
                    }
                    contract.transports.push(OperationTransport::WebSocket {
                        path: route.endpoint.path.clone(),
                        format: socket.format,
                        sign_in: socket
                            .sign_in
                            .as_ref()
                            .map(|sign_in| sign_in.operation().to_string()),
                        or_headers: socket.sign_in.as_ref().is_some_and(|it| it.or_headers),
                    });
                }
            }
        }
        contracts
    }

    /// Consume upload chunks synchronously without transferring ownership.
    /// The handler gets the request parts, application state and an exclusive
    /// byte reader. A request_bytes contract and byte capacity are required.
    #[cfg(feature = "byte-streams")]
    pub fn route_upload<H, F, R>(
        self,
        endpoint: Endpoint,
        policy: &crate::RoutePolicy,
        handler: H,
    ) -> Self
    where
        H: Fn(axum::http::request::Parts, AppState, crate::byte_streams::BorrowedUpload) -> F
            + Send
            + Sync
            + 'static,
        F: Future<Output = R> + Send + 'static,
        R: IntoResponse + 'static,
    {
        // Only the sealed adapter can receive the native body. Ordinary
        // handlers and raw body extractors always keep the owned limiter.
        // Split the request before allocating the handler future. This
        // path already owns AppState and has no Axum extractors to run.
        let adapter = SharedHandler(Arc::new(move |request, state| {
            use crate::request::WorkerFuture;
            match crate::byte_streams::BorrowedUpload::extract(request) {
                Ok((parts, input)) => {
                    HandlerFuture::Upload(WorkerFuture::upload(handler(parts, state, input)))
                }
                Err(error) => {
                    HandlerFuture::Axum(Box::pin(std::future::ready(error.into_response())))
                }
            }
        }));
        let router = RegisteredRoute::Upload(endpoint.method, adapter);
        self.register_policy_route(endpoint, policy, router)
    }

    fn register_policy_route(
        mut self,
        endpoint: Endpoint,
        policy: &crate::RoutePolicy,
        router: RegisteredRoute,
    ) -> Self {
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            router,
            endpoint,
            limits: policy.limits,
            authorization: policy.authorization.clone(),
            #[cfg(feature = "traffic")]
            traffic: policy.traffic.clone(),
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
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            endpoint,
            limits,
            authorization: None,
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
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            endpoint,
            limits,
            traffic,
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
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            endpoint,
            limits,
            authorization: Some(authorization),
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
        });
        self
    }

    /// Compose the existing verified authorization and traffic policies on one
    /// route. Every cache/replay/304 still follows this authorization decision.
    #[cfg(feature = "traffic")]
    pub fn route_authorized_with_traffic<H, T>(
        self,
        endpoint: Endpoint,
        authorization: AuthorizationPolicy,
        traffic: crate::traffic::TrafficPolicy,
        handler: H,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.route_authorized_with_limits_and_traffic(
            endpoint,
            RequestLimits::default(),
            authorization,
            traffic,
            handler,
        )
    }

    #[cfg(feature = "traffic")]
    pub fn route_authorized_with_limits_and_traffic<H, T>(
        mut self,
        endpoint: Endpoint,
        limits: RequestLimits,
        authorization: AuthorizationPolicy,
        traffic: crate::traffic::TrafficPolicy,
        handler: H,
    ) -> Self
    where
        H: Handler<T, AppState>,
        T: 'static,
    {
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            endpoint,
            limits,
            traffic,
            authorization: Some(authorization),
        });
        self
    }

    /// Attach a required typed header to an already registered method/path.
    /// The same route entry owns runtime validation and OpenAPI discovery.
    pub fn request_header<H: crate::HeaderSpec>(
        self,
        method: crate::HttpMethod,
        path: &str,
    ) -> Self {
        self.register_header::<H>(method, path, true)
    }

    /// Optional absence is allowed; duplicate and invalid present values fail.
    pub fn optional_request_header<H: crate::HeaderSpec>(
        self,
        method: crate::HttpMethod,
        path: &str,
    ) -> Self {
        self.register_header::<H>(method, path, false)
    }

    fn register_header<H: crate::HeaderSpec>(
        mut self,
        method: crate::HttpMethod,
        path: &str,
        required: bool,
    ) -> Self {
        let Some(route) = self
            .routes
            .iter_mut()
            .find(|route| route.endpoint.method == method && route.endpoint.path == path)
        else {
            self.header_registration_error = Some("request header requires an existing route");
            return self;
        };
        if route.headers.len() >= 32
            || route
                .headers
                .iter()
                .any(|header| header.contract.name().eq_ignore_ascii_case(H::NAME))
        {
            self.header_registration_error = Some("duplicate or excessive request headers");
            return self;
        }
        route
            .headers
            .push(crate::headers::RegisteredHeader::new::<H>(required));
        self
    }

    /// Registered header contracts; no resources are started and no values exposed.
    pub fn request_headers(
        &self,
        method: crate::HttpMethod,
        path: &str,
    ) -> Vec<crate::HeaderContract> {
        self.routes
            .iter()
            .find(|route| route.endpoint.method == method && route.endpoint.path == path)
            .map(|route| {
                route
                    .headers
                    .iter()
                    .map(|header| header.contract.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Register a typed JSON WebSocket connection. The HTTP request policy ends
    /// at the accepted upgrade; the connection policy owns the subsequent work.
    #[cfg(feature = "websocket")]
    pub fn websocket<I, O, F, Fut>(
        mut self,
        endpoint: Endpoint,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::WebSocketConnection<I, O>) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let handler = move |axum::extract::State(state): axum::extract::State<AppState>,
                            axum::Extension(admission): axum::Extension<
            crate::realtime::ConnectionAdmission,
        >,
                            upgrade: crate::realtime::wire::Handshake| {
            let callback = callback.clone();
            async move {
                crate::realtime::websocket::upgrade::<I, O, F, Fut>(
                    upgrade, state, admission, callback,
                )
            }
        };
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            endpoint,
            limits: RequestLimits::default(),
            authorization: None,
            connection: Some(ConnectionRegistration {
                transport: ConnectionTransport::WebSocket,
                policy,
                codec: crate::realtime::WebSocketCodec::Json.name(),
                framing: crate::realtime::WebSocketCodec::Json.framing(),
                incoming_type: Some(std::any::type_name::<I>()),
                outgoing_type: std::any::type_name::<O>(),
                #[cfg(all(feature = "websocket", feature = "operations"))]
                operations: None,
            }),
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
        });
        self
    }

    /// Add verified role, permission or tenant requirements to a WebSocket
    /// handshake. Domain resource checks remain explicit per message.
    #[cfg(feature = "websocket")]
    pub fn websocket_authorized<I, O, F, Fut>(
        self,
        endpoint: Endpoint,
        authorization: AuthorizationPolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::WebSocketConnection<I, O>) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let mut api = self.websocket(endpoint, policy, callback);
        api.routes
            .last_mut()
            .expect("connection route was registered")
            .authorization = Some(authorization);
        api
    }

    /// Compose the existing request and authorization policy with connection limits.
    #[cfg(feature = "websocket")]
    pub fn websocket_with_policy<I, O, F, Fut>(
        self,
        endpoint: Endpoint,
        route_policy: &crate::RoutePolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        I: serde::de::DeserializeOwned + Send + 'static,
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::WebSocketConnection<I, O>) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let mut api = self.websocket(endpoint, policy, callback);
        let route = api
            .routes
            .last_mut()
            .expect("connection route was registered");
        route.limits = route_policy.limits;
        route.authorization = route_policy.authorization.clone();
        #[cfg(feature = "traffic")]
        {
            route.traffic = route_policy.traffic.clone();
        }
        api
    }

    /// Register complete opaque binary WebSocket messages under the existing
    /// connection/task owner. Text application messages are rejected explicitly.
    #[cfg(all(feature = "websocket", feature = "byte-streams"))]
    pub fn websocket_binary<F, Fut>(
        mut self,
        endpoint: Endpoint,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        F: Fn(AppState, crate::realtime::BinaryWebSocketConnection) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let handler = move |axum::extract::State(state): axum::extract::State<AppState>,
                            axum::Extension(admission): axum::Extension<
            crate::realtime::ConnectionAdmission,
        >,
                            upgrade: crate::realtime::wire::Handshake| {
            let callback = callback.clone();
            async move {
                crate::realtime::websocket::upgrade_binary(upgrade, state, admission, callback)
            }
        };
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            endpoint,
            limits: RequestLimits::default(),
            authorization: None,
            connection: Some(ConnectionRegistration {
                transport: ConnectionTransport::WebSocket,
                policy,
                codec: crate::realtime::WebSocketCodec::OpaqueBinary.name(),
                framing: crate::realtime::WebSocketCodec::OpaqueBinary.framing(),
                incoming_type: Some(std::any::type_name::<axum::body::Bytes>()),
                outgoing_type: std::any::type_name::<axum::body::Bytes>(),
                #[cfg(all(feature = "websocket", feature = "operations"))]
                operations: None,
            }),
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
        });
        self
    }

    #[cfg(all(feature = "websocket", feature = "byte-streams"))]
    pub fn websocket_binary_authorized<F, Fut>(
        self,
        endpoint: Endpoint,
        authorization: AuthorizationPolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        F: Fn(AppState, crate::realtime::BinaryWebSocketConnection) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let mut api = self.websocket_binary(endpoint, policy, callback);
        api.routes
            .last_mut()
            .expect("connection route was registered")
            .authorization = Some(authorization);
        api
    }

    #[cfg(all(feature = "websocket", feature = "byte-streams"))]
    pub fn websocket_binary_with_policy<F, Fut>(
        self,
        endpoint: Endpoint,
        route_policy: &crate::RoutePolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        F: Fn(AppState, crate::realtime::BinaryWebSocketConnection) -> Fut
            + Clone
            + Send
            + Sync
            + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let mut api = self.websocket_binary(endpoint, policy, callback);
        let route = api
            .routes
            .last_mut()
            .expect("connection route was registered");
        route.limits = route_policy.limits;
        route.authorization = route_policy.authorization.clone();
        #[cfg(feature = "traffic")]
        {
            route.traffic = route_policy.traffic.clone();
        }
        api
    }

    /// Register a typed JSON event stream. Each accepted connection has its own
    /// bounded queue, producer task, cancellation scope and connection policy.
    #[cfg(feature = "sse")]
    pub fn sse<O, F, Fut>(
        mut self,
        endpoint: Endpoint,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::SseConnection<O>) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let handler = move |axum::extract::State(state): axum::extract::State<AppState>,
                            axum::Extension(admission): axum::Extension<
            crate::realtime::ConnectionAdmission,
        >| {
            let callback = callback.clone();
            async move { crate::realtime::sse::connect::<O, F, Fut>(state, admission, callback) }
        };
        self.routes.push(Registered {
            headers: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
            router: RegisteredRoute::http(endpoint.method, handler),
            endpoint,
            limits: RequestLimits::default(),
            authorization: None,
            connection: Some(ConnectionRegistration {
                transport: ConnectionTransport::Sse,
                policy,
                codec: "json",
                framing: "text/event-stream",
                incoming_type: None,
                outgoing_type: std::any::type_name::<O>(),
                #[cfg(all(feature = "websocket", feature = "operations"))]
                operations: None,
            }),
            #[cfg(feature = "traffic")]
            traffic: crate::traffic::TrafficPolicy::default(),
        });
        self
    }

    /// Add verified role, permission or tenant requirements to an event stream.
    #[cfg(feature = "sse")]
    pub fn sse_authorized<O, F, Fut>(
        self,
        endpoint: Endpoint,
        authorization: AuthorizationPolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::SseConnection<O>) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let mut api = self.sse(endpoint, policy, callback);
        api.routes
            .last_mut()
            .expect("connection route was registered")
            .authorization = Some(authorization);
        api
    }

    /// Compose the existing request and authorization policy with connection limits.
    #[cfg(feature = "sse")]
    pub fn sse_with_policy<O, F, Fut>(
        self,
        endpoint: Endpoint,
        route_policy: &crate::RoutePolicy,
        policy: crate::realtime::ConnectionPolicy,
        callback: F,
    ) -> Self
    where
        O: serde::Serialize + Send + 'static,
        F: Fn(AppState, crate::realtime::SseConnection<O>) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<(), crate::realtime::ConnectionError>> + Send + 'static,
    {
        let mut api = self.sse(endpoint, policy, callback);
        let route = api
            .routes
            .last_mut()
            .expect("connection route was registered");
        route.limits = route_policy.limits;
        route.authorization = route_policy.authorization.clone();
        #[cfg(feature = "traffic")]
        {
            route.traffic = route_policy.traffic.clone();
        }
        api
    }

    /// Discover typed connection declarations without starting resources.
    /// This is a view of the existing route registry, not a separate catalog.
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub fn connection_contracts(&self) -> Vec<ConnectionContract> {
        self.routes
            .iter()
            .zip(self.endpoints())
            .filter_map(|(route, endpoint)| {
                let connection = route.connection.as_ref()?;
                Some(ConnectionContract {
                    endpoint,
                    transport: connection.transport.name(),
                    codec: connection.codec,
                    framing: connection.framing,
                    max_message_bytes: connection.policy.max_message_bytes,
                    max_buffered_bytes: connection.policy.max_buffered_bytes,
                    capacity: self.realtime_capacity.clone(),
                    incoming_type: connection.incoming_type,
                    outgoing_type: connection.outgoing_type,
                    #[cfg(all(feature = "websocket", feature = "operations"))]
                    sign_in: connection
                        .operations
                        .as_ref()
                        .and_then(|socket| socket.sign_in.as_ref())
                        .map(|sign_in| sign_in.operation().to_string()),
                    #[cfg(not(all(feature = "websocket", feature = "operations")))]
                    sign_in: None,
                    #[cfg(all(feature = "websocket", feature = "operations"))]
                    or_headers: connection
                        .operations
                        .as_ref()
                        .and_then(|socket| socket.sign_in.as_ref())
                        .is_some_and(|sign_in| sign_in.or_headers),
                    #[cfg(not(all(feature = "websocket", feature = "operations")))]
                    or_headers: false,
                    #[cfg(all(feature = "websocket", feature = "operations"))]
                    compression: connection
                        .operations
                        .as_ref()
                        .is_some_and(|socket| socket.compression.is_some()),
                    #[cfg(not(all(feature = "websocket", feature = "operations")))]
                    compression: false,
                })
            })
            .collect()
    }

    /// Add the native generated service's methods to the same route registry.
    /// The descriptor must include imports and match the generated NamedService.
    #[cfg(feature = "grpc")]
    pub fn grpc_service(mut self, service: crate::grpc::GrpcService) -> Result<Self, AppError> {
        self.register_grpc_service(service)?;
        Ok(self)
    }

    #[cfg(feature = "grpc")]
    pub(crate) fn register_grpc_service(
        &mut self,
        service: crate::grpc::GrpcService,
    ) -> Result<(), AppError> {
        let methods = service.methods()?;
        // Reject incompatible versions of a shared protobuf file before any I/O.
        let files = crate::grpc::descriptor_files(&service.descriptor)?;
        for bytes in self.protobuf_descriptor_sets() {
            let previous = crate::grpc::descriptor_files(&bytes)?;
            for (name, bytes) in &files {
                if previous.get(name).is_some_and(|old| old != bytes) {
                    return Err(AppError::Invalid("conflicting gRPC descriptor file".into()));
                }
            }
        }
        for method in methods {
            let name = method.name.expect("validated method name");
            let (access, policy) = service
                .policy
                .methods
                .get(&name)
                .cloned()
                .unwrap_or_else(|| (service.policy.access.clone(), service.policy.route.clone()));
            let mut endpoint = Endpoint::new(
                crate::HttpMethod::Post,
                format!("/{}/{}", service.name, name),
                access,
                200,
            );
            endpoint.policy = service.policy.profile.clone();
            let contract = crate::grpc::GrpcContract {
                endpoint: endpoint.clone(),
                service: service.name.into(),
                method: name,
                input_type: method.input_type.expect("validated input type"),
                output_type: method.output_type.expect("validated output type"),
                client_streaming: method.client_streaming.unwrap_or(false),
                server_streaming: method.server_streaming.unwrap_or(false),
                max_decoding_message_bytes: service.policy.decoding,
                max_encoding_message_bytes: service.policy.encoding,
            };
            self.routes.push(Registered {
                endpoint,
                headers: Vec::new(),
                limits: policy.limits,
                authorization: policy.authorization,
                router: RegisteredRoute::Grpc(Box::new(service.router.clone())),
                grpc: Some(crate::grpc::Registration {
                    contract,
                    descriptor: service.descriptor.clone(),
                }),
                #[cfg(any(feature = "websocket", feature = "sse"))]
                connection: None,
                #[cfg(feature = "traffic")]
                traffic: policy.traffic,
            });
        }
        Ok(())
    }

    #[cfg(feature = "grpc")]
    pub fn grpc_contracts(&self) -> Vec<crate::grpc::GrpcContract> {
        self.routes
            .iter()
            .filter_map(|route| route.grpc.as_ref().map(|grpc| grpc.contract.clone()))
            .collect()
    }

    /// Original registered descriptor sets for upstream protobuf client tools.
    /// Discovery performs no network I/O and does not enable public reflection.
    #[cfg(feature = "grpc")]
    pub fn protobuf_descriptor_sets(&self) -> Vec<Vec<u8>> {
        let mut sets = Vec::new();
        for route in &self.routes {
            if let Some(grpc) = &route.grpc {
                if !sets
                    .iter()
                    .any(|set: &Vec<u8>| set.as_slice() == grpc.descriptor.as_ref())
                {
                    sets.push(grpc.descriptor.to_vec());
                }
            }
        }
        sets
    }

    #[cfg(feature = "grpc")]
    pub(crate) fn is_grpc(&self, endpoint: &Endpoint) -> bool {
        self.routes.iter().any(|route| {
            route.grpc.is_some()
                && route.endpoint.method == endpoint.method
                && route.endpoint.path == endpoint.path
        })
    }

    pub fn endpoints(&self) -> Vec<Endpoint> {
        let actual = self.authenticator_scheme();
        self.routes
            .iter()
            .map(|route| {
                let mut endpoint = route.endpoint.clone();
                endpoint.contract.security = route
                    .endpoint
                    .contract
                    .effective_security(&route.endpoint.access, actual.as_ref())
                    .cloned();
                endpoint.contract.errors = self.errors_of(route);
                endpoint.contract.describe_errors();
                endpoint
            })
            .collect()
    }

    /// The form of the errors of a route. gRPC has one of its own.
    fn errors_of(&self, route: &Registered) -> Option<crate::ErrorFormat> {
        #[cfg(feature = "grpc")]
        if route.grpc.is_some() {
            return None;
        }
        let contract = &route.endpoint.contract;
        let format = contract.errors.as_ref().or(self.errors.as_ref())?.clone();
        // Clients of these act on the status.
        let keeps = contract.response_file;
        #[cfg(feature = "uploads")]
        let keeps = keeps
            || self.uploads.iter().any(|(path, _)| {
                let below = route.endpoint.path.strip_prefix(path.as_str());
                matches!(below, Some("" | "/{upload}"))
            });
        Some(if keeps {
            format.keep_statuses()
        } else {
            format
        })
    }

    pub(crate) fn has_verified_authentication(&self) -> bool {
        self.authenticator.is_some() || self.authenticator_resource.is_some()
    }

    pub(crate) fn authorization_for(&self, endpoint: &Endpoint) -> Option<&AuthorizationPolicy> {
        self.routes
            .iter()
            .find(|route| {
                route.endpoint.method == endpoint.method && route.endpoint.path == endpoint.path
            })
            .and_then(|route| route.authorization.as_ref())
    }

    /// Versioned static discovery derived from the existing route/resource
    /// registry. This validates configuration but never starts resources, reads
    /// credentials or executes handlers. Compiled features are not activation.
    pub fn inventory(&self) -> Result<serde_json::Value, AppError> {
        let document = self.openapi()?;
        let mut endpoints = self.endpoints();
        endpoints.sort_by(|a, b| (&a.path, a.method.as_str()).cmp(&(&b.path, b.method.as_str())));
        let mut profiles = self
            .policies
            .iter()
            .map(|(name, profile)| {
                json!({
                    "name": name, "access": profile.access,
                    "timeout_ms": profile.timeout.as_millis(),
                    "concurrency": profile.concurrency,
                })
            })
            .collect::<Vec<_>>();
        profiles.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        let mut policies = Vec::new();
        for endpoint in &endpoints {
            let route = self
                .routes
                .iter()
                .find(|route| {
                    route.endpoint.method == endpoint.method && route.endpoint.path == endpoint.path
                })
                .expect("checked route remains registered");
            let profile = endpoint.policy.as_ref().and_then(|name| {
                self.policies
                    .iter()
                    .find(|(registered, _)| registered == name)
                    .map(|(_, profile)| profile)
            });
            let limits = resolve_limits(&self.config, profile, route.limits)?;
            let method = endpoint.method.as_str().to_ascii_lowercase();
            let operation = &document["paths"][&endpoint.path][&method];
            policies.push(json!({
                "method": endpoint.method, "path": endpoint.path,
                "access": endpoint.access, "profile": endpoint.policy,
                "timeout_ms": limits.timeout.as_millis(),
                "max_body_bytes": limits.max_body_bytes,
                "capacity": {
                    "global": self.config.max_concurrent_requests,
                    "profile": profile.map(|profile| profile.concurrency),
                    "endpoint": limits.endpoint_concurrency,
                    "admission": "all_applicable_scopes",
                },
                "verified_principal": self.has_verified_authentication() && endpoint.access != Access::Public,
                "authorization": operation.get("x-apikit-authorization"),
                "security": operation.get("security"),
            }));
            #[cfg(feature = "grpc")]
            if let Some(grpc) = &route.grpc {
                let policy = policies.last_mut().expect("just inserted");
                policy["transport"] = json!("grpc");
                policy["max_body_bytes"] = serde_json::Value::Null;
                policy["max_decoding_message_bytes"] =
                    json!(grpc.contract.max_decoding_message_bytes);
                policy["max_encoding_message_bytes"] =
                    json!(grpc.contract.max_encoding_message_bytes);
                policy["security"] = json!(endpoint.contract.security);
                if let Some(authorization) = &route.authorization {
                    policy["authorization"] = json!({
                        "deny_all": authorization.is_deny_all(),
                        "roles_all": authorization.required_roles().iter().map(|role| role.as_str()).collect::<Vec<_>>(),
                        "permissions_all": authorization.required_permissions().iter().map(|permission| permission.as_str()).collect::<Vec<_>>(),
                        "tenant_required": authorization.requires_tenant(),
                        "fixed_tenant": authorization.required_tenant().is_some(),
                        "resource_required": authorization.requires_resource(),
                    });
                }
            }
            #[cfg(feature = "traffic")]
            {
                policies.last_mut().expect("just inserted")["traffic"] = route.traffic.inventory();
            }
        }
        #[cfg(feature = "schema-validation")]
        let schema_validation = self.schema_validation.is_some();
        #[cfg(not(feature = "schema-validation"))]
        let schema_validation = false;
        #[cfg(feature = "byte-streams")]
        let http_byte_capacity = json!(self.byte_capacity);
        #[cfg(not(feature = "byte-streams"))]
        let http_byte_capacity = serde_json::Value::Null;
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let realtime_capacity = self
            .routes
            .iter()
            .any(|route| route.connection.is_some())
            .then(|| json!(self.realtime_capacity));
        #[cfg(not(any(feature = "websocket", feature = "sse")))]
        let realtime_capacity: Option<serde_json::Value> = None;
        #[cfg(feature = "traffic")]
        let traffic = self
            .traffic
            .as_ref()
            .map(crate::traffic::TrafficConfig::inventory);
        #[cfg(not(feature = "traffic"))]
        let traffic: Option<serde_json::Value> = None;
        #[cfg(feature = "jobs")]
        let jobs = json!(self.job_contracts());
        #[cfg(not(feature = "jobs"))]
        let jobs = json!([]);
        let endpoint_inventory = endpoints
            .iter()
            .map(|endpoint| {
                let mut entry = json!(endpoint);
                entry["request_headers"] =
                    json!(self.request_headers(endpoint.method, &endpoint.path));
                let method = endpoint.method.as_str().to_ascii_lowercase();
                if let Some(realtime) =
                    document["paths"][&endpoint.path][&method].get("x-apikit-realtime")
                {
                    entry["realtime"] = realtime.clone();
                }
                entry
            })
            .collect::<Vec<_>>();
        #[cfg(feature = "events")]
        let events = self.events.as_ref().map(|events| events.bus.inventory());
        #[cfg(not(feature = "events"))]
        let events: Option<serde_json::Value> = None;
        #[cfg(feature = "outbox")]
        let outbox = self
            .outbox
            .as_ref()
            .map(|outbox| outbox.definition.inventory());
        #[cfg(not(feature = "outbox"))]
        let outbox: Option<serde_json::Value> = None;
        #[cfg(feature = "webhooks")]
        let webhooks = {
            let mut contracts = self.webhooks.clone();
            contracts.sort_by(|a, b| (a.direction, &a.name).cmp(&(b.direction, &b.name)));
            serde_json::json!(contracts)
        };
        #[cfg(not(feature = "webhooks"))]
        let webhooks = serde_json::json!([]);
        let inventory = json!({
            "inventory_version": crate::discovery::INVENTORY_VERSION,
            "api": {"name": self.name, "version": self.version, "apikit_version": env!("CARGO_PKG_VERSION")},
            "executed": false,
            "endpoints": endpoint_inventory,
            "resources": self.graph.inventory(),
            "resource_start_order": self.graph.order()?,
            "features": crate::discovery::features(),
            "jobs": jobs,
            "events": events,
            "outbox": outbox,
            "webhooks": webhooks,
            "plugins": self.plugin_inventory(),
            "policies": {
                "global": {"timeout_ms": self.config.request_timeout.as_millis(),
                    "concurrency": self.config.max_concurrent_requests,
                    "max_body_bytes": self.config.max_body_bytes},
                "profiles": profiles, "endpoints": policies,
                "traffic": traffic,
                "http_byte_capacity": http_byte_capacity,
                "realtime_capacity": realtime_capacity,
            },
            "runtime_configuration": {
                "authentication": self.has_verified_authentication(),
                "client_info": self.clients.is_some(),
                "allowed_hosts": self.hosts.is_some(),
                "legacy_authorizer": self.authorizer.is_some(),
                "cors": self.cors.is_some(), "metrics": self.metrics.is_some(),
                "health_polling": self.health_polling.is_some(),
                "schema_validation": schema_validation,
                "isolated_test_environment": self.isolated_test,
            },
            "schemas": crate::discovery::schemas(&document),
            "openapi": document,
        });
        #[cfg(feature = "operations")]
        let inventory = {
            let mut inventory = inventory;
            inventory["operations"] = json!(self.operation_contracts());
            inventory
        };
        #[cfg(feature = "plugins")]
        let inventory = {
            let mut inventory = inventory;
            inventory["plugin_interface_version"] = json!(crate::plugins::PLUGIN_INTERFACE_VERSION);
            inventory
        };
        #[cfg(feature = "grpc")]
        let inventory = {
            let mut inventory = inventory;
            inventory["grpc"] = json!(self.grpc_contracts());
            for endpoint in inventory["endpoints"].as_array_mut().expect("array") {
                if self.routes.iter().any(|route| {
                    route.grpc.is_some()
                        && endpoint["path"] == route.endpoint.path
                        && endpoint["method"] == route.endpoint.method.as_str()
                }) {
                    endpoint["transport"] = json!("grpc");
                }
            }
            inventory
        };
        Ok(inventory)
    }

    /// Does not start resources or send requests.
    pub fn check(&self) -> Result<(), AppError> {
        self.check_inner(
            #[cfg(feature = "schema-validation")]
            None,
        )
    }

    fn check_inner(
        &self,
        #[cfg(feature = "schema-validation")] mut prepared_validation: Option<
            &mut Vec<Arc<crate::schema_validation::PreparedValidation>>,
        >,
    ) -> Result<(), AppError> {
        #[cfg(feature = "plugins")]
        if let Some(error) = self.plugin_error {
            return Err(AppError::Invalid(format!("plugins: {}", error.code())));
        }
        self.config.check()?;
        #[cfg(feature = "byte-streams")]
        if let Some(capacity) = &self.byte_capacity {
            capacity.check()?;
        }
        self.lifecycle.check()?;
        if let Some(hosts) = &self.hosts {
            hosts.validate()?;
        }
        if let Some(format) = &self.errors {
            crate::contract::check_error_format(format)?;
        }
        #[cfg(feature = "uploads")]
        for (path, wire) in &self.uploads {
            let checked = wire.uploads.check();
            checked.map_err(|error| error.at(format!("uploads {path}")))?;
        }
        #[cfg(feature = "files")]
        self.check_folders()?;
        #[cfg(any(feature = "websocket", feature = "sse"))]
        self.realtime_capacity.check()?;
        #[cfg(feature = "jobs")]
        if let Some(jobs) = &self.jobs {
            jobs.definitions
                .validate()
                .map_err(|error| AppError::Invalid(format!("jobs: {error}")))?;
        }
        #[cfg(feature = "events")]
        if let Some(events) = &self.events {
            events
                .bus
                .check()
                .map_err(|_| AppError::Invalid("invalid event bus configuration".into()))?;
        }
        #[cfg(feature = "outbox")]
        if let Some(outbox) = &self.outbox {
            outbox
                .definition
                .check()
                .map_err(|_| AppError::Invalid("invalid outbox configuration".into()))?;
            if !self
                .graph
                .inventory()
                .iter()
                .any(|entry| entry.name == outbox.definition.resource_name())
            {
                return Err(AppError::Invalid(
                    "outbox storage resource is not registered".into(),
                ));
            }
        }
        // Every installed worker belongs to the same supervisor. Checking each
        // capability separately lets a valid-looking composition exceed it only
        // after resource I/O has started. Dynamic gRPC/realtime tasks use the
        // remaining slots and retain their existing fail-fast admission.
        #[cfg(feature = "jobs")]
        let job_workers = self
            .jobs
            .as_ref()
            .map_or(0, |jobs| jobs.definitions.worker_count());
        #[cfg(not(feature = "jobs"))]
        let job_workers = 0usize;
        #[cfg(feature = "events")]
        let event_workers = self
            .events
            .as_ref()
            .map_or(0, |events| events.bus.worker_count());
        #[cfg(not(feature = "events"))]
        let event_workers = 0usize;
        #[cfg(feature = "outbox")]
        let outbox_workers = self
            .outbox
            .as_ref()
            .map_or(0, |outbox| outbox.definition.worker_count());
        #[cfg(not(feature = "outbox"))]
        let outbox_workers = 0usize;
        let reserved = job_workers
            .saturating_add(event_workers)
            .saturating_add(outbox_workers)
            .saturating_add(usize::from(self.health_polling.is_some()));
        if reserved > self.lifecycle.max_background_tasks {
            let message = if (job_workers > 0 && event_workers > 0) || outbox_workers > 0 {
                "combined background workers exceed application task capacity"
            } else if job_workers > 0 {
                "jobs: worker and health capacity exceeds application task capacity"
            } else {
                "event workers exceed application task capacity"
            };
            return Err(AppError::Invalid(message.into()));
        }
        #[cfg(feature = "webhooks")]
        {
            if self.webhooks.len() > 128 {
                return Err(AppError::Invalid("invalid webhook catalog capacity".into()));
            }
            let mut names = HashSet::new();
            for contract in &self.webhooks {
                contract
                    .validate()
                    .map_err(|_| AppError::Invalid("invalid webhook contract".into()))?;
                if !names.insert((contract.direction, contract.name.as_str())) {
                    return Err(AppError::Invalid("duplicate webhook contract".into()));
                }
            }
        }
        if let Some(error) = self.header_registration_error {
            return Err(AppError::Invalid(error.into()));
        }
        if let Some(policy) = &self.health_polling {
            policy
                .policy
                .validate()
                .map_err(|error| AppError::Invalid(format!("health polling: {error}")))?;
        }
        if let Some(authenticator) = &self.authenticator {
            authenticator.check()?;
        }
        // Use the same validated scheme for each route and the contract pass.
        let scheme = self.authenticator_scheme();
        if let Some(actual) = &scheme {
            if !actual.valid() {
                return Err(AppError::Invalid(
                    "invalid authenticator security scheme".into(),
                ));
            }
        }
        if let Some(binding) = &self.authenticator_resource {
            (binding.check)(&self.graph, &binding.name)?;
            if !binding.scheme.valid() {
                return Err(AppError::Invalid(
                    "invalid authenticator security scheme".into(),
                ));
            }
        }
        if let Some(cors) = &self.cors {
            cors.policy.check()?;
        }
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
        let mut profiles = HashMap::new();
        for (name, profile) in &self.policies {
            if name.trim().is_empty() || profiles.insert(name.as_str(), profile).is_some() {
                return Err(AppError::Invalid("empty or duplicate policy name".into()));
            }
            profile.check(&self.config)?;
        }
        #[cfg(feature = "operations")]
        {
            if let Some(error) = &self.operation_error {
                // Written by this crate as "operation NAME: reason".
                return Err(match error.split_once(": ") {
                    Some((subject, reason)) => AppError::InvalidAt {
                        subject: subject.into(),
                        reason: reason.into(),
                    },
                    None => AppError::Invalid(error.clone()),
                });
            }
            if let Some(operations) = &self.operations {
                operations.check(
                    self.relays(),
                    &self.config,
                    &profiles,
                    self.has_verified_authentication(),
                )?;
                #[cfg(all(feature = "live", feature = "websocket"))]
                self.check_event_transports(operations)?;
            }
        }
        let mut pairs = HashSet::new();
        let mut shapes = HashMap::new();
        for route in &self.routes {
            let e = &route.endpoint;
            #[cfg(feature = "byte-streams")]
            if matches!(route.router, RegisteredRoute::Upload(..))
                && e.contract.request_bytes.is_none()
            {
                return Err(AppError::Invalid(
                    "route_upload requires a request_bytes contract".into(),
                ));
            }
            #[cfg(feature = "byte-streams")]
            if e.contract.has_byte_streams() {
                let capacity = self.byte_capacity.as_ref().ok_or_else(|| AppError::Invalid(
                    "byte contracts require Api::byte_capacity with explicit global and tenant bounds".into(),
                ))?;
                for limits in [e.contract.request_bytes, e.contract.response_bytes]
                    .into_iter()
                    .flatten()
                {
                    capacity.check_contract(limits)?;
                }
                let simultaneous = e
                    .contract
                    .request_bytes
                    .map_or(0, |limits| limits.max_buffer_bytes)
                    .saturating_add(
                        e.contract
                            .response_bytes
                            .map_or(0, |limits| limits.max_buffer_bytes),
                    );
                if simultaneous > capacity.max_buffered_bytes_per_tenant {
                    return Err(AppError::Invalid(
                        "HTTP upload/download working windows exceed the tenant buffer capacity"
                            .into(),
                    ));
                }
                if e.access != Access::Public && !self.has_verified_authentication() {
                    return Err(AppError::Invalid(
                        "protected byte routes require a verified authenticator".into(),
                    ));
                }
                #[cfg(any(feature = "websocket", feature = "sse"))]
                if route.connection.is_some() {
                    return Err(AppError::Invalid(
                        "HTTP byte contracts cannot be applied to realtime handshakes".into(),
                    ));
                }
                #[cfg(feature = "grpc")]
                if route.grpc.is_some() {
                    return Err(AppError::Invalid(
                        "HTTP byte contracts cannot replace native gRPC framing".into(),
                    ));
                }
            }
            #[cfg(feature = "grpc")]
            if route.grpc.is_some() {
                if e.access != Access::Public && !self.has_verified_authentication() {
                    return Err(AppError::Invalid(
                        "protected gRPC endpoint requires a verified authenticator".into(),
                    ));
                }
                if route.limits.max_body_bytes.is_some() {
                    return Err(AppError::Invalid(
                        "gRPC uses native per-message limits, not an aggregate HTTP body limit"
                            .into(),
                    ));
                }
                #[cfg(feature = "traffic")]
                if route.traffic.enabled() {
                    return Err(AppError::Invalid(
                        "gRPC does not support HTTP traffic or response reuse policies".into(),
                    ));
                }
            }
            for header in &route.headers {
                header.check()?;
            }
            #[cfg(any(feature = "websocket", feature = "sse"))]
            if let Some(connection) = &route.connection {
                connection.policy.check()?;
                self.realtime_capacity
                    .check_policy(&connection.policy, &connection.share())?;
                #[cfg(all(feature = "websocket", feature = "operations"))]
                if let Some(socket) = &connection.operations {
                    socket.check()?;
                    let Some(operations) = &self.operations else {
                        return Err(AppError::Invalid(
                            "an operation socket needs Api::operations".into(),
                        ));
                    };
                    if let Some(sign_in) = &socket.sign_in {
                        sign_in.check(self.authenticator_scheme().as_ref())?;
                        if e.access != Access::Public {
                            return Err(AppError::Invalid(
                                "operation socket: sign_in identifies the caller after the handshake, which must be Access::Public".into(),
                            ));
                        }
                        if !operations.contains(sign_in.operation()) {
                            return Err(AppError::Invalid(format!(
                                "operation socket: sign_in names {}, which is not an operation",
                                sign_in.operation()
                            )));
                        }
                        if self
                            .operation_routes
                            .values()
                            .any(|name| **name == **sign_in.operation())
                            || operations.has_http_route(sign_in.operation())
                        {
                            return Err(AppError::Invalid(format!(
                                "operation socket: {} takes a credential in its input and must not have an HTTP route",
                                sign_in.operation()
                            )));
                        }
                        if operations.is_compressed(sign_in.operation()) {
                            return Err(AppError::Invalid(format!(
                                "operation socket: {} takes a credential in its input and its reply must not be compressed",
                                sign_in.operation()
                            )));
                        }
                        if self.authorizer.is_some() {
                            return Err(AppError::Invalid(
                                "an application Authorizer cannot judge a caller who signs in on a connection; use an AuthorizationPolicy".into(),
                            ));
                        }
                    }
                    // It decides from HTTP request headers, which a call on an
                    // open connection does not have.
                    let relay = socket.relay.as_ref();
                    let protected = operations.any_protected()
                        || relay.is_some_and(|relay| relay.definition.access != Access::Public);
                    if self.authorizer.is_some() && protected {
                        return Err(AppError::Invalid(
                            "an application Authorizer cannot judge operations on a connection; use an AuthorizationPolicy".into(),
                        ));
                    }
                }
                if e.method != crate::HttpMethod::Get || e.success != connection.transport.success()
                {
                    return Err(AppError::Invalid(
                        "realtime endpoint requires GET and its declared transport success status"
                            .into(),
                    ));
                }
                if e.access != Access::Public && !self.has_verified_authentication() {
                    return Err(AppError::Invalid(
                        "protected realtime endpoint requires a verified authenticator".into(),
                    ));
                }
                if e.contract.response_schema.is_some()
                    || e.contract.responses.iter().any(|response| {
                        response.status == e.success
                            && (connection.transport.name() != "sse"
                                || response.content_type != "text/event-stream")
                    })
                {
                    return Err(AppError::Invalid(
                        "realtime success uses its transport contract, not an HTTP body schema"
                            .into(),
                    ));
                }
                #[cfg(feature = "traffic")]
                if route.traffic.enabled() {
                    return Err(AppError::Invalid(
                        "realtime endpoint does not support HTTP response reuse policies".into(),
                    ));
                }
            }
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
            let route_name = || format!("{} {}", e.method.as_str(), e.path);
            resolve_limits(&self.config, profile, route.limits)
                .map_err(|error| error.at(route_name()))?;
            #[cfg(feature = "files")]
            let shape = if matches!(route.router, RegisteredRoute::Folder(..)) {
                crate::endpoint::folder_shape(&e.path)
            } else {
                route_shape(&e.path)
            };
            #[cfg(not(feature = "files"))]
            let shape = route_shape(&e.path);
            let shape = shape
                .ok_or_else(|| AppError::Invalid(format!("unsupported route path: {}", e.path)))?;
            if matches!(e.path.as_str(), "/health/live" | "/health/ready") {
                return Err(AppError::Invalid(format!("reserved route: {}", e.path)));
            }
            if let Some(previous) = shapes.insert(shape, e.path.as_str()) {
                if previous != e.path {
                    return Err(AppError::Invalid(format!(
                        "conflicting route shapes: {previous} and {}",
                        e.path
                    )));
                }
            }
            if !pairs.insert((e.method, &e.path)) {
                return Err(AppError::InvalidAt {
                    subject: route_name(),
                    reason: "duplicate endpoint: the method and path are registered twice".into(),
                });
            }
            let valid_success = (200..300).contains(&e.success)
                || (e.contract.redirect && matches!(e.success, 302 | 303));
            #[cfg(any(feature = "websocket", feature = "sse"))]
            let valid_success = valid_success
                || route
                    .connection
                    .as_ref()
                    .is_some_and(|connection| e.success == connection.transport.success());
            if !valid_success {
                return Err(AppError::Invalid(format!(
                    "expected success must be 2xx or an explicit 302/303 redirect: {}",
                    e.path
                )));
            }
            if e.access != Access::Public
                && self.authorizer.is_none()
                && !self.has_verified_authentication()
            {
                return Err(AppError::InvalidAt {
                    subject: route_name(),
                    reason: "protected endpoint without authorizer".into(),
                });
            }
            if (e.contract.requires_verified_principal || e.contract.requires_authenticated_context)
                && (e.access == Access::Public || !self.has_verified_authentication())
            {
                return Err(AppError::Invalid(
                    "handler context requires a protected route and verified authenticator".into(),
                ));
            }
            if e.contract.requires_authenticated_context
                && self
                    .authenticator
                    .as_ref()
                    .is_some_and(|authenticator| !authenticator.provides_request_context())
            {
                return Err(AppError::Invalid(
                    "handler context requires an authenticator with request context".into(),
                ));
            }
            let cookie = matches!(scheme.as_ref(), Some(crate::SecurityScheme::Cookie { .. }));
            if e.contract.csrf_header.is_some()
                && (e.access == Access::Public
                    || !cookie
                    || self
                        .authenticator
                        .as_ref()
                        .is_some_and(|authenticator| !authenticator.supports_csrf()))
            {
                return Err(AppError::Invalid(
                    "CSRF requires a protected cookie route and capable authenticator".into(),
                ));
            }
            if cookie
                && e.access != Access::Public
                && !e.read_only()
                && e.contract.csrf_header.is_none()
            {
                return Err(AppError::Invalid(
                    "unsafe cookie route requires explicit CSRF verification".into(),
                ));
            }
            if route.authorization.is_some()
                && (e.access == Access::Public || !self.has_verified_authentication())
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
                if let Some(actual) = scheme.as_ref() {
                    if let Some(scheme) = &e.contract.security {
                        if !scheme.matches_runtime(actual) {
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
        // Validation only reads the registered contracts. Cloning the complete
        // exported inventory here would duplicate every authored schema during
        // startup, even when no inventory is requested or retained at runtime.
        let http_routes = self.routes.iter();
        #[cfg(feature = "grpc")]
        let http_routes = http_routes.filter(|route| route.grpc.is_none());
        let http_endpoints = http_routes.map(|route| &route.endpoint);
        crate::contract::check_contracts(http_endpoints, scheme.as_ref())?;
        if self.path_versioning
            && self.routes.iter().any(|route| {
                #[cfg(feature = "grpc")]
                if route.grpc.is_some() {
                    return false;
                }
                // An interface has no version for those who call it.
                #[cfg(feature = "files")]
                if matches!(route.router, RegisteredRoute::Folder(..)) {
                    return false;
                }
                route.endpoint.contract.api_version.is_none()
            })
        {
            return Err(AppError::Invalid(
                "path versioning requires a declared API major version on every application route"
                    .into(),
            ));
        }
        #[cfg(feature = "schema-validation")]
        if let Some(policy) = self.schema_validation {
            policy.check()?;
            if let Some(prepared) = &mut prepared_validation {
                prepared.reserve(self.routes.len());
            }
            let mut problem = None;
            for route in &self.routes {
                #[cfg(feature = "grpc")]
                if route.grpc.is_some() {
                    continue;
                }
                let endpoint = &route.endpoint;
                #[cfg(any(feature = "websocket", feature = "sse"))]
                let handshake;
                #[cfg(any(feature = "websocket", feature = "sse"))]
                let endpoint = if route.connection.is_some() {
                    // Validate the handshake and error representations without
                    // compiling a streaming success into a buffered body schema.
                    let mut declared = endpoint.clone();
                    declared.contract.response_schema = None;
                    declared
                        .contract
                        .responses
                        .retain(|response| response.status != declared.success);
                    handshake = declared;
                    &handshake
                } else {
                    endpoint
                };
                let mut validation = policy.prepare(endpoint, &mut problem)?;
                validation.formats_errors = self.errors_of(route).is_some();
                if let Some(prepared) = &mut prepared_validation {
                    prepared.push(Arc::new(validation));
                }
            }
        }
        Ok(())
    }

    pub async fn build(self) -> Result<RunningApi, AppError> {
        self.startup().await
    }

    // Keep the large setup future in this crate. Returning it inline duplicates
    // its state machine in downstream executor paths. Only startup pays for
    // this box, and dropping it still cancels the original build directly.
    #[inline(never)]
    fn startup(
        self,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<RunningApi, AppError>> + Send>> {
        Box::pin(self.build_inner())
    }

    async fn build_inner(self) -> Result<RunningApi, AppError> {
        #[cfg(feature = "schema-validation")]
        let mut prepared_validation = Vec::new();
        self.check_inner(
            #[cfg(feature = "schema-validation")]
            Some(&mut prepared_validation),
        )?;
        #[cfg(feature = "files")]
        for route in &self.routes {
            if let RegisteredRoute::Folder(folder, _) = &route.router {
                let mount = route.endpoint.path.strip_suffix(BELOW_FOLDER);
                let mount = mount.filter(|mount| !mount.is_empty()).unwrap_or("/");
                folder
                    .check()
                    .map_err(|error| error.at(format!("folder {mount}")))?;
            }
        }
        #[cfg(feature = "schema-validation")]
        let mut prepared_validation = prepared_validation.into_iter();
        let forms: Vec<_> = self.routes.iter().map(|r| self.errors_of(r)).collect();
        let mut forms = forms.into_iter();
        let cors_layer = self
            .cors
            .as_ref()
            .map(|cors| cors.policy.layer().map(|layer| (layer, cors.apply)))
            .transpose()?;
        #[cfg(all(feature = "websocket", feature = "operations"))]
        let credential_header = self
            .authenticator_scheme()
            .as_ref()
            .and_then(crate::operations::sign_in::credential_header);
        let default_limits = resolve_limits(&self.config, None, RequestLimits::default())?;
        let control = RequestControl::new(self.config.max_concurrent_requests);
        #[cfg(feature = "files")]
        let control = control.with_transfers(self.lifecycle.max_file_transfers);
        let permits = control.permits.clone();
        let profiles: HashMap<_, _> = self
            .policies
            .into_iter()
            .map(|(name, profile)| {
                let permits = Arc::new(Semaphore::new(profile.concurrency));
                (name, (profile, permits))
            })
            .collect();
        let observe = |name: &str, head: Option<&str>| {
            self.metrics
                .as_ref()
                .map(|metrics| request_metrics(metrics, name, head))
                .transpose()
        };
        let fallback_metrics = [
            observe("GET /health/live", Some("HEAD /health/live"))?,
            observe("GET /health/ready", Some("HEAD /health/ready"))?,
            observe("routing.not_found", None)?,
            observe("routing.method_not_allowed", None)?,
        ];
        let errors = self.errors;
        let hosts = match self.hosts {
            Some(hosts) => Some((Arc::new(hosts), observe("routing.host_refused", None)?)),
            None => None,
        };
        #[cfg(all(feature = "websocket", feature = "operations"))]
        let sockets: Vec<_> = self
            .routes
            .iter()
            .filter_map(|route| route.connection.as_ref()?.operations.clone())
            .collect();
        #[cfg(feature = "operations")]
        let operations = self
            .operations
            .map(|operations| {
                operations.prepare(
                    &self.config,
                    &profiles,
                    &control,
                    self.metrics.as_ref(),
                    #[cfg(feature = "websocket")]
                    &sockets,
                )
            })
            .transpose()?
            .map(Arc::new);
        #[cfg(all(feature = "websocket", feature = "operations"))]
        let unsent = self
            .routes
            .iter()
            .filter_map(|route| route.connection.as_ref())
            .any(|connection| connection.operations.is_some())
            .then_some(crate::server::UNSENT_BYTES);
        #[cfg(not(all(feature = "websocket", feature = "operations")))]
        let unsent = None;
        let stall = self.lifecycle.stall_timeout;
        // A connection with more patience of its own keeps it.
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let stall = self
            .routes
            .iter()
            .filter_map(|route| route.connection.as_ref())
            .map(|it| it.policy.send_timeout.max(it.policy.heartbeat_timeout))
            .fold(stall, Duration::max);
        let clients = self
            .clients
            .map(|proxies| Arc::new(crate::client::Clients::new(proxies)));
        // Resolve limits and register the entire finite metric catalog before I/O.
        // Typed resource binding below retains explicit awaited cleanup on error.
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let realtime_capacity = self
            .routes
            .iter()
            .any(|route| route.connection.is_some())
            .then(|| crate::realtime::ConnectionCapacity::new(self.realtime_capacity).map(Arc::new))
            .transpose()?;
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let connections = realtime_capacity
            .as_ref()
            .map(|capacity| capacity.connections.clone())
            .unwrap_or_default();
        #[cfg(any(feature = "websocket", feature = "sse"))]
        if let (Some(capacity), Some(metrics)) = (&realtime_capacity, &self.metrics) {
            capacity
                .observe(metrics)
                .map_err(|error| AppError::Invalid(format!("realtime metrics: {error}")))?;
        }
        let mut prepared = Vec::with_capacity(self.routes.len());
        #[cfg(feature = "byte-streams")]
        let byte_capacity = self
            .byte_capacity
            .map(crate::byte_streams::ByteCapacity::new)
            .map(Arc::new);
        #[cfg_attr(not(feature = "operations"), allow(clippy::unused_enumerate_index))]
        for (_index, route) in self.routes.into_iter().enumerate() {
            let endpoint = &route.endpoint;
            let profile = endpoint.policy.as_ref().map(|name| &profiles[name]);
            let limits = resolve_limits(
                &self.config,
                profile.map(|(profile, _)| profile),
                route.limits,
            )?;
            let metrics = if let Some(metrics) = &self.metrics {
                let label = format!("{} {}", endpoint.method.as_str(), endpoint.path);
                let head_label = (endpoint.method == crate::HttpMethod::Get)
                    .then(|| format!("HEAD {}", endpoint.path));
                Some(request_metrics(metrics, &label, head_label.as_deref())?)
            } else {
                None
            };
            let runtime = RequestRuntime {
                limits,
                clients: clients.clone(),
                budget: {
                    #[allow(unused_mut)]
                    let mut budget = RequestBudget::new(
                        permits.clone(),
                        profile.map(|(_, permits)| permits.clone()),
                        limits.endpoint_concurrency,
                    );
                    #[cfg(feature = "operations")]
                    {
                        budget.shares_lease = self.operation_routes.contains_key(&_index);
                    }
                    budget
                },
                control: control.clone(),
                access: endpoint.access.clone(),
                authorizer: self.authorizer.clone(),
                authenticator: None, // Bound once after resources start.
                authorization: route.authorization.clone(),
                csrf_header: endpoint.contract.csrf_header.as_deref().map(Arc::from),
                redirect_status: endpoint.contract.redirect.then_some(endpoint.success),
                protocol_transition: endpoint.contract.protocol_transition,
                private_no_store: endpoint.contract.private_no_store,
                errors: forms.next().flatten(),
                response_headers: (!endpoint.contract.response_headers.is_empty())
                    .then(|| Arc::new(endpoint.contract.response_headers.clone())),
                #[cfg(feature = "byte-streams")]
                bytes: endpoint.contract.has_byte_streams().then(|| {
                    crate::byte_streams::ByteRouteRuntime {
                        capacity: byte_capacity
                            .as_ref()
                            .expect("validated byte capacity")
                            .clone(),
                        borrowed: matches!(route.router, RegisteredRoute::Upload(..)),
                        request: endpoint.contract.request_bytes,
                        response: endpoint.contract.response_bytes,
                        success: endpoint.success,
                    }
                }),
                #[cfg(feature = "files")]
                files: endpoint
                    .contract
                    .response_file
                    .then(|| crate::files::Limits::new(limits.timeout, stall)),
                #[cfg(feature = "uploads")]
                receives: matches!(route.router, RegisteredRoute::Receives(_)).then_some(stall),
                #[cfg(feature = "grpc")]
                grpc: route
                    .grpc
                    .as_ref()
                    .map(|registered| crate::grpc::RpcMetadata {
                        path: endpoint.path.clone().into(),
                        max_encoding: registered.contract.max_encoding_message_bytes,
                    }),
                headers: (!route.headers.is_empty()).then(|| {
                    route
                        .headers
                        .iter()
                        .map(crate::headers::RegisteredHeader::prepare)
                        .collect::<Vec<_>>()
                        .into()
                }),
                #[cfg(any(feature = "websocket", feature = "sse"))]
                connection: route
                    .connection
                    .as_ref()
                    .map(|connection| {
                        crate::realtime::ConnectionRuntime::with_capacity(
                            connection.share(),
                            connection.policy.clone(),
                            control.draining.clone(),
                            self.metrics.as_ref(),
                            &format!("{} {}", endpoint.method.as_str(), endpoint.path),
                            realtime_capacity
                                .as_ref()
                                .expect("realtime route capacity")
                                .clone(),
                        )
                        .map(|runtime| {
                            #[cfg(all(feature = "websocket", feature = "operations"))]
                            let sign_in = connection
                                .operations
                                .as_ref()
                                .and_then(|socket| socket.sign_in.as_ref());
                            #[cfg(all(feature = "websocket", feature = "operations"))]
                            let runtime = runtime
                                .drains_itself(connection.operations.is_some())
                                .signs_in(
                                    sign_in.is_some(),
                                    sign_in
                                        .filter(|sign_in| sign_in.or_headers)
                                        .and(credential_header.clone()),
                                );
                            Arc::new(runtime)
                        })
                    })
                    .transpose()?,
                #[cfg(any(feature = "websocket", feature = "sse"))]
                connection_success: route
                    .connection
                    .as_ref()
                    .map(|connection| connection.transport.success()),
                metrics,
                deprecation: endpoint
                    .contract
                    .deprecation
                    .as_ref()
                    .map(crate::Deprecation::headers)
                    .transpose()?,
                #[cfg(feature = "schema-validation")]
                schema_validation: {
                    #[cfg(feature = "grpc")]
                    if route.grpc.is_some() {
                        None
                    } else {
                        prepared_validation.next()
                    }
                    #[cfg(not(feature = "grpc"))]
                    prepared_validation.next()
                },
                #[cfg(feature = "traffic")]
                traffic: None,
            };
            prepared.push((route, runtime));
        }
        #[cfg(feature = "traffic")]
        if let Some(config) = &self.traffic {
            config.register_metrics(
                self.metrics.as_ref(),
                prepared
                    .iter()
                    .map(|(route, _)| (&route.endpoint, &route.traffic)),
            )?;
        }
        let tasks = AppTasks::new(self.lifecycle.max_background_tasks)
            .map_err(|error| AppError::Invalid(format!("application tasks: {error}")))?;
        #[cfg(feature = "jobs")]
        if let Some(jobs) = &self.jobs {
            jobs.definitions
                .validate_metrics(self.metrics.as_ref())
                .map_err(|error| AppError::Invalid(format!("jobs: {error}")))?;
        }
        let resources = OwnedResources::new(
            self.graph.start().await?,
            tasks.clone(),
            control,
            crate::server::Sockets::new(
                &LifecycleConfig {
                    stall_timeout: stall,
                    ..self.lifecycle
                },
                unsent,
                clients.is_some(),
            ),
            self.lifecycle,
        );
        // Resource authenticators bind the already-owned handle before workers
        // or handlers can execute. Metadata and adapter capability must agree;
        // failure uses the same awaited cleanup as every other post-start bind.
        let bound_authenticator = if let Some(binding) = self.authenticator_resource {
            let bind = || {
                let authenticator = (binding.bind)(&resources.get().registry(), &binding.name)
                    .ok_or_else(|| {
                        AppError::Invalid("authenticator resource unavailable".into())
                    })?;
                authenticator.check()?;
                if authenticator.security_scheme() != binding.scheme
                    || prepared
                        .iter()
                        .any(|(_, runtime)| runtime.csrf_header.is_some())
                        && !authenticator.supports_csrf()
                    || prepared
                        .iter()
                        .any(|(route, _)| route.endpoint.contract.requires_authenticated_context)
                        && !authenticator.provides_request_context()
                {
                    return Err(AppError::Invalid(
                        "authenticator resource does not match its declared contract".into(),
                    ));
                }
                Ok(authenticator)
            };
            match bind() {
                Ok(authenticator) => Some(authenticator),
                Err(error) => return Err(build_failure(resources, error).await),
            }
        } else {
            self.authenticator
        };
        for (_, runtime) in &mut prepared {
            runtime.authenticator = bound_authenticator.clone();
        }
        #[cfg(feature = "jobs")]
        let mut resources = resources;
        #[cfg(feature = "jobs")]
        if let Some(jobs) = self.jobs {
            match (jobs.start)(
                jobs.definitions,
                &tasks,
                Arc::new(resources.get().registry()),
                self.metrics.as_ref(),
            ) {
                Ok(handle) => resources.jobs = Some(handle),
                Err(error) => {
                    return Err(build_failure(
                        resources,
                        AppError::Invalid(format!("jobs: {error}")),
                    )
                    .await)
                }
            }
        }
        #[cfg(feature = "events")]
        let resources = {
            let mut resources = resources;
            if let Some(events) = self.events {
                if (events.start)(&events.bus, &tasks, Arc::new(resources.get().registry()))
                    .is_err()
                {
                    return Err(build_failure(
                        resources,
                        AppError::Invalid("event consumers could not start".into()),
                    )
                    .await);
                }
                // Take ownership only after successful binding. A clone of a
                // bus owned by another application must never let a failed
                // second build close that application's consumers.
                resources.events = Some(events.bus);
            }
            resources
        };
        #[cfg(feature = "outbox")]
        let resources = {
            let mut resources = resources;
            if let Some(outbox) = self.outbox {
                match (outbox.bind)(
                    outbox.definition,
                    &tasks,
                    &resources.get().registry(),
                    self.metrics.as_ref(),
                ) {
                    Ok(handle) => resources.outbox = Some(handle),
                    Err(_) => {
                        return Err(build_failure(
                            resources,
                            AppError::Invalid("outbox resource binding failed".into()),
                        )
                        .await);
                    }
                }
            }
            resources
        };
        if let Some(policy) = self.health_polling {
            if let Err(error) = (policy.start)(&tasks, resources.get().health_view(), policy.policy)
            {
                return Err(build_failure(resources, error).await);
            }
        }
        #[cfg(feature = "traffic")]
        let traffic = match self
            .traffic
            .as_ref()
            .map(|config| config.build(&resources.get().registry(), self.metrics.as_ref()))
            .transpose()
        {
            Ok(traffic) => traffic,
            Err(error) => return Err(build_failure(resources, error).await),
        };
        let mut router = Router::<AppState>::new();
        #[cfg(feature = "files")]
        let own_pages: std::collections::HashSet<_> = prepared
            .iter()
            .filter(|(route, _)| route.endpoint.method == crate::HttpMethod::Get)
            .map(|(route, _)| route.endpoint.path.clone())
            .collect();
        #[cfg(feature = "traffic")]
        let mut traffic_handles = crate::traffic::TrafficHandles::default();
        for (route, runtime) in prepared {
            let endpoint = route.endpoint;
            #[cfg(feature = "traffic")]
            let runtime = {
                let route_traffic = match traffic
                    .as_ref()
                    .filter(|_| {
                        #[cfg(feature = "grpc")]
                        {
                            route.grpc.is_none()
                        }
                        #[cfg(not(feature = "grpc"))]
                        {
                            true
                        }
                    })
                    .map(|traffic| {
                        traffic.route(&endpoint, &route.traffic, &resources.get().registry())
                    })
                    .transpose()
                {
                    Ok(traffic) => traffic,
                    Err(error) => return Err(build_failure(resources, error).await),
                };
                if let Some(traffic) = &route_traffic {
                    traffic.register_handles(&endpoint, &mut traffic_handles);
                }
                RequestRuntime {
                    traffic: route_traffic,
                    ..runtime
                }
            };
            #[cfg(feature = "files")]
            let folder = matches!(route.router, RegisteredRoute::Folder(..));
            let service = managed_route(route.router, runtime);
            #[cfg(feature = "files")]
            if let Some(mount) = endpoint.path.strip_suffix(BELOW_FOLDER).filter(|_| folder) {
                // What is below a path does not include the path itself.
                for path in [mount.to_owned(), format!("{mount}/")] {
                    if !path.is_empty() && !own_pages.contains(&path) {
                        router = router.route(&path, service.clone());
                    }
                }
            }
            router = router.route(&endpoint.path, service);
        }
        // Only metric handles cross the resource startup awaits. Construct
        // each complete fallback once, with the final auth and traffic bindings.
        let fallback_runtime = |metrics| RequestRuntime {
            limits: default_limits,
            clients: clients.clone(),
            budget: RequestBudget::new(permits.clone(), None, None),
            control: resources.control.clone(),
            access: Access::Public,
            authorizer: None,
            // Even public/fallback dispatch discards externally supplied identity
            // when the application has a verified authentication boundary.
            authenticator: bound_authenticator.clone(),
            authorization: None,
            csrf_header: None,
            redirect_status: None,
            protocol_transition: false,
            private_no_store: false,
            errors: errors.clone(),
            response_headers: None,
            metrics,
            deprecation: None,
            headers: None,
            #[cfg(feature = "byte-streams")]
            bytes: None,
            #[cfg(feature = "files")]
            files: None,
            #[cfg(feature = "uploads")]
            receives: None,
            #[cfg(feature = "grpc")]
            grpc: None,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection: None,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connection_success: None,
            #[cfg(feature = "schema-validation")]
            schema_validation: None,
            #[cfg(feature = "traffic")]
            traffic: traffic
                .as_ref()
                .map(crate::traffic::TrafficRuntime::fallback),
        };
        #[cfg(feature = "uploads")]
        let mut swept = Vec::new();
        #[cfg(feature = "uploads")]
        for (path, wire) in self.uploads {
            swept.push(wire.uploads.clone());
            let options = SharedHandler::new(move || std::future::ready(wire.options()));
            let options = options.layer(request::RequestLayer::new(fallback_runtime(None)));
            router = router.route(&path, on(axum::routing::MethodFilter::OPTIONS, options));
        }
        let [live_runtime, ready_runtime, not_found_runtime, method_runtime] =
            fallback_metrics.map(fallback_runtime);
        let health = resources.get().health_view();
        #[cfg(feature = "traffic")]
        let traffic_handles = Arc::new(traffic_handles);
        let state = AppState {
            inner: Arc::new(AppStateData {
                registry: resources.get().registry(),
                tasks,
                #[cfg(feature = "jobs")]
                jobs: resources.jobs.clone(),
                #[cfg(feature = "events")]
                events: resources.events.clone(),
                #[cfg(feature = "outbox")]
                outbox: resources.outbox.clone(),
                #[cfg(feature = "traffic")]
                traffic: traffic_handles.clone(),
                #[cfg(feature = "operations")]
                operations,
                #[cfg(any(feature = "websocket", feature = "sse"))]
                connections: connections.clone(),
            }),
        };
        #[cfg(feature = "uploads")]
        for uploads in swept {
            let of = state.clone();
            let sweep = move |stop| async move {
                uploads.sweep(of, stop).await;
                Ok(())
            };
            let started = state.tasks().spawn_admitted("uploads.sweep", sweep);
            started.expect("tasks of a new application");
        }
        #[cfg(feature = "operations")]
        let operations = state.operations();
        router = router
            .route("/health/live", managed_route(RegisteredRoute::http(crate::HttpMethod::Get, || async { Json(json!({"status": "alive"})) }), live_runtime))
            .route("/health/ready", managed_route(RegisteredRoute::http(crate::HttpMethod::Get, move || {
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
            }), ready_runtime))
            .fallback(error_fallback(not_found).layer(request::RequestLayer::new(not_found_runtime)))
            // Set after every method has been registered/merged. Axum retains
            // native Allow and HEAD semantics outside our managed fallback.
            .method_not_allowed_fallback(error_fallback(method_not_allowed).layer(request::RequestLayer::new(method_runtime)));
        let running_state = state.clone();
        let mut router: Router = router.with_state(state.clone());
        if let Some((cors_layer, apply)) = cors_layer {
            // Browser preflights carry no credentials. The CORS layer handles
            // them outside protected dispatch; actual requests still verify.
            router = apply(router, cors_layer);
        }
        let hosts = hosts.map(|(hosts, metrics)| {
            let refuse = SharedHandler::new(
                |axum::Extension(refusal): axum::Extension<crate::host::Refusal>| async move {
                    // Axum adds the methods of a path that exists unless the
                    // answer says something itself. Every path says the same.
                    let allow = axum::http::HeaderValue::from_static("");
                    ([(axum::http::header::ALLOW, allow)], refusal.error())
                },
            );
            let refuse = refuse.layer(request::RequestLayer::new(fallback_runtime(metrics)));
            let refused: Router = Router::new().fallback(refuse).with_state(state);
            let gate = hosts.clone();
            // Outermost: CORS answers a preflight itself.
            router = std::mem::take(&mut router).layer(tower::layer::layer_fn(move |next| {
                crate::host::Gate {
                    next,
                    hosts: gate.clone(),
                    refused: refused.clone(),
                }
            }));
            hosts
        });
        Ok(RunningApi {
            router,
            #[cfg(feature = "operations")]
            operations,
            authenticator: bound_authenticator,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            connections,
            state: running_state,
            resources,
            hosts,
            #[cfg(feature = "traffic")]
            traffic: traffic_handles,
        })
    }
}

fn request_metrics(
    metrics: &Metrics,
    name: &str,
    head_name: Option<&str>,
) -> Result<RequestMetricHandles, AppError> {
    let register = |name: &str| {
        metrics
            .operation(OperationKind::Inbound, name)
            .map_err(|_| AppError::Invalid("request metric catalog is invalid or full".into()))
    };
    Ok(RequestMetricHandles {
        primary: register(name)?,
        head: head_name.map(register).transpose()?,
    })
}

type ResponseFuture = std::pin::Pin<Box<dyn Future<Output = axum::response::Response> + Send>>;

enum HandlerFuture {
    Axum(ResponseFuture),
    #[cfg(feature = "byte-streams")]
    Upload(crate::request::WorkerFuture<axum::response::Response>),
}

impl Future for HandlerFuture {
    type Output = axum::response::Response;

    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        match self.get_mut() {
            Self::Axum(task) => task.as_mut().poll(cx),
            #[cfg(feature = "byte-streams")]
            Self::Upload(task) => std::pin::Pin::new(task).poll(cx),
        }
    }
}

// Erase the handler once at registration so every HTTP method can share
// one coordinator without wrapping an already boxed Axum Route service.
#[derive(Clone)]
struct SharedHandler(Arc<dyn Fn(axum::extract::Request, AppState) -> HandlerFuture + Send + Sync>);

impl SharedHandler {
    fn new<H: Handler<T, AppState>, T: 'static>(handler: H) -> Self {
        Self(Arc::new(move |request, state| {
            let future = handler.clone().call(request, state);
            // Axum function handlers already return ResponseFuture. Reuse
            // their box; custom concrete futures need one erasure here.
            let mut slot = Some(future);
            HandlerFuture::Axum(
                match (&mut slot as &mut dyn std::any::Any).downcast_mut::<Option<ResponseFuture>>()
                {
                    Some(boxed) => boxed.take().expect("handler returned a future"),
                    None => Box::pin(slot.expect("handler returned a future")),
                },
            )
        }))
    }
}

impl Handler<(), AppState> for SharedHandler {
    type Future = HandlerFuture;
    fn call(self, request: axum::extract::Request, state: AppState) -> Self::Future {
        (self.0)(request, state)
    }
}

/// The end of the route of a folder.
#[cfg(feature = "files")]
const BELOW_FOLDER: &str = "/{*file}";

enum RegisteredRoute {
    Http(crate::HttpMethod, SharedHandler),
    #[cfg(feature = "files")]
    Folder(Arc<crate::files::StaticFolder>, SharedHandler),
    /// A PATCH that takes as long as its client sends.
    #[cfg(feature = "uploads")]
    Receives(SharedHandler),
    #[cfg(feature = "byte-streams")]
    Upload(crate::HttpMethod, SharedHandler),
    #[cfg(feature = "grpc")]
    Grpc(Box<MethodRouter<AppState>>),
}

impl RegisteredRoute {
    fn http<H: Handler<T, AppState>, T: 'static>(method: crate::HttpMethod, handler: H) -> Self {
        Self::Http(method, SharedHandler::new(handler))
    }
}

fn managed_route(router: RegisteredRoute, runtime: RequestRuntime) -> MethodRouter<AppState> {
    let (method, handler) = match router {
        RegisteredRoute::Http(method, handler) => (method.filter(), handler),
        #[cfg(feature = "files")]
        RegisteredRoute::Folder(_, handler) => (crate::HttpMethod::Get.filter(), handler),
        #[cfg(feature = "uploads")]
        RegisteredRoute::Receives(handler) => (crate::HttpMethod::Patch.filter(), handler),
        #[cfg(feature = "byte-streams")]
        RegisteredRoute::Upload(method, handler) => (method.filter(), handler),
        #[cfg(feature = "grpc")]
        RegisteredRoute::Grpc(router) => {
            // Tonic limits individual messages, not the aggregate stream.
            return router.route_layer(request::RequestLayer::new(runtime));
        }
    };
    // Ordinary responses are checked once by the outer coordinator. Only
    // traffic that can persist an origin needs a pre-persistence check as well.
    #[cfg(feature = "schema-validation")]
    let validate_origin = {
        #[cfg(feature = "traffic")]
        {
            runtime
                .traffic
                .as_ref()
                .is_some_and(crate::traffic::RouteTraffic::captures_responses)
        }
        #[cfg(not(feature = "traffic"))]
        {
            false
        }
    };
    #[cfg(feature = "schema-validation")]
    let origin = runtime
        .schema_validation
        .as_ref()
        .filter(|_| validate_origin)
        .cloned();
    let layers = request::RequestLayer::new(runtime);

    #[cfg(feature = "schema-validation")]
    if let Some(validation) = origin {
        return on(method, handler)
            .route_layer(middleware::from_fn_with_state(
                validation,
                crate::schema_validation::origin_response,
            ))
            .route_layer(layers);
    }
    on(method, handler.layer(layers))
}

// Both fallbacks have the same concrete handler type, so the complete managed
// request coordinator and native body-limit layers are instantiated once.
fn error_fallback(error: fn() -> ApiError) -> SharedHandler {
    SharedHandler::new(move || async move { error() })
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "No matching route.")
}

fn method_not_allowed() -> ApiError {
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
    tasks: AppTasks,
    control: RequestControl,
    sockets: crate::server::Sockets,
    lifecycle: LifecycleConfig,
    #[cfg(feature = "jobs")]
    jobs: Option<crate::jobs::JobsHandle>,
    #[cfg(feature = "events")]
    events: Option<crate::events::LocalEventBus>,
    #[cfg(feature = "outbox")]
    outbox: Option<crate::outbox::OutboxHandle>,
}

type CleanupSender = tokio::sync::oneshot::Sender<Result<Vec<StopFailure>, AppError>>;

impl OwnedResources {
    fn new(
        resources: RunningResources,
        tasks: AppTasks,
        control: RequestControl,
        sockets: crate::server::Sockets,
        lifecycle: LifecycleConfig,
    ) -> Self {
        Self {
            resources: Some(resources),
            runtime: tokio::runtime::Handle::current(),
            tasks,
            control,
            sockets,
            lifecycle,
            #[cfg(feature = "jobs")]
            jobs: None,
            #[cfg(feature = "events")]
            events: None,
            #[cfg(feature = "outbox")]
            outbox: None,
        }
    }

    fn get(&self) -> &RunningResources {
        self.resources.as_ref().expect("running API owns resources")
    }

    async fn shutdown(mut self) -> Result<Vec<StopFailure>, AppError> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.begin_cleanup(Some(sender));
        receiver
            .await
            .map_err(|_| std::io::Error::other("resource cleanup coordinator unavailable"))?
    }

    // Both explicit shutdown and Drop transfer ownership exactly once.
    #[inline(never)]
    fn begin_cleanup(&mut self, sender: Option<CleanupSender>) {
        let Some(resources) = self.resources.take() else {
            return;
        };
        #[cfg(feature = "outbox")]
        if let Some(outbox) = &self.outbox {
            outbox.close();
        }
        #[cfg(feature = "jobs")]
        if let Some(jobs) = &self.jobs {
            jobs.close();
        }
        self.tasks.close_admission();
        // The coordinator retains cleanup even if the shutdown waiter drops.
        drop(self.runtime.spawn(cleanup_worker(
            resources,
            self.tasks.clone(),
            self.control.clone(),
            self.sockets.clone(),
            self.lifecycle.clone(),
            #[cfg(feature = "events")]
            self.events.take(),
            sender,
        )));
    }
}

// Awaited shutdown and Drop retain exactly the same cleanup owner and future
// type. Only the optional result recipient differs; a dropped waiter still
// leaves the coordinator running and logs any failure.
async fn cleanup_worker(
    resources: RunningResources,
    tasks: AppTasks,
    control: RequestControl,
    sockets: crate::server::Sockets,
    lifecycle: LifecycleConfig,
    #[cfg(feature = "events")] events: Option<crate::events::LocalEventBus>,
    sender: Option<CleanupSender>,
) {
    let result = cleanup_owned(
        resources,
        tasks,
        control,
        sockets,
        lifecycle,
        #[cfg(feature = "events")]
        events,
    )
    .await;
    match sender {
        Some(sender) => {
            if let Err(result) = sender.send(result) {
                log_cleanup(&result);
            }
        }
        None => log_cleanup(&result),
    }
}

fn log_cleanup(result: &Result<Vec<StopFailure>, AppError>) {
    match result {
        Ok(failures) if !failures.is_empty() => {
            tracing::error!(?failures, "resource_cleanup_failed")
        }
        Err(error) => tracing::error!(%error, "application_cleanup_failed"),
        _ => {}
    }
}

fn combine_shutdown(initial: Option<AppError>, cleanup: AppError) -> AppError {
    if let Some(initial) = initial {
        AppError::ShutdownCleanup {
            initial: Box::new(initial),
            cleanup: Box::new(cleanup),
        }
    } else {
        cleanup
    }
}

async fn cleanup_owned(
    resources: RunningResources,
    tasks: AppTasks,
    control: RequestControl,
    sockets: crate::server::Sockets,
    lifecycle: LifecycleConfig,
    #[cfg(feature = "events")] events: Option<crate::events::LocalEventBus>,
) -> Result<Vec<StopFailure>, AppError> {
    tasks.close_admission();
    let left = control
        .drain(lifecycle.drain_timeout, lifecycle.abort_timeout, || {
            sockets.open()
        })
        .await;
    let mut error = left.map(
        |(active_requests, active_connections)| AppError::DrainTimeout {
            active_requests,
            active_connections,
        },
    );
    // Accepted HTTP handlers may still publish during the existing HTTP drain.
    // Once that finishes, close event admission before cancelling the shared
    // supervisor. Consumers drain accepted events within their own budgets;
    // the supervisor retains the final grace/abort cutoff and failure report.
    #[cfg(feature = "events")]
    if let Some(events) = &events {
        events.close();
    }
    let report = tasks
        .shutdown(lifecycle.task_grace_timeout, lifecycle.task_abort_timeout)
        .await;
    if report.failed > 0
        || report.panicked > 0
        || report.timed_out > 0
        || report.cancelled > 0
        || report.unfinished > 0
    {
        error = Some(combine_shutdown(error, AppError::TaskShutdown(report)));
    }
    // Handlers and workers have ended, so what is still open belongs to clients
    // of a listener this program serves itself.
    let active_connections = sockets.settle(&control, &lifecycle).await;
    if active_connections > 0 {
        let left = AppError::DrainTimeout {
            active_requests: 0,
            active_connections,
        };
        error = Some(match error {
            Some(error) => combine_shutdown(Some(error), left),
            None => left,
        });
    }
    let failures = resources.shutdown().await;
    if let Some(error) = error {
        if failures.is_empty() {
            Err(error)
        } else {
            Err(combine_shutdown(Some(error), AppError::Shutdown(failures)))
        }
    } else {
        Ok(failures)
    }
}

impl Drop for OwnedResources {
    fn drop(&mut self) {
        self.begin_cleanup(None);
    }
}

#[must_use = "await serve or shutdown to inspect resource cleanup failures"]
pub struct RunningApi {
    router: Router,
    #[cfg(feature = "operations")]
    operations: Option<crate::operations::OperationsHandle>,
    authenticator: Option<Arc<dyn Authenticator>>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    connections: crate::realtime::Connections,
    state: AppState,
    resources: OwnedResources,
    hosts: Option<Arc<crate::AllowedHosts>>,
    #[cfg(feature = "traffic")]
    traffic: Arc<crate::traffic::TrafficHandles>,
}

impl RunningApi {
    /// What handlers get as `State<AppState>`, for code of the program that no request
    /// calls: a loop of its own, a timer, a command. Take a clone before `serve`. Once
    /// the application ended, what a clone reaches is closed.
    pub fn state(&self) -> &AppState {
        &self.state
    }

    /// The same as [`AppState::connections`], for the program around it.
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub fn connections(&self) -> &crate::realtime::Connections {
        &self.connections
    }

    /// Observe retained outbox status. Reading this handle does not activate
    /// workers, claim records or send any event/webhook.
    #[cfg(feature = "outbox")]
    pub fn outbox(&self) -> Option<&crate::outbox::OutboxHandle> {
        self.resources.outbox.as_ref()
    }

    /// Explicitly activate the registered outbox once. `build`, `serve`, CLI
    /// discovery/doctor and status never implicitly dispatch stored work.
    #[cfg(feature = "outbox")]
    pub fn start_outbox(&self) -> Result<(), crate::outbox::OutboxError> {
        self.resources
            .outbox
            .as_ref()
            .ok_or(crate::outbox::OutboxError::NotStarted)?
            .start(&self.resources.tasks)
    }

    /// Access jobs belonging to this process and this application instance.
    #[cfg(feature = "jobs")]
    pub fn jobs(&self) -> Option<&crate::jobs::JobsHandle> {
        self.resources.jobs.as_ref()
    }
    pub fn tasks(&self) -> &AppTasks {
        &self.resources.tasks
    }
    #[cfg(feature = "events")]
    pub fn events(&self) -> Option<&crate::events::LocalEventBus> {
        self.resources.events.as_ref()
    }
    /// The routes, for in-process tests and for a program that serves them with
    /// its own server, which should accept through [`Self::listener`].
    pub fn router(&self) -> Router {
        self.router.clone()
    }
    /// The names of [`Api::allowed_hosts`], if there is such a list. A test that
    /// calls [`Self::router`] directly has to send one of them, for example
    /// [`AllowedHosts::example`](crate::AllowedHosts::example).
    pub fn allowed_hosts(&self) -> Option<&crate::AllowedHosts> {
        self.hosts.as_deref()
    }
    /// Accept connections for a server of your own as the `serve` functions do:
    /// at most [`LifecycleConfig::max_connections`] at a time, together with all
    /// other listeners of this application, without Nagle's delay, and on Linux
    /// with little unsent data in the kernel when there is an operation socket.
    ///
    /// ```no_run
    /// # async fn example(
    /// #     running: apikit_rs::RunningApi,
    /// #     pages: axum::Router,
    /// #     tcp: tokio::net::TcpListener,
    /// #     stop: apikit_rs::core::CancellationToken,
    /// # ) -> Result<(), Box<dyn std::error::Error>> {
    /// let routes = pages.merge(running.router());
    /// let server = axum::serve(
    ///     running.listener(tcp),
    ///     running.make_service(routes),
    /// )
    /// .with_graceful_shutdown(stop.clone().cancelled_owned());
    /// let serving = async {
    ///     let served = server.await;
    ///     stop.cancel();
    ///     served
    /// };
    /// let ending = async {
    ///     stop.cancelled().await;
    ///     running.shutdown().await
    /// };
    /// let (served, ended) = tokio::join!(serving, ending);
    /// # served?;
    /// # ended?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Call [`Self::shutdown`] while the server ends, not after it: that is what
    /// ends WebSockets and event streams, and a server that waits for them first
    /// waits forever. From then on nobody is accepted. Connections that are open
    /// when `drain_timeout` is over and the application's workers have ended are
    /// cut off, those of the program's own routes too, and `shutdown` then says so
    /// with [`AppError::DrainTimeout`]. Resources stop after the last connection,
    /// or `abort_timeout` later if one is held by code that does not let go.
    ///
    /// If all routes are the application's, use
    /// [`Self::serve_listener_with_shutdown`], which does all of this.
    pub fn listener(&self, listener: tokio::net::TcpListener) -> crate::ApiListener {
        let control = self.resources.control.clone();
        self.resources.sockets.listen(listener, control)
    }
    /// Answer with `routes`, usually those of a program and of [`Self::router`]
    /// together, on the connections of [`Self::listener`] and let go of clients that
    /// send no request ([`LifecycleConfig::head_timeout`],
    /// [`LifecycleConfig::idle_timeout`]): the listener alone cannot know when one is
    /// under way. Every request has the `ConnectInfo<SocketAddr>` of its client.
    pub fn make_service(&self, routes: Router) -> crate::ApiMakeService {
        crate::ApiMakeService::new(routes, true)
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
    /// Ask the authenticator whether its configured credentials can be used.
    pub async fn check_credentials(
        &self,
        context: &apikit_core::OperationContext,
    ) -> Result<(), crate::auth::CredentialDefect> {
        match &self.authenticator {
            Some(authenticator) => authenticator.check_credentials(context).await,
            None => Ok(()),
        }
    }
    /// Call the registered operations in process, for tests and local callers.
    #[cfg(feature = "operations")]
    pub fn operations(&self) -> Option<&crate::operations::OperationsHandle> {
        self.operations.as_ref()
    }
    /// Verify the credentials in `headers` with the application's own
    /// authenticator, as a protected route does, and return the principal an
    /// in-process operation call takes.
    #[cfg(feature = "operations")]
    pub async fn authenticate(
        &self,
        headers: &axum::http::HeaderMap,
        context: &apikit_core::OperationContext,
    ) -> crate::ApiResult<crate::PrincipalContext> {
        let authenticator = self
            .authenticator
            .as_ref()
            .ok_or(crate::auth::AuthenticationError::InvalidConfiguration)?;
        let principal = context
            .run(authenticator.authenticate(headers, context))
            .await??;
        principal
            .check_validity()
            .map_err(|_| crate::auth::AuthenticationError::InvalidCredentials)?;
        Ok(principal)
    }

    pub async fn shutdown(self) -> Result<(), AppError> {
        drop(self.router);
        #[cfg(feature = "operations")]
        drop(self.operations);
        drop(self.authenticator);
        drop(self.state);
        let failures = self.resources.shutdown().await?;
        if failures.is_empty() {
            Ok(())
        } else {
            Err(AppError::Shutdown(failures))
        }
    }
    /// Serve as the owner of this process: Ctrl-C or, on Unix, SIGTERM starts
    /// the bounded shutdown. A server embedded in a process with its own
    /// lifecycle uses [`Self::serve_with_shutdown`], which installs no signal
    /// handler.
    pub async fn serve(self, addr: SocketAddr) -> Result<(), AppError> {
        let shutdown = CancellationToken::new();
        let serving = self.serve_with_shutdown(addr, shutdown.clone());
        tokio::pin!(serving);
        tokio::select! {
            biased;
            result = &mut serving => return result,
            _ = shutdown_signal() => shutdown.cancel(),
        }
        serving.await
    }

    /// Serve until the caller's token is cancelled. Process signals are left
    /// to the caller; combine with [`shutdown_signal`] when wanted.
    /// Dropping the waiter also starts the same bounded, owned shutdown.
    pub async fn serve_with_shutdown(
        self,
        addr: SocketAddr,
        shutdown: CancellationToken,
    ) -> Result<(), AppError> {
        let cancellation = shutdown.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        // Keep the API owner while Axum drains accepted connections. Dropping
        // the caller only signals graceful shutdown; it must not stop adapters
        // underneath an in-flight handler. Stream/socket drain has a fixed cutoff.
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

    /// Serve an already-bound listener through the same bounded socket owner,
    /// request drain, TaskSupervisor and reverse resource shutdown as `serve`.
    /// Useful for ephemeral loopback tests without releasing and rebinding a port.
    pub async fn serve_listener_with_shutdown(
        self,
        listener: tokio::net::TcpListener,
        shutdown: CancellationToken,
    ) -> Result<(), AppError> {
        let cancellation = shutdown.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        drop(tokio::spawn(async move {
            let result = self.serve_listener_owned(listener, cancellation).await;
            if let Err(Err(error)) = sender.send(result) {
                tracing::error!(%error, "api_shutdown_failed");
            }
        }));
        receiver
            .await
            .map_err(|_| std::io::Error::other("HTTP server coordinator unavailable"))?
    }

    async fn serve_listener_owned(
        self,
        listener: tokio::net::TcpListener,
        cancellation: CancellationToken,
    ) -> Result<(), AppError> {
        let result = crate::server::serve(
            listener,
            self.router(),
            self.resources.control.clone(),
            &self.resources.lifecycle,
            &self.resources.tasks,
            &self.resources.sockets,
            cancellation,
        )
        .await;
        let cleanup = self.shutdown().await;
        match (result, cleanup) {
            (Err(initial), Err(cleanup)) => Err(combine_shutdown(Some(initial), cleanup)),
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok(()),
        }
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
                return self.serve_listener_owned(listener, cancellation).await;
            }
            Some(Err(error)) => Err(AppError::Io(error)),
            None => Ok(()),
        };
        let cleanup = self.shutdown().await;
        match (result, cleanup) {
            (Err(initial), Err(cleanup)) => Err(combine_shutdown(Some(initial), cleanup)),
            (Err(error), _) | (_, Err(error)) => Err(error),
            _ => Ok(()),
        }
    }
}

/// Completes on Ctrl-C or, on Unix, SIGTERM. The first call replaces the
/// process's default reaction to these signals for its remaining lifetime.
pub async fn shutdown_signal() {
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

#[cfg(test)]
mod fallback_runtime_tests {
    use super::*;
    use apikit_core::metrics::OperationOutcome;
    use axum::{
        body::{to_bytes, Body},
        http::{header, Request},
    };
    use tower::ServiceExt;

    fn request(method: &str, path: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn fallback_routes_preserve_native_methods_head_allow_and_body_limits() {
        let mut api = Api::new("fallback-routing").config(Config {
            max_body_bytes: 8,
            ..Config::default()
        });
        for method in [
            crate::HttpMethod::Get,
            crate::HttpMethod::Post,
            crate::HttpMethod::Put,
            crate::HttpMethod::Patch,
            crate::HttpMethod::Delete,
        ] {
            api = api.route(
                Endpoint::new(method, "/known", Access::Public, 200),
                || async { "ok" },
            );
        }
        let running = api
            .route(
                Endpoint::new(crate::HttpMethod::Post, "/post", Access::Public, 200),
                || async { "ok" },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        for method in ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"] {
            let response = router
                .clone()
                .oneshot(request(method, "/known"))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            assert_eq!(
                body.as_ref(),
                if method == "HEAD" {
                    &b""[..]
                } else {
                    &b"ok"[..]
                }
            );
        }
        for (method, path, status, code) in [
            ("GET", "/missing", StatusCode::NOT_FOUND, "not_found"),
            ("HEAD", "/missing", StatusCode::NOT_FOUND, "not_found"),
            (
                "OPTIONS",
                "/known",
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
            ),
            (
                "HEAD",
                "/post",
                StatusCode::METHOD_NOT_ALLOWED,
                "method_not_allowed",
            ),
        ] {
            let response = router.clone().oneshot(request(method, path)).await.unwrap();
            assert_eq!(response.status(), status);
            assert!(response.headers().contains_key("x-request-id"));
            assert!(response.headers().contains_key("traceparent"));
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "application/problem+json"
            );
            if path == "/known" {
                let mut allowed = response.headers()[header::ALLOW]
                    .to_str()
                    .unwrap()
                    .split(',')
                    .collect::<Vec<_>>();
                allowed.sort_unstable();
                assert_eq!(allowed, ["DELETE", "GET", "HEAD", "PATCH", "POST", "PUT"]);
            } else if path == "/post" {
                assert_eq!(response.headers()[header::ALLOW], "POST");
            } else {
                assert!(!response.headers().contains_key(header::ALLOW));
            }
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            if method == "HEAD" {
                assert!(body.is_empty());
            } else {
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap()["code"],
                    code
                );
            }
            let oversized = Request::builder()
                .method(method)
                .uri(path)
                .header(header::CONTENT_LENGTH, "9")
                .body(Body::from("123456789"))
                .unwrap();
            let response = router.clone().oneshot(oversized).await.unwrap();
            assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            if method == "HEAD" {
                assert!(body.is_empty());
            } else {
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap()["code"],
                    "payload_too_large"
                );
            }
            assert_eq!(running.resources.control.active(), 0);
        }
        drop(router);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn fallback_bodies_keep_capacity_until_completion_deadline_cancellation_or_drop() {
        for (method, path, status, metric) in [
            (
                "GET",
                "/missing",
                StatusCode::NOT_FOUND,
                "routing.not_found",
            ),
            (
                "DELETE",
                "/known",
                StatusCode::METHOD_NOT_ALLOWED,
                "routing.method_not_allowed",
            ),
        ] {
            for completion in 0..4 {
                let metrics = Metrics::new(8).unwrap();
                let running = Api::new("fallback-ownership")
                    .config(Config {
                        request_timeout: Duration::from_secs(1),
                        max_concurrent_requests: 1,
                        ..Config::default()
                    })
                    .metrics(metrics.clone())
                    .route(
                        Endpoint::new(crate::HttpMethod::Get, "/known", Access::Public, 200),
                        || async { "ok" },
                    )
                    .build()
                    .await
                    .unwrap();
                let response = running
                    .router()
                    .oneshot(request(method, path))
                    .await
                    .unwrap();
                assert_eq!(response.status(), status);
                assert_eq!(running.resources.control.active(), 1);
                let rejected = running
                    .router()
                    .oneshot(request(method, path))
                    .await
                    .unwrap();
                assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
                let body = to_bytes(rejected.into_body(), 4096).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&body).unwrap()["code"],
                    "capacity_exceeded"
                );
                let expected = match completion {
                    0 => {
                        to_bytes(response.into_body(), 4096).await.unwrap();
                        OperationOutcome::ClientError
                    }
                    1 => {
                        drop(response);
                        OperationOutcome::Cancelled
                    }
                    2 => {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        assert!(to_bytes(response.into_body(), 4096).await.is_err());
                        OperationOutcome::Deadline
                    }
                    _ => {
                        running.resources.control.force();
                        assert!(to_bytes(response.into_body(), 4096).await.is_err());
                        OperationOutcome::Cancelled
                    }
                };
                assert_eq!(running.resources.control.active(), 0);
                let snapshot = metrics
                    .operation(OperationKind::Inbound, metric)
                    .unwrap()
                    .snapshot();
                assert_eq!(
                    (snapshot.started, snapshot.completed, snapshot.active),
                    (2, 2, 0)
                );
                assert_eq!(snapshot.outcome_count(expected), 1);
                assert_eq!(snapshot.outcome_count(OperationOutcome::Rejected), 1);
                running.shutdown().await.unwrap();
            }
        }
    }
}

#[cfg(all(test, any(feature = "jobs", feature = "outbox")))]
mod task_admission_tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn first_admission_token_after_close_is_cancelled() {
        let tasks = AppTasks::new(1).unwrap();
        tasks.clone().close_admission();
        assert!(tasks.admission_closed_token().is_cancelled());
        assert!(tasks.clone().admission_closed_token().is_cancelled());
        assert!(matches!(
            tasks.spawn_named("after-close", |_| async { Ok(()) }),
            Err(SpawnError::Closed)
        ));
        let report = tasks
            .shutdown(Duration::from_secs(1), Duration::from_secs(1))
            .await;
        assert_eq!(report.unfinished, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn admission_close_wakes_existing_waiters_across_handles() {
        let tasks = AppTasks::new(1).unwrap();
        let first = tasks.admission_closed_token();
        let second = tasks.clone().admission_closed_token();
        assert!(!first.is_cancelled());
        assert!(!second.is_cancelled());
        let (registered, receiver) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(async move {
            let cancelled = first.cancelled();
            tokio::pin!(cancelled);
            let mut registered = Some(registered);
            std::future::poll_fn(|context| {
                let result = cancelled.as_mut().poll(context);
                if result.is_pending() {
                    if let Some(registered) = registered.take() {
                        registered.send(()).unwrap();
                    }
                }
                result
            })
            .await;
        });
        tokio::time::timeout(Duration::from_secs(1), receiver)
            .await
            .unwrap()
            .unwrap();
        tasks.clone().close_admission();
        assert!(second.is_cancelled());
        tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap();
        let report = tasks
            .shutdown(Duration::from_secs(1), Duration::from_secs(1))
            .await;
        assert_eq!(report.unfinished, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn first_admission_token_after_supervisor_transfer_is_cancelled() {
        let tasks = AppTasks::new(1).unwrap();
        let report = tasks
            .shutdown(Duration::from_secs(1), Duration::from_secs(1))
            .await;
        assert_eq!(report.unfinished, 0);
        assert!(tasks.admission_closed_token().is_cancelled());
        assert!(matches!(
            tasks.spawn_named("after-shutdown", |_| async { Ok(()) }),
            Err(SpawnError::Closed)
        ));
    }
}
