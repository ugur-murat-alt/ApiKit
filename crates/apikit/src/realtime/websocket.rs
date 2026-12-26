use super::*;
use crate::AppState;
use axum::{
    extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    response::{IntoResponse, Response},
};
use futures_util::{
    task::{waker_ref, ArcWake, AtomicWaker},
    SinkExt, Stream,
};
use serde::de::DeserializeOwned;
use std::future::Future;
use std::{
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll},
};
use tokio::sync::oneshot;
use tracing::Instrument;

/// Declared application-message encoding. Native control frames remain native.
/// No transform, codec guessing, payload encryption or extension is negotiated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebSocketCodec {
    Json,
    #[cfg(feature = "byte-streams")]
    OpaqueBinary,
}

impl WebSocketCodec {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Json => "json",
            #[cfg(feature = "byte-streams")]
            Self::OpaqueBinary => "opaque-binary",
        }
    }

    pub const fn framing(self) -> &'static str {
        match self {
            Self::Json => "text-message",
            #[cfg(feature = "byte-streams")]
            Self::OpaqueBinary => "binary-message",
        }
    }

    fn accepts(self, message: &Message) -> bool {
        match (self, message) {
            (Self::Json, Message::Text(_)) => true,
            #[cfg(feature = "byte-streams")]
            (Self::OpaqueBinary, Message::Binary(_)) => true,
            _ => false,
        }
    }
}

struct Incoming<T> {
    value: T,
    reservation: ByteReservation,
}

struct Codec<I, O> {
    kind: WebSocketCodec,
    expose: fn(Incoming<I>) -> I,
    decode: fn(Message, ByteReservation) -> Result<Incoming<I>, ConnectionError>,
    encode: fn(&O, usize) -> Result<WireData, ConnectionError>,
    encoded_size: fn(&O) -> Option<usize>,
}

fn decode_json<I: DeserializeOwned>(
    message: Message,
    reservation: ByteReservation,
) -> Result<Incoming<I>, ConnectionError> {
    let Message::Text(text) = message else {
        return Err(ConnectionError::InvalidMessage);
    };
    let value = serde_json::from_str(text.as_str()).map_err(|_| ConnectionError::InvalidMessage)?;
    Ok(Incoming { value, reservation })
}

#[cfg(feature = "byte-streams")]
fn decode_binary(
    message: Message,
    reservation: ByteReservation,
) -> Result<Incoming<axum::body::Bytes>, ConnectionError> {
    let Message::Binary(bytes) = message else {
        return Err(ConnectionError::InvalidMessage);
    };
    Ok(Incoming {
        // Compact the untrusted native backing allocation once. Keep
        // ownership separate until a caller actually requests cloneable Bytes.
        value: axum::body::Bytes::copy_from_slice(&bytes),
        reservation,
    })
}

#[cfg(feature = "byte-streams")]
fn encode_binary(bytes: &axum::body::Bytes, limit: usize) -> Result<WireData, ConnectionError> {
    if bytes.len() > limit {
        return Err(ConnectionError::MessageTooLarge);
    }
    // A copied, right-sized backing buffer avoids retaining an unaccounted
    // allocation via a short application-provided Bytes slice.
    Ok(WireData::Binary(axum::body::Bytes::copy_from_slice(bytes)))
}

/// Typed JSON messages over an owned native Axum WebSocket.
///
/// Incoming application messages have a bounded queue. Control frames stay in
/// the native transport; neither Ping nor Pong counts as application activity.
pub struct WebSocketConnection<I, O> {
    #[cfg(feature = "byte-streams")]
    codec: WebSocketCodec,
    expose: fn(Incoming<I>) -> I,
    incoming: mpsc::Receiver<Incoming<I>>,
    sender: MessageSender<O>,
    context: ConnectionContext,
}

/// Complete binary messages; native WebSocket fragmentation is reassembled by
/// Axum/Tungstenite within the same maximum message bound. Retained Bytes and
/// their slices keep their byte/admission charge until the final clone drops.
#[cfg(feature = "byte-streams")]
pub type BinaryWebSocketConnection = WebSocketConnection<axum::body::Bytes, axum::body::Bytes>;

/// One complete binary message bound to its original connection. The
/// native message is compacted on ingress. Forwarding moves that same
/// charged payload into the bounded output queue.
#[cfg(feature = "byte-streams")]
pub struct BinaryMessage<'a> {
    message: Incoming<axum::body::Bytes>,
    sender: &'a MessageSender<axum::body::Bytes>,
}

#[cfg(feature = "byte-streams")]
impl BinaryMessage<'_> {
    pub fn as_bytes(&self) -> &[u8] {
        &self.message.value
    }

    /// Queue this unchanged message on its originating connection. The
    /// reservation follows the payload until transport completion or drop.
    pub async fn forward(self) -> Result<(), ConnectionError> {
        let (_, permit) = self.sender.queue_slot().await?;
        self.sender.context.check()?;
        permit.send(Outbound {
            data: WireData::Binary(self.message.value),
            event: None,
            id: None,
            _reservation: self.message.reservation,
        });
        self.sender.activity.touch();
        Ok(())
    }
}

#[cfg(feature = "byte-streams")]
impl BinaryWebSocketConnection {
    /// Inspect and optionally return a message without making a second copy.
    /// Use recv and send for retained, transformed or cross-connection data.
    pub async fn recv_binary(&mut self) -> Result<Option<BinaryMessage<'_>>, ConnectionError> {
        // A JSON route may also use Bytes for both type parameters.
        if self.codec != WebSocketCodec::OpaqueBinary {
            return Err(ConnectionError::InvalidMessage);
        }
        Ok(self.recv_incoming().await?.map(|message| BinaryMessage {
            message,
            sender: &self.sender,
        }))
    }
}

impl<I: Send, O: Send> WebSocketConnection<I, O> {
    pub fn context(&self) -> &ConnectionContext {
        &self.context
    }

    pub fn sender(&self) -> MessageSender<O> {
        self.sender.clone()
    }

    pub async fn recv(&mut self) -> Result<Option<I>, ConnectionError> {
        Ok(self.recv_incoming().await?.map(self.expose))
    }

    async fn recv_incoming(&mut self) -> Result<Option<Incoming<I>>, ConnectionError> {
        self.context.check()?;
        tokio::select! {
            biased;
            _ = self.context.cancellation.cancelled() => Err(self.context.cancellation_error()),
            _ = tokio::time::sleep_until(self.context.deadline) => Err(ConnectionError::Expired),
            message = self.incoming.recv() => {
                self.context.check()?;
                Ok(message)
            }
        }
    }

    pub async fn send(&self, message: O) -> Result<(), ConnectionError> {
        self.sender.send(message).await
    }

    pub fn close(&self) {
        self.context.cancel();
    }
}

pub(crate) fn upgrade<I, O, F, Fut>(
    upgrade: WebSocketUpgrade,
    state: AppState,
    admission: ConnectionAdmission,
    handler: F,
) -> Response
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(AppState, WebSocketConnection<I, O>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    upgrade_codec(
        upgrade,
        state,
        admission,
        handler,
        Codec {
            kind: WebSocketCodec::Json,
            decode: decode_json::<I>,
            expose: |Incoming { value, reservation }| {
                drop(reservation);
                value
            },
            encode: encode_json::<O>,
            encoded_size: |_| None,
        },
    )
}

#[cfg(feature = "byte-streams")]
pub(crate) fn upgrade_binary<F, Fut>(
    upgrade: WebSocketUpgrade,
    state: AppState,
    admission: ConnectionAdmission,
    handler: F,
) -> Response
where
    F: Fn(AppState, BinaryWebSocketConnection) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    upgrade_codec(
        upgrade,
        state,
        admission,
        handler,
        Codec {
            kind: WebSocketCodec::OpaqueBinary,
            decode: decode_binary,
            expose: |message| capacity::retained_bytes(message.value, message.reservation),
            encode: encode_binary,
            encoded_size: |bytes| Some(bytes.len()),
        },
    )
}

fn upgrade_codec<I, O, F, Fut>(
    upgrade: WebSocketUpgrade,
    state: AppState,
    admission: ConnectionAdmission,
    handler: F,
    codec: Codec<I, O>,
) -> Response
where
    I: Send + 'static,
    O: Send + 'static,
    F: Fn(AppState, WebSocketConnection<I, O>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    let limits = WireLimits {
        incoming: admission.policy.max_message_bytes,
        write_buffer: 0,
        outgoing: admission.policy.max_message_bytes,
    };
    supervise(
        upgrade,
        state,
        admission,
        limits,
        move |socket, state, admission, task| async move {
            run(socket, state, &admission, &task, handler, codec).await
        },
    )
}

/// Native buffer bounds of one upgraded socket.
pub(crate) struct WireLimits {
    pub incoming: usize,
    pub write_buffer: usize,
    pub outgoing: usize,
}

/// Hand the upgraded socket to `drive` inside one supervised task. The task owns
/// the admission, the pending handoff and the terminal outcome of every kind of
/// WebSocket route.
pub(crate) fn supervise<F, Fut>(
    upgrade: WebSocketUpgrade,
    state: AppState,
    admission: ConnectionAdmission,
    limits: WireLimits,
    drive: F,
) -> Response
where
    F: FnOnce(WebSocket, AppState, ConnectionAdmission, CancellationToken) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    let marker = Connected::new(&admission);
    let failed = admission.context.cancellation.clone();
    let (sender, receiver) = oneshot::channel::<WebSocket>();
    let tasks = state.tasks().clone();
    let span = tracing::info_span!(
        "api_connection",
        transport = "websocket",
        route = %admission.route,
        request_id = %admission.context.request_id(),
        trace_id = %admission.context.trace.trace_id(),
    );
    let spawned = tasks.spawn_named("realtime.websocket", move |task| {
        let cancel_on_drop = admission.context.cancellation.clone().drop_guard();
        async move {
            let _cancel_on_drop = cancel_on_drop;
            let result = async {
                admission.wait_accepted(&task).await?;
                // The response is committed: native upgrade gets a separate,
                // finite handoff budget within the connection lifetime.
                let upgrade_deadline = admission
                    .context
                    .deadline
                    .min(Instant::now() + admission.policy.send_timeout);
                let socket = tokio::select! {
                    biased;
                    _ = admission.context.cancellation.cancelled() => return Err(admission.context.cancellation_error()),
                    _ = task.cancelled() => return Err(ConnectionError::Cancelled),
                    socket = receiver => socket.map_err(|_| ConnectionError::Closed)?,
                    _ = tokio::time::sleep_until(upgrade_deadline) => return Err(ConnectionError::Expired),
                };
                drive(socket, state, admission.clone(), task).await
            }
            .await;
            admission.finish(&result);
            admission.context.cancel();
            // Client/protocol/timeout outcomes belong to connection metrics.
            // Panics are still captured by the sole TaskSupervisor.
            Ok(())
        }
        .instrument(span)
    });
    if spawned.is_err() {
        return capacity_error().into_response();
    }
    let mut response = upgrade
        .read_buffer_size(limits.incoming.min(16 * 1024))
        .write_buffer_size(limits.write_buffer)
        .max_write_buffer_size(limits.write_buffer + limits.outgoing + 1024)
        .max_message_size(limits.incoming)
        .max_frame_size(limits.incoming.max(125))
        .on_failed_upgrade(move |_| failed.cancel())
        .on_upgrade(move |socket| async move {
            // The supervisor already owns the bounded pending handoff. Axum's
            // callback only transfers the native socket and returns immediately.
            let _ = sender.send(socket);
        });
    response.extensions_mut().insert(marker);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

// A pending socket read needs another poll only when its own waker fires.
// Queue and timer activity otherwise re-enters the native frame decoder
// and clears a read buffer even when no new network input has arrived.
#[derive(Default)]
pub(crate) struct ReadInterest {
    waiting: AtomicBool,
    parent: AtomicWaker,
}

impl ArcWake for ReadInterest {
    fn wake_by_ref(this: &Arc<Self>) {
        this.waiting.store(false, Ordering::Release);
        this.parent.wake();
    }
}

impl ReadInterest {
    pub(crate) fn poll<S: Stream + Unpin>(
        self: &Arc<Self>,
        stream: &mut S,
        cx: &mut Context<'_>,
    ) -> Poll<Option<S::Item>> {
        self.parent.register(cx.waker());
        if self.waiting.swap(true, Ordering::AcqRel) {
            return Poll::Pending;
        }
        let waker = waker_ref(self);
        let result = Pin::new(stream).poll_next(&mut Context::from_waker(&waker));
        if result.is_ready() {
            // The next frame might already be buffered in the codec.
            self.waiting.store(false, Ordering::Release);
        }
        result
    }
}

async fn run<I, O, F, Fut>(
    mut socket: WebSocket,
    state: AppState,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
    handler: F,
    codec: Codec<I, O>,
) -> Result<(), ConnectionError>
where
    I: Send + 'static,
    O: Send + 'static,
    F: Fn(AppState, WebSocketConnection<I, O>) -> Fut,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    admission.context.check()?;
    let (incoming, received) = mpsc::channel(admission.policy.queue_capacity);
    let (sender, mut outgoing) = mpsc::channel(admission.policy.queue_capacity);
    let activity = Activity::new(admission.context.deadline, admission.policy.idle_timeout);
    let connection = WebSocketConnection {
        #[cfg(feature = "byte-streams")]
        codec: codec.kind,
        expose: codec.expose,
        incoming: received,
        sender: MessageSender {
            sender,
            context: admission.context.clone(),
            policy: admission.policy.clone(),
            activity: activity.clone(),
            window: Arc::downgrade(&admission.lease.window),
            encode: codec.encode,
            encoded_size: codec.encoded_size,
        },
        context: admission.context.clone(),
    };
    let mut application = Some(Box::pin(handler(state, connection)));
    let mut drain_deadline = None;
    let mut heartbeat = tokio::time::interval_at(
        Instant::now() + admission.policy.heartbeat_interval,
        admission.policy.heartbeat_interval,
    );
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut sequence = 0_u64;
    let mut pending_pong: Option<(u64, Instant)> = None;
    let mut peer_closed = false;
    let read = Arc::new(ReadInterest::default());
    enum SocketEvent {
        Application(Result<(), ConnectionError>),
        Outbound(Option<Outbound>),
        Incoming(Option<Result<Message, axum::Error>>),
        Heartbeat,
    }
    let drive = async {
        // Only idle, drain and heartbeat depend on events in this loop.
        let idle = activity.idle();
        tokio::pin!(idle);
        loop {
            // A continuously ready stream need never yield to the outer select.
            admission.context.check()?;
            if task.is_cancelled() {
                return Err(ConnectionError::Cancelled);
            }
            // A disabled select branch still constructs its future. Delay
            // timer creation until a close or ping actually needs a deadline.
            // Cancellation/deadlines have priority; ready application/data/control
            // IO is selected fairly so a busy sender cannot starve reads or Ping.
            let event = tokio::select! {
                biased;
                _ = async { tokio::time::sleep_until(drain_deadline.expect("draining")).await }, if drain_deadline.is_some() => {
                    return Err(ConnectionError::Backpressure);
                },
                _ = &mut idle => return Err(ConnectionError::IdleTimeout),
                _ = async { tokio::time::sleep_until(pending_pong.expect("awaiting pong").1).await }, if pending_pong.is_some() => {
                    return Err(ConnectionError::HeartbeatTimeout);
                },
                event = async {
                    tokio::select! {
                        result = async { application.as_mut().expect("enabled application").as_mut().await }, if application.is_some() => SocketEvent::Application(result),
                        outbound = outgoing.recv() => SocketEvent::Outbound(outbound),
                        incoming = std::future::poll_fn(|cx| read.poll(&mut socket, cx)) => SocketEvent::Incoming(incoming),
                        _ = heartbeat.tick(), if pending_pong.is_none() => SocketEvent::Heartbeat,
                    }
                } => event,
            };
            match event {
                SocketEvent::Application(result) => {
                    result?;
                    application = None;
                    outgoing.close();
                    drain_deadline = Some(Instant::now() + admission.policy.send_timeout);
                }
                SocketEvent::Outbound(outbound) => {
                    let Some(outbound) = outbound else {
                        return Ok(());
                    };
                    debug_assert!(outbound.event.is_none() && outbound.id.is_none());
                    let observation = admission
                        .metrics
                        .as_ref()
                        .map(|metrics| metrics.sent.start());
                    let message = match outbound.data {
                        WireData::Text(text) => Message::Text(text.into()),
                        #[cfg(feature = "byte-streams")]
                        WireData::Binary(bytes) => Message::Binary(bytes),
                    };
                    let result = write(&mut socket, message, admission, task).await;
                    if let Some(observation) = observation {
                        observation.finish(
                            result.map_or_else(ConnectionError::outcome, |_| {
                                OperationOutcome::Success
                            }),
                        );
                    }
                    result?;
                    activity.touch();
                }
                SocketEvent::Incoming(message) => {
                    let Some(message) = message else {
                        return Ok(());
                    };
                    match message.map_err(|_| ConnectionError::Protocol)? {
                        message @ (Message::Text(_) | Message::Binary(_)) => {
                            if !codec.kind.accepts(&message) {
                                return Err(ConnectionError::InvalidMessage);
                            }
                            if application.is_none() {
                                continue;
                            }
                            let observation = admission
                                .metrics
                                .as_ref()
                                .map(|metrics| metrics.received.start());
                            let bytes = match &message {
                                Message::Text(text) => text.len(),
                                Message::Binary(bytes) => bytes.len(),
                                _ => unreachable!("application message"),
                            };
                            let decoded =
                                if bytes > admission.policy.max_message_bytes {
                                    Err(ConnectionError::MessageTooLarge)
                                } else {
                                    admission.lease.window.try_reserve(bytes).and_then(
                                        |reservation| (codec.decode)(message, reservation),
                                    )
                                };
                            let accepted = decoded.and_then(|decoded| {
                                incoming.try_send(decoded).map_err(|error| match error {
                                    mpsc::error::TrySendError::Full(_) => {
                                        ConnectionError::Backpressure
                                    }
                                    mpsc::error::TrySendError::Closed(_) => ConnectionError::Closed,
                                })
                            });
                            if let Some(observation) = observation {
                                observation.finish(
                                    accepted.map_or_else(ConnectionError::outcome, |_| {
                                        OperationOutcome::Success
                                    }),
                                );
                            }
                            accepted?;
                            activity.touch();
                        }
                        Message::Pong(payload) => {
                            if pending_pong.is_some_and(|(nonce, _)| {
                                payload.as_ref() == nonce.to_be_bytes().as_slice()
                            }) {
                                pending_pong = None;
                            }
                        }
                        Message::Ping(_) => {
                            // Tungstenite queues the native Pong; flush it under
                            // the same bounded write policy even on receive-only IO.
                            io_budget(socket.flush(), admission, task).await?;
                        }
                        Message::Close(_) => {
                            peer_closed = true;
                            return Ok(());
                        }
                    }
                }
                SocketEvent::Heartbeat => {
                    sequence = sequence.wrapping_add(1);
                    write(
                        &mut socket,
                        Message::Ping(sequence.to_be_bytes().to_vec().into()),
                        admission,
                        task,
                    )
                    .await?;
                    pending_pong = Some((
                        sequence,
                        Instant::now() + admission.policy.heartbeat_timeout,
                    ));
                }
            }
        }
    };
    // Register lifetime and cancellation once per driver poll, not per frame.
    // A parked application, read or write remains interruptible.
    let result = tokio::select! {
        biased;
        _ = admission.context.cancellation.cancelled() => Err(admission.context.cancellation_error()),
        _ = task.cancelled() => Err(ConnectionError::Cancelled),
        _ = tokio::time::sleep_until(admission.context.deadline) => Err(ConnectionError::Expired),
        result = drive => result,
    };
    // A terminal decision invalidates escaped operations immediately, before
    // waiting for the peer's bounded close acknowledgement.
    if let Err(error) = result {
        admission.context.fail(error);
    } else {
        admission.context.cancel();
    }
    // Drop application futures before closing the wire; no handler remains able
    // to access resources after a terminal connection decision.
    drop(application);
    drop(incoming);
    outgoing.close();
    close_socket(
        &mut socket,
        result.as_ref().err().copied(),
        peer_closed,
        admission.policy.send_timeout,
    )
    .await;
    result
}

async fn write(
    socket: &mut WebSocket,
    message: Message,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
) -> Result<(), ConnectionError> {
    io_budget(socket.send(message), admission, task).await
}

async fn io_budget(
    operation: impl Future<Output = Result<(), axum::Error>>,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
) -> Result<(), ConnectionError> {
    admission.context.check()?;
    let deadline = admission
        .context
        .deadline
        .min(Instant::now() + admission.policy.send_timeout);
    if task.is_cancelled() {
        return Err(ConnectionError::Cancelled);
    }
    tokio::pin!(operation);
    // A ready write never parks. Register cancellation and timeouts only
    // for a pending operation, using the original absolute deadline.
    if let Poll::Ready(result) = futures_util::poll!(operation.as_mut()) {
        result.map_err(|_| ConnectionError::Closed)?;
        return admission.context.check();
    }
    tokio::select! {
        biased;
        _ = admission.context.cancellation.cancelled() => Err(admission.context.cancellation_error()),
        _ = task.cancelled() => Err(ConnectionError::Cancelled),
        result = tokio::time::timeout_at(deadline, operation) => {
            match result {
                Ok(Ok(())) => admission.context.check(),
                Ok(Err(_)) => Err(ConnectionError::Closed),
                Err(_) => {
                    let error = if Instant::now() >= admission.context.deadline {
                        ConnectionError::Expired
                    } else {
                        ConnectionError::Backpressure
                    };
                    // Queue-send timeouts already preserve this terminal cause.
                    // Native wire backpressure must also remain visible through
                    // escaped context/sender handles after the worker closes.
                    admission.context.fail(error);
                    Err(error)
                },
            }
        }
    }
}

pub(crate) async fn close_socket(
    socket: &mut WebSocket,
    error: Option<ConnectionError>,
    peer_closed: bool,
    timeout: Duration,
) {
    let deadline = Instant::now() + timeout.min(Duration::from_secs(1));
    let close = async {
        if peer_closed {
            // Reading Close queues the native reply. Flush it before dropping IO.
            let _ = socket.flush().await;
            return;
        }
        let code = match error {
            None | Some(ConnectionError::Closed) => 1000,
            Some(ConnectionError::Cancelled) => 1001,
            Some(ConnectionError::MessageTooLarge) => 1009,
            Some(ConnectionError::InvalidMessage) => 1007,
            Some(ConnectionError::Backpressure) => 1013,
            Some(ConnectionError::Application | ConnectionError::Serialization) => 1011,
            _ => 1008,
        };
        let reason = error.map_or("realtime_complete", ConnectionError::code);
        if socket
            .send(Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            })))
            .await
            .is_ok()
        {
            while let Some(Ok(message)) = socket.recv().await {
                if matches!(message, Message::Close(_)) {
                    break;
                }
            }
        }
    };
    let _ = tokio::time::timeout_at(deadline, close).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;

    fn admission(send_timeout: Duration, lifetime: Duration) -> ConnectionAdmission {
        ConnectionRuntime::new(
            ConnectionPolicy {
                send_timeout,
                max_lifetime: lifetime,
                ..ConnectionPolicy::default()
            },
            CancellationToken::new(),
            None,
            "/native-wire-budget",
        )
        .unwrap()
        .admit(
            &HeaderMap::new(),
            None,
            TraceContext::new_root(),
            "native-wire-budget".into(),
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap()
    }

    #[test]
    fn pending_read_sleeps_through_unrelated_wakes_and_drains_buffered_frames() {
        use std::cell::Cell;
        use std::task::Waker;

        let calls = Cell::new(0);
        let wake = Cell::new(None);
        let mut source = futures_util::stream::poll_fn(|cx| {
            calls.set(calls.get() + 1);
            match calls.get() {
                1 => {
                    wake.set(Some(cx.waker().clone()));
                    Poll::Pending
                }
                2 | 3 => Poll::Ready(Some(calls.get())),
                _ => Poll::Ready(None),
            }
        });
        let read = Arc::new(ReadInterest::default());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(read.poll(&mut source, &mut cx).is_pending());
        assert!(read.poll(&mut source, &mut cx).is_pending());
        assert_eq!(calls.get(), 1);
        wake.take().unwrap().wake();
        assert_eq!(read.poll(&mut source, &mut cx), Poll::Ready(Some(2)));
        assert_eq!(read.poll(&mut source, &mut cx), Poll::Ready(Some(3)));
        assert_eq!(read.poll(&mut source, &mut cx), Poll::Ready(None));
    }

    #[test]
    fn read_waking_inside_pending_poll_is_not_lost() {
        let mut first = true;
        let mut source = futures_util::stream::poll_fn(|cx| {
            if std::mem::take(&mut first) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(Some(7))
            }
        });
        let read = Arc::new(ReadInterest::default());
        let mut cx = Context::from_waker(std::task::Waker::noop());
        assert!(read.poll(&mut source, &mut cx).is_pending());
        assert_eq!(read.poll(&mut source, &mut cx), Poll::Ready(Some(7)));
    }

    #[tokio::test]
    async fn cancelled_task_does_not_poll_ready_wire_write() {
        let admission = admission(Duration::from_secs(1), Duration::from_secs(2));
        let task = CancellationToken::new();
        task.cancel();
        let write = async { panic!("a cancelled task must not start a write") };
        assert_eq!(
            io_budget(write, &admission, &task).await,
            Err(ConnectionError::Cancelled)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn persistent_idle_waiter_rechecks_activity_at_its_original_deadline() {
        let activity = Activity::new(
            Instant::now() + Duration::from_secs(60),
            Duration::from_secs(5),
        );
        let idle = activity.idle();
        tokio::pin!(idle);
        assert!(futures_util::poll!(&mut idle).is_pending());
        tokio::time::advance(Duration::from_secs(4)).await;
        activity.touch();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(futures_util::poll!(&mut idle).is_pending());
        tokio::time::advance(Duration::from_secs(3)).await;
        assert!(futures_util::poll!(&mut idle).is_pending());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(futures_util::poll!(&mut idle).is_ready());
    }

    #[tokio::test(start_paused = true)]
    async fn native_io_send_timeout_retains_backpressure_for_escaped_context() {
        let admission = admission(Duration::from_millis(10), Duration::from_secs(1));
        let escaped = admission.context.clone();
        let result = io_budget(pending(), &admission, &CancellationToken::new()).await;
        assert_eq!(result, Err(ConnectionError::Backpressure));
        admission.context.cancel();
        assert_eq!(escaped.check(), Err(ConnectionError::Backpressure));
    }

    #[tokio::test(start_paused = true)]
    async fn native_io_connection_deadline_retains_expiry_instead_of_backpressure() {
        let admission = admission(Duration::from_secs(1), Duration::from_millis(10));
        let escaped = admission.context.clone();
        let result = io_budget(pending(), &admission, &CancellationToken::new()).await;
        assert_eq!(result, Err(ConnectionError::Expired));
        admission.context.cancel();
        assert_eq!(escaped.check(), Err(ConnectionError::Expired));
    }

    #[tokio::test(start_paused = true)]
    async fn native_io_explicit_cancellation_stays_cancelled() {
        let admission = admission(Duration::from_secs(1), Duration::from_secs(2));
        let escaped = admission.context.clone();
        let entered = Arc::new(tokio::sync::Notify::new());
        let cancel_entered = entered.clone();
        let cancel_context = escaped.clone();
        let cancel = tokio::spawn(async move {
            cancel_entered.notified().await;
            cancel_context.cancel();
        });
        let operation = async move {
            entered.notify_one();
            pending().await
        };
        let result = io_budget(operation, &admission, &CancellationToken::new()).await;
        cancel.await.unwrap();
        assert_eq!(result, Err(ConnectionError::Cancelled));
        assert_eq!(escaped.check(), Err(ConnectionError::Cancelled));
    }
}
