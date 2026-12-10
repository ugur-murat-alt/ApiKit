use super::*;
use crate::AppState;
use axum::{
    extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
    response::{IntoResponse, Response},
};
use futures_util::SinkExt;
use serde::de::DeserializeOwned;
use std::future::Future;
use tokio::sync::oneshot;
use tracing::Instrument;

/// Typed JSON messages over an owned native Axum WebSocket.
///
/// Incoming application messages have a bounded queue. Control frames stay in
/// the native transport; neither Ping nor Pong counts as application activity.
pub struct WebSocketConnection<I, O> {
    incoming: mpsc::Receiver<I>,
    sender: MessageSender<O>,
    context: ConnectionContext,
}

impl<I: Send, O: Serialize + Send> WebSocketConnection<I, O> {
    pub fn context(&self) -> &ConnectionContext {
        &self.context
    }

    pub fn sender(&self) -> MessageSender<O> {
        self.sender.clone()
    }

    pub async fn recv(&mut self) -> Result<Option<I>, ConnectionError> {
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
    let policy = admission.policy.clone();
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
                run(socket, state, &admission, &task, handler).await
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
        .read_buffer_size(policy.max_message_bytes.min(16 * 1024))
        .write_buffer_size(0)
        .max_write_buffer_size(policy.max_message_bytes + 1024)
        .max_message_size(policy.max_message_bytes)
        .max_frame_size(policy.max_message_bytes.max(125))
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

async fn run<I, O, F, Fut>(
    mut socket: WebSocket,
    state: AppState,
    admission: &ConnectionAdmission,
    task: &CancellationToken,
    handler: F,
) -> Result<(), ConnectionError>
where
    I: DeserializeOwned + Send + 'static,
    O: Serialize + Send + 'static,
    F: Fn(AppState, WebSocketConnection<I, O>) -> Fut,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    admission.context.check()?;
    let (incoming, received) = mpsc::channel(admission.policy.queue_capacity);
    let (sender, mut outgoing) = mpsc::channel(admission.policy.queue_capacity);
    let activity = Activity::new();
    let connection = WebSocketConnection {
        incoming: received,
        sender: MessageSender {
            sender,
            context: admission.context.clone(),
            policy: admission.policy.clone(),
            activity: activity.clone(),
            marker: PhantomData,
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
    enum SocketEvent {
        Application(Result<(), ConnectionError>),
        Outbound(Option<Outbound>),
        Incoming(Option<Result<Message, axum::Error>>),
        Heartbeat,
    }
    let result = async {
        loop {
            admission.context.check()?;
            let pong_deadline = pending_pong
                .map(|(_, deadline)| deadline)
                .unwrap_or(admission.context.deadline);
            let flushing_deadline = drain_deadline.unwrap_or(admission.context.deadline);
            // Cancellation/deadlines have priority; ready application/data/control
            // IO is selected fairly so a busy sender cannot starve reads or Ping.
            let event = tokio::select! {
                biased;
                _ = admission.context.cancellation.cancelled() => return Err(admission.context.cancellation_error()),
                _ = task.cancelled() => return Err(ConnectionError::Cancelled),
                _ = tokio::time::sleep_until(admission.context.deadline) => return Err(ConnectionError::Expired),
                _ = tokio::time::sleep_until(flushing_deadline), if drain_deadline.is_some() => {
                    return Err(ConnectionError::Backpressure);
                },
                _ = activity.idle(admission.policy.idle_timeout) => return Err(ConnectionError::IdleTimeout),
                _ = tokio::time::sleep_until(pong_deadline), if pending_pong.is_some() => {
                    return Err(ConnectionError::HeartbeatTimeout);
                },
                event = async {
                    tokio::select! {
                        result = async { application.as_mut().expect("enabled application").as_mut().await }, if application.is_some() => SocketEvent::Application(result),
                        outbound = outgoing.recv() => SocketEvent::Outbound(outbound),
                        incoming = socket.recv() => SocketEvent::Incoming(incoming),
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
                    let Some(outbound) = outbound else { return Ok(()); };
                    debug_assert!(outbound.event.is_none() && outbound.id.is_none());
                    let observation = admission.metrics.as_ref().map(|metrics| metrics.sent.start());
                    let result = write(&mut socket, Message::Text(outbound.data.into()), admission, task).await;
                    if let Some(observation) = observation {
                        observation.finish(result.map_or_else(ConnectionError::outcome, |_| OperationOutcome::Success));
                    }
                    result?;
                    activity.touch();
                }
                SocketEvent::Incoming(message) => {
                    let Some(message) = message else { return Ok(()); };
                    match message.map_err(|_| ConnectionError::Protocol)? {
                        Message::Text(text) if application.is_some() => {
                            let observation = admission.metrics.as_ref().map(|metrics| metrics.received.start());
                            let decoded = if text.len() > admission.policy.max_message_bytes {
                                Err(ConnectionError::MessageTooLarge)
                            } else {
                                serde_json::from_str::<I>(text.as_str())
                                    .map_err(|_| ConnectionError::InvalidMessage)
                            };
                            let accepted = decoded.and_then(|decoded| {
                                incoming.try_send(decoded).map_err(|error| match error {
                                    mpsc::error::TrySendError::Full(_) => ConnectionError::Backpressure,
                                    mpsc::error::TrySendError::Closed(_) => ConnectionError::Closed,
                                })
                            });
                            if let Some(observation) = observation {
                                observation.finish(accepted.map_or_else(ConnectionError::outcome, |_| OperationOutcome::Success));
                            }
                            accepted?;
                            activity.touch();
                        }
                        Message::Text(_) => {}
                        Message::Binary(_) => return Err(ConnectionError::InvalidMessage),
                        Message::Pong(payload) => {
                            if pending_pong.is_some_and(|(nonce, _)| payload.as_ref() == nonce.to_be_bytes().as_slice()) {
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
                    ).await?;
                    pending_pong = Some((sequence, Instant::now() + admission.policy.heartbeat_timeout));
                }
            }
        }
    }
    .await;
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
    tokio::select! {
        biased;
        _ = admission.context.cancellation.cancelled() => Err(admission.context.cancellation_error()),
        _ = task.cancelled() => Err(ConnectionError::Cancelled),
        result = tokio::time::timeout_at(deadline, operation) => {
            match result {
                Ok(Ok(())) => admission.context.check(),
                Ok(Err(_)) => Err(ConnectionError::Closed),
                Err(_) => Err(if Instant::now() >= admission.context.deadline {
                    ConnectionError::Expired
                } else {
                    ConnectionError::Backpressure
                }),
            }
        }
    }
}

async fn close_socket(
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
