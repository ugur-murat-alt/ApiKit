use super::{
    wire::{CloseFrame, Handshake, Message, PongDeadline, Received, Wire, WireLimits, FRAME_BYTES},
    *,
};
use crate::AppState;
use axum::response::{IntoResponse, Response};
use futures_util::SinkExt;
use serde::de::DeserializeOwned;
use std::{future::Future, task::Poll};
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
    charge: Charge,
}

struct Codec<I, O> {
    kind: WebSocketCodec,
    expose: fn(Incoming<I>) -> I,
    decode: fn(Message, Charge) -> Result<Incoming<I>, ConnectionError>,
    encode: fn(&O, &mut Buffer) -> Result<(), ConnectionError>,
    encoded_size: fn(&O) -> Option<usize>,
    wire: fn(Vec<u8>) -> Result<WireData, ConnectionError>,
}

fn decode_json<I: DeserializeOwned>(
    message: Message,
    charge: Charge,
) -> Result<Incoming<I>, ConnectionError> {
    let Message::Text(text) = message else {
        return Err(ConnectionError::InvalidMessage);
    };
    let value = serde_json::from_str(text.as_str()).map_err(|_| ConnectionError::InvalidMessage)?;
    Ok(Incoming { value, charge })
}

#[cfg(feature = "byte-streams")]
fn decode_binary(
    message: Message,
    charge: Charge,
) -> Result<Incoming<axum::body::Bytes>, ConnectionError> {
    let Message::Binary(bytes) = message else {
        return Err(ConnectionError::InvalidMessage);
    };
    Ok(Incoming {
        // Compact the untrusted native backing allocation once. Keep
        // ownership separate until a caller actually requests cloneable Bytes.
        value: axum::body::Bytes::copy_from_slice(&bytes),
        charge,
    })
}

#[cfg(feature = "byte-streams")]
fn encode_binary(bytes: &axum::body::Bytes, buffer: &mut Buffer) -> Result<(), ConnectionError> {
    // A copied, right-sized backing buffer avoids retaining an unaccounted
    // allocation via a short application-provided Bytes slice.
    std::io::Write::write_all(buffer, bytes).map_err(|_| ConnectionError::MessageTooLarge)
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
            charge: Some(self.message.charge),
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
    upgrade: Handshake,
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
            expose: |Incoming { value, charge }| {
                drop(charge);
                value
            },
            encode: encode_json::<O>,
            encoded_size: |_| None,
            wire: text,
        },
    )
}

#[cfg(feature = "byte-streams")]
pub(crate) fn upgrade_binary<F, Fut>(
    upgrade: Handshake,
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
            expose: |message| capacity::retained_bytes(message.value, message.charge),
            encode: encode_binary,
            encoded_size: |bytes| Some(bytes.len()),
            wire: |bytes| Ok(WireData::Binary(bytes.into())),
        },
    )
}

fn upgrade_codec<I, O, F, Fut>(
    upgrade: Handshake,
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
        sealed: false,
        incoming: admission.policy.max_message_bytes,
        write_buffer: 0,
        patience: admission.policy.send_timeout,
        pace: admission.policy.pace(),
        // Its messages have no names by which an application could tell those
        // that must not be compressed.
        compression: None,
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

/// Hand the upgraded socket to `drive` inside one supervised task. The task owns
/// the admission, the pending handoff and the terminal outcome of every kind of
/// WebSocket route.
pub(crate) fn supervise<F, Fut>(
    upgrade: Handshake,
    state: AppState,
    admission: ConnectionAdmission,
    limits: WireLimits,
    drive: F,
) -> Response
where
    F: FnOnce(Wire, AppState, ConnectionAdmission, CancellationToken) -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    let marker = Connected::new(&admission);
    let (mut response, pending) = upgrade.accept(limits, admission.memory().clone());
    let tasks = state.tasks().clone();
    let span = tracing::info_span!(
        "api_connection",
        transport = "websocket",
        route = %admission.route,
        request_id = %admission.context.request_id(),
        trace_id = %admission.context.trace.trace_id(),
    );
    let spawned = tasks.spawn_admitted("realtime.websocket", move |task| {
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
                    socket = pending.connect() => socket?,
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
        return closing_error().into_response();
    }
    response.extensions_mut().insert(marker);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

async fn run<I, O, F, Fut>(
    mut socket: Wire,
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
            memory: Arc::downgrade(admission.memory()),
            encode: codec.encode,
            encoded_size: codec.encoded_size,
            wire: codec.wire,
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
    let mut pong = PongDeadline::new(admission.policy.heartbeat_timeout, admission.policy.pace());
    let mut peer_closed = false;
    enum SocketEvent {
        Application(Result<(), ConnectionError>),
        Outbound(Option<Outbound>),
        Incoming(Option<Result<Received, ConnectionError>>),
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
                _ = &mut idle => {
                    if !socket.is_receiving() {
                        return Err(ConnectionError::IdleTimeout);
                    }
                    activity.touch();
                    idle.set(activity.idle());
                    continue;
                },
                _ = async { tokio::time::sleep_until(pong.get().expect("awaiting pong")).await }, if pong.get().is_some() => {
                    if socket.is_receiving() {
                        pong.alive(Instant::now());
                        continue;
                    }
                    // The application runs in this task and may have kept it
                    // from an answer that is here already: let the network
                    // report, then look once more.
                    tokio::task::yield_now().await;
                    match futures_util::poll!(std::future::poll_fn(|cx| socket.poll_message(cx))) {
                        Poll::Ready(incoming) => SocketEvent::Incoming(incoming),
                        Poll::Pending => return Err(ConnectionError::HeartbeatTimeout),
                    }
                },
                event = async {
                    tokio::select! {
                        result = async { application.as_mut().expect("enabled application").as_mut().await }, if application.is_some() => SocketEvent::Application(result),
                        outbound = outgoing.recv() => SocketEvent::Outbound(outbound),
                        incoming = std::future::poll_fn(|cx| socket.poll_message(cx)) => SocketEvent::Incoming(incoming),
                        _ = heartbeat.tick(), if pong.get().is_none() => SocketEvent::Heartbeat,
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
                    pong.sent(message.len());
                    let since = pong.get().map(|_| Instant::now());
                    let result =
                        write_charged(&mut socket, message, outbound.charge, admission, task).await;
                    // Nothing was read meanwhile; an answer may be waiting.
                    if let Some(since) = since {
                        pong.delay(since.elapsed());
                    }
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
                    let Received {
                        message, charge, ..
                    } = message?;
                    if !matches!(message, Message::Pong(_)) {
                        pong.alive(Instant::now());
                    }
                    match message {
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
                            let decoded = if bytes > admission.policy.max_message_bytes {
                                Err(ConnectionError::MessageTooLarge)
                            } else {
                                match reserve_queued(bytes, admission, task).await {
                                    Ok(charge) => (codec.decode)(message, charge),
                                    Err(error) => Err(error),
                                }
                            };
                            drop(charge);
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
                            if payload.as_ref() == sequence.to_be_bytes().as_slice() {
                                pong.answered();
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
                        Message::Frame(_) => {}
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
                    pong.pinged(Instant::now());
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
        None,
        peer_closed,
        &admission.policy,
        None,
    )
    .await;
    result
}

async fn write(
    socket: &mut Wire,
    message: Message,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
) -> Result<(), ConnectionError> {
    write_charged(socket, message, None, admission, task).await
}

/// A message longer than one frame has the send timeout for every piece, or what
/// it needs at the slowest accepted pace, and for the whole of it the time of
/// that pace.
async fn write_charged(
    socket: &mut Wire,
    message: Message,
    charge: Option<Charge>,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
) -> Result<(), ConnectionError> {
    let pace = admission.policy.pace();
    let patience = pace.patience(admission.policy.send_timeout, FRAME_BYTES);
    let bytes = message.len() as u64;
    let since = Instant::now();
    let ready = std::future::poll_fn(|cx| socket.poll_ready_unpin(cx));
    io_within(patience, ready, admission, task).await?;
    socket.start_charged(message, charge)?;
    let mut sent = socket.fragments;
    loop {
        // Moves on whenever a piece has left; the last call ends with the flush.
        let progress = std::future::poll_fn(|cx| {
            let flushed = socket.poll_flush_unpin(cx);
            if flushed.is_pending() && socket.fragments != sent {
                sent = socket.fragments;
                return Poll::Ready(Ok(false));
            }
            flushed.map_ok(|()| true)
        });
        if io_within(patience, progress, admission, task).await? {
            return Ok(());
        }
        if Instant::now() >= pace.deadline(since, bytes, patience) {
            admission.context.fail(ConnectionError::Backpressure);
            return Err(ConnectionError::Backpressure);
        }
    }
}

/// The connection's own limit is met by closing it; memory that others use is
/// waited for.
async fn reserve_queued(
    bytes: usize,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
) -> Result<Charge, ConnectionError> {
    let mut charge = admission.memory().claim(Own::Ordinary, bytes)?;
    if charge.take_shared(bytes).is_err() {
        io_budget(charge.wait_shared(bytes), admission, task)
            .await
            .map_err(|error| match error {
                ConnectionError::Backpressure => ConnectionError::Capacity,
                error => error,
            })?;
    }
    Ok(charge)
}

async fn io_budget<T>(
    operation: impl Future<Output = Result<T, ConnectionError>>,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
) -> Result<T, ConnectionError> {
    io_within(admission.policy.send_timeout, operation, admission, task).await
}

async fn io_within<T>(
    patience: Duration,
    operation: impl Future<Output = Result<T, ConnectionError>>,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
) -> Result<T, ConnectionError> {
    admission.context.check()?;
    let deadline = admission.context.deadline.min(Instant::now() + patience);
    if task.is_cancelled() {
        return Err(ConnectionError::Cancelled);
    }
    tokio::pin!(operation);
    // A ready write never parks. Register cancellation and timeouts only
    // for a pending operation, using the original absolute deadline.
    if let Poll::Ready(result) = futures_util::poll!(operation.as_mut()) {
        let value = result?;
        return admission.context.check().map(|()| value);
    }
    tokio::select! {
        biased;
        _ = admission.context.cancellation.cancelled() => Err(admission.context.cancellation_error()),
        _ = task.cancelled() => Err(ConnectionError::Cancelled),
        result = tokio::time::timeout_at(deadline, operation) => {
            match result {
                Ok(Ok(value)) => admission.context.check().map(|()| value),
                Ok(Err(error)) => Err(error),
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

/// Waits for the peer's Close until `until`, or for at most a second. What the
/// network has not delivered when the socket is dropped can be lost.
pub(crate) async fn close_socket(
    socket: &mut Wire,
    error: Option<ConnectionError>,
    own: Option<CloseReason>,
    peer_closed: bool,
    policy: &ConnectionPolicy,
    until: Option<Instant>,
) {
    let usual = Instant::now() + policy.send_timeout.min(Duration::from_secs(1));
    let deadline = until.map_or(usual, |until| until.max(usual));
    socket.close();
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
            Some(ConnectionError::Backpressure | ConnectionError::Capacity) => 1013,
            Some(ConnectionError::Refused {
                retry_after: Some(_),
                ..
            }) => 1013,
            Some(ConnectionError::Application | ConnectionError::Serialization) => 1011,
            _ => 1008,
        };
        let own = own.or_else(|| policy.close_rule.as_ref()?.choose(error?));
        let CloseReason { code, text } = own.unwrap_or_else(|| {
            let reason = error.map_or("realtime_complete", ConnectionError::code);
            CloseReason::cut(code, reason.into())
        });
        if socket
            .send(Message::Close(Some(CloseFrame {
                code: code.into(),
                reason: text.as_ref().into(),
            })))
            .await
            .is_ok()
        {
            while let Some(Ok(received)) = socket.receive().await {
                if matches!(received.message, Message::Close(_)) {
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
                max_lifetime: Some(lifetime),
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
            None,
            &OperationContext::new(
                Instant::now() + Duration::from_secs(1),
                CancellationToken::new(),
            ),
            "native-wire-budget".into(),
        )
        .unwrap()
    }

    #[tokio::test]
    async fn cancelled_task_does_not_poll_ready_wire_write() {
        let admission = admission(Duration::from_secs(1), Duration::from_secs(2));
        let task = CancellationToken::new();
        task.cancel();
        let write = async { panic!("a cancelled task must not start a write") };
        let write: std::pin::Pin<Box<dyn Future<Output = Result<(), _>>>> = Box::pin(write);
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
        let result = io_budget(
            pending::<Result<(), _>>(),
            &admission,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(result, Err(ConnectionError::Backpressure));
        admission.context.cancel();
        assert_eq!(escaped.check(), Err(ConnectionError::Backpressure));
    }

    #[tokio::test(start_paused = true)]
    async fn native_io_connection_deadline_retains_expiry_instead_of_backpressure() {
        let admission = admission(Duration::from_secs(1), Duration::from_millis(10));
        let escaped = admission.context.clone();
        let result = io_budget(
            pending::<Result<(), _>>(),
            &admission,
            &CancellationToken::new(),
        )
        .await;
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
            pending::<Result<(), _>>().await
        };
        let result = io_budget(operation, &admission, &CancellationToken::new()).await;
        cancel.await.unwrap();
        assert_eq!(result, Err(ConnectionError::Cancelled));
        assert_eq!(escaped.check(), Err(ConnectionError::Cancelled));
    }
}
