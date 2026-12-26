//! A live operation as server-sent events.
//!
//! The function runs within the HTTP request, so a refusal is an ordinary
//! problem response. Only its success becomes a connection. The response body
//! then owns the subscription and the connection's lease: there is no task and
//! no queue, and a client that does not read is simply a position in the feed.
use super::{http, CallOrigin, Frame};
use crate::{
    live::{Ended, Next, Seats, Subscription},
    realtime::{Connected, ConnectionAdmission, ConnectionError},
    ApiResult, AppState,
};
use apikit_core::metrics::OperationOutcome;
use axum::{
    body::{Body, Bytes},
    extract::{Extension, RawPathParams, Request, State},
    http::{header, HeaderName, HeaderValue},
    response::{IntoResponse, Response},
};
use http_body::{Body as HttpBody, Frame as BodyFrame};
use serde_json::json;
use std::{
    convert::Infallible,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::time::{Instant, Sleep};
use tokio_util::sync::WaitForCancellationFutureOwned;

/// Events in a row before other work of the thread gets its turn.
const TURN: usize = 32;

/// `index` selects the operation.
pub(crate) fn handler(
    index: usize,
) -> impl Fn(
    State<AppState>,
    Extension<ConnectionAdmission>,
    RawPathParams,
    Request,
) -> http::HandlerFuture
       + Clone
       + Send
       + Sync {
    move |State(state), Extension(admission), path, request| {
        Box::pin(async move {
            match serve(index, state, admission, path, request).await {
                Ok(response) => response,
                Err(error) => error.into_response(),
            }
        })
    }
}

async fn serve(
    index: usize,
    state: AppState,
    admission: ConnectionAdmission,
    path: RawPathParams,
    request: Request,
) -> ApiResult<Response> {
    let marker = Connected::new(&admission);
    let max_bytes = admission.policy.max_message_bytes;
    let seats = Seats::new(1, max_bytes);
    let origin = CallOrigin {
        connection: Some(admission.context.clone()),
        after: admission.context.last_event_id().map(Arc::from),
        seats: Some(seats.clone()),
        ..CallOrigin::default()
    };
    let (first, subscription) =
        http::run(index, true, &state, path, request, origin, |mut output| {
            let subscription = output
                .follow
                .take()
                .ok_or_else(|| super::events_mismatch(false))?;
            // A snapshot may be larger than one event; it exists once, as an
            // ordinary response body would.
            let mut frame = Frame::unbounded();
            frame.text(&format!(
                "event: followed\nid: {}:{}\ndata: ",
                subscription.stream(),
                subscription.cursor()
            ))?;
            let start = frame.len();
            frame.output(&output)?;
            let mut text = frame.into_bytes();
            for byte in &mut text[start..] {
                if matches!(*byte, b'\n' | b'\r') {
                    *byte = b' ';
                }
            }
            text.extend_from_slice(b"\n\n");
            Ok((Bytes::from(text), subscription))
        })
        .await?;
    let now = Instant::now();
    let body = Events {
        first: Some(first),
        subscription,
        seats,
        cancelled: Box::pin(admission.context.cancellation.clone().cancelled_owned()),
        timer: Box::pin(tokio::time::sleep_until(now)),
        next_comment: now + admission.policy.heartbeat_interval,
        in_a_row: 0,
        done: false,
        admission,
    };
    let mut response = Response::new(Body::new(body));
    response.extensions_mut().insert(marker);
    let headers = response.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, "text/event-stream"),
        (header::CACHE_CONTROL, "no-store"),
        (HeaderName::from_static("x-accel-buffering"), "no"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    Ok(response)
}

struct Events {
    first: Option<Bytes>,
    subscription: Box<Subscription>,
    seats: Arc<Seats>,
    admission: ConnectionAdmission,
    cancelled: Pin<Box<WaitForCancellationFutureOwned>>,
    timer: Pin<Box<Sleep>>,
    next_comment: Instant,
    in_a_row: usize,
    done: bool,
}

impl Events {
    fn send(&mut self, bytes: Bytes) -> Poll<Option<Result<BodyFrame<Bytes>, Infallible>>> {
        self.next_comment = Instant::now() + self.admission.policy.heartbeat_interval;
        self.in_a_row += 1;
        Poll::Ready(Some(Ok(BodyFrame::data(bytes))))
    }

    fn sent(&self) {
        if let Some(metrics) = &self.admission.metrics {
            metrics.sent.start().finish(OperationOutcome::Success);
        }
    }

    fn cancelled(&mut self) -> Poll<Option<Result<BodyFrame<Bytes>, Infallible>>> {
        let error = self.admission.context.cancellation_error();
        let (ended, error) = match error {
            ConnectionError::Revoked { code, detail } => (Ended::application(code, detail), error),
            _ if self.admission.drain.is_cancelled() => {
                (Ended::SHUTDOWN, ConnectionError::Cancelled)
            }
            _ => (Ended::CONNECTION, error),
        };
        self.subscription.finish(ended.clone());
        self.end(ended, Err(error))
    }

    fn end(
        &mut self,
        ended: Ended,
        result: Result<(), ConnectionError>,
    ) -> Poll<Option<Result<BodyFrame<Bytes>, Infallible>>> {
        self.done = true;
        self.admission.finish(&result);
        let data = json!({
            "stream": self.subscription.stream(),
            "end": {"code": ended.code(), "detail": ended.detail()},
        });
        self.send(format!("event: end\ndata: {data}\n\n").into())
    }
}

impl HttpBody for Events {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<BodyFrame<Bytes>, Infallible>>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        if this.cancelled.as_mut().poll(cx).is_ready() {
            return this.cancelled();
        }
        if this.in_a_row >= TURN {
            this.in_a_row = 0;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        if let Some(first) = this.first.take() {
            this.sent();
            return this.send(first);
        }
        let now = Instant::now();
        let deadline = this.admission.context.deadline;
        if now >= deadline {
            // The client connects again and is authenticated again.
            this.subscription.finish(Ended::EXPIRED);
            return this.end(Ended::EXPIRED, Err(ConnectionError::Expired));
        }
        this.seats.wake.register(cx.waker());
        // Its call asked for the end, which the client now has the reply of.
        if let Some(error @ ConnectionError::Revoked { code, detail }) =
            this.admission.context.leaving()
        {
            let ended = Ended::application(code, detail);
            this.subscription.finish(ended.clone());
            return this.end(ended, Err(error));
        }
        match this.subscription.next() {
            // It may have been published after the connection was ended.
            Next::Event(_) if this.admission.context.is_ended() => return this.cancelled(),
            Next::Event(event) => {
                this.sent();
                return this.send(event.sse());
            }
            Next::Ended(ended) => return this.end(ended, Ok(())),
            Next::Idle => {}
        }
        this.in_a_row = 0;
        loop {
            // Detects a client that is gone; nothing else would.
            let next = this.next_comment.min(deadline);
            if this.timer.deadline() != next {
                this.timer.as_mut().reset(next);
            }
            if this.timer.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            if next == deadline {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if Instant::now() >= this.next_comment {
                return this.send(Bytes::from_static(b": keep-alive\n\n"));
            }
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        if !self.done {
            self.admission.finish(&Err(ConnectionError::Cancelled));
        }
        self.admission.context.cancel();
    }
}
