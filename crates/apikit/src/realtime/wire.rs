//! The native WebSocket of one connection, with its memory counted.
//!
//! Tungstenite owns the protocol. It reserves room for a frame as soon as it
//! has seen the header, so the header of a large one is held back here until the
//! bytes are charged; meanwhile TCP slows the sender down. Large messages leave
//! in native fragments, so the write buffer stays small.
//!
//! Tungstenite knows no compression. The mark of a compressed message is taken
//! off its first frame here, and the message goes through the library as binary
//! data; it is made whole when it comes out. A text that leaves compressed gets
//! the mark on its first fragment.
use super::{
    capacity::{Charge, Memory, READ_BLOCK_BYTES, READ_BYTES, SMALL_BYTES},
    deflate::{self, Inflating},
    packed::{Packer, Packing},
    CloseReason, ConnectionError,
};
use crate::ApiError;
use axum::{
    body::{Body, Bytes},
    extract::FromRequestParts,
    http::{header, request::Parts, HeaderValue, Request, StatusCode},
    response::{IntoResponse, Response},
};
use futures_util::{
    task::{waker_ref, ArcWake, AtomicWaker},
    FutureExt, Sink, Stream,
};
use hyper::upgrade::{OnUpgrade, Upgraded};
use hyper_util::rt::TokioIo;
use std::{
    collections::VecDeque,
    future::Future,
    io::{self, Cursor},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{ready, Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::{Instant, Sleep},
};
pub(crate) use tokio_tungstenite::tungstenite::{protocol::CloseFrame, Message, Utf8Bytes};
use tokio_tungstenite::{
    tungstenite::{
        error::ProtocolError,
        handshake::server::create_response_with_body,
        protocol::{
            frame::{
                coding::{Data, OpCode},
                Frame, FrameHeader,
            },
            Role, WebSocketConfig,
        },
        Error,
    },
    WebSocketStream,
};

/// The longest frame sent; one piece of a long reply fits, unless its call has an
/// id far longer than usual.
pub(crate) const FRAME_BYTES: usize = 17 * 1024;

/// `ConnectionPolicy::min_bytes_per_second`. A large message that is slower than
/// this on average is given up, or a client could hold the memory of a message it
/// never finishes.
#[derive(Clone, Copy)]
pub(crate) struct Pace(pub(crate) u64);

impl Pace {
    /// When a transfer that began at `since` and moved `bytes` is too slow.
    pub(crate) fn deadline(self, since: Instant, bytes: u64, grace: Duration) -> Instant {
        since + grace + self.time_for(bytes)
    }

    fn time_for(self, bytes: u64) -> Duration {
        Duration::from_millis(bytes.saturating_mul(1000) / self.0)
    }

    /// How long a peer may seem to take nothing. It is seen to move only when all
    /// the library holds has left, which may be so many `bytes`.
    pub(crate) fn patience(self, send_timeout: Duration, bytes: usize) -> Duration {
        send_timeout.max(self.time_for(bytes as u64))
    }
}

/// What a connection without a window may have on its way that a ping waits
/// behind. More is not believed, so that a lost peer is noticed in time.
const MAX_AHEAD_BYTES: u64 = 512 * 1024;

/// When the answer to a ping has to be here. A slow link first has to take what
/// was sent before the ping.
pub(crate) struct PongDeadline {
    /// Of all messages, and what of it a peer has confirmed.
    sent: u64,
    confirmed: u64,
    /// Sent before the ping that is not answered yet, and its deadline.
    pending: Option<(u64, Instant)>,
    timeout: Duration,
    pace: Pace,
}

impl PongDeadline {
    pub(crate) fn new(timeout: Duration, pace: Pace) -> Self {
        Self {
            sent: 0,
            confirmed: 0,
            pending: None,
            timeout,
            pace,
        }
    }

    pub(crate) fn sent(&mut self, bytes: usize) {
        self.sent += bytes as u64;
    }

    /// The last messages were so much shorter on the network. No ping has been
    /// sent behind them yet.
    #[cfg(feature = "operations")]
    pub(crate) fn saved(&mut self, bytes: usize) {
        self.sent -= bytes as u64;
    }

    /// What may still be on its way.
    pub(crate) fn ahead(&self) -> u64 {
        (self.sent - self.confirmed).min(MAX_AHEAD_BYTES)
    }

    pub(crate) fn pinged(&mut self, now: Instant) {
        let deadline = self.pace.deadline(now, self.ahead(), self.timeout);
        self.pending = Some((self.sent, deadline));
    }

    pub(crate) fn answered(&mut self) {
        if let Some((sent, _)) = self.pending.take() {
            self.confirmed = sent;
        }
    }

    pub(crate) fn get(&self) -> Option<Instant> {
        self.pending.map(|(_, deadline)| deadline)
    }

    /// For so long nothing was read. That is no sign of life, or a server that
    /// always writes would never notice that nobody is there.
    pub(crate) fn delay(&mut self, time: Duration) {
        if let Some((_, deadline)) = &mut self.pending {
            *deadline += time;
        }
    }

    /// Something else arrived: the peer lives, and its answer is behind that.
    /// Also while nothing is read here, when an answer would not be seen.
    pub(crate) fn alive(&mut self, now: Instant) {
        if let Some((_, deadline)) = &mut self.pending {
            *deadline = (*deadline).max(now + self.timeout);
        }
    }
}

/// The time compression took since others last had the thread.
#[derive(Default)]
pub(crate) struct Turn {
    spent: Duration,
    #[cfg_attr(not(feature = "websocket-compression"), allow(dead_code))]
    has_read: bool,
}

impl Turn {
    const LONGEST: Duration = Duration::from_micros(300);

    pub(crate) fn is_over(&self) -> bool {
        self.spent >= Self::LONGEST
    }

    /// Whether a received message may be read on. Once in every turn it may: a
    /// connection that always has something to send would use up all the time.
    #[cfg_attr(not(feature = "websocket-compression"), allow(dead_code))]
    pub(crate) fn may_read(&mut self) -> bool {
        !std::mem::replace(&mut self.has_read, true) || !self.is_over()
    }

    #[cfg_attr(not(feature = "websocket-compression"), allow(dead_code))]
    pub(crate) fn work<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let since = std::time::Instant::now();
        let result = work();
        self.spent += since.elapsed();
        result
    }
}

/// A checked WebSocket handshake.
pub(crate) struct Handshake {
    on_upgrade: OnUpgrade,
    response: Response,
    /// The answer to a client that offers to compress.
    compression: Option<HeaderValue>,
}

impl<S: Send + Sync> FromRequestParts<S> for Handshake {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Response> {
        let mut request = Request::new(());
        *request.method_mut() = parts.method.clone();
        *request.version_mut() = parts.version;
        *request.headers_mut() = parts.headers.clone();
        if parts
            .headers
            .get(header::SEC_WEBSOCKET_VERSION)
            .is_some_and(|version| version != "13")
        {
            let mut response = ApiError::new(
                StatusCode::UPGRADE_REQUIRED,
                "websocket_version_unsupported",
                "Only WebSocket version 13 is supported.",
            )
            .into_response();
            response.headers_mut().insert(
                header::SEC_WEBSOCKET_VERSION,
                HeaderValue::from_static("13"),
            );
            return Err(response);
        }
        let response = create_response_with_body(&request, Body::empty).map_err(|error| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_websocket_handshake",
                "The request is not a WebSocket handshake.",
            )
            .with_source(error)
            .into_response()
        })?;
        let on_upgrade = parts.extensions.remove::<OnUpgrade>().ok_or_else(|| {
            ApiError::new(
                StatusCode::UPGRADE_REQUIRED,
                "websocket_upgrade_unavailable",
                "This connection cannot be upgraded.",
            )
            .into_response()
        })?;
        Ok(Self {
            on_upgrade,
            response,
            compression: deflate::answer(&parts.headers),
        })
    }
}

/// The socket once the response has left.
pub(crate) struct Pending {
    on_upgrade: OnUpgrade,
    limits: WireLimits,
    memory: Arc<Memory>,
}

/// Native bounds of one upgraded socket.
pub(crate) struct WireLimits {
    /// Large messages wait unread until [`Wire::unseal`].
    pub sealed: bool,
    pub incoming: usize,
    /// Small messages that are ready together leave in one write.
    pub write_buffer: usize,
    /// How long memory for a message is waited for.
    pub patience: Duration,
    pub pace: Pace,
    /// Agree to compression when the client offers it.
    pub compression: Option<Arc<Packer>>,
}

impl Handshake {
    pub(crate) fn accept(
        mut self,
        mut limits: WireLimits,
        memory: Arc<Memory>,
    ) -> (Response, Pending) {
        match self.compression.filter(|_| limits.compression.is_some()) {
            Some(answer) => {
                let headers = self.response.headers_mut();
                headers.insert(header::SEC_WEBSOCKET_EXTENSIONS, answer);
            }
            None => limits.compression = None,
        }
        let pending = Pending {
            on_upgrade: self.on_upgrade,
            limits,
            memory,
        };
        (self.response, pending)
    }
}

impl Pending {
    pub(crate) async fn connect(self) -> Result<Wire, ConnectionError> {
        let io = self.on_upgrade.await.map_err(|_| ConnectionError::Closed)?;
        Ok(Wire::new(TokioIo::new(io), self.limits, self.memory))
    }
}

// A pending socket read needs another poll only when its own waker fires.
// Queue and timer activity otherwise re-enters the native frame decoder
// and clears a read buffer even when no new network input has arrived.
#[derive(Default)]
struct ReadInterest {
    waiting: AtomicBool,
    parent: AtomicWaker,
}

impl ArcWake for ReadInterest {
    fn wake_by_ref(this: &Arc<Self>) {
        this.waiting.store(false, Ordering::Release);
        this.parent.wake();
    }
}

/// One message and what it is charged with. Small ones belong to the base.
pub(crate) struct Received {
    pub message: Message,
    pub charge: Option<Arc<Charge>>,
    /// The bytes on the network. A compressed message has more than these.
    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    pub arrived: usize,
}

pub(crate) struct Wire<S = TokioIo<Upgraded>> {
    // Absent only while it is being renewed.
    socket: Option<WebSocketStream<Gate<S>>>,
    config: WebSocketConfig,
    patience: Duration,
    pace: Pace,
    interest: Arc<ReadInterest>,
    /// The library keeps the block of the largest message it has read.
    retained: Option<Arc<Charge>>,
    /// The last read found nothing more.
    drained: bool,
    unflushed: bool,
    closing: bool,
    /// The peer's Close, with what it says.
    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    pub(crate) farewell: Option<Option<CloseReason>>,
    /// The peer is gone without one.
    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    pub(crate) lost: bool,
    timer: Option<Pin<Box<Sleep>>>,
    /// Since when nobody reads, although a large message is arriving.
    paused: Option<Instant>,
    sending: Option<Sending>,
    /// Compresses what may be, when the client agreed to it.
    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    packer: Option<Arc<Packer>>,
    /// How much shorter that made the last messages.
    saved: usize,
    /// A compressed message that has arrived. Nothing behind it is read.
    inflating: Option<Box<Inflating>>,
    turn: Turn,
    /// Fragments handed over, so that a slow large message is seen to move.
    pub(crate) fragments: u64,
}

struct Sending {
    rest: Bytes,
    opcode: Data,
    /// What follows the rest of a compressed message.
    packing: Option<Packing>,
    _charge: Option<Charge>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Wire<S> {
    pub(crate) fn new(io: S, limits: WireLimits, memory: Arc<Memory>) -> Self {
        let config = WebSocketConfig::default()
            .read_buffer_size(READ_BYTES)
            .write_buffer_size(limits.write_buffer)
            .max_write_buffer_size(limits.write_buffer + 2 * FRAME_BYTES)
            .max_message_size(Some(limits.incoming))
            .max_frame_size(Some(limits.incoming.max(125)));
        let gate = Gate {
            io,
            limit: limits.incoming.max(125) as u64,
            sealed: limits.sealed,
            kept_out: None,
            memory,
            held: Vec::new(),
            rest: 0,
            frame: Kind::Control,
            first: false,
            collected: 0,
            fragmented: false,
            block: READ_BLOCK_BYTES,
            charge: None,
            waiting: None,
            wanted: 0,
            transit: None,
            complete: VecDeque::new(),
            compression: limits.compression.is_some(),
            compressed: false,
            forms: VecDeque::new(),
            closing: false,
            mute: false,
            skips: false,
            discarded: 0,
        };
        Self {
            socket: Some(native(gate, config)),
            config,
            patience: limits.patience,
            pace: limits.pace,
            interest: Arc::default(),
            retained: None,
            drained: false,
            unflushed: false,
            closing: false,
            farewell: None,
            lost: false,
            timer: None,
            paused: None,
            sending: None,
            packer: limits.compression,
            saved: 0,
            inflating: None,
            turn: Turn::default(),
            fragments: 0,
        }
    }

    /// From which length texts are compressed for this client, if at all.
    #[cfg(feature = "operations")]
    pub(crate) fn min_packed(&self) -> Option<usize> {
        self.packer.as_ref().map(|packer| packer.min_bytes())
    }

    /// How much shorter the messages were that have been sent since the last
    /// call. Complete once the next one can be sent.
    #[cfg(feature = "operations")]
    pub(crate) fn take_saved(&mut self) -> usize {
        std::mem::take(&mut self.saved)
    }

    /// Others had the thread since the last call. Whoever sends compressed texts
    /// says so in every poll, or the last of a long one never leaves.
    pub(crate) fn begin_turn(&mut self) {
        self.turn = Turn::default();
    }

    fn socket(&mut self) -> &mut WebSocketStream<Gate<S>> {
        self.socket.as_mut().expect("a socket")
    }

    fn gate(&mut self) -> &mut Gate<S> {
        self.socket().get_mut()
    }

    /// A large message is arriving, at least at the slowest accepted pace. The
    /// peer is alive, and a pong would be behind that message.
    pub(crate) fn is_receiving(&mut self) -> bool {
        self.inflating.is_some() || self.gate().transit.is_some()
    }

    /// The message that is arriving waits for memory. Nothing behind it is read.
    #[cfg(feature = "operations")]
    pub(crate) fn is_waiting(&mut self) -> bool {
        if self.inflating.as_ref().is_some_and(|it| it.is_waiting()) {
            return true;
        }
        let transit = self.gate().transit.as_ref();
        transit.is_some_and(|transit| transit.waits.is_some())
    }

    /// Take large messages from now on, charged to `memory`.
    #[cfg(feature = "operations")]
    pub(crate) fn unseal(&mut self, memory: Arc<Memory>) {
        let gate = self.gate();
        gate.sealed = false;
        gate.memory = memory;
        if let Some(needed) = gate.kept_out.take() {
            gate.wait_for(needed);
            ArcWake::wake_by_ref(&self.interest);
        }
    }

    /// Only the peer's Close is still of interest.
    pub(crate) fn close(&mut self) {
        self.closing = true;
        self.sending = None;
        self.ignore_messages();
    }

    /// Read on, but take no further message. Its bytes are thrown away and need
    /// no memory.
    pub(crate) fn ignore_messages(&mut self) {
        self.gate().close();
        if let Some(message) = self.inflating.take() {
            self.gate().discarded += message.arrived();
        }
        ArcWake::wake_by_ref(&self.interest);
    }

    /// The peer takes nothing any more, but may have said why. Read what has
    /// arrived, for at most a second, without answering: an answer to a ping would
    /// fail and end the reading before the Close behind it.
    #[cfg(feature = "operations")]
    pub(crate) async fn look_for_close(&mut self) {
        self.ignore_messages();
        self.gate().mute = true;
        let read = async { while let Some(Ok(_)) = self.receive().await {} };
        let _ = tokio::time::timeout(Duration::from_secs(1), read).await;
        self.gate().mute = false;
    }

    /// How much was thrown away since the last call.
    #[cfg(feature = "operations")]
    pub(crate) fn take_discarded(&mut self) -> usize {
        std::mem::take(&mut self.gate().discarded)
    }

    /// Nothing is read until the next call of [`Wire::poll_message`]. The time
    /// until then is not the client's, and memory it waits for is left to others.
    #[cfg(feature = "operations")]
    pub(crate) fn pause(&mut self) {
        if self.paused.is_some() || !self.is_receiving() {
            return;
        }
        self.paused = Some(Instant::now());
        if let Some(message) = &mut self.inflating {
            message.pause();
        }
        self.gate().pause();
    }

    pub(crate) fn poll_message(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Received, ConnectionError>>> {
        if let Some(since) = self.paused.take() {
            let pause = since.elapsed();
            if let Some(message) = &mut self.inflating {
                message.resume(pause);
            }
            self.gate().resume(pause);
            // A wait for memory began anew, and nobody will wake it.
            ArcWake::wake_by_ref(&self.interest);
        }
        self.interest.parent.register(cx.waker());
        if self.interest.waiting.swap(true, Ordering::AcqRel) {
            return Poll::Pending;
        }
        let interest = self.interest.clone();
        let waker = waker_ref(&interest);
        let result = self.read(&mut Context::from_waker(&waker));
        if result.is_ready() {
            // The next frame might already be buffered in the codec.
            interest.waiting.store(false, Ordering::Release);
        }
        result
    }

    pub(crate) async fn receive(&mut self) -> Option<Result<Received, ConnectionError>> {
        std::future::poll_fn(|cx| {
            self.begin_turn();
            self.poll_message(cx)
        })
        .await
    }

    fn read(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Received, ConnectionError>>> {
        loop {
            self.drained = false;
            if let Some(message) = &mut self.inflating {
                let received = ready!(message.poll(cx, &mut self.turn));
                self.inflating = None;
                self.closing |= received.is_err();
                return Poll::Ready(Some(received));
            }
            match Pin::new(self.socket()).poll_next(cx) {
                Poll::Ready(Some(Ok(message))) => {
                    let received = self.took(message);
                    match self.inflate(received) {
                        Some(received) => return Poll::Ready(Some(Ok(received))),
                        None => continue,
                    }
                }
                Poll::Ready(Some(Err(error))) => {
                    self.closing = true;
                    self.lost = matches!(
                        error,
                        Error::Io(_) | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)
                    );
                    return Poll::Ready(Some(Err(ConnectionError::Protocol)));
                }
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => {}
            }
            self.drained = true;
            if self.gate().kept_out.is_some() {
                // Whoever reads while sealed waits for a small message.
                self.closing = true;
                return Poll::Ready(Some(Err(ConnectionError::MessageTooLarge)));
            }
            if self.renew() {
                continue;
            }
            let (patience, pace) = (self.patience, self.pace);
            let Some((deadline, error)) = self.gate().deadline(patience, pace) else {
                return Poll::Pending;
            };
            if deadline <= Instant::now() {
                self.closing = true;
                return Poll::Ready(Some(Err(error)));
            }
            // The deadline mostly moves later; then the timer fires early once.
            let timer = self
                .timer
                .get_or_insert_with(|| Box::pin(tokio::time::sleep_until(deadline)));
            if timer.is_elapsed() || deadline < timer.deadline() {
                timer.as_mut().reset(deadline);
            }
            ready!(timer.as_mut().poll(cx));
        }
    }

    fn took(&mut self, message: Message) -> Received {
        let bytes = match &message {
            Message::Text(text) => text.len(),
            Message::Binary(bytes) => bytes.len(),
            // The library answers it with the next read or flush.
            Message::Ping(_) => {
                self.unflushed = true;
                0
            }
            Message::Close(frame) => {
                self.closing = true;
                self.farewell = Some(frame.as_ref().map(|frame| {
                    CloseReason::cut(frame.code.into(), frame.reason.to_string().into())
                }));
                0
            }
            _ => 0,
        };
        let charge = (bytes > SMALL_BYTES)
            .then(|| self.gate().complete.pop_front())
            .flatten()
            .map(Arc::new);
        if charge.is_some() && self.gate().block > READ_BLOCK_BYTES {
            self.retained.clone_from(&charge);
        }
        Received {
            message,
            charge,
            arrived: bytes,
        }
    }

    /// Gives back what is not compressed.
    fn inflate(&mut self, received: Received) -> Option<Received> {
        let patience = self.patience;
        let incoming = self.config.max_message_size.expect("a limit");
        let gate = self.gate();
        let is_data = received.message.is_text() || received.message.is_binary();
        if !gate.compression || !is_data || gate.forms.pop_front() != Some(true) {
            return Some(received);
        }
        let Received {
            message, charge, ..
        } = received;
        let bytes = message.into_data();
        if gate.closing {
            // Nobody needs it.
            gate.discarded += bytes.len();
            return None;
        }
        // Whoever has not said who they are gets no more work done for a small
        // message that was compressed than for one that was not.
        let limit = if gate.sealed { READ_BYTES } else { incoming };
        let memory = gate.memory.clone();
        // It takes room for the decoder, which counts when messages are many.
        let begin = || Box::new(Inflating::new(bytes, charge, limit, patience, &memory));
        self.inflating = Some(self.turn.work(begin));
        None
    }

    /// Give up the block a large message left in the library. Nothing is lost:
    /// it has parsed all it was given, up to the end of a message, and has
    /// nothing left to write.
    fn renew(&mut self) -> bool {
        if self.retained.is_none()
            || !self.drained
            || self.unflushed
            || self.closing
            || self.sending.is_some()
            || !self.gate().is_between_messages()
        {
            return false;
        }
        let mut gate = self.socket.take().expect("a socket").into_inner();
        gate.block = READ_BLOCK_BYTES;
        self.socket = Some(native(gate, self.config));
        self.retained = None;
        true
    }

    /// Send a message that holds `charge` until the last of it is handed over.
    pub(crate) fn start_charged(
        &mut self,
        message: Message,
        charge: Option<Charge>,
    ) -> Result<(), ConnectionError> {
        let (rest, opcode) = match message {
            Message::Text(text) if text.len() > FRAME_BYTES => (Bytes::from(text), Data::Text),
            Message::Binary(bytes) if bytes.len() > FRAME_BYTES => (bytes, Data::Binary),
            message => {
                self.unflushed = true;
                return Pin::new(self.socket())
                    .start_send(message)
                    .map_err(|_| ConnectionError::Closed);
            }
        };
        self.sending = Some(Sending {
            rest,
            opcode,
            packing: None,
            _charge: charge,
        });
        Ok(())
    }

    /// The same with a text that may be compressed. That is done piece by piece
    /// when the network can take one.
    #[cfg(feature = "operations")]
    pub(crate) fn start_text(
        &mut self,
        text: super::packed::Text,
        charge: Option<Charge>,
    ) -> Result<(), ConnectionError> {
        let packing = match &self.packer {
            Some(packer) => Packing::new(packer, text),
            None => Err(text),
        };
        match packing {
            Ok(packing) => {
                self.sending = Some(Sending {
                    rest: Bytes::new(),
                    opcode: Data::Text,
                    packing: Some(packing),
                    _charge: charge,
                });
                self.unflushed = true;
                Ok(())
            }
            Err(text) => self.start_charged(Message::Text(text.plain), charge),
        }
    }

    // Only control frames may come between the fragments of a message, so
    // whoever sends a large one whole keeps the connection for its duration.
    fn send_fragments(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), ConnectionError>> {
        while let Some(sending) = &mut self.sending {
            let socket = self.socket.as_mut().expect("a socket");
            ready!(Pin::new(&mut *socket).poll_ready(cx)).map_err(|_| ConnectionError::Closed)?;
            if let Some(packing) = sending.packing.as_mut().filter(|_| sending.rest.is_empty()) {
                if self.turn.is_over() {
                    cx.waker().wake_by_ref();
                    return Poll::Pending;
                }
                match self.turn.work(|| packing.next()) {
                    Some(piece) => sending.rest = piece,
                    None => {
                        sending.rest = packing.plain().into();
                        sending.packing = None;
                    }
                }
            }
            let part = sending.rest.split_to(sending.rest.len().min(FRAME_BYTES));
            let packing = sending.packing.as_ref();
            let last = sending.rest.is_empty() && packing.is_none_or(Packing::is_done);
            let mut frame = Frame::message(part, OpCode::Data(sending.opcode), last);
            frame.header_mut().rsv1 = packing.is_some() && sending.opcode != Data::Continue;
            if last {
                self.saved += packing.map_or(0, Packing::saved);
            }
            sending.opcode = Data::Continue;
            self.unflushed = true;
            self.fragments += 1;
            Pin::new(socket)
                .start_send(Message::Frame(frame))
                .map_err(|_| ConnectionError::Closed)?;
            if last {
                self.sending = None;
            }
        }
        Poll::Ready(Ok(()))
    }
}

fn native<S: AsyncRead + AsyncWrite + Unpin>(
    gate: Gate<S>,
    config: WebSocketConfig,
) -> WebSocketStream<Gate<S>> {
    WebSocketStream::from_raw_socket(gate, Role::Server, Some(config))
        .now_or_never()
        .expect("no handshake to wait for")
}

impl<S: AsyncRead + AsyncWrite + Unpin> Sink<Message> for Wire<S> {
    type Error = ConnectionError;

    fn poll_ready(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        ready!(this.send_fragments(cx))?;
        Pin::new(this.socket())
            .poll_ready(cx)
            .map_err(|_| ConnectionError::Closed)
    }

    fn start_send(self: Pin<&mut Self>, message: Message) -> Result<(), Self::Error> {
        self.get_mut().start_charged(message, None)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        let this = self.get_mut();
        ready!(this.send_fragments(cx))?;
        ready!(Pin::new(this.socket()).poll_flush(cx)).map_err(|_| ConnectionError::Closed)?;
        this.unflushed = false;
        if this.renew() {
            // The new one has not registered for reading yet.
            ArcWake::wake_by_ref(&this.interest);
        }
        Poll::Ready(Ok(()))
    }

    fn poll_close(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.poll_flush(cx)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Control,
    /// A frame after which its message continues.
    Part,
    Last,
}

type Wait = Pin<Box<dyn Future<Output = (Charge, Result<(), ConnectionError>)> + Send>>;

/// Passes whole frames on and charges the large ones first.
struct Gate<S> {
    io: S,
    memory: Arc<Memory>,
    limit: u64,
    sealed: bool,
    /// What the frame needs that waits because of `sealed`.
    kept_out: Option<usize>,
    /// Read but not passed on: part of a header, or a frame that waits.
    held: Vec<u8>,
    /// What is still to pass of the current frame, its header included.
    rest: u64,
    frame: Kind,
    /// The current data frame begins a message.
    first: bool,
    /// Payload bytes of the current message so far.
    collected: usize,
    fragmented: bool,
    /// An upper bound of the block the library reads into.
    block: usize,
    charge: Option<Charge>,
    waiting: Option<Wait>,
    /// How much memory `waiting` is about.
    wanted: usize,
    transit: Option<Transit>,
    /// The charges of complete messages, in their order.
    complete: VecDeque<Charge>,
    /// The client may compress its messages.
    compression: bool,
    /// Whether the message that is arriving is compressed text, and the same of
    /// all complete ones the library has not returned yet.
    compressed: bool,
    forms: VecDeque<bool>,
    /// Only control frames pass.
    closing: bool,
    /// What is written is thrown away.
    mute: bool,
    /// The current frame is thrown away.
    skips: bool,
    /// Bytes thrown away since somebody asked.
    discarded: usize,
}

struct Transit {
    since: Instant,
    bytes: u64,
    waits: Option<Instant>,
}

impl<S> Gate<S> {
    fn is_between_messages(&self) -> bool {
        // A frame that waits has not reached the library yet.
        if self.waiting.is_some() {
            self.first
        } else {
            self.rest == 0 && !self.fragmented
        }
    }

    fn deadline(&self, patience: Duration, pace: Pace) -> Option<(Instant, ConnectionError)> {
        let transit = self.transit.as_ref()?;
        Some(match transit.waits {
            Some(since) => (since + patience, ConnectionError::Capacity),
            None => (
                pace.deadline(transit.since, transit.bytes, patience),
                ConnectionError::IdleTimeout,
            ),
        })
    }

    /// How much of `bytes`, which begin where the last ones ended, may pass.
    fn scan(&mut self, bytes: &mut [u8]) -> usize {
        let mut at = 0;
        while at < bytes.len() {
            if self.rest > 0 {
                let passed = self.rest.min((bytes.len() - at) as u64);
                at += passed as usize;
                self.rest -= passed;
                if let Some(transit) = &mut self.transit {
                    transit.bytes += passed;
                }
                if self.rest == 0 {
                    self.frame_passed();
                }
                continue;
            }
            let mut cursor = Cursor::new(&bytes[at..]);
            match FrameHeader::parse(&mut cursor) {
                Ok(None) => break,
                Ok(Some((header, length))) if length <= self.limit => {
                    let frame = cursor.position() + length;
                    if self.compression {
                        self.note_form(&header, &mut bytes[at]);
                    }
                    let passes = self.admit(&header, length as usize);
                    self.rest = frame;
                    if !passes {
                        break;
                    }
                }
                // The library refuses it without reserving anything.
                _ => {
                    self.rest = u64::MAX;
                }
            }
        }
        at
    }

    /// The first frame of a message says whether it is compressed. The mark is
    /// taken off, and as compressed text is no text it passes as binary data.
    /// Binary messages have no use where compression is; a compressed one is
    /// refused like any other. On all other frames the mark is left for the
    /// library to refuse.
    fn note_form(&mut self, header: &FrameHeader, first: &mut u8) {
        const FINAL_AND_RESERVED: u8 = 0b1011_0000;
        const BINARY: u8 = 2;
        if let OpCode::Data(data @ (Data::Text | Data::Binary)) = header.opcode {
            self.compressed = header.rsv1 && data == Data::Text;
            if header.rsv1 {
                *first = *first & FINAL_AND_RESERVED | BINARY;
            }
        }
    }

    /// Whether the frame may pass now; otherwise its wait has begun.
    fn admit(&mut self, header: &FrameHeader, length: usize) -> bool {
        let OpCode::Data(data) = header.opcode else {
            self.frame = Kind::Control;
            return true;
        };
        self.first = data != Data::Continue;
        let single = header.is_final && self.first;
        self.frame = if header.is_final {
            Kind::Last
        } else {
            Kind::Part
        };
        self.fragmented = !single;
        self.collected = self.collected.saturating_add(length);
        if self.collected <= SMALL_BYTES {
            return true;
        }
        if length > READ_BYTES {
            self.block = grown(self.block, length);
        }
        let needed = if single && length <= READ_BYTES {
            // It stays in the block of the base, and whoever keeps it copies it.
            length
        } else if single {
            self.block
        } else {
            // Joining fragments doubles a buffer, for a moment beside the old
            // one, while the last fragment is still in the block.
            3 * self.collected + (self.block - READ_BLOCK_BYTES)
        };
        let now = Instant::now();
        self.transit.get_or_insert(Transit {
            since: now,
            bytes: 0,
            waits: None,
        });
        if self.sealed && self.collected > READ_BYTES {
            self.charge = None;
            self.kept_out = Some(needed);
            self.transit.as_mut().expect("a transfer").waits = Some(now);
            self.waiting = Some(Box::pin(std::future::pending()));
            return false;
        }
        let mut charge = self.charge.take().unwrap_or_else(|| self.memory.receive());
        let more = needed.saturating_sub(charge.bytes());
        let passes = more == 0 || charge.take_shared(more).is_ok();
        // The library has the earlier fragments, whatever becomes of the wait.
        self.charge = Some(charge);
        if !passes {
            self.wait_for(more);
        }
        passes
    }

    fn wait_for(&mut self, more: usize) {
        self.transit.as_mut().expect("a transfer").waits = Some(Instant::now());
        self.wanted = more;
        let mut charge = self.memory.receive();
        self.waiting = Some(Box::pin(async move {
            let result = charge.wait_shared(more).await;
            (charge, result)
        }));
    }

    /// Nobody asks for the memory until [`Gate::resume`]. A place kept in the
    /// queue for it would hold up everybody behind.
    #[cfg(feature = "operations")]
    fn pause(&mut self) {
        if self.waiting.is_some() {
            self.waiting = Some(Box::pin(std::future::pending()));
        }
    }

    /// After so long, which does not count.
    fn resume(&mut self, pause: Duration) {
        let Some(transit) = &mut self.transit else {
            return;
        };
        transit.since += pause;
        if let Some(since) = transit.waits {
            self.wait_for(self.wanted);
            let transit = self.transit.as_mut().expect("a transfer");
            transit.waits = Some(since + pause);
        }
    }

    fn frame_passed(&mut self) {
        if self.frame != Kind::Last {
            return;
        }
        let bytes = std::mem::take(&mut self.collected);
        let fragmented = std::mem::take(&mut self.fragmented);
        self.transit = None;
        if self.compression {
            self.forms.push_back(self.compressed);
        }
        if let Some(mut charge) = self.charge.take() {
            if fragmented {
                // The joined message keeps the spare room it grew with.
                charge.shrink_to(2 * bytes + (self.block - READ_BLOCK_BYTES));
            }
            self.complete.push_back(charge);
        }
    }

    fn poll_waiting(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let Some(waiting) = &mut self.waiting else {
            return Poll::Ready(());
        };
        let (charge, _) = ready!(waiting.as_mut().poll(cx));
        self.waiting = None;
        match &mut self.charge {
            Some(held) => held.absorb(charge),
            None => self.charge = Some(charge),
        }
        if let Some(transit) = &mut self.transit {
            // Waiting was not the client's fault.
            if let Some(since) = transit.waits.take() {
                transit.since += since.elapsed();
            }
        }
        Poll::Ready(())
    }
}

/// The largest block `BytesMut` may have after room for a frame of `length` was
/// reserved in one of `block`. At most two reads precede the frame in it.
fn grown(block: usize, length: usize) -> usize {
    if block >= length + 2 * READ_BYTES {
        block
    } else {
        block + block.max(length)
    }
}

impl<S> Gate<S> {
    fn close(&mut self) {
        self.closing = true;
        if self.waiting.take().is_some() {
            // The library has seen nothing of the frame that waits.
            self.skips = true;
            self.kept_out = None;
        }
        // Whoever closes has a deadline for all of it.
        self.transit = None;
    }
}

impl<S: AsyncRead + Unpin> Gate<S> {
    /// Passes control frames on and throws messages away. Left unread they would
    /// make the system reset the connection when it is dropped, and so destroy
    /// what is still on its way to the peer.
    fn poll_control(
        &mut self,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let start = out.filled().len();
        loop {
            let mut at = 0;
            while at < self.held.len() && out.remaining() > 0 {
                if self.rest == 0 {
                    let mut cursor = Cursor::new(&self.held[at..]);
                    match FrameHeader::parse(&mut cursor) {
                        Ok(None) => break,
                        Ok(Some((header, length))) => {
                            self.frame = Kind::Control;
                            self.skips = matches!(header.opcode, OpCode::Data(_));
                            self.rest = cursor.position().saturating_add(length);
                        }
                        // The library refuses it.
                        Err(_) => {
                            self.skips = false;
                            self.rest = u64::MAX;
                        }
                    }
                }
                let left = &self.held[at..];
                let mut bytes = self.rest.min(left.len() as u64) as usize;
                if !self.skips {
                    bytes = bytes.min(out.remaining());
                    out.put_slice(&left[..bytes]);
                } else {
                    self.discarded = self.discarded.saturating_add(bytes);
                }
                at += bytes;
                self.rest -= bytes as u64;
                if self.rest == 0 && !self.skips {
                    self.frame_passed();
                }
            }
            self.held.drain(..at);
            if out.filled().len() > start {
                return Poll::Ready(Ok(()));
            }
            let mut block = [0; DISCARDED_BYTES];
            let mut more = ReadBuf::new(&mut block);
            ready!(Pin::new(&mut self.io).poll_read(cx, &mut more))?;
            if more.filled().is_empty() {
                return Poll::Ready(Ok(()));
            }
            self.held.extend_from_slice(more.filled());
        }
    }
}

/// What is read at once of the input nobody needs.
const DISCARDED_BYTES: usize = 4096;

impl<S: AsyncRead + Unpin> AsyncRead for Gate<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.closing {
            return this.poll_control(cx, out);
        }
        loop {
            ready!(this.poll_waiting(cx));
            let start = out.filled().len();
            // Continue with what was held back before reading more.
            let again = this.held.len().min(out.remaining());
            out.put_slice(&this.held[..again]);
            this.held.drain(..again);
            if this.held.is_empty() {
                this.held = Vec::new();
            }
            // A frame that has waited is complete enough to go on at once.
            if (again == 0 || this.rest == 0) && this.held.is_empty() && out.remaining() > 0 {
                let before = out.filled().len();
                match Pin::new(&mut this.io).poll_read(cx, out) {
                    Poll::Ready(Ok(())) if out.filled().len() == before => {
                        // The peer is gone; let the library judge the rest.
                        return Poll::Ready(Ok(()));
                    }
                    Poll::Ready(Ok(())) => {}
                    other => {
                        this.held = out.filled()[start..].to_vec();
                        out.set_filled(start);
                        return other;
                    }
                }
            }
            let passed = this.scan(&mut out.filled_mut()[start..]);
            let back = start + passed;
            if back < out.filled().len() {
                let mut held = out.filled()[back..].to_vec();
                held.append(&mut this.held);
                this.held = held;
                out.set_filled(back);
            }
            if passed > 0 || out.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Gate<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.mute {
            return Poll::Ready(Ok(bytes.len()));
        }
        Pin::new(&mut self.get_mut().io).poll_write(cx, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.mute {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "websocket-compression")]
    mod compression;

    use super::{
        super::{capacity::ConnectionCapacity, ConnectionPolicy, RealtimeCapacity, Share},
        *,
    };
    use futures_util::{poll, SinkExt, StreamExt};
    use std::pin::pin;
    #[cfg(feature = "websocket-compression")]
    use tokio::io::AsyncReadExt;
    use tokio::io::{duplex, AsyncWriteExt, DuplexStream};

    const PATIENCE: Duration = Duration::from_secs(5);

    struct Server {
        capacity: Arc<ConnectionCapacity>,
        memory: Arc<Memory>,
        /// Free once the connection has its base.
        free: usize,
    }

    fn server(free: usize) -> Server {
        let share = Share::queues(&ConnectionPolicy {
            max_buffered_bytes: free,
            ..ConnectionPolicy::default()
        });
        let bytes = share.base() + free;
        let capacity = Arc::new(
            ConnectionCapacity::new(RealtimeCapacity {
                max_buffered_bytes: bytes,
                max_buffered_bytes_per_tenant: bytes,
                ..RealtimeCapacity::default()
            })
            .unwrap(),
        );
        let memory = capacity.admit(None, &share).ok().unwrap();
        Server {
            capacity,
            memory,
            free,
        }
    }

    impl Server {
        fn used(&self) -> usize {
            self.free - self.capacity.free()
        }

        fn wire(&self, incoming: usize) -> (Wire<DuplexStream>, DuplexStream) {
            self.wire_with(incoming, None)
        }

        fn wire_with(
            &self,
            incoming: usize,
            compression: Option<Arc<Packer>>,
        ) -> (Wire<DuplexStream>, DuplexStream) {
            let (io, peer) = duplex(64 * 1024);
            let limits = WireLimits {
                sealed: false,
                incoming,
                write_buffer: 0,
                patience: PATIENCE,
                pace: Pace(16 * 1024),
                compression,
            };
            (Wire::new(io, limits, self.memory.clone()), peer)
        }
    }

    fn frame(opcode: u8, last: bool, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        FrameHeader {
            is_final: last,
            opcode: OpCode::from(opcode),
            mask: Some([0; 4]),
            ..FrameHeader::default()
        }
        .format(payload.len() as u64, &mut bytes)
        .unwrap();
        bytes.extend_from_slice(payload);
        bytes
    }

    async fn text(wire: &mut Wire<DuplexStream>) -> (String, Option<Arc<Charge>>) {
        let received = wire.receive().await.unwrap().unwrap();
        let Message::Text(text) = received.message else {
            panic!("{:?}", received.message);
        };
        (text.to_string(), received.charge)
    }

    #[tokio::test]
    async fn a_large_message_waits_for_memory_before_the_library_makes_room() {
        let server = server(600_000);
        let (mut wire, mut peer) = server.wire(400_000);
        let others = server
            .memory
            .try_reserve(super::super::Own::Ordinary, 590_000);
        let content = "x".repeat(300_000);
        let sent = frame(1, true, content.as_bytes());
        let sending = tokio::spawn(async move {
            peer.write_all(&sent).await.unwrap();
            peer
        });
        {
            let mut receiving = pin!(wire.receive());
            for _ in 0..10 {
                assert!(poll!(receiving.as_mut()).is_pending());
                tokio::task::yield_now().await;
            }
        }
        // Nothing was given to the library, and the sender is held up.
        assert_eq!(server.used(), 590_000);
        assert!(wire.is_receiving() && !sending.is_finished());
        drop(others);
        let (received, charge) = text(&mut wire).await;
        assert!(received == content);
        assert!(server.used() >= content.len());
        // The library still has the block until it is read from again.
        drop((received, charge));
        assert!(server.used() >= content.len());
        assert!(poll!(pin!(wire.receive())).is_pending());
        assert_eq!(server.used(), 0);
        let mut peer = sending.await.unwrap();
        peer.write_all(&frame(1, true, b"after")).await.unwrap();
        let (received, charge) = text(&mut wire).await;
        assert!(received == "after" && charge.is_none());
        assert_eq!(server.used(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn neither_waiting_nor_sending_slowly_holds_memory_for_ever() {
        let server = server(600_000);
        let (mut wire, mut peer) = server.wire(400_000);
        let others = server
            .memory
            .try_reserve(super::super::Own::Ordinary, 590_000);
        let header = &frame(1, true, &[b'x'; 300_000])[..1000];
        peer.write_all(header).await.unwrap();
        let since = Instant::now();
        let error = wire.receive().await.unwrap().err().unwrap();
        assert_eq!(error, ConnectionError::Capacity);
        assert_eq!(since.elapsed().as_secs(), PATIENCE.as_secs());
        drop((others, wire));
        assert_eq!(server.used(), 0);

        let (mut wire, mut peer) = server.wire(400_000);
        peer.write_all(header).await.unwrap();
        let slow = tokio::spawn(async move {
            while peer.write_all(&[b'x'; 1000]).await.is_ok() {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
        let since = Instant::now();
        let error = wire.receive().await.unwrap().err().unwrap();
        assert_eq!(error, ConnectionError::IdleTimeout);
        assert!((5..8).contains(&since.elapsed().as_secs()));
        drop(wire);
        slow.await.unwrap();
        assert_eq!(server.used(), 0);
    }

    /// Nobody reads for a long time while the first message of `wire`, `content`,
    /// waits for memory.
    #[cfg(feature = "operations")]
    async fn pauses_while_it_waits(
        server: &Server,
        wire: &mut Wire<DuplexStream>,
        others: Charge,
        content: &str,
    ) {
        for _ in 0..10 {
            assert!(poll!(pin!(wire.receive())).is_pending());
            tokio::task::yield_now().await;
        }
        assert!(wire.is_waiting());
        wire.pause();
        tokio::time::sleep(4 * PATIENCE).await;
        // What is free is not kept for a message nobody reads.
        let mut other = server.memory.receive();
        tokio::time::timeout(PATIENCE, other.wait_shared(5000))
            .await
            .expect("no place is held in the queue")
            .unwrap();
        drop(other);
        assert!(wire.is_waiting());
        assert!(poll!(pin!(wire.receive())).is_pending());
        let most = PATIENCE - Duration::from_secs(1);
        assert!(tokio::time::timeout(most, wire.receive()).await.is_err());
        drop(others);
        assert!(text(wire).await.0 == content);
    }

    #[cfg(feature = "operations")]
    #[tokio::test(start_paused = true)]
    async fn a_wait_for_memory_stops_while_nobody_reads() {
        let server = server(600_000);
        let (mut wire, mut peer) = server.wire(400_000);
        let content = "x".repeat(300_000);
        let sent = frame(1, true, content.as_bytes());
        let sending = tokio::spawn(async move {
            peer.write_all(&sent).await.unwrap();
            peer
        });
        let others = server
            .memory
            .try_reserve(super::super::Own::Ordinary, 590_000)
            .ok()
            .unwrap();
        pauses_while_it_waits(&server, &mut wire, others, &content).await;
        drop((wire, sending.await));
        assert_eq!(server.used(), 0);
    }

    #[tokio::test]
    async fn fragments_the_library_keeps_stay_charged_when_the_rest_is_given_up() {
        let server = server(600_000);
        let (mut wire, mut peer) = server.wire(400_000);
        for opcode in [1, 0] {
            for piece in frame(opcode, false, &[b'x'; 60_000]).chunks(20_000) {
                peer.write_all(piece).await.unwrap();
                assert!(poll!(pin!(wire.receive())).is_pending());
            }
        }
        let kept = server.used();
        assert!(kept >= 120_000);
        let others = server
            .memory
            .try_reserve(super::super::Own::Ordinary, server.capacity.free());
        assert!(others.is_ok());
        let part = &frame(0, false, &[b'x'; 60_000])[..20_000];
        peer.write_all(part).await.unwrap();
        assert!(poll!(pin!(wire.receive())).is_pending());
        let waits = |wire: &mut Wire<DuplexStream>| wire.gate().waiting.is_some();
        assert!(waits(&mut wire));
        wire.ignore_messages();
        assert!(poll!(pin!(wire.receive())).is_pending());
        assert!(!waits(&mut wire));
        drop(others);
        assert_eq!(server.used(), kept);
        drop(wire);
        assert_eq!(server.used(), 0);
    }

    #[tokio::test]
    async fn a_message_nobody_will_read_is_not_admitted_while_closing() {
        let server = server(600_000);
        let (mut wire, mut peer) = server.wire(400_000);
        let others = server
            .memory
            .try_reserve(super::super::Own::Ordinary, 590_000);
        let large = frame(1, true, &[b'x'; 300_000]);
        let (part, rest) = large.split_at(1000);
        peer.write_all(part).await.unwrap();
        assert!(poll!(pin!(wire.receive())).is_pending());
        wire.close();
        assert!(poll!(pin!(wire.receive())).is_pending());
        // It is read all the same, with those behind it, up to the Close.
        let mut rest = rest.to_vec();
        for (opcode, last) in [(1, false), (0, false), (9, true), (0, true), (2, true)] {
            rest.extend(frame(opcode, last, &[b'y'; 100]));
        }
        rest.extend(frame(8, true, &1000_u16.to_be_bytes()));
        let sending = tokio::spawn(async move {
            peer.write_all(&rest).await.unwrap();
            peer
        });
        let mut next = async || wire.receive().await.unwrap().unwrap().message;
        assert!(matches!(next().await, Message::Ping(_)));
        assert!(matches!(next().await, Message::Close(Some(_))));
        assert_eq!(server.used(), 590_000);
        drop((others, wire, sending.await.unwrap()));
        assert_eq!(server.used(), 0);
    }

    /// However the network cuts them, messages arrive as they were sent and
    /// everything charged for them is given back.
    #[tokio::test]
    async fn any_mix_of_messages_arrives_whole_and_leaves_nothing_charged() {
        let mut random = 7_u64;
        let mut next = move |below: usize| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) as usize % below
        };
        let lengths = [0, 5, 900, 1025, 5000, 16_384, 17_000, 40_000, 90_000];
        let server = server(2_000_000);
        let (mut wire, mut peer) = server.wire(100_000);
        let mut sent = Vec::new();
        let mut bytes = Vec::new();
        for index in 0..300 {
            let length = lengths[next(lengths.len())];
            let content = char::from(b'a' + (index % 26) as u8)
                .to_string()
                .repeat(length);
            if next(3) == 0 {
                let (first, rest) = content.split_at(next(length + 1));
                bytes.extend(frame(1, false, first.as_bytes()));
                bytes.extend(frame(9, true, b"between"));
                let (second, last) = rest.split_at(next(rest.len() + 1));
                bytes.extend(frame(0, false, second.as_bytes()));
                bytes.extend(frame(0, true, last.as_bytes()));
            } else {
                bytes.extend(frame(1, true, content.as_bytes()));
            }
            sent.push(content);
        }
        let mut cuts = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            let most = if next(4) == 0 { 20 } else { 30_000 };
            let end = (at + 1 + next(most)).min(bytes.len());
            cuts.push(at..end);
            at = end;
        }
        let writing = tokio::spawn(async move {
            for cut in cuts {
                peer.write_all(&bytes[cut]).await.unwrap();
                tokio::task::yield_now().await;
            }
            // The pongs are read so that the server can go on writing.
            peer
        });
        let mut kept = VecDeque::new();
        for content in sent {
            let (received, charge) = loop {
                let received = wire.receive().await.unwrap().unwrap();
                match received.message {
                    Message::Text(text) => break (text, received.charge),
                    _ => wire.flush().await.unwrap(),
                }
            };
            assert!(received.as_str() == content, "{} bytes", content.len());
            assert_eq!(charge.is_some(), content.len() > SMALL_BYTES);
            if let Some(charge) = &charge {
                assert!(charge.bytes() >= content.len());
            }
            kept.push_back((received, charge));
            if kept.len() > 3 {
                kept.pop_front();
            }
        }
        let _peer = writing.await.unwrap();
        kept.clear();
        assert!(poll!(pin!(wire.receive())).is_pending());
        assert_eq!(server.used(), 0);
    }

    #[tokio::test]
    async fn a_large_message_leaves_in_pieces_and_stays_charged_until_the_last() {
        let server = server(1_000_000);
        let (mut wire, peer) = server.wire(1000);
        let mut client = WebSocketStream::from_raw_socket(peer, Role::Client, None).await;
        let content = "y".repeat(500_000);
        let charge = server
            .memory
            .try_reserve(super::super::Own::Ordinary, content.len())
            .ok()
            .unwrap();
        wire.start_charged(Message::Text(content.clone().into()), Some(charge))
            .unwrap();
        assert!(poll!(wire.flush()).is_pending());
        assert_eq!(server.used(), content.len());
        assert!(wire.fragments > 1 && wire.fragments < 10);
        let (flushed, message) = tokio::join!(wire.flush(), client.next());
        flushed.unwrap();
        assert!(message.unwrap().unwrap().into_text().unwrap().as_str() == content);
        assert_eq!(server.used(), 0);
    }

    #[test]
    fn waking_is_not_lost_and_unrelated_wakes_do_not_read() {
        let interest = Arc::new(ReadInterest::default());
        assert!(!interest.waiting.swap(true, Ordering::AcqRel));
        // The read is parked; only its own waker lets the next one through.
        assert!(interest.waiting.swap(true, Ordering::AcqRel));
        waker_ref(&interest).wake_by_ref();
        assert!(!interest.waiting.load(Ordering::Acquire));
    }
}
