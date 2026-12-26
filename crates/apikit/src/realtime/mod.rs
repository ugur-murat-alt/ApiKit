//! Optional, bounded realtime connections over Axum and the application supervisor.
//!
//! HTTP policy authorizes the handshake. Connection lifetime and per-message
//! operations then use their own budget; no request cancellation token is retained.
//! Sending accepts a message into a bounded queue, not a remote delivery guarantee.
use crate::{ApiError, AppError, PrincipalContext, TenantId, TraceContext};
use apikit_core::{
    identity::{AuthorizationPolicy, ResourceContext},
    metrics::{Metrics, OperationKind, OperationMetrics, OperationObservation, OperationOutcome},
    OperationContext,
};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use serde::Serialize;
use std::{
    io::{self, Write},
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{mpsc, OwnedSemaphorePermit, Semaphore},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

mod capacity;
pub(crate) use capacity::ConnectionCapacity;
pub use capacity::RealtimeCapacity;
use capacity::{ByteReservation, ByteWindow};

#[cfg(feature = "sse")]
pub(crate) mod sse;
#[cfg(feature = "websocket")]
pub(crate) mod websocket;
#[cfg(feature = "sse")]
pub use sse::SseConnection;
#[cfg(all(feature = "websocket", feature = "byte-streams"))]
pub use websocket::{BinaryMessage, BinaryWebSocketConnection};
#[cfg(feature = "websocket")]
pub use websocket::{WebSocketCodec, WebSocketConnection};

/// Independent bounds for a registered realtime route.
///
/// The queue bound covers encoded application messages; application-owned values
/// and operating-system buffers are not a process-memory quota. Origins are exact
/// allowlisted browser origins. An absent Origin is accepted for native clients.
#[derive(Clone, Debug)]
pub struct ConnectionPolicy {
    pub max_connections: usize,
    pub max_lifetime: Duration,
    pub idle_timeout: Duration,
    pub heartbeat_interval: Duration,
    /// WebSocket Pong acknowledgement timeout; SSE has no acknowledgement channel.
    pub heartbeat_timeout: Duration,
    pub send_timeout: Duration,
    pub queue_capacity: usize,
    pub max_message_bytes: usize,
    /// Encoded queued/retained bytes shared by both directions of one connection.
    pub max_buffered_bytes: usize,
    pub allowed_origins: Vec<String>,
}

impl Default for ConnectionPolicy {
    fn default() -> Self {
        Self {
            max_connections: 128,
            max_lifetime: Duration::from_secs(3600),
            idle_timeout: Duration::from_secs(60),
            heartbeat_interval: Duration::from_secs(15),
            heartbeat_timeout: Duration::from_secs(10),
            send_timeout: Duration::from_secs(5),
            queue_capacity: 32,
            max_message_bytes: 64 * 1024,
            max_buffered_bytes: 4 * 1024 * 1024,
            allowed_origins: Vec::new(),
        }
    }
}

impl ConnectionPolicy {
    pub fn check(&self) -> Result<(), AppError> {
        let invalid_duration = [
            self.max_lifetime,
            self.idle_timeout,
            self.heartbeat_interval,
            self.heartbeat_timeout,
            self.send_timeout,
        ]
        .into_iter()
        .any(|value| value.is_zero() || value > Duration::from_secs(86_400));
        let invalid_origin = self.allowed_origins.len() > 32
            || self.allowed_origins.iter().any(|origin| {
                if origin.is_empty() || origin.len() > 512 || origin.contains('@') {
                    return true;
                }
                let Ok(uri) = origin.parse::<Uri>() else {
                    return true;
                };
                !matches!(uri.scheme_str(), Some("http" | "https"))
                    || uri.authority().is_none()
                    || uri
                        .path_and_query()
                        .is_some_and(|value| value.as_str() != "/")
                    || origin.ends_with('/')
            });
        if invalid_duration
            || self.max_connections == 0
            || self.max_connections > 65_536
            || self.queue_capacity == 0
            || self.queue_capacity > 1024
            || self.max_message_bytes == 0
            || self.max_message_bytes > 16 * 1024 * 1024
            || self.max_buffered_bytes < self.max_message_bytes
            || self.max_buffered_bytes > 64 * 1024 * 1024
            || self
                .queue_capacity
                .checked_mul(self.max_message_bytes)
                .is_none_or(|bytes| bytes > 64 * 1024 * 1024)
            || invalid_origin
        {
            return Err(AppError::Invalid(
                "invalid realtime connection policy".into(),
            ));
        }
        Ok(())
    }
}

/// Errors are categorical and contain no application message, credential or URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConnectionError {
    #[error("connection closed")]
    Closed,
    #[error("connection cancelled")]
    Cancelled,
    #[error("connection lifetime or credential expired")]
    Expired,
    #[error("connection idle timeout")]
    IdleTimeout,
    #[error("WebSocket heartbeat timeout")]
    HeartbeatTimeout,
    #[error("connection capacity exhausted")]
    Capacity,
    #[error("connection backpressure limit exceeded")]
    Backpressure,
    #[error("message exceeds the configured bound")]
    MessageTooLarge,
    #[error("message does not match the declared codec contract")]
    InvalidMessage,
    #[error("message serialization failed")]
    Serialization,
    #[error("message authorization denied")]
    Unauthorized,
    #[error("transport protocol failed")]
    Protocol,
    #[error("application connection handler failed")]
    Application,
    #[error("invalid message operation budget")]
    InvalidBudget,
}

impl ConnectionError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::Closed => "realtime_closed",
            Self::Cancelled => "realtime_cancelled",
            Self::Expired => "realtime_expired",
            Self::IdleTimeout => "realtime_idle_timeout",
            Self::HeartbeatTimeout => "realtime_heartbeat_timeout",
            Self::Capacity => "realtime_capacity",
            Self::Backpressure => "realtime_backpressure",
            Self::MessageTooLarge => "realtime_message_too_large",
            Self::InvalidMessage => "realtime_invalid_message",
            Self::Serialization => "realtime_serialization",
            Self::Unauthorized => "realtime_unauthorized",
            Self::Protocol => "realtime_protocol",
            Self::Application => "realtime_application",
            Self::InvalidBudget => "realtime_invalid_budget",
        }
    }

    fn outcome(self) -> OperationOutcome {
        match self {
            Self::Closed => OperationOutcome::Success,
            Self::Cancelled => OperationOutcome::Cancelled,
            Self::Expired | Self::IdleTimeout | Self::HeartbeatTimeout => {
                OperationOutcome::Deadline
            }
            Self::Capacity | Self::Backpressure => OperationOutcome::Rejected,
            Self::MessageTooLarge | Self::InvalidMessage | Self::Unauthorized | Self::Protocol => {
                OperationOutcome::ClientError
            }
            Self::Serialization | Self::Application | Self::InvalidBudget => {
                OperationOutcome::Failure
            }
        }
    }
}

/// Verified identity and correlation, fixed for one connection.
///
/// A principal is never reconstructed from a message or tenant header. Domain
/// handlers still load authoritative resource context before calling authorize.
#[derive(Clone)]
pub struct ConnectionContext {
    principal: Option<PrincipalContext>,
    trace: TraceContext,
    request_id: Arc<str>,
    pub(crate) deadline: Instant,
    pub(crate) cancellation: CancellationToken,
    terminal: Arc<Mutex<Option<ConnectionError>>>,
    last_event_id: Option<Arc<str>>,
}

impl ConnectionContext {
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.principal.as_ref()
    }

    pub fn tenant(&self) -> Option<&TenantId> {
        self.principal.as_ref().and_then(PrincipalContext::tenant)
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn trace_context(&self) -> &TraceContext {
        &self.trace
    }

    /// Untrusted reconnect cursor; the application owns validation and replay.
    pub fn last_event_id(&self) -> Option<&str> {
        self.last_event_id.as_deref()
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub(crate) fn cancellation_error(&self) -> ConnectionError {
        self.terminal
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .unwrap_or(ConnectionError::Cancelled)
    }

    pub(crate) fn fail(&self, error: ConnectionError) {
        let mut terminal = self
            .terminal
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if terminal.is_none() {
            *terminal = Some(error);
        }
        drop(terminal);
        self.cancellation.cancel();
    }

    pub async fn cancelled(&self) {
        self.cancellation.cancelled().await;
    }

    pub fn check(&self) -> Result<(), ConnectionError> {
        if self.cancellation.is_cancelled() {
            Err(self.cancellation_error())
        } else if Instant::now() >= self.deadline
            || self
                .principal
                .as_ref()
                .is_some_and(|principal| !principal.is_current_at(SystemTime::now()))
        {
            Err(ConnectionError::Expired)
        } else {
            Ok(())
        }
    }

    /// A fresh bounded operation within the remaining connection/credential life.
    /// Use it with existing SQL/cache/resilience helpers; it does not renew auth.
    pub fn operation(&self, timeout: Duration) -> Result<OperationContext, ConnectionError> {
        self.check()?;
        if timeout.is_zero() || timeout > Duration::from_secs(86_400) {
            return Err(ConnectionError::InvalidBudget);
        }
        Ok(OperationContext::new(
            self.deadline.min(Instant::now() + timeout),
            self.cancellation.child_token(),
        )
        .with_trace_context(self.trace.clone()))
    }

    pub fn authorize(
        &self,
        policy: &AuthorizationPolicy,
        resource: &ResourceContext,
    ) -> Result<(), ConnectionError> {
        self.check()?;
        policy
            .evaluate(self.principal.as_ref(), Some(resource))
            .map_err(|_| ConnectionError::Unauthorized)
    }
}

#[derive(Clone)]
pub(crate) struct ConnectionMetrics {
    connection: OperationMetrics,
    #[cfg(feature = "websocket")]
    pub(crate) received: OperationMetrics,
    pub(crate) sent: OperationMetrics,
}

pub(crate) struct ConnectionRuntime {
    policy: Arc<ConnectionPolicy>,
    slots: Arc<Semaphore>,
    capacity: Arc<ConnectionCapacity>,
    drain: CancellationToken,
    // An application drain cancels a connection at once unless its driver
    // first lets accepted work finish.
    drains_itself: bool,
    metrics: Option<ConnectionMetrics>,
    route: Arc<str>,
}

impl ConnectionRuntime {
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn drains_itself(mut self, drains_itself: bool) -> Self {
        self.drains_itself = drains_itself;
        self
    }

    #[cfg(test)]
    pub(crate) fn new(
        policy: ConnectionPolicy,
        drain: CancellationToken,
        metrics: Option<&Metrics>,
        route: &str,
    ) -> Result<Self, AppError> {
        Self::with_capacity(
            policy,
            drain,
            metrics,
            route,
            Arc::new(ConnectionCapacity::new(RealtimeCapacity::default())?),
        )
    }

    pub(crate) fn with_capacity(
        policy: ConnectionPolicy,
        drain: CancellationToken,
        metrics: Option<&Metrics>,
        route: &str,
        capacity: Arc<ConnectionCapacity>,
    ) -> Result<Self, AppError> {
        policy.check()?;
        let metric_handles = metrics
            .map(|metrics| {
                Ok::<_, apikit_core::metrics::MetricsError>(ConnectionMetrics {
                    connection: metrics
                        .operation(OperationKind::Inbound, &format!("rt.connection {route}"))?,
                    #[cfg(feature = "websocket")]
                    received: metrics
                        .operation(OperationKind::Inbound, &format!("rt.received {route}"))?,
                    sent: metrics
                        .operation(OperationKind::Outbound, &format!("rt.sent {route}"))?,
                })
            })
            .transpose()
            .map_err(|error| AppError::Invalid(format!("realtime metrics: {error}")))?;
        Ok(Self {
            slots: Arc::new(Semaphore::new(policy.max_connections)),
            capacity,
            policy: Arc::new(policy),
            drain,
            drains_itself: false,
            metrics: metric_handles,
            route: route.into(),
        })
    }

    pub(crate) fn admit(
        &self,
        headers: &HeaderMap,
        principal: Option<PrincipalContext>,
        trace: TraceContext,
        request_id: String,
        handshake_deadline: Instant,
    ) -> Result<ConnectionAdmission, ApiError> {
        if headers.get_all(header::ORIGIN).iter().count() > 1
            || headers.get(header::ORIGIN).is_some_and(|value| {
                value
                    .to_str()
                    .ok()
                    .is_none_or(|origin| !self.policy.allowed_origins.iter().any(|v| v == origin))
            })
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "realtime_origin_denied",
                "The connection origin is not allowed.",
            ));
        }
        let last_event_id = headers
            .get("last-event-id")
            .map(|value| {
                value
                    .to_str()
                    .ok()
                    .filter(|value| valid_metadata(value, 256))
                    .map(Arc::<str>::from)
                    .ok_or_else(|| {
                        ApiError::new(
                            StatusCode::BAD_REQUEST,
                            "realtime_invalid_cursor",
                            "Invalid event cursor.",
                        )
                    })
            })
            .transpose()?;
        if headers.get_all("last-event-id").iter().count() > 1 {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "realtime_invalid_cursor",
                "Invalid event cursor.",
            ));
        }
        let observation = self
            .metrics
            .as_ref()
            .map(|metrics| metrics.connection.start());
        let reject = |observation: Option<OperationObservation>| {
            if let Some(observation) = observation {
                observation.finish(OperationOutcome::Rejected);
            }
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "realtime_capacity",
                "Connection capacity is unavailable.",
            )
        };
        if self.drain.is_cancelled() {
            return Err(reject(observation));
        }
        let permit = match self.slots.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => return Err(reject(observation)),
        };
        let mut deadline = Instant::now() + self.policy.max_lifetime;
        if let Some(expiry) = principal.as_ref().and_then(PrincipalContext::expires_at) {
            let remaining = expiry
                .duration_since(SystemTime::now())
                .unwrap_or_default()
                .min(self.policy.max_lifetime);
            deadline = deadline.min(Instant::now() + remaining);
        }
        let context = ConnectionContext {
            principal,
            trace,
            request_id: request_id.into(),
            deadline,
            cancellation: if self.drains_itself {
                CancellationToken::new()
            } else {
                self.drain.child_token()
            },
            terminal: Arc::new(Mutex::new(None)),
            last_event_id,
        };
        if context.check().is_err() {
            if let Some(observation) = observation {
                observation.finish(OperationOutcome::Rejected);
            }
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "realtime_expired",
                "The connection credential has expired.",
            ));
        }
        let window = match self.capacity.admit(context.principal(), &self.policy) {
            Ok(window) => window,
            Err(_) => return Err(reject(observation)),
        };
        Ok(ConnectionAdmission {
            lease: Arc::new(ConnectionLease {
                _permit: permit,
                window,
                context: context.clone(),
                observation: Mutex::new(observation),
                outcome: Mutex::new(None),
            }),
            context,
            #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
            drain: self.drain.clone(),
            policy: self.policy.clone(),
            metrics: self.metrics.clone(),
            route: self.route.clone(),
            accepted: CancellationToken::new(),
            handshake_deadline,
        })
    }
}

struct ConnectionLease {
    _permit: OwnedSemaphorePermit,
    window: Arc<ByteWindow>,
    context: ConnectionContext,
    observation: Mutex<Option<OperationObservation>>,
    outcome: Mutex<Option<OperationOutcome>>,
}

impl Drop for ConnectionLease {
    fn drop(&mut self) {
        self.context.cancel();
        let observation = self
            .observation
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(observation) = observation {
            let outcome = self
                .outcome
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .unwrap_or(OperationOutcome::Cancelled);
            observation.finish(outcome);
        }
    }
}

#[derive(Clone)]
pub(crate) struct ConnectionAdmission {
    lease: Arc<ConnectionLease>,
    pub(crate) context: ConnectionContext,
    #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
    pub(crate) drain: CancellationToken,
    pub(crate) policy: Arc<ConnectionPolicy>,
    pub(crate) metrics: Option<ConnectionMetrics>,
    route: Arc<str>,
    accepted: CancellationToken,
    handshake_deadline: Instant,
}

impl ConnectionAdmission {
    async fn wait_accepted(&self, task: &CancellationToken) -> Result<(), ConnectionError> {
        tokio::select! {
            biased;
            _ = self.context.cancellation.cancelled() => Err(ConnectionError::Cancelled),
            _ = task.cancelled() => Err(ConnectionError::Cancelled),
            // Only the request finalizer can accept, after checking its deadline.
            // Scheduling the owned job later must not revive the HTTP budget.
            _ = self.accepted.cancelled() => self.context.check(),
            _ = tokio::time::sleep_until(self.handshake_deadline) => Err(ConnectionError::Expired),
        }
    }

    pub(crate) fn finish(&self, result: &Result<(), ConnectionError>) {
        let result = result.map_err(|error| {
            if error == ConnectionError::Cancelled {
                self.context.cancellation_error()
            } else {
                error
            }
        });
        let next = result.map_or_else(ConnectionError::outcome, |_| OperationOutcome::Success);
        let mut outcome = self
            .lease
            .outcome
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if outcome.is_none() || *outcome == Some(OperationOutcome::Success) {
            *outcome = Some(next);
        }
        if let Err(error) = result {
            self.context.fail(error);
            tracing::debug!(code = error.code(), "realtime_connection_closed");
        }
    }
}

struct PendingResponse {
    accepted: CancellationToken,
    cancellation: CancellationToken,
}

impl Drop for PendingResponse {
    fn drop(&mut self) {
        if !self.accepted.is_cancelled() {
            self.cancellation.cancel();
        }
    }
}

/// Only a successfully finalized transport response opens the application gate.
#[derive(Clone)]
pub(crate) struct Connected(Arc<PendingResponse>);

impl Connected {
    pub(crate) fn new(admission: &ConnectionAdmission) -> Self {
        Self(Arc::new(PendingResponse {
            accepted: admission.accepted.clone(),
            cancellation: admission.context.cancellation.clone(),
        }))
    }

    pub(crate) fn commit(&self) {
        self.0.accepted.cancel();
    }
}

enum WireData {
    Text(String),
    #[cfg(all(feature = "websocket", feature = "byte-streams"))]
    Binary(axum::body::Bytes),
}

impl WireData {
    fn len(&self) -> usize {
        match self {
            Self::Text(data) => data.len(),
            #[cfg(all(feature = "websocket", feature = "byte-streams"))]
            Self::Binary(data) => data.len(),
        }
    }
}

struct Outbound {
    data: WireData,
    event: Option<String>,
    id: Option<String>,
    _reservation: ByteReservation,
}

#[derive(Clone)]
struct Activity(Option<Arc<IdleClock>>);

struct IdleClock {
    last: Mutex<Instant>,
    timeout: Duration,
}

impl Activity {
    fn new(deadline: Instant, timeout: Duration) -> Self {
        // Both transports poll the absolute lifetime before idle expiry.
        // Activity can only move the idle deadline later.
        let now = Instant::now();
        Self((now + timeout < deadline).then(|| {
            Arc::new(IdleClock {
                last: Mutex::new(now),
                timeout,
            })
        }))
    }

    fn touch(&self) {
        if let Some(clock) = &self.0 {
            *clock.last.lock().unwrap_or_else(|error| error.into_inner()) = Instant::now();
        }
    }

    async fn idle(&self) {
        let Some(clock) = &self.0 else {
            return std::future::pending().await;
        };
        let expires =
            || *clock.last.lock().unwrap_or_else(|error| error.into_inner()) + clock.timeout;
        loop {
            tokio::time::sleep_until(expires()).await;
            if Instant::now() >= expires() {
                return;
            }
        }
    }
}

/// Cloneable typed bounded enqueue handle. Success means queued, not delivered.
///
/// Capacity is reserved before serialization. Timeout/full-queue failures cancel
/// the connection, so a slow consumer cannot accumulate framework-owned work.
pub struct MessageSender<T> {
    sender: mpsc::Sender<Outbound>,
    context: ConnectionContext,
    policy: Arc<ConnectionPolicy>,
    activity: Activity,
    window: Weak<ByteWindow>,
    encode: fn(&T, usize) -> Result<WireData, ConnectionError>,
    encoded_size: fn(&T) -> Option<usize>,
}

impl<T> Clone for MessageSender<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            context: self.context.clone(),
            policy: self.policy.clone(),
            activity: self.activity.clone(),
            window: self.window.clone(),
            encode: self.encode,
            encoded_size: self.encoded_size,
        }
    }
}

impl<T: Send> MessageSender<T> {
    pub async fn send(&self, value: T) -> Result<(), ConnectionError> {
        self.enqueue(value, None, None).await
    }

    // Queue capacity and bytes share one absolute send deadline. Poll the
    // original reservation (including Tokio cooperative scheduling) in place.
    // Only a parked reservation needs cancellation and timer registrations.
    async fn reserve_within<R>(
        &self,
        deadline: Instant,
        reservation: impl std::future::Future<Output = Result<R, ConnectionError>>,
    ) -> Result<R, ConnectionError> {
        tokio::pin!(reservation);
        if let std::task::Poll::Ready(result) = futures_util::poll!(reservation.as_mut()) {
            self.context.check()?;
            return result;
        }
        tokio::select! {
            biased;
            _ = self.context.cancellation.cancelled() => Err(self.context.cancellation_error()),
            result = tokio::time::timeout_at(deadline, reservation) => {
                match result {
                    Ok(result) => {
                        self.context.check()?;
                        result
                    }
                    Err(_) => {
                        let error = if Instant::now() >= self.context.deadline {
                            ConnectionError::Expired
                        } else {
                            ConnectionError::Backpressure
                        };
                        self.context.fail(error);
                        Err(error)
                    }
                }
            }
        }
    }

    async fn queue_slot(&self) -> Result<(Instant, mpsc::Permit<'_, Outbound>), ConnectionError> {
        self.context.check()?;
        let deadline = self
            .context
            .deadline
            .min(Instant::now() + self.policy.send_timeout);
        let permit = self
            .reserve_within(deadline, async {
                self.sender
                    .reserve()
                    .await
                    .map_err(|_| ConnectionError::Closed)
            })
            .await?;
        Ok((deadline, permit))
    }

    async fn enqueue(
        &self,
        value: T,
        event: Option<String>,
        id: Option<String>,
    ) -> Result<(), ConnectionError> {
        let (deadline, permit) = self.queue_slot().await?;
        let overhead = event.as_ref().map_or(0, |value| value.len() + 8)
            + id.as_ref().map_or(0, |value| value.len() + 5);
        let limit = self
            .policy
            .max_message_bytes
            .checked_sub(overhead)
            .ok_or(ConnectionError::MessageTooLarge)?;
        let reserved_bytes = match (self.encoded_size)(&value) {
            Some(bytes) if bytes > limit => return Err(ConnectionError::MessageTooLarge),
            Some(bytes) => bytes + overhead,
            None => self.policy.max_message_bytes,
        };
        let window = self.window.upgrade().ok_or(ConnectionError::Closed)?;
        let mut reservation = self
            .reserve_within(deadline, window.reserve(reserved_bytes))
            .await?;
        let data = (self.encode)(&value, limit)?;
        reservation.shrink_to(data.len() + overhead);
        self.context.check()?;
        permit.send(Outbound {
            data,
            event,
            id,
            _reservation: reservation,
        });
        self.activity.touch();
        Ok(())
    }

    pub fn close(&self) {
        self.context.cancel();
    }
}

/// A typed SSE data event; event names and IDs are bounded before native encoding.
#[cfg(feature = "sse")]
pub struct SseEvent<T> {
    data: T,
    event: Option<String>,
    id: Option<String>,
}

#[cfg(feature = "sse")]
impl<T> SseEvent<T> {
    pub fn new(data: T) -> Self {
        Self {
            data,
            event: None,
            id: None,
        }
    }

    pub fn event(mut self, event: impl Into<String>) -> Result<Self, ConnectionError> {
        let event = event.into();
        if !valid_metadata(&event, 128) {
            return Err(ConnectionError::InvalidMessage);
        }
        self.event = Some(event);
        Ok(self)
    }

    pub fn id(mut self, id: impl Into<String>) -> Result<Self, ConnectionError> {
        let id = id.into();
        if !valid_metadata(&id, 256) {
            return Err(ConnectionError::InvalidMessage);
        }
        self.id = Some(id);
        Ok(self)
    }
}

fn valid_metadata(value: &str, max: usize) -> bool {
    value.len() <= max && !value.chars().any(char::is_control)
}

fn encode(value: &impl Serialize, limit: usize) -> Result<String, ConnectionError> {
    struct BoundedWriter {
        bytes: Vec<u8>,
        limit: usize,
        exceeded: bool,
    }
    impl Write for BoundedWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
                self.exceeded = true;
                return Err(io::Error::other("message limit"));
            }
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut writer = BoundedWriter {
        bytes: Vec::with_capacity(limit.min(4096)),
        limit,
        exceeded: false,
    };
    if serde_json::to_writer(&mut writer, value).is_err() {
        return Err(if writer.exceeded {
            ConnectionError::MessageTooLarge
        } else {
            ConnectionError::Serialization
        });
    }
    String::from_utf8(writer.bytes).map_err(|_| ConnectionError::Serialization)
}

fn encode_json<T: Serialize>(value: &T, limit: usize) -> Result<WireData, ConnectionError> {
    encode(value, limit).map(WireData::Text)
}

fn capacity_error() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "realtime_task_capacity",
        "Connection task capacity is unavailable.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_is_bounded_during_serialization_and_preserves_json() {
        assert_eq!(encode(&"hello", 7).unwrap(), "\"hello\"");
        assert_eq!(encode(&"hello", 6), Err(ConnectionError::MessageTooLarge));
        assert_eq!(
            encode(&vec![0_u8; 1024], 32),
            Err(ConnectionError::MessageTooLarge)
        );
    }

    #[test]
    fn policy_rejects_unbounded_queues_and_non_origin_allowlists() {
        for policy in [
            ConnectionPolicy {
                queue_capacity: 0,
                ..ConnectionPolicy::default()
            },
            ConnectionPolicy {
                max_message_bytes: 16 * 1024 * 1024,
                ..ConnectionPolicy::default()
            },
        ] {
            assert!(policy.check().is_err());
        }
        for invalid in [
            "*",
            "null",
            "https://example.test/path",
            "https://user@example.test",
        ] {
            let policy = ConnectionPolicy {
                allowed_origins: vec![invalid.into()],
                ..ConnectionPolicy::default()
            };
            assert!(policy.check().is_err());
        }
        let policy = ConnectionPolicy {
            allowed_origins: vec!["https://example.test:443".into()],
            ..ConnectionPolicy::default()
        };
        assert!(policy.check().is_ok());
    }

    #[cfg(feature = "sse")]
    #[test]
    fn event_metadata_cannot_inject_fields() {
        assert!(SseEvent::new(1).id("one\ndata: forged").is_err());
        assert!(SseEvent::new(1).event("change\r").is_err());
        assert!(SseEvent::new(1).id("x".repeat(257)).is_err());
        assert!(SseEvent::new(1).event("change").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn committed_handoff_does_not_reuse_expired_http_deadline() {
        let runtime = ConnectionRuntime::new(
            ConnectionPolicy::default(),
            CancellationToken::new(),
            None,
            "/handoff",
        )
        .unwrap();
        let admission = runtime
            .admit(
                &HeaderMap::new(),
                None,
                TraceContext::new_root(),
                "accepted".into(),
                Instant::now() + Duration::from_millis(10),
            )
            .unwrap();
        Connected::new(&admission).commit();
        tokio::time::advance(Duration::from_millis(20)).await;
        assert!(admission
            .wait_accepted(&CancellationToken::new())
            .await
            .is_ok());
        let pending = runtime
            .admit(
                &HeaderMap::new(),
                None,
                TraceContext::new_root(),
                "pending".into(),
                Instant::now() + Duration::from_millis(10),
            )
            .unwrap();
        tokio::time::advance(Duration::from_millis(20)).await;
        assert_eq!(
            pending.wait_accepted(&CancellationToken::new()).await,
            Err(ConnectionError::Expired),
        );
    }

    #[tokio::test(start_paused = true)]
    async fn lifetime_covers_equal_or_later_idle_deadlines() {
        let timeout = Duration::from_secs(3);
        let deadline = Instant::now() + timeout;
        for idle in [timeout, timeout * 2] {
            let activity = Activity::new(deadline, idle);
            assert!(activity.0.is_none());
            activity.touch();
            assert!(futures_util::poll!(std::pin::pin!(activity.idle())).is_pending());
        }
        assert!(Activity::new(deadline, timeout / 2).0.is_some());
    }

    fn test_sender() -> (
        ConnectionAdmission,
        MessageSender<u8>,
        mpsc::Receiver<Outbound>,
    ) {
        let policy = ConnectionPolicy {
            queue_capacity: 1,
            send_timeout: Duration::from_millis(10),
            ..ConnectionPolicy::default()
        };
        let runtime =
            ConnectionRuntime::new(policy, CancellationToken::new(), None, "/queue").unwrap();
        let admission = runtime
            .admit(
                &HeaderMap::new(),
                None,
                TraceContext::new_root(),
                "test".into(),
                Instant::now() + Duration::from_secs(1),
            )
            .unwrap();
        let (queue, receiver) = mpsc::channel(1);
        let sender = MessageSender {
            sender: queue,
            context: admission.context.clone(),
            policy: admission.policy.clone(),
            activity: Activity::new(admission.context.deadline, admission.policy.idle_timeout),
            window: Arc::downgrade(&admission.lease.window),
            encode: encode_json::<u8>,
            encoded_size: |_| None,
        };
        (admission, sender, receiver)
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_byte_wait_releases_the_reserved_queue_slot() {
        let (admission, sender, mut receiver) = test_sender();
        let held = admission
            .lease
            .window
            .reserve(admission.policy.max_buffered_bytes)
            .await
            .unwrap();
        let mut pending = std::pin::pin!(sender.send(1));
        assert!(futures_util::poll!(pending.as_mut()).is_pending());
        assert_eq!(sender.sender.capacity(), 0);
        admission.context.cancel();
        drop(held);
        assert_eq!(pending.await, Err(ConnectionError::Cancelled));
        assert_eq!(sender.sender.capacity(), 1);
        assert!(receiver.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn queue_then_bytes_share_one_send_deadline() {
        let (admission, sender, _receiver) = test_sender();
        let slot = sender.sender.reserve().await.unwrap();
        let _held = admission
            .lease
            .window
            .reserve(admission.policy.max_buffered_bytes)
            .await
            .unwrap();
        let mut pending = std::pin::pin!(sender.send(1));
        assert!(futures_util::poll!(pending.as_mut()).is_pending());
        tokio::time::advance(Duration::from_millis(7)).await;
        drop(slot);
        assert!(futures_util::poll!(pending.as_mut()).is_pending());
        tokio::time::advance(Duration::from_millis(5)).await;
        assert_eq!(
            futures_util::poll!(pending.as_mut()),
            std::task::Poll::Ready(Err(ConnectionError::Backpressure))
        );
        assert_eq!(sender.context.check(), Err(ConnectionError::Backpressure));
    }

    #[tokio::test(start_paused = true)]
    async fn queued_send_timeout_preserves_backpressure_reason() {
        let (_admission, sender, _receiver) = test_sender();
        sender.send(1_u8).await.unwrap();
        assert_eq!(sender.send(2_u8).await, Err(ConnectionError::Backpressure));
        assert_eq!(sender.context.check(), Err(ConnectionError::Backpressure));
    }

    #[test]
    fn pending_response_drop_cancels_but_commit_transfers_ownership() {
        let accepted = CancellationToken::new();
        let cancellation = CancellationToken::new();
        let marker = Connected(Arc::new(PendingResponse {
            accepted: accepted.clone(),
            cancellation: cancellation.clone(),
        }));
        drop(marker);
        assert!(cancellation.is_cancelled());
        assert!(!accepted.is_cancelled());
        let accepted = CancellationToken::new();
        let cancellation = CancellationToken::new();
        let marker = Connected(Arc::new(PendingResponse {
            accepted: accepted.clone(),
            cancellation: cancellation.clone(),
        }));
        marker.commit();
        drop(marker);
        assert!(accepted.is_cancelled());
        assert!(!cancellation.is_cancelled());
    }
}
