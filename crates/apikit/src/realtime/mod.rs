//! Optional, bounded realtime connections over Axum and the application supervisor.
//!
//! HTTP policy authorizes the handshake. Connection lifetime and per-message
//! operations then use their own budget; no request cancellation token is retained.
//! Sending accepts a message into a bounded queue, not a remote delivery guarantee.
use crate::{buffer::Buffer, ApiError, AppError, PrincipalContext, TenantId, TraceContext};
use apikit_core::{
    identity::{AuthorizationPolicy, ResourceContext},
    metrics::{Metrics, OperationKind, OperationMetrics, OperationObservation, OperationOutcome},
    ClientInfo, OperationContext,
};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use serde::Serialize;
use std::{
    borrow::Cow,
    panic::{catch_unwind, AssertUnwindSafe},
    sync::{Arc, Mutex, OnceLock, Weak},
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{mpsc, OwnedSemaphorePermit, Semaphore},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

mod capacity;
#[cfg(feature = "websocket-compression")]
mod deflate;
#[cfg(feature = "websocket-compression")]
pub(crate) mod packed;
mod registry;
#[cfg(all(feature = "websocket", not(feature = "websocket-compression")))]
mod uncompressed;
pub(crate) use capacity::Limit;
pub use capacity::RealtimeCapacity;
pub(crate) use capacity::{Charge, ConnectionCapacity, Growth, Memory, Own, Share};
#[cfg(all(feature = "websocket", feature = "operations"))]
pub(crate) use capacity::{OVERSIZE_BYTES, READ_BYTES, SMALL_BYTES};
#[cfg(feature = "websocket-compression")]
pub use packed::Compression;
pub use registry::Connections;
pub(crate) use registry::Ticket;
#[cfg(all(feature = "websocket", not(feature = "websocket-compression")))]
pub(crate) use uncompressed::{deflate, packed};

#[cfg(feature = "sse")]
pub(crate) mod sse;
#[cfg(feature = "websocket")]
pub(crate) mod websocket;
#[cfg(feature = "websocket")]
pub(crate) mod wire;
#[cfg(feature = "sse")]
pub use sse::SseConnection;
#[cfg(all(feature = "websocket", feature = "byte-streams"))]
pub use websocket::{BinaryMessage, BinaryWebSocketConnection};
#[cfg(feature = "websocket")]
pub use websocket::{WebSocketCodec, WebSocketConnection};

/// Independent bounds for a registered realtime route.
///
/// Memory is counted as it is used, so a large `max_message_bytes` costs nothing
/// while messages are small. The bounds cover encoded messages; values the
/// application owns and operating-system buffers are outside. An absent Origin is
/// accepted for native clients; any other must be allowed here.
#[derive(Clone, Debug)]
pub struct ConnectionPolicy {
    pub max_connections: usize,
    /// When a connection ends however busy it is. `None` leaves that to the
    /// expiry of the credential and to [`Connections::end_where`].
    pub max_lifetime: Option<Duration>,
    pub idle_timeout: Duration,
    pub heartbeat_interval: Duration,
    /// WebSocket Pong acknowledgement timeout; SSE has no acknowledgement channel.
    pub heartbeat_timeout: Duration,
    /// How long a peer may not take what is sent, and how long a message may
    /// wait for memory other connections use.
    pub send_timeout: Duration,
    /// The slowest average pace of a WebSocket peer that is not given up, in both
    /// directions, 16 KiB per second unless set and at least 1 KiB. It only
    /// matters for messages longer than one frame and for pongs behind data: these
    /// have `send_timeout` or `heartbeat_timeout` and the time the data needs at
    /// this pace. A `send_timeout` shorter than 33 KiB need, which one
    /// write may hold, is extended to that. Lower it for clients on slow lines, and raise
    /// `heartbeat_timeout` for those that answer late.
    ///
    /// The price: a peer that is lost with `n` bytes on their way is noticed after
    /// `heartbeat_timeout + n / pace`, where `n` is at most what
    /// `OperationSocket::max_in_flight` allows, or 512 KiB without it. One that
    /// sends slowly on purpose holds the memory of its message as long.
    pub min_bytes_per_second: u64,
    pub queue_capacity: usize,
    pub max_message_bytes: usize,
    /// Encoded queued and retained bytes of one connection in both directions,
    /// without the message it is receiving.
    pub max_buffered_bytes: usize,
    /// Exact origins, `https://app.example` or with the scheme of a desktop
    /// application, `app://localhost`.
    pub allowed_origins: Vec<String>,
    /// Asked about an origin that is not in the list. Without it none is allowed.
    pub origin_rule: Option<OriginRule>,
    /// The application's own WebSocket close codes. SSE has none.
    pub close_rule: Option<CloseRule>,
}

/// Decides from the handshake whether an origin may connect, for example when
/// every tenant has a domain of its own.
///
/// The function gets the origin and all headers. It runs on every such handshake
/// and must not block. Compare whole origins: `https://app.example.evil.test`
/// begins and `https://evil-app.example` ends like a trusted one. When it panics
/// the origin is refused.
#[derive(Clone)]
pub struct OriginRule(Arc<Allows>);

type Allows = dyn Fn(&str, &HeaderMap) -> bool + Send + Sync;

impl OriginRule {
    pub fn new(allows: impl Fn(&str, &HeaderMap) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(allows))
    }

    fn allows(&self, origin: &str, headers: &HeaderMap) -> bool {
        catch_unwind(AssertUnwindSafe(|| (self.0)(origin, headers))).unwrap_or_else(|_| {
            tracing::error!("realtime_origin_rule_panicked");
            false
        })
    }
}

impl std::fmt::Debug for OriginRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OriginRule")
    }
}

/// Chooses how a WebSocket is closed for a reason; `None` keeps the usual code.
///
/// ```
/// # use apikit_rs::realtime::{CloseReason, CloseRule, ConnectionError, ConnectionPolicy};
/// let policy = ConnectionPolicy {
///     close_rule: Some(CloseRule::new(|error| match error {
///         ConnectionError::Unauthorized => CloseReason::new(4401, "sign in again"),
///         ConnectionError::Backpressure => CloseReason::new(4408, "too slow"),
///         ConnectionError::Revoked { code: "account_closed", .. } => {
///             CloseReason::new(4403, "this account was closed")
///         }
///         _ => None,
///     })),
///     ..ConnectionPolicy::default()
/// };
/// ```
#[derive(Clone)]
pub struct CloseRule(#[cfg_attr(not(feature = "websocket"), allow(dead_code))] Arc<ChoosesClose>);

type ChoosesClose = dyn Fn(ConnectionError) -> Option<CloseReason> + Send + Sync;

impl CloseRule {
    pub fn new(
        choose: impl Fn(ConnectionError) -> Option<CloseReason> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(choose))
    }

    #[cfg(feature = "websocket")]
    fn choose(&self, error: ConnectionError) -> Option<CloseReason> {
        catch_unwind(AssertUnwindSafe(|| (self.0)(error))).unwrap_or_else(|_| {
            tracing::error!("realtime_close_rule_panicked");
            None
        })
    }
}

impl std::fmt::Debug for CloseRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CloseRule")
    }
}

/// What the last message of a WebSocket tells the peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseReason {
    code: u16,
    text: Cow<'static, str>,
}

impl CloseReason {
    /// `None` unless the code is one a server may send: a standard one, 1000 to
    /// 1003, 1007 to 1009 or 1011 to 1013, or one of 3000 to 4999, of which those
    /// from 4000 are private. 1005, 1006 and 1015 only ever stand for a missing
    /// message, 1010 is for clients, and 1014 is taken for a protocol error by
    /// clients that do not know it. At most 123 bytes of the text fit; the rest is
    /// cut off.
    pub fn new(code: u16, text: impl Into<Cow<'static, str>>) -> Option<Self> {
        matches!(code, 1000..=1003 | 1007..=1009 | 1011..=1013 | 3000..=4999)
            .then(|| Self::cut(code, text.into()))
    }

    fn cut(code: u16, mut text: Cow<'static, str>) -> Self {
        const MAX: usize = 123;
        if text.len() > MAX {
            let end = (0..=MAX).rev().find(|end| text.is_char_boundary(*end));
            text.to_mut().truncate(end.unwrap_or(0));
        }
        Self { code, text }
    }

    pub fn code(&self) -> u16 {
        self.code
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

impl Default for ConnectionPolicy {
    fn default() -> Self {
        Self {
            max_connections: 128,
            max_lifetime: Some(Duration::from_secs(3600)),
            idle_timeout: Duration::from_secs(60),
            heartbeat_interval: Duration::from_secs(15),
            heartbeat_timeout: Duration::from_secs(10),
            send_timeout: Duration::from_secs(5),
            min_bytes_per_second: 16 * 1024,
            queue_capacity: 32,
            max_message_bytes: 64 * 1024,
            max_buffered_bytes: 4 * 1024 * 1024,
            allowed_origins: Vec::new(),
            origin_rule: None,
            close_rule: None,
        }
    }
}

impl ConnectionPolicy {
    #[cfg(feature = "websocket")]
    pub(crate) fn pace(&self) -> wire::Pace {
        wire::Pace(self.min_bytes_per_second)
    }

    pub fn check(&self) -> Result<(), AppError> {
        let invalid_duration = [
            self.idle_timeout,
            self.heartbeat_interval,
            self.heartbeat_timeout,
            self.send_timeout,
        ]
        .into_iter()
        .any(|value| value.is_zero() || value > Duration::from_secs(86_400))
            || self
                .max_lifetime
                .is_some_and(|value| value.is_zero() || value > ENDLESS);
        let invalid_origin = self.allowed_origins.len() > 32
            || self.allowed_origins.iter().any(|origin| {
                if origin.is_empty() || origin.len() > 512 || origin.contains('@') {
                    return true;
                }
                let Ok(uri) = origin.parse::<Uri>() else {
                    return true;
                };
                uri.scheme().is_none()
                    || uri.authority().is_none()
                    || uri
                        .path_and_query()
                        .is_some_and(|value| value.as_str() != "/")
                    || origin.ends_with('/')
            });
        if invalid_duration
            || self.min_bytes_per_second < 1024
            || self.max_connections == 0
            || self.max_connections > 65_536
            || self.queue_capacity == 0
            || self.queue_capacity > 1024
            || self.max_message_bytes == 0
            || self.max_message_bytes > 16 * 1024 * 1024
            || self.max_buffered_bytes < self.max_message_bytes
            || self.max_buffered_bytes > 64 * 1024 * 1024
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
    /// The caller did not say who they are in time.
    #[error("no credential arrived in time")]
    SignInTimeout,
    /// The authenticator turned the caller away for a reason of its own, see
    /// [`AuthenticationRefusal`](crate::auth::AuthenticationRefusal). A wrong
    /// credential is `Unauthorized`.
    #[error("sign-in refused by the application")]
    Refused {
        code: &'static str,
        retry_after: Option<Duration>,
    },
    /// By [`Connections::end_where`] or `Call::end_connection`.
    #[error("connection ended by the application")]
    Revoked {
        code: &'static str,
        detail: &'static str,
    },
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
            Self::SignInTimeout => "realtime_sign_in_timeout",
            Self::Refused { code, .. } | Self::Revoked { code, .. } => code,
        }
    }

    fn outcome(self) -> OperationOutcome {
        match self {
            Self::Closed => OperationOutcome::Success,
            Self::Cancelled => OperationOutcome::Cancelled,
            Self::Expired | Self::IdleTimeout | Self::HeartbeatTimeout | Self::SignInTimeout => {
                OperationOutcome::Deadline
            }
            Self::Capacity | Self::Backpressure | Self::Refused { .. } | Self::Revoked { .. } => {
                OperationOutcome::Rejected
            }
            Self::MessageTooLarge | Self::InvalidMessage | Self::Unauthorized | Self::Protocol => {
                OperationOutcome::ClientError
            }
            Self::Serialization | Self::Application | Self::InvalidBudget => {
                OperationOutcome::Failure
            }
        }
    }
}

impl ConnectionError {
    /// What a caller is told who is turned away for it.
    fn refusal(self) -> ApiError {
        match self {
            Self::Revoked { code, detail } => ApiError::new(StatusCode::FORBIDDEN, code, detail),
            _ => capacity_error(),
        }
    }
}

/// What there is once for a connection, however many handles it has: how it
/// began, and when and why it ended.
struct Common {
    opened: Instant,
    /// With room of its own only for a client that sent one.
    origin: Option<Box<str>>,
    error: Mutex<Option<ConnectionError>>,
    /// Cheap enough to ask before every message.
    ended: OnceLock<Instant>,
    /// A call asked for the end; it comes once its reply has left.
    #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
    leaving: OnceLock<ConnectionError>,
    /// Whoever has to know of it at once.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    asked: futures_util::task::AtomicWaker,
}

/// No real origin is as long.
const MAX_ORIGIN_BYTES: usize = 512;

impl Common {
    fn new(origin: Option<&str>) -> Self {
        Self {
            opened: Instant::now(),
            origin: origin.map(|it| it[..it.floor_char_boundary(MAX_ORIGIN_BYTES)].into()),
            error: Mutex::default(),
            ended: OnceLock::new(),
            #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
            leaving: OnceLock::new(),
            #[cfg(all(feature = "websocket", feature = "operations"))]
            asked: Default::default(),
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
    common: Arc<Common>,
    last_event_id: Option<Arc<str>>,
    pub(crate) client: Option<Arc<ClientInfo>>,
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

    /// Where it comes from, when [`Api::client_info`](crate::Api::client_info)
    /// asks for it.
    pub fn client(&self) -> Option<&ClientInfo> {
        self.client.as_deref()
    }

    /// The site or desktop application it was opened from, `https://app.example`,
    /// as the handshake's `Origin` header said; `None` without one. It was allowed
    /// to connect, but only a browser is bound to tell the truth: use it to show,
    /// never to decide by. At most 512 bytes are kept.
    pub fn origin(&self) -> Option<&str> {
        self.common.origin.as_deref()
    }

    /// How long it has been open since its handshake was accepted, also before
    /// anybody signed in. It stops when the connection is over, so in
    /// `OperationSocket::on_end` it is how long the connection lasted, without the
    /// time that closing takes.
    pub fn age(&self) -> Duration {
        let until = self.common.ended.get().copied();
        until
            .unwrap_or_else(Instant::now)
            .duration_since(self.common.opened)
    }

    /// Untrusted reconnect cursor; the application owns validation and replay.
    pub fn last_event_id(&self) -> Option<&str> {
        self.last_event_id.as_deref()
    }

    pub fn cancel(&self) {
        self.common.ended.get_or_init(Instant::now);
        self.cancellation.cancel();
    }

    /// Nothing may be sent or started any more.
    pub(crate) fn is_ended(&self) -> bool {
        self.common.ended.get().is_some()
    }

    /// No further call may start. The first reason stays; whether it is this one.
    #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
    pub(crate) fn leave(&self, reason: ConnectionError) -> bool {
        let first = self.common.leaving.set(reason).is_ok();
        #[cfg(all(feature = "websocket", feature = "operations"))]
        self.common.asked.wake();
        first
    }

    /// Whether a call asked for the end; if not, the task is woken when one does.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn poll_leaving(&self, cx: &std::task::Context<'_>) -> bool {
        self.common.asked.register(cx.waker());
        self.leaving().is_some()
    }

    /// A call that goes on would keep the memory of the finished task.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn forget_task(&self) {
        drop(self.common.asked.take());
    }

    #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
    pub(crate) fn leaving(&self) -> Option<ConnectionError> {
        self.common.leaving.get().copied()
    }

    pub(crate) fn cancellation_error(&self) -> ConnectionError {
        self.common
            .error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .unwrap_or(ConnectionError::Cancelled)
    }

    /// Whether this ended it.
    pub(crate) fn fail(&self, error: ConnectionError) -> bool {
        let mut reason = self
            .common
            .error
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let first = reason.is_none();
        if first {
            *reason = Some(error);
        }
        drop(reason);
        self.cancel();
        first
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
        .with_trace_context(self.trace.clone())
        .with_client(self.client.clone()))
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
    share: Share,
    capacity: Arc<ConnectionCapacity>,
    drain: CancellationToken,
    // An application drain cancels a connection at once unless its driver
    // first lets accepted work finish.
    drains_itself: bool,
    // The first message says who is calling, not the handshake.
    signs_in: bool,
    // Unless the handshake has this header.
    credential: Option<header::HeaderName>,
    metrics: Option<ConnectionMetrics>,
    route: Arc<str>,
}

impl ConnectionRuntime {
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn signs_in(
        mut self,
        signs_in: bool,
        credential: Option<header::HeaderName>,
    ) -> Self {
        self.signs_in = signs_in;
        self.credential = credential;
        self
    }

    /// Whether to verify a caller of this public route who need not be known.
    pub(crate) fn has_credential(&self, headers: &HeaderMap) -> bool {
        self.credential
            .as_ref()
            .is_some_and(|name| headers.contains_key(name))
    }

    /// Before the caller of a connection is verified.
    pub(crate) fn ticket(&self) -> Ticket {
        self.capacity.connections.ticket()
    }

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
            Share::queues(&policy),
            policy,
            drain,
            metrics,
            route,
            Arc::new(ConnectionCapacity::new(RealtimeCapacity::default())?),
        )
    }

    pub(crate) fn with_capacity(
        share: Share,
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
            share,
            capacity,
            policy: Arc::new(policy),
            drain,
            drains_itself: false,
            signs_in: false,
            credential: None,
            metrics: metric_handles,
            route: route.into(),
        })
    }

    /// The origin of a handshake, if it names one; `None` when it may not connect.
    fn origin<'a>(&self, headers: &'a HeaderMap) -> Option<Option<&'a str>> {
        let mut values = headers.get_all(header::ORIGIN).iter();
        let Some(value) = values.next() else {
            return Some(None);
        };
        let origin = value.to_str().ok().filter(|_| values.next().is_none())?;
        let policy = &self.policy;
        let is_allowed = policy.allowed_origins.iter().any(|known| known == origin)
            || policy
                .origin_rule
                .as_ref()
                .is_some_and(|rule| rule.allows(origin, headers));
        is_allowed.then_some(Some(origin))
    }

    pub(crate) fn admit(
        &self,
        headers: &HeaderMap,
        principal: Option<PrincipalContext>,
        ticket: Option<&Ticket>,
        handshake: &OperationContext,
        request_id: String,
    ) -> Result<ConnectionAdmission, ApiError> {
        let origin = self.origin(headers).ok_or_else(|| {
            ApiError::new(
                StatusCode::FORBIDDEN,
                "realtime_origin_denied",
                "The connection origin is not allowed.",
            )
        })?;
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
            capacity_error()
        };
        if self.drain.is_cancelled() {
            return Err(reject(observation));
        }
        let permit = match self.slots.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                self.capacity.note(Limit::RouteConnections);
                return Err(reject(observation));
            }
        };
        let lifetime = self.policy.max_lifetime.unwrap_or(ENDLESS);
        let remaining = principal.as_ref().and_then(remaining);
        let deadline = Instant::now() + remaining.map_or(lifetime, |it| it.min(lifetime));
        let context = ConnectionContext {
            principal,
            trace: handshake
                .trace_context()
                .cloned()
                .unwrap_or_else(TraceContext::new_root),
            request_id: request_id.into(),
            deadline,
            cancellation: if self.drains_itself {
                CancellationToken::new()
            } else {
                self.drain.child_token()
            },
            common: Arc::new(Common::new(origin)),
            last_event_id,
            client: handshake.client().cloned(),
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
        let memory = match self.capacity.admit(context.principal(), &self.share) {
            Ok(memory) => memory,
            Err(limit) => {
                self.capacity.note(limit);
                return Err(reject(observation));
            }
        };
        let admission = ConnectionAdmission {
            lease: Arc::new(ConnectionLease {
                _permit: permit,
                open: OnceLock::new(),
                context: context.clone(),
                observation: Mutex::new(observation),
                outcome: Mutex::new(None),
            }),
            context,
            memory,
            #[cfg(all(feature = "websocket", feature = "operations"))]
            authenticator: None,
            #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
            drain: self.drain.clone(),
            policy: self.policy.clone(),
            metrics: self.metrics.clone(),
            route: self.route.clone(),
            accepted: CancellationToken::new(),
            handshake_deadline: handshake.deadline(),
        };
        if !self.signs_in || admission.context.principal().is_some() {
            if let Err(error) = admission.open(&self.capacity.connections, ticket) {
                admission.finish(&Err(error));
                return Err(error.refusal());
            }
        }
        Ok(admission)
    }
}

/// Never, for every clock and timer: 30 years.
const ENDLESS: Duration = Duration::from_secs(86_400 * 365 * 30);

/// How long the credential of a principal is still valid.
fn remaining(principal: &PrincipalContext) -> Option<Duration> {
    let expiry = principal.expires_at()?;
    Some(expiry.duration_since(SystemTime::now()).unwrap_or_default())
}

fn capacity_error() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "realtime_capacity",
        "Connection capacity is unavailable.",
    )
}

struct ConnectionLease {
    _permit: OwnedSemaphorePermit,
    /// Set once the caller is known.
    open: OnceLock<registry::Open>,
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
    memory: Arc<Memory>,
    /// For a caller who is known only after the handshake.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) authenticator: Option<Arc<dyn crate::auth::Authenticator>>,
    #[cfg(any(all(feature = "websocket", feature = "operations"), feature = "live"))]
    pub(crate) drain: CancellationToken,
    pub(crate) policy: Arc<ConnectionPolicy>,
    pub(crate) metrics: Option<ConnectionMetrics>,
    route: Arc<str>,
    accepted: CancellationToken,
    handshake_deadline: Instant,
}

impl ConnectionAdmission {
    #[cfg(feature = "websocket")]
    pub(crate) fn memory(&self) -> &Arc<Memory> {
        &self.memory
    }

    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn verified_by(
        mut self,
        authenticator: Option<Arc<dyn crate::auth::Authenticator>>,
    ) -> Self {
        self.authenticator = authenticator;
        self
    }

    fn open(
        &self,
        connections: &Connections,
        ticket: Option<&Ticket>,
    ) -> Result<(), ConnectionError> {
        let open = connections.open(ticket, &self.context)?;
        let _ = self.lease.open.set(open);
        Ok(())
    }

    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn ticket(&self) -> Ticket {
        self.memory.capacity().connections.ticket()
    }

    /// The same connection of a caller who is known now. An error comes with
    /// what to tell them.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn identified(
        &self,
        principal: PrincipalContext,
        ticket: &Ticket,
    ) -> Result<Self, (ConnectionError, ApiError)> {
        let mut admission = self.clone();
        admission.memory = self
            .memory
            .capacity()
            .identify(&self.memory, &principal)
            .map_err(|limit| {
                self.memory.capacity().note(limit);
                (ConnectionError::Capacity, capacity_error())
            })?;
        if let Some(remaining) = remaining(&principal) {
            let expiry = Instant::now() + remaining.min(ENDLESS);
            admission.context.deadline = expiry.min(self.context.deadline);
        }
        admission.context.principal = Some(principal);
        admission
            .open(&self.memory.capacity().connections, Some(ticket))
            .map_err(|error| (error, error.refusal()))?;
        Ok(admission)
    }

    /// Turn an admitted connection away before it is upgraded.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn refuse(&self, limit: Limit) -> ApiError {
        self.memory.capacity().note(limit);
        self.finish(&Err(ConnectionError::Capacity));
        capacity_error()
    }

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

struct Outbound {
    data: WireData,
    event: Option<String>,
    id: Option<String>,
    charge: Option<Charge>,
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
/// Memory is charged while the value is serialized. Timeout/full-queue failures cancel
/// the connection, so a slow consumer cannot accumulate framework-owned work.
pub struct MessageSender<T> {
    sender: mpsc::Sender<Outbound>,
    context: ConnectionContext,
    policy: Arc<ConnectionPolicy>,
    activity: Activity,
    memory: Weak<Memory>,
    encode: fn(&T, &mut Buffer) -> Result<(), ConnectionError>,
    /// Set when it is known without encoding.
    encoded_size: fn(&T) -> Option<usize>,
    wire: fn(Vec<u8>) -> Result<WireData, ConnectionError>,
}

impl<T> Clone for MessageSender<T> {
    fn clone(&self) -> Self {
        Self {
            sender: self.sender.clone(),
            context: self.context.clone(),
            policy: self.policy.clone(),
            activity: self.activity.clone(),
            memory: self.memory.clone(),
            encode: self.encode,
            encoded_size: self.encoded_size,
            wire: self.wire,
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
        let memory = self.memory.upgrade().ok_or(ConnectionError::Closed)?;
        let mut size = (self.encoded_size)(&value);
        let mut buffer = None;
        if size.is_none() {
            let growth = Growth::new(memory.clone(), limit, 0).besides(overhead);
            let mut growing = Buffer::charged(growth, 0);
            match (self.encode)(&value, &mut growing) {
                Ok(()) => buffer = Some(growing),
                Err(_) if growing.wants_memory() => {
                    drop(growing);
                    let mut counting = Buffer::counting(limit);
                    (self.encode)(&value, &mut counting)?;
                    size = Some(counting.len());
                }
                Err(error) => return Err(error),
            }
        }
        let buffer = match (buffer, size) {
            (Some(buffer), _) => buffer,
            (None, Some(size)) if size <= limit => {
                let charge = self
                    .reserve_within(deadline, memory.reserve(Own::Ordinary, size + overhead))
                    .await?;
                let mut buffer = Buffer::held(size, charge);
                (self.encode)(&value, &mut buffer)?;
                buffer
            }
            _ => return Err(ConnectionError::MessageTooLarge),
        };
        let (mut bytes, mut charge) = buffer.into_parts();
        bytes.shrink_to_fit();
        if let Some(charge) = &mut charge {
            charge.shrink_to(bytes.len() + overhead);
        }
        let data = (self.wire)(bytes)?;
        self.context.check()?;
        permit.send(Outbound {
            data,
            event,
            id,
            charge,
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

fn encode_json<T: Serialize>(value: &T, buffer: &mut Buffer) -> Result<(), ConnectionError> {
    serde_json::to_writer(buffer, value).map_err(|error| {
        if error.is_io() {
            ConnectionError::MessageTooLarge
        } else {
            ConnectionError::Serialization
        }
    })
}

fn text(bytes: Vec<u8>) -> Result<WireData, ConnectionError> {
    String::from_utf8(bytes)
        .map(WireData::Text)
        .map_err(|_| ConnectionError::Serialization)
}

/// The application is closing and starts nothing new.
fn closing_error() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "realtime_closing",
        "The server is closing.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_is_bounded_during_serialization_and_preserves_json() {
        let mut buffer = Buffer::bounded(7);
        encode_json(&"hello", &mut buffer).unwrap();
        assert_eq!(buffer.into_bytes(), b"\"hello\"");
        for mut buffer in [Buffer::bounded(6), Buffer::counting(6)] {
            assert_eq!(
                encode_json(&"hello", &mut buffer),
                Err(ConnectionError::MessageTooLarge)
            );
        }
        let mut counted = Buffer::counting(32);
        encode_json(&vec![0_u8; 4], &mut counted).unwrap();
        assert_eq!(counted.len(), "[0,0,0,0]".len());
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
            "localhost",
            "app://",
            "app://localhost/index.html",
        ] {
            let policy = ConnectionPolicy {
                allowed_origins: vec![invalid.into()],
                ..ConnectionPolicy::default()
            };
            assert!(policy.check().is_err());
        }
        let policy = ConnectionPolicy {
            allowed_origins: vec![
                "https://example.test:443".into(),
                "app://localhost".into(),
                "chrome-extension://abcdefgh".into(),
            ],
            ..ConnectionPolicy::default()
        };
        policy.check().unwrap();
    }

    #[test]
    fn applications_close_with_codes_a_server_may_send() {
        for code in [
            0, 999, 1004, 1005, 1006, 1010, 1014, 1015, 1016, 2999, 5000, 65535,
        ] {
            assert_eq!(CloseReason::new(code, "x"), None, "{code}");
        }
        for code in [
            1000, 1001, 1002, 1003, 1007, 1008, 1009, 1011, 1012, 1013, 3000, 4999,
        ] {
            assert_eq!(CloseReason::new(code, "x").unwrap().code(), code);
        }
        let long = CloseReason::new(4000, "ş".repeat(100)).unwrap();
        assert_eq!(long.text().len(), 122);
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
                None,
                &OperationContext::new(
                    Instant::now() + Duration::from_millis(10),
                    CancellationToken::new(),
                ),
                "accepted".into(),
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
                None,
                &OperationContext::new(
                    Instant::now() + Duration::from_millis(10),
                    CancellationToken::new(),
                ),
                "pending".into(),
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
                None,
                &OperationContext::new(
                    Instant::now() + Duration::from_secs(1),
                    CancellationToken::new(),
                ),
                "test".into(),
            )
            .unwrap();
        let (queue, receiver) = mpsc::channel(1);
        let sender = MessageSender {
            sender: queue,
            context: admission.context.clone(),
            policy: admission.policy.clone(),
            activity: Activity::new(admission.context.deadline, admission.policy.idle_timeout),
            memory: Arc::downgrade(&admission.memory),
            encode: encode_json::<u8>,
            encoded_size: |_| None,
            wire: text,
        };
        (admission, sender, receiver)
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_byte_wait_releases_the_reserved_queue_slot() {
        let (admission, sender, mut receiver) = test_sender();
        let held = admission
            .memory
            .reserve(Own::Ordinary, admission.policy.max_buffered_bytes)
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
            .memory
            .reserve(Own::Ordinary, admission.policy.max_buffered_bytes)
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
