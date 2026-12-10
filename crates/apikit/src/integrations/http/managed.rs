//! Bounded named-destination requests. No native client escape hatch is exposed.
use crate::{
    core::{
        metrics::{Metrics, OperationKind, OperationMetrics, OperationOutcome},
        resilience::{AttemptError, OperationMode, ResilienceError, ResilienceManager},
        trace_context::TraceContext,
        CancellationToken, OperationContext, OperationError, Registry, Resource, ResourceError,
    },
    trace::inject_trace_context,
};
use async_trait::async_trait;
use reqwest::{
    dns::{Addrs, Name, Resolve, Resolving},
    header::{HeaderMap, HeaderValue, ACCEPT_ENCODING, CONTENT_ENCODING, LOCATION},
    Method, StatusCode, Url,
};
use std::{
    collections::BTreeMap,
    error::Error as StdError,
    fmt,
    future::Future,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{sync::Semaphore, time::Instant};
use tracing::Instrument;

const MAX_DESTINATIONS: usize = 128;
const MAX_CAPACITY: usize = 65_536;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_TIMEOUT: Duration = Duration::from_secs(3_600);
const MAX_URL_BYTES: usize = 8_192;
const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Stable categories only. Driver errors, URLs, headers and bodies are omitted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OutboundError {
    #[error("invalid outbound policy")]
    InvalidPolicy,
    #[error("unknown outbound destination")]
    UnknownDestination,
    #[error("outbound destination denied")]
    EgressDenied,
    #[error("invalid outbound request")]
    InvalidRequest,
    #[error("outbound request capacity exhausted")]
    Capacity,
    #[error("outbound connection capacity exhausted")]
    ConnectionCapacity,
    #[error("outbound client closed")]
    Closed,
    #[error("outbound response body limit exceeded")]
    ResponseTooLarge,
    #[error("outbound response header limit exceeded")]
    ResponseHeadersTooLarge,
    #[error("outbound response encoding unsupported")]
    UnsupportedEncoding,
    #[error("outbound redirect denied")]
    RedirectDenied,
    #[error("outbound redirect limit exceeded")]
    RedirectLimit,
    #[error("outbound transport failed")]
    Transport,
    #[error("outbound transport timeout")]
    TransportTimeout,
    #[error("outbound gateway returned a transient failure")]
    GatewayFailure,
    #[error(transparent)]
    Operation(#[from] OperationError),
    #[error(transparent)]
    Resilience(#[from] ResilienceError),
}

/// Limits apply to all clones. There is no request or connection admission queue.
#[derive(Clone, Debug)]
pub struct OutboundPolicy {
    /// Logical operations, including retry backoff and response consumption.
    pub max_in_flight: usize,
    /// HTTP/1 exchange slots, held from connect through the complete body.
    /// Idle pooling is disabled and the resolver returns one approved address.
    /// This is not a hard quota on OS sockets in closing/TIME_WAIT states.
    pub max_connections: usize,
    pub connect_timeout: Duration,
    /// Can only shorten the caller's absolute deadline, never renew it.
    pub timeout: Duration,
    pub max_request_bytes: usize,
    pub max_response_bytes: usize,
    /// Zero returns redirect responses without following them. Positive values
    /// permit only same-origin GET/HEAD redirects, with no request body.
    pub max_redirects: u8,
}

impl Default for OutboundPolicy {
    fn default() -> Self {
        Self {
            max_in_flight: 32,
            max_connections: 16,
            connect_timeout: Duration::from_secs(3),
            timeout: Duration::from_secs(10),
            max_request_bytes: 2 * 1024 * 1024,
            max_response_bytes: 2 * 1024 * 1024,
            max_redirects: 0,
        }
    }
}

impl OutboundPolicy {
    pub fn validate(&self) -> Result<(), OutboundError> {
        if !(1..=MAX_CAPACITY).contains(&self.max_in_flight)
            || !(1..=self.max_in_flight).contains(&self.max_connections)
            || self.connect_timeout.is_zero()
            || self.connect_timeout > self.timeout
            || self.timeout > MAX_TIMEOUT
            || !(1..=MAX_BYTES).contains(&self.max_request_bytes)
            || !(1..=MAX_BYTES).contains(&self.max_response_bytes)
            || self.max_redirects > 8
        {
            return Err(OutboundError::InvalidPolicy);
        }
        Ok(())
    }
}

/// Retry classification is explicit and independent of operation repeatability.
/// Even Repeatable operations are not replayed without a resilience binding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RetryOn {
    #[default]
    Never,
    Transport,
    /// Transport failures and HTTP 502/503/504 after the bounded body is read.
    TransportAndGateway,
}

#[derive(Clone)]
pub struct Destination {
    name: String,
    origin: Url,
    max_in_flight: usize,
    address: Option<IpAddr>,
    private_service: bool,
    forward_tracestate: bool,
    resilience: Option<(String, RetryOn)>,
}

impl fmt::Debug for Destination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Destination")
            .field("name", &self.name)
            .field("max_in_flight", &self.max_in_flight)
            .field("private_service", &self.private_service)
            .finish_non_exhaustive()
    }
}

impl Destination {
    /// Public HTTPS origin only, e.g. `https://api.example.com`. Paths, query
    /// strings, credentials and fragments are not destination configuration.
    /// DNS answers are checked before they reach the connector on every lookup.
    pub fn https(
        name: impl Into<String>,
        origin: &str,
        max_in_flight: usize,
    ) -> Result<Self, OutboundError> {
        Self::new(name.into(), origin, max_in_flight, None, false)
    }

    /// Explicit opt-in for a trusted private/loopback service at one pinned IP.
    /// HTTP is allowed only through this constructor. The application owns the
    /// network/TLS decision; no DNS answer can redirect this service elsewhere.
    pub fn private_service(
        name: impl Into<String>,
        origin: &str,
        address: IpAddr,
        max_in_flight: usize,
    ) -> Result<Self, OutboundError> {
        Self::new(name.into(), origin, max_in_flight, Some(address), true)
    }

    fn new(
        name: String,
        origin: &str,
        max_in_flight: usize,
        address: Option<IpAddr>,
        private_service: bool,
    ) -> Result<Self, OutboundError> {
        let origin = Url::parse(origin).map_err(|_| OutboundError::InvalidPolicy)?;
        let destination = Self {
            name,
            origin,
            max_in_flight,
            address,
            private_service,
            forward_tracestate: false,
            resilience: None,
        };
        destination.validate()?;
        Ok(destination)
    }

    /// Pin a public HTTPS service without changing TLS hostname verification.
    pub fn pin_public_address(mut self, address: IpAddr) -> Result<Self, OutboundError> {
        if self.private_service || !public_address(address) {
            return Err(OutboundError::InvalidPolicy);
        }
        self.address = Some(address);
        self.validate()?;
        Ok(self)
    }

    pub fn resilience(
        mut self,
        dependency: impl Into<String>,
        retry_on: RetryOn,
    ) -> Result<Self, OutboundError> {
        let dependency = dependency.into();
        if !valid_name(&dependency) {
            return Err(OutboundError::InvalidPolicy);
        }
        self.resilience = Some((dependency, retry_on));
        Ok(self)
    }

    /// Trust this destination to receive validated vendor trace metadata.
    /// Trace IDs propagate by default; tracestate does not. Baggage is never
    /// propagated by the adapter.
    pub fn forward_tracestate(mut self, enabled: bool) -> Self {
        self.forward_tracestate = enabled;
        self
    }

    fn validate(&self) -> Result<(), OutboundError> {
        let allowed_scheme = self.origin.scheme() == "https"
            || (self.private_service && self.origin.scheme() == "http");
        if !valid_name(&self.name)
            || !(1..=MAX_CAPACITY).contains(&self.max_in_flight)
            || !allowed_scheme
            || self.origin.host_str().is_none()
            || self.origin.port_or_known_default() == Some(0)
            || self.origin.path() != "/"
            || self.origin.query().is_some()
            || !clean_url(&self.origin)
            || self.origin.as_str().len() > MAX_URL_BYTES
        {
            return Err(OutboundError::InvalidPolicy);
        }
        if let Some(address) = self.address {
            if address.is_unspecified()
                || address.is_multicast()
                || matches!(address, IpAddr::V4(value) if value.is_broadcast())
                || (!self.private_service && !public_address(address))
            {
                return Err(OutboundError::InvalidPolicy);
            }
        }
        if let Some(literal) = literal_address(&self.origin) {
            if self.address.is_some_and(|address| literal != address)
                || (!self.private_service && !public_address(literal))
            {
                return Err(OutboundError::InvalidPolicy);
            }
        }
        if self.private_service && self.address.is_none() {
            return Err(OutboundError::InvalidPolicy);
        }
        Ok(())
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn clean_url(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none() && url.fragment().is_none()
}

fn same_origin(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

fn literal_address(url: &Url) -> Option<IpAddr> {
    url.host_str()?.trim_matches(['[', ']']).parse().ok()
}

/// Conservative routable-address filter. Special-use ranges are rejected,
/// including IPv4-mapped IPv6, translation/tunnel and documentation ranges.
/// It is not a substitute for deployment network egress controls.
fn public_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => public_v4(address),
        IpAddr::V6(address) => {
            let segments = address.segments();
            segments[0] & 0xe000 == 0x2000
                && !(segments[0] == 0x2001 && segments[1] < 0x0200)
                && !(segments[0] == 0x2001 && segments[1] == 0x0db8)
                && segments[0] != 0x2002
                && !(segments[0] == 0x3fff && segments[1] & 0xf000 == 0)
        }
    }
}

fn public_v4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !matches!(a, 0 | 10 | 127 | 224..=255)
        && !(a == 100 && (64..=127).contains(&b))
        && !(a == 169 && b == 254)
        && !(a == 172 && (16..=31).contains(&b))
        && !(a == 192 && (b == 168 || (b == 0 && (c == 0 || c == 2))))
        && !(a == 192 && b == 88 && c == 99)
        && !(a == 198 && matches!(b, 18 | 19))
        && !(a == 198 && b == 51 && c == 100)
        && !(a == 203 && b == 0 && c == 113)
}

struct DestinationResolver {
    hostname: String,
    address: Option<IpAddr>,
}

impl Resolve for DestinationResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let hostname = self.hostname.clone();
        let pinned = self.address;
        Box::pin(async move {
            if name.as_str() != hostname {
                return Err(Box::new(OutboundError::EgressDenied) as _);
            }
            let address = if let Some(address) = pinned {
                SocketAddr::new(address, 0)
            } else {
                let mut selected = None;
                for address in tokio::net::lookup_host((hostname.as_str(), 0)).await? {
                    if !public_address(address.ip()) {
                        return Err(Box::new(OutboundError::EgressDenied) as _);
                    }
                    // Return one vetted address; do not race extra TCP sockets.
                    selected.get_or_insert(address);
                }
                selected.ok_or_else(|| {
                    Box::new(OutboundError::Transport) as Box<dyn std::error::Error + Send + Sync>
                })?
            };
            Ok(Box::new(std::iter::once(address)) as Addrs)
        })
    }
}

/// Replayable, bounded request input. The method never implies repeatability.
/// Headers, body and the path/query are deliberately omitted from Debug.
pub struct OutboundRequest {
    destination: String,
    method: Method,
    path: String,
    headers: HeaderMap,
    body: Vec<u8>,
    mode: OperationMode,
    parent: Option<TraceContext>,
}

impl OutboundRequest {
    pub fn new(destination: impl Into<String>, method: Method, path: impl Into<String>) -> Self {
        Self {
            destination: destination.into(),
            method,
            path: path.into(),
            headers: HeaderMap::new(),
            body: Vec::new(),
            mode: OperationMode::Once,
            parent: None,
        }
    }

    pub fn headers(mut self, headers: HeaderMap) -> Self {
        self.headers = headers;
        self
    }

    pub fn body(mut self, body: Vec<u8>) -> Self {
        self.body = body;
        self
    }

    /// The caller asserts the whole external operation is safe to repeat even
    /// when an earlier timeout concealed a committed side effect.
    pub fn repeatable(mut self) -> Self {
        self.mode = OperationMode::Repeatable;
        self
    }

    pub fn trace_context(mut self, parent: TraceContext) -> Self {
        self.parent = Some(parent);
        self
    }
}

impl fmt::Debug for OutboundRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundRequest")
            .field("method", &safe_method(&self.method))
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

/// A completely consumed, size-checked response. No connection lease escapes.
pub struct OutboundResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl OutboundResponse {
    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn into_body(self) -> Vec<u8> {
        self.body
    }
}

impl fmt::Debug for OutboundResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundResponse")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

enum ResilienceSource {
    Handle(ResilienceManager),
    Resource(String),
}

pub struct ManagedHttpClient {
    policy: OutboundPolicy,
    destinations: Vec<Destination>,
    metrics: Option<Metrics>,
    resilience: Option<ResilienceSource>,
}

impl ManagedHttpClient {
    pub fn new(policy: OutboundPolicy, destinations: Vec<Destination>) -> Self {
        Self {
            policy,
            destinations,
            metrics: None,
            resilience: None,
        }
    }

    pub fn metrics(mut self, metrics: Metrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// The caller retains ownership of this manager and its shutdown.
    pub fn resilience(mut self, manager: ResilienceManager) -> Self {
        self.resilience = Some(ResilienceSource::Handle(manager));
        self
    }

    /// Also declare this name in ResourceSpec::depends_on. Reverse shutdown
    /// stops/drains the HTTP client before its resilience manager.
    pub fn resilience_resource(mut self, name: impl Into<String>) -> Self {
        self.resilience = Some(ResilienceSource::Resource(name.into()));
        self
    }

    pub(crate) fn build(&self, registry: &Registry) -> Result<OutboundClient, OutboundError> {
        self.policy.validate()?;
        if self.destinations.is_empty() || self.destinations.len() > MAX_DESTINATIONS {
            return Err(OutboundError::InvalidPolicy);
        }
        let manager = match &self.resilience {
            Some(ResilienceSource::Handle(manager)) => Some(manager.clone()),
            Some(ResilienceSource::Resource(name)) => Some(
                registry
                    .get::<ResilienceManager>(name)
                    .ok_or(OutboundError::InvalidPolicy)?
                    .as_ref()
                    .clone(),
            ),
            None => None,
        };
        let mut destinations = BTreeMap::new();
        for destination in &self.destinations {
            destination.validate()?;
            if destination.max_in_flight > self.policy.max_in_flight
                || destinations.contains_key(&destination.name)
            {
                return Err(OutboundError::InvalidPolicy);
            }
            if let Some((dependency, _)) = &destination.resilience {
                manager
                    .as_ref()
                    .ok_or(OutboundError::InvalidPolicy)?
                    .snapshot(dependency)
                    .map_err(|_| OutboundError::InvalidPolicy)?;
            }
            let client = reqwest::Client::builder()
                .connect_timeout(self.policy.connect_timeout)
                .http1_only()
                .pool_max_idle_per_host(0)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .referer(false)
                .no_proxy()
                .no_gzip()
                .no_brotli()
                .no_deflate()
                .no_zstd()
                .dns_resolver(Arc::new(DestinationResolver {
                    hostname: destination.origin.host_str().unwrap_or_default().to_owned(),
                    address: destination.address,
                }))
                .build()
                .map_err(|_| OutboundError::InvalidPolicy)?;
            let metric = |kind| {
                self.metrics
                    .as_ref()
                    .map(|metrics| metrics.operation(kind, &destination.name))
                    .transpose()
                    .map_err(|_| OutboundError::InvalidPolicy)
            };
            destinations.insert(
                destination.name.clone(),
                RuntimeDestination {
                    client,
                    policy: destination.clone(),
                    permits: Semaphore::new(destination.max_in_flight),
                    metrics: metric(OperationKind::Outbound)?,
                    attempts: metric(OperationKind::OutboundAttempt)?,
                },
            );
        }
        Ok(OutboundClient {
            inner: Arc::new(ClientState {
                policy: self.policy.clone(),
                requests: Semaphore::new(self.policy.max_in_flight),
                active_requests: AtomicUsize::new(0),
                connections: Semaphore::new(self.policy.max_connections),
                closing: CancellationToken::new(),
                destinations,
                resilience: manager,
            }),
        })
    }
}

#[async_trait]
impl Resource for ManagedHttpClient {
    type Handle = OutboundClient;

    async fn start(&self, dependencies: &Registry) -> Result<Self::Handle, ResourceError> {
        self.build(dependencies).map_err(|_| ResourceError)
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        // The existing ResourceGraph stop budget owns/bounds this drain.
        handle.close_and_drain().await;
        Ok(())
    }
}

struct RuntimeDestination {
    policy: Destination,
    client: reqwest::Client,
    permits: Semaphore,
    metrics: Option<OperationMetrics>,
    attempts: Option<OperationMetrics>,
}

struct ClientState {
    policy: OutboundPolicy,
    requests: Semaphore,
    active_requests: AtomicUsize,
    connections: Semaphore,
    closing: CancellationToken,
    destinations: BTreeMap<String, RuntimeDestination>,
    resilience: Option<ResilienceManager>,
}

#[derive(Clone)]
pub struct OutboundClient {
    inner: Arc<ClientState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutboundSnapshot {
    pub active_requests: usize,
    pub active_connection_slots: usize,
    pub closed: bool,
}

/// Tracks admitted call ownership independently from the semaphore: a drain
/// waiter may reserve otherwise free permits while accepted calls still run.
struct ActiveCall<'a>(&'a AtomicUsize);

impl<'a> ActiveCall<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ActiveCall<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl OutboundClient {
    pub fn snapshot(&self) -> OutboundSnapshot {
        OutboundSnapshot {
            active_requests: self.inner.active_requests.load(Ordering::Acquire),
            active_connection_slots: self.inner.policy.max_connections
                - self.inner.connections.available_permits(),
            closed: self.inner.closing.is_cancelled(),
        }
    }

    pub fn close(&self) {
        self.inner.closing.cancel();
    }

    /// No detached tasks. Callers own/await operation futures or supervised jobs.
    /// A standalone caller must bound this drain; ResourceGraph already does so.
    pub async fn close_and_drain(&self) {
        self.close();
        let _permits = self
            .inner
            .requests
            .acquire_many(self.inner.policy.max_in_flight as u32)
            .await
            .expect("outbound semaphore is never closed");
    }

    async fn within<T>(
        &self,
        context: &OperationContext,
        operation: impl Future<Output = Result<T, OutboundError>>,
    ) -> Result<T, OutboundError> {
        context.check()?;
        if self.inner.closing.is_cancelled() {
            return Err(OutboundError::Closed);
        }
        tokio::select! {
            biased;
            _ = self.inner.closing.cancelled() => Err(OutboundError::Closed),
            result = context.run(operation) => {
                if self.inner.closing.is_cancelled() {
                    return Err(OutboundError::Closed);
                }
                result?
            }
        }
    }

    pub async fn execute(
        &self,
        request: OutboundRequest,
        context: &OperationContext,
    ) -> Result<OutboundResponse, OutboundError> {
        let destination = self
            .inner
            .destinations
            .get(&request.destination)
            .ok_or(OutboundError::UnknownDestination)?;
        let observation = destination.metrics.as_ref().map(OperationMetrics::start);
        let deadline = Instant::now()
            .checked_add(self.inner.policy.timeout)
            .ok_or(OutboundError::InvalidPolicy)?;
        let context = context.child(deadline);
        let parent = request
            .parent
            .clone()
            .or_else(|| context.trace_context().cloned())
            .unwrap_or_else(TraceContext::new_root);
        let span = tracing::info_span!(
            "outbound.http",
            dependency = %destination.policy.name,
            method = safe_method(&request.method),
            trace_id = %parent.trace_id(),
        );
        let result = self
            .within(
                &context,
                async {
                    let _request_permit = self
                        .inner
                        .requests
                        .try_acquire()
                        .map_err(|_| OutboundError::Capacity)?;
                    let _active_call = ActiveCall::new(&self.inner.active_requests);
                    let _destination_permit = destination
                        .permits
                        .try_acquire()
                        .map_err(|_| OutboundError::Capacity)?;
                    let url = self.validate_request(&request, destination)?;
                    if let Some((dependency, retry_on)) = &destination.policy.resilience {
                        let manager = self
                            .inner
                            .resilience
                            .as_ref()
                            .ok_or(OutboundError::InvalidPolicy)?;
                        let last_error = Mutex::new(None);
                        let mode = if *retry_on == RetryOn::Never {
                            OperationMode::Once
                        } else {
                            request.mode
                        };
                        let result = manager
                            .execute(dependency, &context, mode, || async {
                                match self
                                    .attempt(&request, destination, url.clone(), &parent)
                                    .await
                                {
                                    Ok(response)
                                        if *retry_on == RetryOn::TransportAndGateway
                                            && matches!(response.status.as_u16(), 502..=504) =>
                                    {
                                        *last_error
                                            .lock()
                                            .unwrap_or_else(|error| error.into_inner()) =
                                            Some(OutboundError::GatewayFailure);
                                        Err(AttemptError::Transient)
                                    }
                                    Ok(response) => Ok(response),
                                    Err(error) => {
                                        let transient = *retry_on != RetryOn::Never
                                            && matches!(
                                                error,
                                                OutboundError::Transport
                                                    | OutboundError::TransportTimeout
                                            );
                                        *last_error
                                            .lock()
                                            .unwrap_or_else(|error| error.into_inner()) =
                                            Some(error);
                                        Err(if transient {
                                            AttemptError::Transient
                                        } else {
                                            AttemptError::Permanent
                                        })
                                    }
                                }
                            })
                            .await;
                        match result {
                            Ok(response) => Ok(response),
                            Err(ResilienceError::Transient | ResilienceError::Permanent) => {
                                let error = last_error
                                    .lock()
                                    .unwrap_or_else(|error| error.into_inner())
                                    .take()
                                    .unwrap_or(OutboundError::Transport);
                                Err(error)
                            }
                            Err(error) => Err(error.into()),
                        }
                    } else {
                        self.attempt(&request, destination, url, &parent).await
                    }
                }
                .instrument(span),
            )
            .await;
        if let Some(observation) = observation {
            observation.finish(metric_outcome(&result));
        }
        result
    }

    fn validate_request(
        &self,
        request: &OutboundRequest,
        destination: &RuntimeDestination,
    ) -> Result<Url, OutboundError> {
        if request.path.len() > MAX_URL_BYTES
            || !request.path.starts_with('/')
            || request.path.starts_with("//")
            || request
                .path
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b'\\')
            || !matches!(
                request.method.as_str(),
                "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
            )
            || request.body.len() > self.inner.policy.max_request_bytes
            || request.headers.len() > 64
        {
            return Err(OutboundError::InvalidRequest);
        }
        let mut header_bytes = 0_usize;
        for (name, value) in &request.headers {
            header_bytes = header_bytes
                .saturating_add(name.as_str().len())
                .saturating_add(value.len());
            if matches!(
                name.as_str(),
                "host"
                    | "connection"
                    | "proxy-authorization"
                    | "proxy-connection"
                    | "transfer-encoding"
                    | "content-length"
                    | "upgrade"
                    | "te"
                    | "trailer"
                    | "traceparent"
                    | "tracestate"
                    | "baggage"
                    | "accept-encoding"
                    | "referer"
            ) {
                return Err(OutboundError::InvalidRequest);
            }
        }
        if header_bytes > MAX_HEADER_BYTES {
            return Err(OutboundError::InvalidRequest);
        }
        let url = destination
            .policy
            .origin
            .join(&request.path)
            .map_err(|_| OutboundError::InvalidRequest)?;
        if !same_origin(&url, &destination.policy.origin) || !clean_url(&url) {
            return Err(OutboundError::EgressDenied);
        }
        Ok(url)
    }

    async fn attempt(
        &self,
        request: &OutboundRequest,
        destination: &RuntimeDestination,
        mut url: Url,
        parent: &TraceContext,
    ) -> Result<OutboundResponse, OutboundError> {
        let observation = destination.attempts.as_ref().map(OperationMetrics::start);
        let result = async {
            for hop in 0..=self.inner.policy.max_redirects {
                let _connection = self
                    .inner
                    .connections
                    .try_acquire()
                    .map_err(|_| OutboundError::ConnectionCapacity)?;
                let context = if destination.policy.forward_tracestate {
                    parent.child()
                } else {
                    parent.child().without_tracestate()
                };
                let span = tracing::info_span!(
                    "outbound.http.exchange",
                    dependency = %destination.policy.name,
                    method = safe_method(&request.method),
                    trace_id = %context.trace_id(),
                    span_id = %context.span_id(),
                    redirect_hop = hop,
                    status = tracing::field::Empty,
                );
                let mut headers = request.headers.clone();
                inject_trace_context(&mut headers, &context);
                headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
                let mut response = destination
                    .client
                    .request(request.method.clone(), url.clone())
                    .headers(headers)
                    .body(request.body.clone())
                    .send()
                    .instrument(span.clone())
                    .await
                    .map_err(transport_error)?;
                let status = response.status();
                span.record("status", status.as_u16());
                if self.inner.policy.max_redirects > 0
                    && matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
                {
                    if request.method != Method::GET && request.method != Method::HEAD
                        || !request.body.is_empty()
                    {
                        return Err(OutboundError::RedirectDenied);
                    }
                    if hop == self.inner.policy.max_redirects {
                        return Err(OutboundError::RedirectLimit);
                    }
                    let mut locations = response.headers().get_all(LOCATION).iter();
                    let location = locations
                        .next()
                        .and_then(|value| value.to_str().ok())
                        .filter(|value| value.len() <= MAX_URL_BYTES)
                        .ok_or(OutboundError::RedirectDenied)?;
                    if locations.next().is_some() {
                        return Err(OutboundError::RedirectDenied);
                    }
                    let next = url
                        .join(location)
                        .map_err(|_| OutboundError::RedirectDenied)?;
                    if !same_origin(&next, &destination.policy.origin)
                        || !clean_url(&next)
                        || next.as_str().len() > MAX_URL_BYTES
                    {
                        return Err(OutboundError::RedirectDenied);
                    }
                    url = next;
                    // The response and connection lease are dropped before
                    // another hop; headers never leave the configured origin.
                    continue;
                }
                if response
                    .headers()
                    .get_all(CONTENT_ENCODING)
                    .iter()
                    .any(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
                {
                    return Err(OutboundError::UnsupportedEncoding);
                }
                if response
                    .content_length()
                    .is_some_and(|length| length > self.inner.policy.max_response_bytes as u64)
                {
                    return Err(OutboundError::ResponseTooLarge);
                }
                // Native parsing happens before this check; this bounds the
                // retained headers, not the transport parser's allocation.
                if response.headers().len() > 64
                    || response
                        .headers()
                        .iter()
                        .fold(0_usize, |total, (name, value)| {
                            total
                                .saturating_add(name.as_str().len())
                                .saturating_add(value.len())
                        })
                        > MAX_HEADER_BYTES
                {
                    return Err(OutboundError::ResponseHeadersTooLarge);
                }
                let headers = response.headers().clone();
                let mut body = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .instrument(span.clone())
                    .await
                    .map_err(transport_error)?
                {
                    if chunk.len()
                        > self
                            .inner
                            .policy
                            .max_response_bytes
                            .saturating_sub(body.len())
                    {
                        return Err(OutboundError::ResponseTooLarge);
                    }
                    body.extend_from_slice(&chunk);
                }
                return Ok(OutboundResponse {
                    status,
                    headers,
                    body,
                });
            }
            Err(OutboundError::RedirectLimit)
        }
        .await;
        if let Some(observation) = observation {
            observation.finish(metric_outcome(&result));
        }
        result
    }
}

fn transport_error(error: reqwest::Error) -> OutboundError {
    let mut cause: Option<&(dyn StdError + 'static)> = Some(&error);
    while let Some(current) = cause {
        if current.downcast_ref::<OutboundError>() == Some(&OutboundError::EgressDenied) {
            return OutboundError::EgressDenied;
        }
        cause = current.source();
    }
    if error.is_timeout() {
        OutboundError::TransportTimeout
    } else {
        OutboundError::Transport
    }
}

fn safe_method(method: &Method) -> &'static str {
    match method.as_str() {
        "GET" => "GET",
        "HEAD" => "HEAD",
        "POST" => "POST",
        "PUT" => "PUT",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        "OPTIONS" => "OPTIONS",
        _ => "OTHER",
    }
}

fn metric_outcome(result: &Result<OutboundResponse, OutboundError>) -> OperationOutcome {
    match result {
        Ok(response) if response.status.is_server_error() => OperationOutcome::ServerError,
        Ok(response) if response.status.is_client_error() => OperationOutcome::ClientError,
        Ok(_) => OperationOutcome::Success,
        Err(
            OutboundError::Operation(OperationError::Cancelled)
            | OutboundError::Closed
            | OutboundError::Resilience(
                ResilienceError::Closed | ResilienceError::Operation(OperationError::Cancelled),
            ),
        ) => OperationOutcome::Cancelled,
        Err(
            OutboundError::Operation(OperationError::Deadline)
            | OutboundError::TransportTimeout
            | OutboundError::Resilience(
                ResilienceError::AttemptTimeout
                | ResilienceError::Operation(OperationError::Deadline),
            ),
        ) => OperationOutcome::Deadline,
        Err(
            OutboundError::Capacity
            | OutboundError::ConnectionCapacity
            | OutboundError::EgressDenied
            | OutboundError::InvalidRequest
            | OutboundError::RedirectDenied
            | OutboundError::RedirectLimit
            | OutboundError::Resilience(ResilienceError::Capacity | ResilienceError::CircuitOpen),
        ) => OperationOutcome::Rejected,
        Err(_) => OperationOutcome::Failure,
    }
}

impl From<OutboundError> for crate::ApiError {
    fn from(error: OutboundError) -> Self {
        if let OutboundError::Resilience(error) = error {
            return error.into();
        }
        let (status, code, detail) = match error {
            OutboundError::Operation(OperationError::Deadline)
            | OutboundError::TransportTimeout => (
                StatusCode::GATEWAY_TIMEOUT,
                "outbound_timeout",
                "Outbound operation deadline exceeded.",
            ),
            OutboundError::Operation(OperationError::Cancelled) | OutboundError::Closed => (
                StatusCode::SERVICE_UNAVAILABLE,
                "outbound_cancelled",
                "Outbound operation cancelled.",
            ),
            OutboundError::Capacity | OutboundError::ConnectionCapacity => (
                StatusCode::SERVICE_UNAVAILABLE,
                "outbound_capacity",
                "Outbound capacity exhausted.",
            ),
            OutboundError::InvalidPolicy
            | OutboundError::UnknownDestination
            | OutboundError::InvalidRequest => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "outbound_configuration",
                "Outbound request configuration invalid.",
            ),
            _ => (
                StatusCode::BAD_GATEWAY,
                "outbound_failed",
                "Outbound operation failed.",
            ),
        };
        Self::new(status, code, detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_egress_rejects_special_use_and_tunnel_addresses() {
        for value in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "192.168.1.1",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
            "fe80::1",
            "64:ff9b::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "3fff::1",
        ] {
            assert!(!public_address(value.parse().unwrap()), "{value}");
        }
        for value in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(public_address(value.parse().unwrap()));
        }
    }

    #[test]
    fn origins_and_capacities_are_validated_without_network() {
        for origin in [
            "http://example.com",
            "https://user:secret@example.com",
            "https://example.com/path",
            "https://example.com?secret=1",
            "https://example.com#fragment",
            "https://127.0.0.1",
            "https://[::1]",
        ] {
            assert!(Destination::https("service", origin, 1).is_err());
        }
        assert!(Destination::https("tenant/user", "https://example.com", 1).is_err());
        let policy = OutboundPolicy {
            max_connections: 0,
            ..OutboundPolicy::default()
        };
        assert_eq!(policy.validate(), Err(OutboundError::InvalidPolicy));
    }

    #[tokio::test]
    async fn pinned_resolver_returns_one_target_and_rejects_other_names() {
        let resolver = DestinationResolver {
            hostname: "service.example".into(),
            address: Some("127.0.0.1".parse().unwrap()),
        };
        let addresses: Vec<_> = resolver
            .resolve("service.example".parse().unwrap())
            .await
            .unwrap()
            .collect();
        assert_eq!(
            addresses,
            vec!["127.0.0.1:0".parse::<SocketAddr>().unwrap()]
        );
        assert!(resolver
            .resolve("other.example".parse().unwrap())
            .await
            .is_err());
    }
}
