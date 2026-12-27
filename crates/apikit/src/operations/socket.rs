//! Calls over one WebSocket: many at once, answered in the order they finish.
//!
//! One supervised task owns the socket, the calls and every buffer. Calls run
//! in its `JoinSet`, so a busy function never delays reading, cancelling or
//! heartbeats, and none survives the connection. A finished reply stays in the
//! set until the socket can take it; that bounds memory without a queue.
use super::{
    end::{Ended, EndedBy, Hears, SocketEnd},
    guarded, outcome,
    output::Subscribed,
    relay::{EncodedText, Item, Parked, Relay, RelayRoute, RelayStart, Relayed, Relaying, Stopped},
    sign_in::{reason_of, First, SignIn},
    subscriptions::{Step, Subscriptions},
    window::Window,
    Call, CallOrigin, Envelope, Frame, FrameError, Incoming, Input, InputText, JsonEnvelope,
    Operation, OperationInfo, Output, Reply, Runtime, Watch, MAX_NAME_BYTES,
};
use crate::{
    buffer::Buffer,
    error::Interruption,
    realtime::{
        packed::{Packer, Text},
        websocket::{close_socket, supervise},
        wire::{
            Handshake, Message, PongDeadline, Received, Utf8Bytes, Wire, WireLimits, FRAME_BYTES,
        },
        Charge, CloseReason, ConnectionAdmission, ConnectionContext, ConnectionError,
        ConnectionPolicy, Growth, Limit, Memory, Share, OVERSIZE_BYTES, READ_BYTES, SMALL_BYTES,
    },
    request::CallLease,
    ApiError, ApiResult, AppError, AppState, RoutePolicy,
};
use apikit_core::{metrics::OperationOutcome, OperationContext};
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures_util::Sink;
use std::{
    any::Any,
    borrow::Cow,
    collections::{HashMap, VecDeque},
    future::Future,
    panic::{catch_unwind, AssertUnwindSafe},
    pin::Pin,
    sync::Arc,
    task::{ready, Context, Poll, Waker},
    time::Duration,
};
use tokio::{
    sync::{Mutex, OwnedMutexGuard, OwnedSemaphorePermit},
    task::JoinSet,
    time::{Instant, Sleep},
};
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

/// Unless set. Every call pays for an id of this length with its place.
const ID_BYTES: usize = 128;
/// The size of one piece of a long reply, and so the longest a short reply or
/// an event waits behind one.
const PART_BYTES: usize = 16 * 1024;
const MAX_SUBSCRIPTIONS: usize = 64;
/// Replies written without a call having run. Reading stops at this many: a
/// client that sends but does not read must not make the server collect them.
const MAX_REFUSALS: usize = 16;
/// Small replies that are ready together leave in one write.
const WRITE_BUFFER_BYTES: usize = 16 * 1024;
/// Steps of one kind before the other kinds and other tasks get their turn.
pub(super) const TURN: usize = 32;

pub(crate) type Session = Arc<dyn Any + Send + Sync>;
type Open = Arc<dyn Fn(&ConnectionContext) -> Session + Send + Sync>;
type Rule =
    Arc<dyn Fn(&(dyn Any + Send + Sync), &str, &OperationInfo) -> ApiResult<()> + Send + Sync>;

/// A WebSocket route that serves the application's operations; install it with
/// `Api::operation_socket`.
///
/// The [`ConnectionPolicy`] keeps its meaning. `queue_capacity` is the number of
/// calls one connection may have running; `max_message_bytes` bounds a request
/// and an ordinary reply. Finished replies that have not left yet fit in
/// `max_buffered_bytes`; a call whose reply does not fit waits within its
/// deadline. Only bytes in use count, so many calls and large messages can both
/// be allowed. A full limit answers a call with an error; it does not close the
/// connection. A client that stops reading is closed after `send_timeout`.
#[derive(Clone)]
pub struct OperationSocket {
    pub(crate) policy: ConnectionPolicy,
    pub(crate) handshake: RoutePolicy,
    long_replies: Option<(usize, usize)>,
    #[cfg(feature = "live")]
    subscriptions: usize,
    envelope: Arc<dyn Envelope>,
    pub(crate) format: &'static str,
    session: Option<(Open, Rule)>,
    pub(crate) sign_in: Option<SignIn>,
    pub(crate) relay: Option<RelayRoute>,
    on_end: Option<Hears>,
    max_in_flight: Option<usize>,
    max_id_bytes: usize,
    pub(crate) compression: Option<Arc<Packer>>,
}

impl OperationSocket {
    pub fn new(policy: ConnectionPolicy) -> Self {
        Self {
            policy,
            handshake: RoutePolicy::default(),
            long_replies: None,
            #[cfg(feature = "live")]
            subscriptions: MAX_SUBSCRIPTIONS,
            envelope: Arc::new(JsonEnvelope),
            format: "json",
            session: None,
            sign_in: None,
            relay: None,
            on_end: None,
            max_in_flight: None,
            max_id_bytes: ID_BYTES,
            compression: None,
        }
    }

    /// Limits and authorization of the HTTP handshake.
    pub fn handshake(mut self, policy: RoutePolicy) -> Self {
        self.handshake = policy;
        self
    }

    /// Set apart room for `count` replies of `max_bytes`, for all those that
    /// are larger than `max_message_bytes`. Smaller ones among them share it.
    /// Further ones wait their turn within their call's deadline, and ordinary
    /// replies never wait behind them. Unless set, it is one reply of half of
    /// `max_buffered_bytes`.
    pub fn long_replies(mut self, count: usize, max_bytes: usize) -> Self {
        self.long_replies = Some((count, max_bytes));
        self
    }

    /// Send no further message while this many bytes are on their way that the
    /// client has not confirmed. Unset, only the operating system's own limit
    /// holds, which ends at a proxy: behind one that collects, megabytes can be
    /// ahead of a short reply on a slow line.
    ///
    /// Meanwhile replies wait, and feeds and a [`Relay`] do what they do for a
    /// slow client. The client confirms by answering WebSocket pings, which every
    /// one does by itself. That proves that its end of the connection read the
    /// bytes, not that the application handled them. A client that confirms less
    /// than `ConnectionPolicy::min_bytes_per_second`, after a grace of
    /// `heartbeat_timeout`, is closed.
    ///
    /// One client gets at most this much per round trip: 256 KiB at 200 ms is
    /// 1.3 MB per second. A message is not divided for it, so the limit may be
    /// passed by one. Errors of refused calls do not wait. At least 16 KiB.
    pub fn max_in_flight(mut self, bytes: usize) -> Self {
        self.max_in_flight = Some(bytes);
        self
    }

    /// The longest id a client may give a call, 128 bytes unless set and at most
    /// 1024, as the message format reads it: quotes count with [`JsonEnvelope`].
    /// For clients of an existing format with longer ones. A longer id is refused
    /// without naming it. Each connection reserves seven times what exceeds 128
    /// for every call it may run, for the id and its escaped form in the reply,
    /// and once for every stream.
    pub fn max_id_bytes(mut self, bytes: usize) -> Self {
        self.max_id_bytes = bytes;
        self
    }

    /// Agree when a client offers to compress messages (`permessage-deflate`),
    /// as every browser does. Unset, the offer is declined.
    ///
    /// Nothing is compressed by this alone. The application names what may be:
    /// the replies of an operation with [`Operation::compressed`], the events of
    /// a feed with `FeedBuilder::compressed`, and for a [`Relay`] each text with
    /// [`EncodedText::compressed`] and each answer with
    /// [`RelayedCall::compressed`]. An event or a shared text is compressed once
    /// for all clients. Errors never are.
    ///
    /// Compression can give a secret away. Whoever watches the network sees how
    /// long an encrypted message is, and it gets shorter when a guess in it
    /// repeats the secret beside it. So leave out what joins a secret with text
    /// others can choose. Messages know nothing of each other, which keeps the
    /// danger inside each one. A client decides on its own which of *its*
    /// messages it compresses, also the one with the credential of
    /// [`sign_in`](Self::sign_in); a server cannot forbid that.
    ///
    /// A message from the client counts with the length it has once it is
    /// whole, against the same limits. Each connection reserves 96 KiB more of
    /// `RealtimeCapacity::max_buffered_bytes`, and a server keeps up to one
    /// compressor of about 400 KB for each processor.
    ///
    /// [`EncodedText::compressed`]: super::EncodedText::compressed
    /// [`RelayedCall::compressed`]: super::RelayedCall::compressed
    #[cfg(feature = "websocket-compression")]
    pub fn compression(mut self, compression: crate::realtime::Compression) -> Self {
        self.compression = Some(Arc::new(Packer::new(&compression)));
        self
    }

    /// Learn who is calling from the first message, for clients that cannot send
    /// headers with the handshake; see [`SignIn`].
    pub fn sign_in(mut self, sign_in: SignIn) -> Self {
        self.sign_in = Some(sign_in.prepare(self.policy.max_connections));
        self
    }

    /// How many streams one connection may follow, 64 unless set.
    #[cfg(feature = "live")]
    pub fn subscriptions(mut self, max: usize) -> Self {
        self.subscriptions = max;
        self
    }

    fn max_subscriptions(&self) -> usize {
        #[cfg(feature = "live")]
        return self.subscriptions;
        #[cfg(not(feature = "live"))]
        MAX_SUBSCRIPTIONS
    }

    /// Whether its message format has events.
    #[cfg(feature = "live")]
    pub(crate) fn carries_events(&self) -> bool {
        self.envelope.live().is_some()
    }

    /// Speak another message format than [`JsonEnvelope`].
    pub fn envelope(mut self, envelope: impl Envelope) -> Self {
        self.envelope = Arc::new(envelope);
        self.format = "custom";
        self
    }

    /// Keep application state per connection and decide from it which
    /// operations may be called now.
    ///
    /// `open` runs once per connection, after [`sign_in`](Self::sign_in).
    /// Functions reach the value through
    /// [`Call::session`]; it is dropped after the connection and its calls have
    /// ended. `allow` runs before every call, after the operation's own access
    /// was checked: it can narrow that access, never widen it. It gets the name
    /// the caller used and the operation that would serve it; they differ only
    /// for a name nobody registered, which a fallback serves. Calls run
    /// concurrently, so a rule such as "nothing before the greeting" holds once
    /// the greeting has been answered, not once it was sent.
    ///
    /// ```
    /// # use apikit_rs::{operations::OperationSocket, prelude::*, realtime::ConnectionPolicy};
    /// use std::sync::OnceLock;
    ///
    /// #[derive(Default)]
    /// struct Session { greeted: OnceLock<()> }
    ///
    /// OperationSocket::new(ConnectionPolicy::default()).session(
    ///     |_connection| Session::default(),
    ///     |session, name, _operation| {
    ///         if name == "hello" || session.greeted.get().is_some() {
    ///             Ok(())
    ///         } else {
    ///             Err(ApiError::invalid("say hello first"))
    ///         }
    ///     },
    /// );
    /// ```
    pub fn session<S: Send + Sync + 'static>(
        mut self,
        open: impl Fn(&ConnectionContext) -> S + Send + Sync + 'static,
        allow: impl Fn(&S, &str, &OperationInfo) -> ApiResult<()> + Send + Sync + 'static,
    ) -> Self {
        self.session = Some((
            Arc::new(move |connection| Arc::new(open(connection))),
            Arc::new(
                move |session, name, operation| match session.downcast_ref() {
                    Some(session) => allow(session, name, operation),
                    None => Err(ApiError::internal()),
                },
            ),
        ));
        self
    }

    /// Hear how each connection ended: closed by the client with its code, lost,
    /// or ended here and why. Runs once for every connection that was upgraded,
    /// also when nobody signed in on it, after its registered calls have ended
    /// and before its session is dropped. Relayed calls may still go on elsewhere.
    /// It must not block.
    ///
    /// ```
    /// # use apikit_rs::{operations::{EndedBy, OperationSocket}, realtime::ConnectionPolicy};
    /// OperationSocket::new(ConnectionPolicy::default()).on_end(|end| {
    ///     if *end.by() == EndedBy::Lost {
    ///         // Expect this client back: keep its place for a while.
    ///     }
    /// });
    /// ```
    pub fn on_end(mut self, hears: impl Fn(&SocketEnd<'_>) + Send + Sync + 'static) -> Self {
        self.on_end = Some(Arc::new(hears));
        self
    }

    /// Give every call that names no registered operation to a [`Relay`] of the
    /// application, which also sends whatever else this connection gets, in one
    /// order. `open` makes it when the caller is known, after
    /// [`session`](Self::session).
    ///
    /// For a server with a fan-out of its own, a gateway, or one that moves to
    /// operations name by name. The calls arrive one after another in their
    /// order, nothing is started for them, and an event the relay returns before
    /// a reply reaches the client before it. Prefer [`Operations::add_live`] and
    /// a `Feed` when they fit: they need no code for slow clients.
    ///
    /// `operation` holds the access, deadline and limits of all these calls and
    /// labels their metrics, like that of [`Operations::fallback`], which this
    /// socket then does not use. The replies of registered operations and
    /// refused calls are not part of the order. A connection with a relay is not
    /// closed for being idle.
    ///
    /// ```
    /// # use apikit_rs::{operations::*, prelude::*, realtime::ConnectionPolicy};
    /// use std::{collections::VecDeque, task::{Context, Poll}};
    ///
    /// /// Tells the client what it asked for, then answers.
    /// #[derive(Default)]
    /// struct Echo { queue: VecDeque<Outgoing> }
    ///
    /// impl Relay for Echo {
    ///     fn call(&mut self, call: RelayedCall, _input: &str) {
    ///         let name = call.call().name().to_owned();
    ///         self.queue.push_back(Outgoing::message(format!(r#"{{"asked":"{name}"}}"#)));
    ///         self.queue.push_back(call.answer(Ok(name)));
    ///     }
    ///     // The queue only grows in `call`, after which this is asked again. A
    ///     // queue others add to has to wake `cx`.
    ///     fn poll_next(&mut self, _cx: &mut Context<'_>) -> Poll<Outgoing> {
    ///         self.queue.pop_front().map_or(Poll::Pending, Poll::Ready)
    ///     }
    /// }
    ///
    /// OperationSocket::new(ConnectionPolicy::default())
    ///     .relay(Operation::new("other", Access::Public), |_| Echo::default());
    /// ```
    ///
    /// [`Operations::add_live`]: super::Operations
    /// [`Operations::fallback`]: super::Operations::fallback
    pub fn relay<R: Relay>(
        mut self,
        operation: Operation,
        open: impl Fn(&RelayStart<'_>) -> R + Send + Sync + 'static,
    ) -> Self {
        self.relay = Some(RelayRoute::new(operation, open));
        self
    }

    /// The room for long replies and the longest one.
    fn long(&self) -> (usize, usize) {
        match self.long_replies {
            Some((count, bytes)) => (count.saturating_mul(bytes), bytes),
            None => {
                let half = self.policy.max_buffered_bytes / 2;
                let long = if half > self.policy.max_message_bytes {
                    half
                } else {
                    0
                };
                (long, long)
            }
        }
    }

    pub(crate) fn share(&self) -> Share {
        let ids = 7 * self.policy.queue_capacity + self.max_subscriptions();
        Share::calls(
            &self.policy,
            self.long().0,
            self.compression.is_some(),
            self.max_id_bytes.saturating_sub(ID_BYTES) * ids,
        )
    }

    pub(crate) fn check(&self) -> Result<(), AppError> {
        let total = self.long().0.checked_add(self.policy.max_message_bytes);
        if total.is_none_or(|total| total > self.policy.max_buffered_bytes) {
            return Err(AppError::Invalid(
                "operation socket: the long replies and one of max_message_bytes exceed max_buffered_bytes".into(),
            ));
        }
        if self
            .relay
            .as_ref()
            .is_some_and(|relay| relay.definition.in_order.is_some())
        {
            return Err(AppError::Invalid(
                "operation socket: a relay gets its calls in order; in_order has no meaning there"
                    .into(),
            ));
        }
        if self
            .relay
            .as_ref()
            .is_some_and(|relay| relay.definition.compressed)
        {
            return Err(AppError::Invalid(
                "operation socket: a relay says of each text and answer whether it is compressed, not of its operation"
                    .into(),
            ));
        }
        if self.max_in_flight.is_some_and(|bytes| bytes < PART_BYTES) {
            return Err(AppError::Invalid(
                "operation socket: max_in_flight must be at least 16 KiB".into(),
            ));
        }
        if !(ID_BYTES..=1024).contains(&self.max_id_bytes) {
            return Err(AppError::Invalid(
                "operation socket: max_id_bytes must be 128 to 1024".into(),
            ));
        }
        let (count, bytes) = self.long_replies.unwrap_or((1, 0));
        if self.long_replies.is_some() && (count == 0 || bytes <= self.policy.max_message_bytes) {
            return Err(AppError::Invalid(
                "operation socket: long_replies needs a count and more than max_message_bytes"
                    .into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn upgrade(
    upgrade: Handshake,
    state: AppState,
    admission: ConnectionAdmission,
    socket: Arc<OperationSocket>,
) -> Response {
    // Whoever came with a credential was verified before the upgrade.
    let known = admission.context.principal().is_some();
    let sign_in = socket.sign_in.as_ref().filter(|_| !known);
    let place = match sign_in.map(SignIn::place) {
        None => None,
        Some(Some(place)) => Some(place),
        Some(None) => return admission.refuse(Limit::Unidentified).into_response(),
    };
    let limits = WireLimits {
        sealed: place.is_some(),
        incoming: socket.policy.max_message_bytes + OVERSIZE_BYTES,
        write_buffer: WRITE_BUFFER_BYTES,
        patience: socket.policy.send_timeout,
        pace: socket.policy.pace(),
        compression: socket.compression.clone(),
    };
    supervise(
        upgrade,
        state,
        admission,
        limits,
        move |wire, state, admission, task| {
            let ended = socket.on_end.as_ref().map(|hears| {
                Box::new(Ended {
                    hears: hears.clone(),
                    state: state.clone(),
                    connection: admission.context.clone(),
                    session: None,
                    by: EndedBy::Server(ConnectionError::Cancelled),
                })
            });
            run(ended, wire, state, admission, task, socket, place)
        },
    )
}

/// Waits until every earlier call of the same lane has ended.
type Turn = Pin<Box<dyn Future<Output = OwnedMutexGuard<()>> + Send>>;

/// What every call of one connection shares.
pub(super) struct Shared {
    runtime: Arc<Runtime>,
    pub(super) envelope: Arc<dyn Envelope>,
    memory: Arc<Memory>,
    reply_bytes: usize,
    long_bytes: usize,
    max_id_bytes: usize,
}

/// Something written out, and what it is charged with beyond the base.
pub(super) struct Written {
    pub(super) text: Text,
    charge: Option<Charge>,
}

impl Written {
    fn new(frame: Frame) -> Option<Self> {
        let (bytes, charge) = frame.into_buffer().into_parts();
        let text = String::from_utf8(bytes).ok()?;
        Some(Self {
            text: Utf8Bytes::from(text).into(),
            charge,
        })
    }

    fn compressed(mut self, allowed: bool) -> Self {
        self.text = self.text.own(allowed);
        self
    }

    /// The end of a stream: always short.
    fn small(text: String) -> Self {
        Self {
            text: Utf8Bytes::from(text).into(),
            charge: None,
        }
    }
}

/// What the socket gets next.
enum Post {
    Ping(Message),
    Text(Text),
}

struct Finished {
    id: Arc<str>,
    /// Why the connection ends when this call was to sign in.
    failed: Option<ConnectionError>,
    // `None`: not even an error could be written in the envelope.
    reply: Option<Written>,
    follow: Option<Subscribed>,
    /// The connection has to end after it.
    ends: bool,
}

struct LongReply {
    id: Arc<str>,
    text: Text,
    sent: usize,
    follow: Option<Subscribed>,
    charge: Option<Charge>,
}

/// Before the driver takes over, whoever fails is this server.
fn failed(ended: &mut Option<Box<Ended>>, error: ConnectionError) -> ConnectionError {
    if let Some(ended) = ended {
        ended.by = EndedBy::Server(error);
    }
    error
}

/// Who ended it, when the connection is over with this result.
fn ended_by(
    wire: &Wire,
    result: Result<(), ConnectionError>,
    relay: Option<&CloseReason>,
) -> EndedBy {
    match (result, relay) {
        (Err(ConnectionError::Closed), Some(reason)) => EndedBy::Relay(reason.clone()),
        // Its Close was read, or nothing more could be written to it.
        (Ok(()) | Err(ConnectionError::Closed), _) => match &wire.farewell {
            Some(reason) => EndedBy::Client(reason.clone()),
            None => EndedBy::Lost,
        },
        (Err(ConnectionError::Protocol), _) if wire.lost => EndedBy::Lost,
        (Err(error), _) => EndedBy::Server(error),
    }
}

/// `ended` comes first, so it is dropped last: when all of the connection is over.
/// A function around this one would keep room for the connection a second time.
async fn run(
    mut ended: Option<Box<Ended>>,
    mut wire: Wire,
    state: AppState,
    mut admission: ConnectionAdmission,
    task: CancellationToken,
    socket: Arc<OperationSocket>,
    place: Option<OwnedSemaphorePermit>,
) -> Result<(), ConnectionError> {
    admission
        .context
        .check()
        .map_err(|error| failed(&mut ended, error))?;
    let runtime = state
        .operations_runtime()
        .map_err(|_| failed(&mut ended, ConnectionError::Application))?
        .clone();
    let shared = |admission: &ConnectionAdmission| Shared {
        runtime: runtime.clone(),
        envelope: socket.envelope.clone(),
        memory: admission.memory().clone(),
        reply_bytes: socket.policy.max_message_bytes,
        long_bytes: socket.long().1,
        max_id_bytes: socket.max_id_bytes,
    };
    let mut first = None;
    if let Some(sign_in) = socket.sign_in.as_ref().filter(|_| place.is_some()) {
        let shared = shared(&admission);
        let context = &admission.context;
        let identified = tokio::select! {
            biased;
            _ = context.cancellation.cancelled() => Err(context.cancellation_error()),
            _ = runtime.control.forced_waiter() => Err(ConnectionError::Cancelled),
            // No work was accepted yet that a drain would have to wait for.
            _ = admission.drain.cancelled() => Err(ConnectionError::Cancelled),
            _ = task.cancelled() => Err(ConnectionError::Cancelled),
            identified = Box::pin(sign_in.identify(&mut wire, &shared, &admission)) => identified,
        };
        match identified {
            Ok((identified, message)) => {
                admission = identified;
                wire.unseal(admission.memory().clone());
                first = Some(message);
            }
            Err(error) => {
                if let Some(ended) = &mut ended {
                    ended.by = ended_by(&wire, Err(error), None);
                }
                context.fail(error);
                let gone = error == ConnectionError::Closed;
                close_socket(&mut wire, Some(error), None, gone, &socket.policy, None).await;
                return Err(error);
            }
        }
    }
    drop(place);
    let context = admission.context.clone();
    if let Some(ended) = &mut ended {
        ended.connection = context.clone();
    }
    let (session, rule) = match &socket.session {
        Some((open, rule)) => {
            let session = catch_unwind(AssertUnwindSafe(|| open(&context)))
                .map_err(|_| failed(&mut ended, ConnectionError::Application))?;
            (Some(session), Some(rule.clone()))
        }
        None => (None, None),
    };
    if let Some(ended) = &mut ended {
        ended.session.clone_from(&session);
    }
    let now = Instant::now();
    let drain = admission.drain.clone();
    let subscriptions = Subscriptions::new(
        &runtime,
        socket.max_subscriptions(),
        socket.policy.max_message_bytes,
        socket.format == "json",
    );
    let mut origin = subscriptions.origin();
    origin.session = session;
    origin.connection = Some(context.clone());
    let mut driver = Driver {
        shared: Arc::new(shared(&admission)),
        socket: socket.clone(),
        signed_in: false,
        opening: None,
        origin,
        rule,
        wire,
        state,
        calls: JoinSet::new(),
        running: HashMap::new(),
        lanes: HashMap::new(),
        refusals: VecDeque::new(),
        ready: VecDeque::new(),
        long: VecDeque::new(),
        subscriptions,
        relay: socket.relay.as_ref().and_then(|route| {
            let max_bytes = socket.policy.max_message_bytes.max(socket.long().1);
            Relaying::new(route, &runtime, &socket.envelope, max_bytes).map(Box::new)
        }),
        relayed_long: None,
        greetings: 0,
        farewell: None,
        leaving: None,
        answer_due: None,
        shares: Shares::default(),
        peer_closed: false,
        unflushed: false,
        waited: false,
        blocked: None,
        fragments: 0,
        active: now,
        next_ping: now + admission.policy.heartbeat_interval,
        ping: 0,
        heartbeat: 0,
        pong: PongDeadline::new(admission.policy.heartbeat_timeout, admission.policy.pace()),
        window: socket
            .max_in_flight
            .map(|bytes| Window::new(bytes, admission.policy.pace())),
        held_back: false,
        stalled: None,
        reads_on: false,
        ending: Ending::Open,
        stop: Box::pin({
            let task = task.clone();
            async move {
                tokio::select! {
                    _ = drain.cancelled() => {},
                    _ = task.cancelled() => {},
                }
            }
        }),
        task,
        admission,
    };
    let mut started = Ok(());
    if let Some(First { text, charge }) = first {
        driver.opening = Some(Opening::Running);
        // It calls a registered operation, for which nobody has to be woken.
        started = driver.receive(&mut Context::from_waker(Waker::noop()), text, charge);
        driver.signed_in = true;
        if driver.running.is_empty()
            && driver.opening == Some(Opening::Running)
            && driver.opened(Some(ConnectionError::Unauthorized))
        {
            driver.refusals.clear();
        }
    }
    let result = {
        let timer = tokio::time::sleep_until(now);
        tokio::pin!(timer);
        tokio::select! {
            biased;
            error = std::future::ready(started), if started.is_err() => error,
            _ = context.cancellation.cancelled() => Err(context.cancellation_error()),
            _ = runtime.control.forced_waiter() => Err(ConnectionError::Cancelled),
            result = std::future::poll_fn(|cx| driver.poll(cx, timer.as_mut())) => result,
        }
    };
    // A call asked for this end. Whatever else came in between, such as a client
    // that does not take the reply, does not change what the end means.
    let result = result.map_err(|error| match context.leaving() {
        Some(reason) if !matches!(error, ConnectionError::Revoked { .. }) => reason,
        _ => error,
    });
    // The last reply may still be on its way, and is lost when the socket is
    // dropped too soon. Whoever did not even take it from here gets no such time.
    let until = driver.leaving.filter(|_| driver.has_said_all());
    if let Some(ended) = &mut ended {
        ended.by = ended_by(&driver.wire, result, driver.farewell.as_ref());
    }
    let task = driver.task.clone();
    context.forget_task();
    // From here on every call sees its cancellation, before the peer is
    // awaited. Joining them keeps the connection's lease until none is left.
    match result {
        Err(error) => {
            context.fail(error);
        }
        Ok(()) => context.cancel(),
    }
    let Driver {
        mut wire,
        mut calls,
        peer_closed,
        long,
        ready,
        subscriptions,
        relay,
        running,
        farewell,
        ..
    } = driver;
    for relayed in running.values().filter_map(|it| it.relayed.as_ref()) {
        relayed.disconnect();
    }
    if let Some(mut relay) = relay {
        relay.end();
    }
    // Nothing follows any more, so its feeds need not wait for the close.
    drop((long, ready, subscriptions, running));
    if let Some(ended) = ended.as_mut().filter(|it| it.by == EndedBy::Lost) {
        // Nothing can be written, but its Close may have arrived behind what was
        // not read. With the line down this ends at once.
        Box::pin(wire.look_for_close()).await;
        if let Some(reason) = &wire.farewell {
            ended.by = EndedBy::Client(reason.clone());
        }
    }
    let close = close_socket(
        &mut wire,
        result.as_ref().err().copied(),
        farewell,
        peer_closed,
        &socket.policy,
        until,
    );
    let close = async {
        tokio::select! {
            _ = close => {}
            // A shutdown waits no longer for this client than for any other.
            _ = async {
                task.cancelled().await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            } => {}
        }
    };
    tokio::join!(close, async { while calls.join_next().await.is_some() {} });
    result
}

#[derive(Clone, Copy, PartialEq)]
enum Ending {
    Open,
    /// The application drains: running calls finish, new ones are refused.
    Draining,
    /// Its drain is over: only what is already written out may still leave.
    Flushing(Instant),
}

/// A call whose reply has not been handed to the socket completely.
struct Running {
    cancellation: CancellationToken,
    /// The application's relay answers it.
    relayed: Option<Arc<Relayed>>,
    /// It is the operation of [`SignIn`]: the relay sends nothing before its reply.
    greets: bool,
}

/// Replies, events, the pieces of long replies and a relay's messages share the connection by
/// bytes: whoever has been sent least goes next, so none of them can keep the
/// others waiting, whatever its number or size.
#[derive(Default)]
struct Shares {
    sent: [u64; 4],
    last: usize,
}

const REPLIES: usize = 0;
const EVENTS: usize = 1;
const PARTS: usize = 2;
const RELAYED: usize = 3;

impl Shares {
    fn next(&mut self, waiting: [bool; 4]) -> Option<usize> {
        let next = (0..4)
            .filter(|kind| waiting[*kind])
            .min_by_key(|kind| self.sent[*kind])?;
        // Having had nothing to send earns no credit for later.
        let now = self.sent[next];
        for (sent, waits) in self.sent.iter_mut().zip(waiting) {
            if !waits {
                *sent = now.max(*sent);
            }
        }
        Some(next)
    }

    fn sent(&mut self, kind: usize, bytes: usize) {
        self.sent[kind] += bytes as u64;
        self.last = kind;
    }

    /// The last message was so much shorter on the network.
    fn saved(&mut self, bytes: usize) {
        self.sent[self.last] = self.sent[self.last].saturating_sub(bytes as u64);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Opening {
    Running,
    /// Its reply leaves, then the connection ends for this reason.
    Failed(ConnectionError),
}

/// Every connection has one, so what only some of them need is boxed.
struct Driver {
    shared: Arc<Shared>,
    socket: Arc<OperationSocket>,
    /// By a first message; who is calling is settled.
    signed_in: bool,
    /// Until that call has succeeded nothing further is read.
    opening: Option<Opening>,
    origin: CallOrigin,
    rule: Option<Rule>,
    wire: Wire,
    state: AppState,
    admission: ConnectionAdmission,
    task: CancellationToken,
    calls: JoinSet<Finished>,
    running: HashMap<Arc<str>, Running>,
    /// One lock for each name of `Operation::in_order` used here.
    lanes: HashMap<Arc<str>, Arc<Mutex<()>>>,
    refusals: VecDeque<Written>,
    /// Short replies: the next one, or all up to the last.
    ready: VecDeque<Finished>,
    long: VecDeque<LongReply>,
    subscriptions: Subscriptions,
    relay: Option<Box<Relaying>>,
    /// A long answer of the relay. Its next message waits for the end of it.
    relayed_long: Option<LongReply>,
    /// Calls that sign in and whose reply has not left.
    greetings: usize,
    /// The relay ends the connection.
    farewell: Option<CloseReason>,
    /// A call that asked for the end has finished. Its reply is the last, and
    /// this is when the connection ends without the client having taken it.
    leaving: Option<Instant>,
    /// When such a call of the relay is answered, and the connection has to have
    /// the answer.
    answer_due: Option<Instant>,
    shares: Shares,
    peer_closed: bool,
    unflushed: bool,
    /// The running calls already had a turn to add their replies.
    waited: bool,
    blocked: Option<Blocked>,
    /// Of the wire, when it was last blocked.
    fragments: u64,
    active: Instant,
    next_ping: Instant,
    /// The number of the last ping, whatever it was for.
    ping: u64,
    /// That of the last one which `pong` waits for.
    heartbeat: u64,
    pong: PongDeadline,
    window: Option<Window>,
    /// The window kept something from being sent in this turn.
    held_back: bool,
    /// Since when nothing is read because of calls the relay is not ready for,
    /// while the window is full and the confirmation may be among the unread, and
    /// how much was confirmed then. A client that confirms no more than that gets
    /// this time once.
    stalled: Option<(Instant, u64)>,
    /// That took too long. Reading goes on, and the relay's new calls are refused.
    reads_on: bool,
    ending: Ending,
    stop: Pin<Box<dyn Future<Output = ()> + Send>>,
}

/// The client has not taken what was written.
#[derive(Clone, Copy)]
struct Blocked {
    since: Instant,
    /// When a message that leaves in fragments last moved, and how far it was.
    moved: Instant,
    fragments: u64,
}

impl Driver {
    fn poll(
        &mut self,
        cx: &mut Context<'_>,
        mut timer: Pin<&mut Sleep>,
    ) -> Poll<Result<(), ConnectionError>> {
        self.wire.begin_turn();
        // Before looking for events: one published from here on wakes the task.
        self.subscriptions.register(cx.waker());
        if let Some(relay) = &self.relay {
            relay.register(cx);
        }
        loop {
            self.poll_stop(cx)?;
            self.end_relayed()?;
            let mut turns = 0;
            loop {
                let wrote = self.write_some(cx)?;
                let read = self.hand_over(cx)? | self.read_some(cx)?;
                if self.peer_closed {
                    return Poll::Ready(Ok(()));
                }
                if !wrote && !read {
                    if self.held_back && self.wire.is_waiting() {
                        // It began to wait just now, for what is held back.
                        continue;
                    }
                    break;
                }
                turns += 1;
                if turns == TURN {
                    cx.waker().wake_by_ref();
                    break;
                }
            }
            // No call of this message will start, but the last reply may wait for
            // memory behind it.
            if self.leaving.is_none()
                && self.wire.is_waiting()
                && self.admission.context.poll_leaving(cx)
            {
                self.wire.ignore_messages();
            }
            // One write to the network costs more than several short calls. Let
            // tasks that are ready run once, then send what they finished.
            if self.unflushed && !self.waited && self.blocked.is_none() && !self.calls.is_empty() {
                self.waited = true;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            self.waited = false;
            let stuck = self.blocked.is_some();
            self.flush(cx)?;
            if stuck && self.blocked.is_none() {
                // Nothing was asked for its next message while it was stuck.
                continue;
            }
            if self.farewell.is_some() && !self.unflushed {
                return Poll::Ready(Err(ConnectionError::Closed));
            }
            if self.leaving.is_some() && self.has_said_all() {
                return Poll::Ready(Err(self.leaving_reason()));
            }
            if self.ending != Ending::Open && self.is_settled() {
                return Poll::Ready(Err(match self.opening {
                    Some(Opening::Failed(reason)) => reason,
                    _ => ConnectionError::Cancelled,
                }));
            }
            let now = Instant::now();
            let next = self.next_deadline(now)?;
            // Deadlines mostly move later; the timer then fires early once and
            // is set again, instead of being reset for every message.
            if timer.is_elapsed() || next < timer.deadline() {
                timer.as_mut().reset(next);
            }
            ready!(timer.as_mut().poll(cx));
        }
    }

    fn poll_stop(&mut self, cx: &mut Context<'_>) -> Result<(), ConnectionError> {
        while !matches!(self.ending, Ending::Flushing(_)) && self.stop.as_mut().poll(cx).is_ready()
        {
            let first = self.ending == Ending::Open;
            let task = self.task.clone();
            if task.is_cancelled() {
                self.ending = self.flushing();
            } else {
                self.ending = Ending::Draining;
                self.stop = Box::pin(async move { task.cancelled().await });
            }
            let ended =
                self.subscribed(|subscriptions, envelope| subscriptions.shut_down(&**envelope))?;
            self.say(ended.into_iter().map(Written::small));
            self.refuse_parked()?;
            if let Some(relay) = self.relay.as_mut().filter(|_| first) {
                relay.draining()?;
            }
        }
        // Others may never stop talking to this client.
        if self.ending == Ending::Draining && self.running.is_empty() && self.relay_is_open() {
            self.ending = self.flushing();
        }
        Ok(())
    }

    fn relay_is_open(&self) -> bool {
        self.relay.as_deref().is_some_and(Relaying::is_open)
    }

    // Every connection with a relay has one, whether it was called or not.
    fn open_relay(&mut self) -> Result<(), ConnectionError> {
        if let Some(relay) = &mut self.relay {
            let start = RelayStart {
                connection: &self.admission.context,
                state: &self.state,
                session: self.origin.session.as_deref(),
            };
            relay.open(&start, self.ending != Ending::Open)?;
        }
        Ok(())
    }

    /// Answer the relayed calls that will get no answer any more.
    fn end_relayed(&mut self) -> Result<(), ConnectionError> {
        let Some(relay) = &mut self.relay else {
            return Ok(());
        };
        let lost = relay.take_lost();
        let now = relay.due.map(|_| Instant::now());
        let mut overdue = Vec::new();
        if relay.due <= now && now.is_some() {
            let open = |it: &&Arc<Relayed>| it.is_open();
            let calls = || self.running.values().filter_map(|it| it.relayed.as_ref());
            overdue.extend(
                calls()
                    .filter(open)
                    .filter(|call| Some(call.deadline()) <= now)
                    .cloned(),
            );
            relay.due = calls()
                .filter(open)
                .map(|call| call.deadline())
                .filter(|deadline| Some(*deadline) > now)
                .min();
        }
        for (key, id) in lost {
            let call = self.running.get(&id).and_then(|it| it.relayed.as_ref());
            if call.is_some_and(|call| call.key == key) {
                tracing::error!("operation_relay_lost_an_answer");
                self.dismiss(&id, ApiError::internal())?;
            }
        }
        for call in overdue {
            if let Some(error) = call.expire() {
                self.dismiss(&call.id, error)?;
                if let Some(relay) = &mut self.relay {
                    if relay.withdraw(call.key).is_none() {
                        relay.stopped(call.key, Stopped::Deadline)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Give the relay the calls that wait until it is ready.
    fn hand_over(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        let Some(relay) = self.relay.as_mut().filter(|relay| relay.has_parked()) else {
            return Ok(false);
        };
        if self.farewell.is_some() {
            return Ok(false);
        }
        if self.admission.context.is_ended() {
            return Err(self.admission.context.cancellation_error());
        }
        if self.admission.context.poll_leaving(cx) {
            self.refuse_parked()?;
            return Ok(true);
        }
        relay.hand_over(cx)
    }

    /// The connection is about to end: what the relay has not got is not started.
    fn refuse_parked(&mut self) -> Result<(), ConnectionError> {
        while let Some(parked) = self.relay.as_deref_mut().and_then(Relaying::next_parked) {
            self.give_up(parked, ending())?;
        }
        Ok(())
    }

    fn give_up(&mut self, parked: Parked, error: ApiError) -> Result<(), ConnectionError> {
        let id = parked.give_up(&error);
        self.dismiss(&id, error)
    }

    /// End a relayed call with an error of the framework.
    fn dismiss(&mut self, id: &str, error: ApiError) -> Result<(), ConnectionError> {
        let Some((_, running)) = self.forget(id) else {
            return Ok(());
        };
        running.cancellation.cancel();
        let error = self.shared.runtime.present(error);
        let name = running.relayed.as_ref().map_or("", |call| call.name());
        let ends = running
            .relayed
            .as_ref()
            .is_some_and(|it| it.ends_connection());
        if !ends || self.leaving.is_some() {
            return self.refuse(id, name, &error);
        }
        // Behind the replies that are ready, as the last one.
        let reply = self.shared.error(id, name, &error);
        self.leave(reply.as_ref().map_or(0, |it| it.text.plain.len()))?;
        self.ready.push_back(Finished {
            id: id.into(),
            failed: Some(ConnectionError::Application),
            reply,
            follow: None,
            ends,
        });
        Ok(())
    }

    /// Errors and ends of streams. They go first, but not after the last reply.
    fn say(&mut self, messages: impl IntoIterator<Item = Written>) {
        if self.leaving.is_none() {
            self.refusals.extend(messages);
        }
    }

    /// A call wants the connection to end after its reply.
    fn is_asked(&self) -> bool {
        self.admission.context.leaving().is_some()
    }

    /// The reply with these bytes is the last one. Long replies that are leaving
    /// are given up; what is short and ready goes before it.
    fn leave(&mut self, bytes: usize) -> Result<(), ConnectionError> {
        if self.leaving.is_none() {
            self.refuse_parked()?;
            self.long.clear();
            self.relayed_long = None;
            self.answer_due = None;
            // A message that waits for memory would end the connection too soon.
            self.wire.ignore_messages();
            let ready = self.ready.iter().filter_map(|it| it.reply.as_ref());
            let bytes = bytes + ready.map(|it| it.text.plain.len()).sum::<usize>();
            self.leaving = Some(self.time_to_take(bytes));
        }
        Ok(())
    }

    /// When a slow client must have taken these bytes and all before them.
    fn time_to_take(&self, bytes: usize) -> Instant {
        let policy = &self.admission.policy;
        // With a window it may take as long as any confirmation, and what is not
        // confirmed is known.
        let (ahead, patience) = match &self.window {
            Some(window) => (
                window.ahead(),
                policy.send_timeout.max(policy.heartbeat_timeout),
            ),
            None => (self.pong.ahead(), policy.send_timeout),
        };
        policy
            .pace()
            .deadline(Instant::now(), bytes as u64 + ahead, patience)
    }

    /// An answer that ends the connection may be stuck in the relay, which is
    /// asked for nothing while the client confirms nothing. A message that is being
    /// written has a deadline of its own, which knows how far it is.
    fn watch_answer(&mut self) {
        let mut relayed = self.running.values().filter_map(|it| it.relayed.as_ref());
        if self.leaving.is_some()
            || self.blocked.is_some()
            || !self.is_asked()
            || !relayed.any(|call| !call.is_open() && call.asks_for_end())
        {
            self.answer_due = None;
        } else if self.answer_due.is_none() {
            self.answer_due = Some(self.time_to_take(0));
        }
    }

    fn has_said_all(&self) -> bool {
        self.refusals.is_empty()
            && self.ready.is_empty()
            && self.long.is_empty()
            && self.relayed_long.is_none()
            && !self.unflushed
    }

    fn leaving_reason(&self) -> ConnectionError {
        let reason = self.admission.context.leaving();
        reason.unwrap_or(ConnectionError::Closed)
    }

    // Writing events and their end may run the application's envelope.
    fn subscribed<T>(
        &mut self,
        work: impl FnOnce(&mut Subscriptions, &Arc<dyn Envelope>) -> Result<T, FrameError>,
    ) -> Result<T, ConnectionError> {
        let (subscriptions, envelope) = (&mut self.subscriptions, &self.shared.envelope);
        match catch_unwind(AssertUnwindSafe(|| work(subscriptions, envelope))) {
            Ok(Ok(value)) => Ok(value),
            _ => Err(ConnectionError::Application),
        }
    }

    /// The whole reply is written: its id is free again, or belongs to the
    /// events that follow.
    fn replied(&mut self, id: &str, follow: Option<Subscribed>) -> Result<(), ConnectionError> {
        let running = self.forget(id);
        let (Some((id, Running { cancellation, .. })), Some(follow)) = (running, follow) else {
            return Ok(());
        };
        let draining = self.ending != Ending::Open;
        let ended = self.subscribed(|subscriptions, envelope| {
            let cancelled = cancellation.is_cancelled();
            subscriptions.start(id, follow, cancelled, draining, &**envelope)
        })?;
        self.say(ended.map(Written::small));
        Ok(())
    }

    /// Nothing more is sent for this call.
    fn forget(&mut self, id: &str) -> Option<(Arc<str>, Running)> {
        let forgotten = self.running.remove_entry(id);
        if forgotten.as_ref().is_some_and(|(_, it)| it.greets) {
            self.greetings -= 1;
        }
        forgotten
    }

    fn is_settled(&self) -> bool {
        self.calls.is_empty()
            && self.refusals.is_empty()
            && self.ready.is_empty()
            && self.long.is_empty()
            && self.subscriptions.is_empty()
            && self.running.is_empty()
            && self
                .relay
                .as_ref()
                .is_none_or(|relay| relay.idle || !relay.is_open())
            && !self.unflushed
    }

    // Fails when a deadline has passed, otherwise says when to look again.
    fn next_deadline(&mut self, now: Instant) -> Result<Instant, ConnectionError> {
        self.watch_answer();
        let policy = &self.admission.policy;
        let mut again = None;
        let confirmed = self.window.as_ref().map_or(0, Window::confirmed);
        let crowded = self.is_crowded();
        self.stalled = match self.stalled.filter(|_| self.is_full()) {
            // Reading that goes on is not stopped again by what it finds.
            Some(stalled) if stalled.1 == confirmed || (crowded && self.reads_on) => Some(stalled),
            _ => (crowded && self.is_full()).then_some((now, confirmed)),
        };
        match self.stalled.map(|(since, _)| since + policy.send_timeout) {
            None => self.reads_on = false,
            Some(due) if !self.reads_on => {
                self.reads_on = due <= now;
                again = Some(due);
            }
            Some(_) => {}
        }
        // Following a quiet stream is not idling; the pings find a lost peer.
        // Neither is sending a large message.
        let receiving = self.wire.is_receiving();
        if receiving
            || !self.running.is_empty()
            || !self.subscriptions.is_empty()
            || self.relay_is_open()
        {
            self.active = now;
        }
        if receiving || !self.reads() {
            // The pong is behind that message, or not read yet.
            self.pong.alive(now);
            if let Some(window) = &mut self.window {
                window.wait(now);
            }
        }
        let mut next = self.admission.context.deadline;
        let mut limit = |deadline: Option<Instant>, error: ConnectionError| match deadline {
            Some(deadline) if deadline <= now => Err(error),
            Some(deadline) => {
                next = next.min(deadline);
                Ok(())
            }
            None => Ok(()),
        };
        limit(
            Some(self.admission.context.deadline),
            ConnectionError::Expired,
        )?;
        if let Ending::Flushing(deadline) = self.ending {
            limit(Some(deadline), ConnectionError::Cancelled)?;
        }
        limit(
            self.leaving.or(self.answer_due),
            ConnectionError::Backpressure,
        )?;
        // The last reply has one deadline for everything.
        if self.leaving.is_none() {
            limit(
                self.blocked.map(|blocked| {
                    let sent = self.wire.fragments - blocked.fragments;
                    // Short messages may wait in the buffer before the first frame.
                    let bytes = WRITE_BUFFER_BYTES + FRAME_BYTES;
                    let patience = policy.pace().patience(policy.send_timeout, bytes);
                    (blocked.moved + patience).min(policy.pace().deadline(
                        blocked.since,
                        sent * FRAME_BYTES as u64,
                        patience,
                    ))
                }),
                ConnectionError::Backpressure,
            )?;
            // Behind much data a pong has the time that data needs.
            let window = self.window.as_ref();
            let confirmed = window.and_then(|window| window.deadline(policy.heartbeat_timeout));
            limit(confirmed, ConnectionError::Backpressure)?;
            if confirmed.is_none() {
                limit(self.pong.get(), ConnectionError::HeartbeatTimeout)?;
            }
            limit(
                Some(self.active + policy.idle_timeout),
                ConnectionError::IdleTimeout,
            )?;
        }
        for due in [again, self.relay.as_ref().and_then(|relay| relay.due)] {
            next = due.map_or(next, |due| next.min(due));
        }
        // A ping that is due but finds the socket blocked is bounded by the
        // send timeout above; the flush wakes this task.
        if self.pong.get().is_none() && self.next_ping > now {
            next = next.min(self.next_ping);
        }
        Ok(next)
    }

    fn write_some(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        // While an earlier write is stuck nothing is added behind it, so the
        // send timeout measures one bounded write, not an endless stream.
        if let Some(relay) = &mut self.relay {
            relay.idle = false;
        }
        self.held_back = false;
        if self.blocked.is_some() {
            self.flush(cx)?;
            if self.blocked.is_some() {
                return Ok(false);
            }
        }
        let mut wrote = false;
        for _ in 0..TURN {
            match Pin::new(&mut self.wire).poll_ready(cx) {
                Poll::Ready(result) => result?,
                Poll::Pending => {
                    self.block();
                    break;
                }
            }
            self.count_saved();
            let Some((message, charge)) = self.next_message(cx)? else {
                break;
            };
            self.check_open()?;
            match message {
                Post::Ping(ping) => self.wire.start_charged(ping, charge)?,
                Post::Text(text) => self.wire.start_text(text, charge)?,
            }
            self.unflushed = true;
            wrote = true;
        }
        Ok(wrote)
    }

    fn flush(&mut self, cx: &mut Context<'_>) -> Result<(), ConnectionError> {
        if self.unflushed || self.blocked.is_some() {
            match Pin::new(&mut self.wire).poll_flush(cx) {
                Poll::Ready(result) => {
                    result?;
                    self.unflushed = false;
                    self.blocked = None;
                }
                Poll::Pending => self.block(),
            }
        }
        Ok(())
    }

    fn block(&mut self) {
        let fragments = self.wire.fragments;
        let now = Instant::now();
        let blocked = self.blocked.get_or_insert(Blocked {
            since: now,
            moved: now,
            fragments,
        });
        if fragments != self.fragments {
            self.fragments = fragments;
            blocked.moved = now;
        }
    }

    fn next_message(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Result<Option<(Post, Option<Charge>)>, ConnectionError> {
        if self.pong.get().is_none() && Instant::now() >= self.next_ping {
            self.pong.pinged(Instant::now());
            let ping = self.new_ping();
            self.heartbeat = self.ping;
            return Ok(Some((ping, None)));
        }
        if self.window.as_ref().is_some_and(Window::wants_ping) {
            return Ok(Some((self.new_ping(), None)));
        }
        if self.farewell.is_some() {
            return Ok(None);
        }
        let refusal = self.next_refusal()?;
        if refusal.is_some() {
            return Ok(refusal);
        }
        // Refusals went first: they stop the reading, and so the confirmations.
        // So does a message that waits for memory, which finished replies hold.
        let full = self.is_full();
        if full && !self.wire.is_waiting() {
            self.held_back = true;
            if self.admission.context.poll_leaving(cx) {
                // The time for the last reply begins when its call has finished.
                self.collect(cx)?;
                return self.next_refusal();
            }
            return Ok(None);
        }
        self.collect(cx)?;
        let goes_on = !full && self.leaving.is_none();
        let relayed =
            (!full && self.relayed_long.is_some()) || (goes_on && self.relay_has_next(cx)?);
        // The last reply may have come just now. What it ends is told before it.
        let refusal = self.next_refusal()?;
        if refusal.is_some() {
            return Ok(refusal);
        }
        // The last reply may be a long one or the relay's. Those that are ready
        // go before it. Asked for only now: the relay's answer may be new.
        let alone = self.ready.is_empty() || !self.is_asked();
        let mut waiting = [
            !self.ready.is_empty(),
            goes_on && self.subscriptions.has_news(),
            !self.long.is_empty() && alone,
            relayed && alone,
        ];
        while let Some(kind) = self.shares.next(waiting) {
            let (text, charge) = match kind {
                REPLIES => {
                    let ready = self.ready.pop_front().expect("a waiting reply");
                    self.replied(&ready.id, ready.follow)?;
                    let reply = ready.reply.ok_or(ConnectionError::Application)?;
                    (reply.text, reply.charge)
                }
                PARTS => {
                    let reply = self.long.pop_front().expect("a waiting long reply");
                    let (part, rest) = self.next_part(reply)?;
                    // Long replies take turns, so a short one of them is not
                    // held up either.
                    self.long.extend(rest);
                    (part.text, part.charge)
                }
                RELAYED => match self.next_relayed()? {
                    Some(text) => (text, None),
                    None if self.farewell.is_some() => return Ok(None),
                    None => {
                        let next = self.relay_has_next(cx)?;
                        let refusal = self.next_refusal()?;
                        if refusal.is_some() {
                            return Ok(refusal);
                        }
                        waiting[RELAYED] = next && (self.ready.is_empty() || !self.is_asked());
                        continue;
                    }
                },
                _ => {
                    let limit = self.admission.policy.max_message_bytes;
                    let min = self.wire.min_packed();
                    match self.subscribed(|subscriptions, envelope| {
                        subscriptions.next(envelope, limit, min)
                    })? {
                        // The feed owns the memory of its events.
                        Some(Step::Text(text)) => (text, None),
                        Some(Step::Close) => return Err(ConnectionError::Backpressure),
                        None => {
                            waiting[EVENTS] = false;
                            continue;
                        }
                    }
                }
            };
            self.shares.sent(kind, text.plain.len());
            return Ok(Some((self.sent(text), charge)));
        }
        Ok(None)
    }

    fn next_refusal(&mut self) -> Result<Option<(Post, Option<Charge>)>, ConnectionError> {
        if self.is_asked() {
            self.refuse_parked()?;
        }
        let refusal = self.refusals.pop_front();
        Ok(refusal.map(|Written { text, charge }| (self.sent(text), charge)))
    }

    fn relay_has_next(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        // Whoever signs in gets the answer to that before anything else.
        if self.relay.is_none() || self.opening.is_some() || self.greetings > 0 {
            return Ok(false);
        }
        self.open_relay()?;
        match &mut self.relay {
            Some(relay) => relay.has_next(cx),
            None => Ok(false),
        }
    }

    fn next_relayed(&mut self) -> Result<Option<Text>, ConnectionError> {
        let mut reply = self.relayed_long.take();
        // It moves; the answer behind it has its time from here.
        self.answer_due = None;
        if reply.is_none() {
            let item = self.relay.as_deref_mut().and_then(Relaying::next);
            match item {
                Some(Item::Message(EncodedText(text))) => return Ok(Some(text)),
                // It may have been held while the call ended.
                Some(Item::Of(call, EncodedText(text))) => {
                    return Ok((!call.is_over()).then_some(text))
                }
                Some(Item::Answer(answer)) => {
                    let call = answer.call().clone();
                    let id = call.id.clone();
                    let text = answer.take().ok_or(ConnectionError::Application)?;
                    if call.ends_connection() {
                        self.leave(text.plain.len())?;
                    }
                    if text.plain.len() <= PART_BYTES {
                        self.replied(&id, None)?;
                        return Ok(Some(text));
                    }
                    reply = Some(LongReply {
                        id,
                        text,
                        sent: 0,
                        follow: None,
                        charge: None,
                    });
                }
                Some(Item::Close(reason)) => self.farewell = Some(reason),
                None => {}
            }
        }
        let Some(reply) = reply else {
            return Ok(None);
        };
        let (part, rest) = self.next_part(reply)?;
        self.relayed_long = rest;
        Ok(Some(part.text))
    }

    // Takes finished calls until a short reply is ready, or up to the last one.
    fn collect(&mut self, cx: &mut Context<'_>) -> Result<(), ConnectionError> {
        while self.leaving.is_none() && (self.ready.is_empty() || self.is_asked()) {
            let Poll::Ready(Some(finished)) = self.calls.poll_join_next(cx) else {
                break;
            };
            // Every panic of a function is a reply already. This is one in the
            // envelope or an abort: the client would wait for ever.
            let mut finished = finished.map_err(|_| ConnectionError::Application)?;
            if finished.ends {
                self.leave(finished.reply.as_ref().map_or(0, |it| it.text.plain.len()))?;
                finished.follow = None;
            }
            if self.opening == Some(Opening::Running) && self.opened(finished.failed) {
                self.forget(&finished.id);
                break;
            }
            match finished.reply {
                None => return Err(ConnectionError::Application),
                Some(reply) if reply.text.plain.len() > PART_BYTES => {
                    self.long.push_back(LongReply {
                        id: finished.id,
                        text: reply.text,
                        sent: 0,
                        follow: finished.follow,
                        charge: reply.charge,
                    })
                }
                Some(_) => self.ready.push_back(finished),
            }
        }
        Ok(())
    }

    /// The next piece, and the reply again when more of it is left.
    fn next_part(
        &mut self,
        mut reply: LongReply,
    ) -> Result<(Written, Option<LongReply>), ConnectionError> {
        let rest = &reply.text.plain.as_str()[reply.sent..];
        let mut end = rest.len().min(PART_BYTES);
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let last = end == rest.len();
        // An envelope may escape every byte of the id.
        let header = 256 + 6 * self.shared.max_id_bytes;
        let mut frame = Frame::bounded(PART_BYTES + header);
        let envelope = &self.shared.envelope;
        let written = catch_unwind(AssertUnwindSafe(|| {
            envelope.part(&reply.id, &rest[..end], last, &mut frame)
        }));
        match written {
            Ok(Ok(true)) => {
                reply.sent += end;
                let written = Written::new(frame).ok_or(ConnectionError::Application)?;
                let written = written.compressed(reply.text.may_be_packed());
                if !last {
                    return Ok((written, Some(reply)));
                }
                self.replied(&reply.id, reply.follow)?;
                Ok((written, None))
            }
            Ok(Ok(false)) => {
                self.replied(&reply.id, reply.follow)?;
                let written = Written {
                    text: reply.text,
                    charge: reply.charge,
                };
                Ok((written, None))
            }
            _ => Err(ConnectionError::Application),
        }
    }

    /// The call that signs in has ended. Whether nothing is said about it.
    fn opened(&mut self, failed: Option<ConnectionError>) -> bool {
        self.opening = failed.map(Opening::Failed);
        let Some(reason) = failed else {
            return false;
        };
        if !matches!(self.ending, Ending::Flushing(_)) {
            self.ending = self.flushing();
        }
        let sign_in = self.socket.sign_in.as_ref();
        sign_in.is_some_and(|it| it.is_silent(reason))
    }

    fn flushing(&self) -> Ending {
        let patience = self.admission.policy.send_timeout;
        Ending::Flushing(Instant::now() + patience.min(Duration::from_secs(1)))
    }

    fn new_ping(&mut self) -> Post {
        self.ping += 1;
        if let Some(window) = &mut self.window {
            window.pinged(self.ping);
        }
        Post::Ping(Message::Ping(self.ping.to_be_bytes().to_vec().into()))
    }

    // Only application messages count as activity: the server's own pings must
    // not keep an idle connection open for ever.
    fn sent(&mut self, text: Text) -> Post {
        self.active = Instant::now();
        let bytes = text.plain.len();
        self.pong.sent(bytes);
        if let Some(window) = &mut self.window {
            window.sent(bytes);
        }
        if let Some(metrics) = &self.admission.metrics {
            metrics.sent.start().finish(OperationOutcome::Success);
        }
        Post::Text(text)
    }

    /// How short a compressed message is comes out while it is sent. Until then
    /// it counts in full; from the next one on, with what it took.
    fn count_saved(&mut self) {
        let bytes = self.wire.take_saved();
        if bytes > 0 {
            self.pong.saved(bytes);
            self.shares.saved(bytes);
            if let Some(window) = &mut self.window {
                window.saved(bytes);
            }
        }
    }

    fn reads(&self) -> bool {
        self.refusals.len() < MAX_REFUSALS
            && self.opening.is_none()
            && self.farewell.is_none()
            && (!self.is_crowded() || (self.reads_on && self.is_full()))
    }

    /// The relay is not ready for more calls than may wait here.
    fn is_crowded(&self) -> bool {
        self.relay.as_deref().is_some_and(Relaying::is_crowded)
    }

    fn is_full(&self) -> bool {
        self.window.as_ref().is_some_and(Window::is_full)
    }

    // Every message read counts as progress, or a run of pings would end the
    // turn with no one left to wake this task. Only text counts as activity.
    fn read_some(&mut self, cx: &mut Context<'_>) -> Result<bool, ConnectionError> {
        let mut read = false;
        for _ in 0..TURN {
            if !self.reads() {
                self.wire.pause();
                break;
            }
            let Poll::Ready(message) = self.wire.poll_message(cx) else {
                break;
            };
            read = true;
            let Some(message) = message else {
                self.peer_closed = true;
                break;
            };
            let Received {
                message,
                charge,
                arrived,
            } = message?;
            match message {
                Message::Text(text) => {
                    if let Some(metrics) = &self.admission.metrics {
                        metrics.received.start().finish(OperationOutcome::Success);
                    }
                    self.active = Instant::now();
                    self.pong.alive(self.active);
                    if let Some(window) = &mut self.window {
                        window.received(arrived, self.active);
                    }
                    self.receive(cx, text, charge)?;
                }
                Message::Binary(_) if self.leaving.is_some() => {}
                Message::Binary(_) => return Err(ConnectionError::InvalidMessage),
                // The native Pong is queued already and needs a flush.
                Message::Ping(_) => {
                    self.unflushed = true;
                    self.pong.alive(Instant::now());
                }
                Message::Pong(payload) => self.answered(&payload),
                Message::Close(_) => {
                    self.peer_closed = true;
                    break;
                }
                Message::Frame(_) => {}
            }
        }
        let discarded = self.wire.take_discarded();
        if discarded > 0 {
            // Nobody needs it, but it arrived, and a pong would be behind it.
            let now = Instant::now();
            self.pong.alive(now);
            if let Some(window) = &mut self.window {
                window.received(discarded, now);
            }
        }
        Ok(read)
    }

    fn answered(&mut self, payload: &[u8]) {
        let number = payload.try_into().map(u64::from_be_bytes);
        let Some(number) = number.ok().filter(|number| *number <= self.ping) else {
            return;
        };
        if let Some(window) = &mut self.window {
            window.answered(number);
        }
        if self.pong.get().is_some() {
            let now = Instant::now();
            if number >= self.heartbeat {
                self.pong.answered();
                self.next_ping = now + self.admission.policy.heartbeat_interval;
            } else {
                // An earlier one: the peer is alive and on its way there.
                self.pong.alive(now);
            }
        }
    }

    fn receive(
        &mut self,
        cx: &mut Context<'_>,
        message: Utf8Bytes,
        charge: Option<Arc<Charge>>,
    ) -> Result<(), ConnectionError> {
        self.check_open()?;
        if self.leaving.is_some() {
            // Nothing is answered any more; the end is what the client gets.
            return Ok(());
        }
        let envelope = self.shared.envelope.clone();
        let incoming = catch_unwind(AssertUnwindSafe(|| envelope.read(message.as_str())))
            .map_err(|_| ConnectionError::Application)?;
        match incoming {
            Ok(Incoming::Call {
                id,
                name,
                input,
                after,
            }) => {
                if !self.shared.is_id(&id) {
                    return self.notice(invalid("The id of the call is too long."));
                }
                if self.in_use(&id) {
                    // Answering under this id would look like the end of the
                    // call that is still running or followed.
                    return self.notice(ApiError::new(
                        StatusCode::CONFLICT,
                        "duplicate_id",
                        "A running call already uses this id.",
                    ));
                }
                let id: Arc<str> = id.as_ref().into();
                if message.len() > self.admission.policy.max_message_bytes {
                    let name = bounded_name(&name);
                    let error = self.shared.runtime.refuse(
                        name,
                        None,
                        self.admission.context.principal(),
                        ApiError::new(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "message_too_large",
                            "The message exceeds the configured limit.",
                        ),
                    );
                    return self.refuse(&id, name, &error);
                }
                match self.admit(&name) {
                    Ok((operation, lease)) if self.is_relayed(&operation) => {
                        self.open_relay()?;
                        let (call, cancellation) =
                            self.new_call(&name, &operation, &lease, self.origin.clone());
                        let Some(relay) = &mut self.relay else {
                            return Err(ConnectionError::Application);
                        };
                        let (relayed, call) =
                            relay.accept(id.clone(), call, lease, after.as_deref());
                        if relay.takes_next(cx)? {
                            relay.call(call, &input)?;
                        } else {
                            relay.park(call, part_of(&message, input, charge), message.len());
                        }
                        let running = Running {
                            cancellation,
                            relayed: Some(relayed),
                            greets: false,
                        };
                        self.running.insert(id, running);
                        Ok(())
                    }
                    Ok((operation, lease)) => {
                        let input = part_of(&message, input, charge);
                        self.start(id, &name, operation, lease, input, after.as_deref());
                        Ok(())
                    }
                    Err((reason, _))
                        if self.opening == Some(Opening::Running) && self.opened(Some(reason)) =>
                    {
                        Ok(())
                    }
                    Err((_, error)) => self.refuse(&id, &name, &error),
                }
            }
            Ok(Incoming::Cancel { id }) => self.cancel(&id),
            Ok(Incoming::Refused { id, error }) => {
                if self.in_use(&id) || !self.shared.is_id(&id) {
                    return self.notice(error);
                }
                let error = self.shared.runtime.present(error);
                self.refuse(&id, "", &error)
            }
            Ok(Incoming::Ignore) => Ok(()),
            Err(error) => self.notice(error),
        }
    }

    // Whoever ends the connection may publish or change something right after.
    // It must not reach the client only because this task was busy just then.
    fn check_open(&self) -> Result<(), ConnectionError> {
        let context = &self.admission.context;
        if context.is_ended() {
            return Err(context.cancellation_error());
        }
        Ok(())
    }

    fn in_use(&self, id: &str) -> bool {
        self.running.contains_key(id) || self.subscriptions.contains(id)
    }

    fn is_relayed(&self, operation: &Arc<OperationInfo>) -> bool {
        let relay = self.relay.as_deref();
        relay.is_some_and(|relay| Arc::ptr_eq(&relay.operation, operation))
    }

    /// An error comes with why the connection ends if this call was to sign in.
    fn admit(
        &self,
        name: &str,
    ) -> Result<(Arc<OperationInfo>, Arc<CallLease>), (ConnectionError, ApiError)> {
        let runtime = &self.shared.runtime;
        let principal = self.admission.context.principal();
        let relay = self.relay.as_deref();
        let refuse = |name, operation, error| {
            let reason = reason_of(&error);
            (reason, runtime.refuse(name, operation, principal, error))
        };
        let operation = runtime
            .find_or(name, relay.map(|relay| &relay.operation))
            .map_err(|error| refuse(bounded_name(name), None, error))?;
        if self.signed_in && self.greets(operation) {
            let error = ApiError::new(
                StatusCode::CONFLICT,
                "already_signed_in",
                "Who is calling is fixed for a connection; open a new one.",
            );
            return Err(refuse(name, Some(&**operation), error));
        }
        let admitted = self
            .admission
            .context
            .leaving()
            .map_or(Ok(()), |_| Err(ending()))
            .and_then(|()| operation.authorize(principal))
            .and_then(|()| match (&self.rule, &self.origin.session) {
                (Some(rule), Some(session)) => {
                    catch_unwind(AssertUnwindSafe(|| rule(&**session, name, operation)))
                        .unwrap_or_else(|panic| Err(super::panicked(panic)))
                }
                _ => Ok(()),
            })
            .and_then(|()| {
                #[cfg(feature = "live")]
                if operation.live && self.shared.envelope.live().is_none() {
                    return Err(super::events_mismatch(true));
                }
                let overdue = relay.map_or(0, Relaying::overdue);
                if self.running.len() + overdue >= self.admission.policy.queue_capacity
                    || (self.is_crowded() && self.is_relayed(operation))
                {
                    return Err(ApiError::new(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "connection_capacity_exceeded",
                        "This connection has too many running calls.",
                    )
                    .interrupted(Interruption::Capacity));
                }
                runtime.admit(operation)
            });
        match admitted {
            Ok(lease) => Ok((operation.clone(), lease)),
            Err(error) => Err(refuse(name, Some(&**operation), error)),
        }
    }

    /// Whether it is the operation that signs in.
    fn greets(&self, operation: &OperationInfo) -> bool {
        let sign_in = self.socket.sign_in.as_ref();
        sign_in.is_some_and(|it| **it.operation() == *operation.name())
    }

    fn start(
        &mut self,
        id: Arc<str>,
        name: &str,
        operation: Arc<OperationInfo>,
        lease: Arc<CallLease>,
        input: InputText,
        after: Option<&str>,
    ) {
        let mut origin = self.origin.clone();
        #[cfg(feature = "live")]
        if let Some(after) = after.filter(|_| operation.live) {
            origin.after = Some(after.into());
        }
        #[cfg(not(feature = "live"))]
        let _ = (&mut origin, after);
        let (call, cancellation) = self.new_call(name, &operation, &lease, origin);
        let greets = self.greets(&operation);
        self.greetings += usize::from(greets);
        let running = Running {
            cancellation,
            relayed: None,
            greets,
        };
        self.running.insert(id.clone(), running);
        let turn = operation.in_order.as_ref().map(|lane| self.queue(lane));
        let span = tracing::info_span!("api_operation", name = operation.name());
        self.calls
            .spawn(execute(self.shared.clone(), call, input, id, lease, turn).instrument(span));
    }

    fn new_call(
        &self,
        name: &str,
        operation: &Arc<OperationInfo>,
        lease: &Arc<CallLease>,
        origin: CallOrigin,
    ) -> (Call, CancellationToken) {
        let connection = &self.admission.context;
        let cancellation = connection.cancellation.child_token();
        let context = OperationContext::new(
            connection
                .deadline
                .min(Instant::now() + operation.limits.timeout),
            cancellation.clone(),
        )
        .with_trace_context(connection.trace_context().clone())
        .with_client(connection.client.clone());
        let call = self.shared.runtime.call(
            self.state.clone(),
            operation,
            name,
            connection.principal().cloned(),
            context,
            lease,
            origin,
        );
        (call, cancellation)
    }

    fn queue(&mut self, lane: &Arc<str>) -> Turn {
        let lane = self.lanes.entry(lane.clone()).or_default().clone();
        let mut turn: Turn = Box::pin(tokio::task::unconstrained(lane.lock_owned()));
        // The lock is fair, but a waiter gets its place when it is first polled.
        // The tasks of two calls may start in any order, so that happens here.
        match turn.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(turn) => Box::pin(std::future::ready(turn)),
            Poll::Pending => turn,
        }
    }

    fn cancel(&mut self, id: &str) -> Result<(), ConnectionError> {
        // Unknown ids are ordinary: the reply and the cancellation crossed.
        let Some(running) = self.running.get(id) else {
            let ended =
                self.subscribed(|subscriptions, envelope| subscriptions.cancel(id, &**envelope))?;
            self.say(ended.map(Written::small));
            return Ok(());
        };
        running.cancellation.cancel();
        let relayed = running.relayed.as_ref().filter(|call| call.is_open());
        if let (Some(call), Some(relay)) = (relayed, &mut self.relay) {
            return match relay.withdraw(call.key) {
                Some(parked) => self.give_up(parked, apikit_core::OperationError::Cancelled.into()),
                None => relay.stopped(call.key, Stopped::Cancelled),
            };
        }
        // A long reply that is already leaving stops here and frees its slot.
        let index = self.long.iter().position(|reply| &*reply.id == id);
        let leaving = index.and_then(|index| self.long.remove(index));
        let leaving = leaving.or_else(|| self.relayed_long.take_if(|reply| &*reply.id == id));
        if leaving.is_some() {
            self.forget(id);
            let error = self
                .shared
                .runtime
                .present(apikit_core::OperationError::Cancelled.into());
            return self.refuse(id, "", &error);
        }
        Ok(())
    }

    fn refuse(&mut self, id: &str, name: &str, error: &ApiError) -> Result<(), ConnectionError> {
        let written = self
            .shared
            .error(id, name, error)
            .ok_or(ConnectionError::Application)?;
        self.say([written]);
        Ok(())
    }

    fn notice(&mut self, error: ApiError) -> Result<(), ConnectionError> {
        let error = self.shared.runtime.present(error);
        let written = self.shared.notice(&error);
        self.say([written.ok_or(ConnectionError::Application)?]);
        Ok(())
    }
}

/// An earlier call asked for the end of the connection.
fn ending() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "connection_ending",
        "This connection is about to end; the call was not started.",
    )
    .interrupted(Interruption::Capacity)
}

fn invalid(detail: &'static str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "invalid_message", detail)
}

// An unknown name is the caller's text; an observer gets a bounded part of it.
fn bounded_name(name: &str) -> &str {
    let mut end = name.len().min(MAX_NAME_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// Input the call reads in place: the message moves to the call's task instead
/// of being copied.
struct Part {
    _charge: Option<Arc<Charge>>,
    message: Utf8Bytes,
    start: usize,
    end: usize,
}

impl AsRef<str> for Part {
    fn as_ref(&self) -> &str {
        &self.message.as_str()[self.start..self.end]
    }
}

struct Copied(String, #[allow(dead_code)] Option<Arc<Charge>>);

impl AsRef<str> for Copied {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

fn part_of(message: &Utf8Bytes, input: Cow<'_, str>, charge: Option<Arc<Charge>>) -> InputText {
    // A shorter message shares its block with others and would keep all of it.
    if let (Cow::Borrowed(input), true) = (&input, message.len() > READ_BYTES) {
        // Text borrowed from elsewhere, such as a literal, is not inside.
        let start = (input.as_ptr() as usize).wrapping_sub(message.as_str().as_ptr() as usize);
        let end = start.saturating_add(input.len());
        if message.as_str().get(start..end).is_some() {
            return InputText::new(Part {
                _charge: charge,
                message: message.clone(),
                start,
                end,
            });
        }
    }
    InputText::new(Copied(input.into_owned(), charge))
}

impl Shared {
    fn write(
        &self,
        id: &str,
        name: &str,
        result: Result<&Output, &ApiError>,
        frame: &mut Frame,
    ) -> Result<(), FrameError> {
        self.envelope.reply(&Reply { id, name, result }, frame)
    }

    fn frame(&self) -> Frame {
        let growth = Growth::new(self.memory.clone(), self.reply_bytes, self.long_bytes);
        // An error has to fit without waiting for memory, whatever its id.
        let free = SMALL_BYTES + 6 * (self.max_id_bytes - ID_BYTES);
        Frame::buffer(Buffer::charged(growth, free.min(self.reply_bytes)))
    }

    pub(super) fn is_id(&self, id: &str) -> bool {
        id.len() <= self.max_id_bytes
    }

    /// A call of nobody that was refused.
    pub(super) fn refuse(&self, name: &str, error: ApiError) -> ApiError {
        let operation = self.runtime.find(name).ok().map(|operation| &**operation);
        self.runtime.refuse(name, operation, None, error)
    }

    pub(super) fn notice(&self, error: &ApiError) -> Option<Written> {
        let mut frame = self.frame();
        match catch_unwind(AssertUnwindSafe(|| self.envelope.notice(error, &mut frame))) {
            Ok(Ok(())) => Written::new(frame),
            _ => None,
        }
    }

    /// The error reply, or the plain internal error when that one cannot be
    /// written. `None` when the envelope can write neither.
    pub(super) fn error(&self, id: &str, name: &str, error: &ApiError) -> Option<Written> {
        write_error(&*self.envelope, id, name, error, || self.frame()).and_then(Written::new)
    }

    async fn reply(
        &self,
        id: &str,
        call: &Call,
        input: InputText,
    ) -> ApiResult<(Frame, Option<Subscribed>)> {
        let mut output = self
            .runtime
            .execute_within(call.clone(), Input::Json(input))
            .await?;
        let follow = output.follow.take();
        let mut frame = self.frame();
        match self.write(id, call.name(), Ok(&output), &mut frame) {
            Ok(()) => return Ok((frame, follow)),
            Err(error) => {
                let buffer = frame.into_buffer();
                if !buffer.wants_memory() {
                    return Err(error.into());
                }
            }
        }
        // The memory is held by replies that are leaving and messages that are
        // arriving, which need nothing from this call. Waiting here cannot
        // block them. Now that waiting is needed anyway, learn the exact size.
        let growth = Growth::new(self.memory.clone(), self.reply_bytes, self.long_bytes);
        let mut frame = Frame::buffer(Buffer::counting(self.reply_bytes.max(self.long_bytes)));
        self.write(id, call.name(), Ok(&output), &mut frame)?;
        let length = frame.len();
        let (own, _) = growth.own(length).ok_or(FrameError::TooLarge)?;
        let charge = call
            .context()
            .run(self.memory.reserve(own, length))
            .await
            .map_err(|error| call.interrupted(error))?
            .map_err(ApiError::unexpected)?;
        let mut frame = Frame::buffer(Buffer::held(length, charge));
        self.write(id, call.name(), Ok(&output), &mut frame)?;
        Ok((frame, follow))
    }
}

/// The error reply, or the plain internal error when that one cannot be written.
pub(super) fn write_error(
    envelope: &dyn Envelope,
    id: &str,
    name: &str,
    error: &ApiError,
    frame: impl Fn() -> Frame,
) -> Option<Frame> {
    let write = |error: &ApiError| {
        catch_unwind(AssertUnwindSafe(|| {
            let mut frame = frame();
            let result = Err(error);
            envelope
                .reply(&Reply { id, name, result }, &mut frame)
                .ok()?;
            Some(frame)
        }))
        .ok()
        .flatten()
    };
    write(error).or_else(|| write(&ApiError::internal()))
}

async fn execute(
    shared: Arc<Shared>,
    call: Call,
    input: InputText,
    id: Arc<str>,
    lease: Arc<CallLease>,
    turn: Option<Turn>,
) -> Finished {
    let mut watch = Watch::start(&shared.runtime, &call);
    let turn = match turn {
        Some(turn) => call.context().run(turn).await.map(Some),
        None => Ok(None),
    };
    let connection = call.connection();
    let result = match turn {
        // Also of those that were let in before.
        Ok(_) if connection.is_some_and(|it| it.leaving().is_some()) => Err(ending()),
        Ok(turn) => {
            // The work a call hands over keeps its lease, and so its turn.
            if let Some(turn) = turn {
                lease.hold_turn(turn);
            }
            guarded(shared.reply(&id, &call, input)).await
        }
        Err(error) => Err(call.interrupted(error)),
    };
    if let Some(watch) = &mut watch {
        let error = result.as_ref().err();
        watch.report(outcome(error), error);
    }
    let failed = result.as_ref().err().map(reason_of);
    let (reply, follow) = match result {
        Ok((frame, follow)) => {
            let compressed = call.0.operation.compressed;
            let written = Written::new(frame).map(|it| it.compressed(compressed));
            (written, follow)
        }
        Err(error) => {
            let error = shared.runtime.present(error);
            (shared.error(&id, call.name(), &error), None)
        }
    };
    let ends = call.ends_connection();
    drop(lease);
    Finished {
        id,
        failed,
        reply,
        follow,
        ends,
    }
}
