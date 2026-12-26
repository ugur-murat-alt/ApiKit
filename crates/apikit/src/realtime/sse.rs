use super::*;
use crate::AppState;
use axum::{
    body::{Body, Bytes, HttpBody},
    response::{
        sse::{Event, KeepAlive},
        IntoResponse, Response, Sse,
    },
};
use http_body::Frame;
use std::{
    convert::Infallible,
    future::Future,
    pin::Pin,
    task::{ready, Context, Poll},
};
use tracing::Instrument;

/// A typed unidirectional JSON event producer owned by the application supervisor.
pub struct SseConnection<O> {
    sender: MessageSender<O>,
    context: ConnectionContext,
}

impl<O: Serialize + Send> SseConnection<O> {
    pub fn context(&self) -> &ConnectionContext {
        &self.context
    }

    pub fn sender(&self) -> MessageSender<O> {
        self.sender.clone()
    }

    pub async fn send(&self, message: O) -> Result<(), ConnectionError> {
        self.sender.send(message).await
    }

    pub async fn send_event(&self, event: SseEvent<O>) -> Result<(), ConnectionError> {
        self.sender.enqueue(event.data, event.event, event.id).await
    }

    pub fn close(&self) {
        self.context.cancel();
    }
}

pub(crate) fn connect<O, F, Fut>(
    state: AppState,
    admission: ConnectionAdmission,
    handler: F,
) -> Response
where
    O: Serialize + Send + 'static,
    F: Fn(AppState, SseConnection<O>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<(), ConnectionError>> + Send + 'static,
{
    let marker = Connected::new(&admission);
    let (sender, receiver) = mpsc::channel(admission.policy.queue_capacity);
    let activity = Activity::new(admission.context.deadline, admission.policy.idle_timeout);
    let producer_done = CancellationToken::new();
    let body_done = CancellationToken::new();
    let stream_state = StreamState {
        admission: admission.clone(),
        receiver,
        activity: activity.clone(),
        producer_done: producer_done.clone(),
        body_done: body_done.clone(),
        draining: false,
        complete: false,
    };
    let keep_alive = KeepAlive::new()
        .interval(admission.policy.heartbeat_interval)
        .text("keep-alive");
    let current = Arc::<Mutex<Option<Charge>>>::default();
    let handed = current.clone();
    let tasks = state.tasks().clone();
    let span = tracing::info_span!(
        "api_connection",
        transport = "sse",
        route = %admission.route,
        request_id = %admission.context.request_id(),
        trace_id = %admission.context.trace.trace_id(),
    );
    let spawned = tasks.spawn_connection("realtime.sse", move |task| {
        // Construct guards before the future: abort-before-first-poll and panic
        // must invalidate escaped senders even while an unpolled body survives.
        let cancel_on_drop = admission.context.cancellation.clone().drop_guard();
        let finish_on_drop = producer_done.clone().drop_guard();
        async move {
            let _cancel_on_drop = cancel_on_drop;
            let _finish_on_drop = finish_on_drop;
            let result = async {
                admission.wait_accepted(&task).await?;
                let connection = SseConnection {
                    sender: MessageSender {
                        sender,
                        context: admission.context.clone(),
                        policy: admission.policy.clone(),
                        activity: activity.clone(),
                        memory: Arc::downgrade(&admission.lease.memory),
                        encode: encode_json::<O>,
                        encoded_size: |_| None,
                        wire: text,
                    },
                    context: admission.context.clone(),
                };
                let mut application = Some(Box::pin(handler(state, connection)));
                let mut drain_deadline = None;
                loop {
                    let flushing_deadline = drain_deadline.unwrap_or(admission.context.deadline);
                    tokio::select! {
                        biased;
                        _ = body_done.cancelled() => return Ok(()),
                        _ = admission.context.cancellation.cancelled() => return Err(admission.context.cancellation_error()),
                        _ = task.cancelled() => return Err(ConnectionError::Cancelled),
                        _ = tokio::time::sleep_until(admission.context.deadline) => return Err(ConnectionError::Expired),
                        _ = tokio::time::sleep_until(flushing_deadline), if drain_deadline.is_some() => {
                            return Err(ConnectionError::Backpressure);
                        },
                        _ = activity.idle() => return Err(ConnectionError::IdleTimeout),
                        result = async { application.as_mut().expect("enabled application").as_mut().await }, if application.is_some() => {
                            result?;
                            application = None;
                            producer_done.cancel();
                            // Drain messages already accepted by the bounded queue.
                            // Cloned external senders cannot extend producer lifetime.
                            drain_deadline = Some(Instant::now() + admission.policy.send_timeout);
                        },
                    }
                }
            }
            .await;
            producer_done.cancel();
            admission.finish(&result);
            admission.context.cancel();
            Ok(())
        }
        .instrument(span)
    });
    if spawned.is_err() {
        return closing_error().into_response();
    }
    let stream = futures_util::stream::unfold(stream_state, move |mut state| {
        let handed = handed.clone();
        async move {
            loop {
                if state.producer_done.is_cancelled() && !state.draining {
                    state.receiver.close();
                    state.draining = true;
                }
                let result = tokio::select! {
                    biased;
                    _ = state.admission.context.cancellation.cancelled() => Err(state.admission.context.cancellation_error()),
                    _ = tokio::time::sleep_until(state.admission.context.deadline) => Err(ConnectionError::Expired),
                    _ = state.activity.idle() => Err(ConnectionError::IdleTimeout),
                    _ = state.producer_done.cancelled(), if !state.draining => {
                        state.receiver.close();
                        state.draining = true;
                        continue;
                    },
                    message = state.receiver.recv() => Ok(message),
                };
                match result {
                    Ok(Some(message)) => {
                        if let Err(error) = state.admission.context.check() {
                            state.end(Err(error));
                            return None;
                        }
                        let observation = state
                            .admission
                            .metrics
                            .as_ref()
                            .map(|metrics| metrics.sent.start());
                        // Native Axum formats fields. Metadata was bounded and checked
                        // before enqueue; JSON data contains escaped newlines.
                        #[allow(clippy::infallible_destructuring_match)]
                        let data = match message.data {
                            WireData::Text(data) => data,
                            #[cfg(all(feature = "websocket", feature = "byte-streams"))]
                            WireData::Binary(_) => {
                                state.end(Err(ConnectionError::InvalidMessage));
                                return None;
                            }
                        };
                        let mut event = Event::default().data(data);
                        if let Some(name) = message.event {
                            event = event.event(name);
                        }
                        if let Some(id) = message.id {
                            event = event.id(id);
                        }
                        if let Some(observation) = observation {
                            observation.finish(OperationOutcome::Success);
                        }
                        *handed.lock().unwrap_or_else(|error| error.into_inner()) = message.charge;
                        return Some((Ok::<_, Infallible>(event), state));
                    }
                    Ok(None) => {
                        state.end(Ok(()));
                        return None;
                    }
                    Err(error) => {
                        state.end(Err(error));
                        return None;
                    }
                }
            }
        }
    });
    let response = Sse::new(stream).keep_alive(keep_alive).into_response();
    let mut response = response.map(|body| Body::new(ChargedBody { body, current }));
    response.extensions_mut().insert(marker);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response.headers_mut().insert(
        axum::http::HeaderName::from_static("x-accel-buffering"),
        axum::http::HeaderValue::from_static("no"),
    );
    response
}

/// An event is paid for until the HTTP connection has written its bytes, not
/// only until it was handed over.
struct ChargedBody {
    body: Body,
    /// The charge of the event `body` just returned.
    current: Arc<Mutex<Option<Charge>>>,
}

struct ChargedBytes(Bytes, #[allow(dead_code)] Charge);

impl AsRef<[u8]> for ChargedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl HttpBody for ChargedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let this = self.get_mut();
        let frame = ready!(Pin::new(&mut this.body).poll_frame(cx));
        let charge = this
            .current
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        Poll::Ready(match (frame, charge) {
            (Some(Ok(frame)), Some(charge)) => {
                Some(Ok(frame.map_data(|data| {
                    Bytes::from_owner(ChargedBytes(data, charge))
                })))
            }
            (frame, _) => frame,
        })
    }
}

struct StreamState {
    admission: ConnectionAdmission,
    receiver: mpsc::Receiver<Outbound>,
    activity: Activity,
    producer_done: CancellationToken,
    body_done: CancellationToken,
    draining: bool,
    complete: bool,
}

impl StreamState {
    fn end(&mut self, result: Result<(), ConnectionError>) {
        self.admission.finish(&result);
        self.complete = true;
        self.body_done.cancel();
        if result.is_err() {
            self.admission.context.cancel();
        }
    }
}

impl Drop for StreamState {
    fn drop(&mut self) {
        if !self.complete {
            self.admission.finish(&Err(ConnectionError::Cancelled));
            self.admission.context.cancel();
        }
        self.body_done.cancel();
    }
}
