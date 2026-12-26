//! Lets go of clients that keep a connection and ask for nothing.
//!
//! Only the socket sees every byte, also before the HTTP server knows which version
//! it speaks. Only the service on top knows when a request begins and its answer
//! ends. They share an [`Activity`].
use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{ConnectInfo, Request},
    http::{Method, StatusCode, Version},
    response::Response,
    serve::IncomingStream,
    Router,
};
use pin_project_lite::pin_project;
use std::{
    convert::Infallible,
    future::{ready, Future, Ready},
    net::SocketAddr,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    task::{ready, Context, Poll},
    time::Duration,
};
use tokio::time::{sleep_until, Instant, Sleep};
use tower::Service;

/// How every HTTP/2 connection begins.
const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// As much of an answer over HTTP/2 has to leave for the client to have taken
/// something. Smaller pieces cost noticeably more processor time.
const PIECE: usize = 64 * 1024;

/// What happens on one connection.
pub(crate) struct Activity {
    /// Somebody counts the requests. Otherwise nothing is known, and nobody let go.
    counted: AtomicBool,
    requests: AtomicUsize,
    /// Pieces of answers over HTTP/2 that wait until the client opens its window. The
    /// socket knows nothing of them: it could be written to.
    unsent: AtomicUsize,
    /// It is a WebSocket or a tunnel now, whose limits are its own. Over HTTP/2 that
    /// is one stream of several, and the connection then has none from here.
    upgraded: AtomicBool,
    /// The last request had a body, over HTTP/1. The client may still be sending it.
    sends: AtomicBool,
    /// Since when no request is under way, or no piece of an answer left.
    since: Mutex<Instant>,
}

impl Activity {
    fn since(&self) -> Instant {
        *self.since.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(crate) fn sends(&self) -> bool {
        self.sends.load(Ordering::Acquire) && !self.upgraded.load(Ordering::Acquire)
    }

    pub(crate) fn begins_now(&self) {
        *self.since.lock().unwrap_or_else(|error| error.into_inner()) = Instant::now();
    }
}

/// A request that is under way.
struct Busy(Arc<Activity>);

impl Busy {
    fn new(activity: &Arc<Activity>) -> Self {
        activity.requests.fetch_add(1, Ordering::AcqRel);
        Self(activity.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.begins_now();
        self.0.requests.fetch_sub(1, Ordering::AcqRel);
    }
}

/// A piece of an answer, which the HTTP server drops when it wrote it to the socket or
/// gave it up. Its request is under way until then, also if nothing else is left of it.
struct Piece {
    bytes: Bytes,
    busy: Busy,
}

impl Piece {
    fn new(bytes: Bytes, busy: &Busy) -> Self {
        let activity = &busy.0;
        // In this order: whoever sees the piece must not see an earlier time.
        activity.begins_now();
        activity.unsent.fetch_add(1, Ordering::AcqRel);
        Self {
            bytes,
            busy: Busy::new(activity),
        }
    }
}

impl AsRef<[u8]> for Piece {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl Drop for Piece {
    fn drop(&mut self) {
        // That something left is noted with the end of `busy`, right after this.
        self.busy.0.unsent.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The part of the socket.
pub(crate) struct Idle {
    activity: Arc<Activity>,
    /// For the head of a request, from its first byte.
    head: Duration,
    /// Without a request.
    idle: Duration,
    /// Without taking anything of an answer over HTTP/2.
    stall: Duration,
    /// When the first byte of the next request came.
    begun: Option<Instant>,
    /// How much of the preface came, as long as nothing else did.
    preface: Option<usize>,
    /// Rather runs out too early than is set anew for each request. Never set further
    /// ahead than `idle` or `stall`: nobody asks here again when an answer ends or
    /// stands still.
    timer: Option<Pin<Box<Sleep>>>,
}

impl Idle {
    pub(crate) fn new(head: Duration, idle: Duration, stall: Duration) -> Self {
        Self {
            activity: Arc::new(Activity {
                counted: AtomicBool::new(false),
                requests: AtomicUsize::new(0),
                unsent: AtomicUsize::new(0),
                upgraded: AtomicBool::new(false),
                sends: AtomicBool::new(false),
                since: Mutex::new(Instant::now()),
            }),
            head,
            idle,
            stall,
            begun: None,
            preface: Some(0),
            timer: None,
        }
    }

    pub(crate) fn activity(&self) -> &Arc<Activity> {
        &self.activity
    }

    fn off(&self) -> bool {
        !self.activity.counted.load(Ordering::Relaxed)
            || self.activity.upgraded.load(Ordering::Acquire)
    }

    fn busy(&self) -> bool {
        self.activity.requests.load(Ordering::Acquire) > 0
    }

    pub(crate) fn arrived(&mut self, bytes: &[u8]) {
        if bytes.is_empty() || self.off() {
            return;
        }
        if let Some(seen) = self.preface.filter(|seen| *seen < PREFACE.len()) {
            let rest = &PREFACE[seen..];
            let both = rest.len().min(bytes.len());
            self.preface = (rest[..both] == bytes[..both]).then_some(seen + both);
        }
        // Over HTTP/2 not everything that arrives belongs to a request.
        let http2 = self.preface == Some(PREFACE.len());
        let since = self.activity.since();
        if !http2 && !self.busy() && self.begun.is_none_or(|begun| begun < since) {
            self.begun = Some(Instant::now());
        }
    }

    /// Nothing arrived. Whether the client has had its time.
    pub(crate) fn is_over(&mut self, cx: &mut Context<'_>, writing: bool) -> bool {
        if self.off() {
            return false;
        }
        let stands = self.activity.unsent.load(Ordering::Acquire) > 0;
        // An answer that is still on its way is not over for the client.
        let end = if writing {
            None
        } else if stands {
            Some(self.activity.since() + self.stall)
        } else {
            (!self.busy()).then(|| {
                let since = self.activity.since();
                let http2 = self.preface == Some(PREFACE.len());
                let begun = self.begun.filter(|begun| !http2 && *begun >= since);
                begun.map_or(since + self.idle, |begun| begun + self.head)
            })
        };
        let step = self.idle.min(self.stall);
        let timer = self
            .timer
            .get_or_insert_with(|| Box::pin(sleep_until(Instant::now() + step)));
        if let Some(end) = end.filter(|end| *end < timer.deadline()) {
            timer.as_mut().reset(end);
        }
        while timer.as_mut().poll(cx).is_ready() {
            let now = Instant::now();
            if end.is_some_and(|end| end <= now) {
                if stands {
                    tracing::debug!("connection_stalled");
                } else {
                    tracing::debug!(head = self.begun.is_some(), "connection_idle");
                }
                self.activity.sends.store(false, Ordering::Release);
                return true;
            }
            timer
                .as_mut()
                .reset(end.map_or(now + step, |end| end.min(now + step)));
        }
        false
    }
}

/// Answers on each connection with the same routes; see
/// [`RunningApi::make_service`](crate::RunningApi::make_service).
#[derive(Clone)]
pub struct ApiMakeService {
    routes: Router,
    tell_address: bool,
}

impl ApiMakeService {
    pub(crate) fn new(routes: Router, tell_address: bool) -> Self {
        // Once for all connections.
        let routes = routes.with_state(());
        Self {
            routes,
            tell_address,
        }
    }
}

impl Service<IncomingStream<'_, crate::ApiListener>> for ApiMakeService {
    type Response = ApiService;
    type Error = Infallible;
    type Future = Ready<Result<ApiService, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, stream: IncomingStream<'_, crate::ApiListener>) -> Self::Future {
        let activity = stream.io().activity().clone();
        activity.counted.store(true, Ordering::Relaxed);
        ready(Ok(ApiService {
            routes: self.routes.clone(),
            address: self.tell_address.then(|| *stream.remote_addr()),
            activity,
        }))
    }
}

/// The routes on one connection.
#[derive(Clone)]
pub struct ApiService {
    routes: Router,
    address: Option<SocketAddr>,
    activity: Arc<Activity>,
}

impl Service<Request> for ApiService {
    type Response = Response;
    type Error = Infallible;
    type Future = Answering;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        // A router always is.
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, mut request: Request) -> Answering {
        let busy = Some(Busy::new(&self.activity));
        let connects = request.method() == Method::CONNECT;
        let http2 = request.version() == Version::HTTP_2;
        let sends = !http2 && !request.body().is_end_stream();
        self.activity.sends.store(sends, Ordering::Release);
        if let Some(address) = self.address {
            request.extensions_mut().insert(ConnectInfo(address));
        }
        Answering {
            answer: self.routes.call(request),
            connects,
            http2,
            busy,
        }
    }
}

pin_project! {
    pub struct Answering {
        #[pin]
        answer: <Router as Service<Request>>::Future,
        connects: bool,
        http2: bool,
        busy: Option<Busy>,
    }
}

impl Future for Answering {
    type Output = Result<Response, Infallible>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();
        let Ok(answer) = ready!(this.answer.poll(cx));
        let busy = this.busy.take().expect("polled after its end");
        if answer.status() == StatusCode::SWITCHING_PROTOCOLS
            || (*this.connects && answer.status().is_success())
        {
            busy.0.upgraded.store(true, Ordering::Release);
        }
        if answer.body().is_end_stream() {
            return Poll::Ready(Ok(answer));
        }
        let http2 = *this.http2;
        Poll::Ready(Ok(answer.map(|body| {
            Body::new(Answer {
                body,
                http2,
                rest: Bytes::new(),
                busy,
            })
        })))
    }
}

/// The body of an answer, which is under way until its end.
struct Answer {
    body: Body,
    /// The HTTP server takes all it gets and is done with the body long before the
    /// client is. Over HTTP/1 the socket then waits, here only the stream does.
    http2: bool,
    /// What the body gave and the HTTP server did not get yet.
    rest: Bytes,
    busy: Busy,
}

impl HttpBody for Answer {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, axum::Error>>> {
        if self.rest.is_empty() {
            let frame = ready!(Pin::new(&mut self.body).poll_frame(cx));
            if !self.http2 {
                return Poll::Ready(frame);
            }
            match frame.map(|frame| frame.map(http_body::Frame::into_data)) {
                Some(Ok(Ok(data))) if !data.is_empty() => self.rest = data,
                Some(Ok(Ok(data))) => return Poll::Ready(Some(Ok(http_body::Frame::data(data)))),
                Some(Ok(Err(other))) => return Poll::Ready(Some(Ok(other))),
                Some(Err(error)) => return Poll::Ready(Some(Err(error))),
                None => return Poll::Ready(None),
            }
        }
        let length = self.rest.len().min(PIECE);
        let piece = Piece::new(self.rest.split_to(length), &self.busy);
        let piece = Bytes::from_owner(piece);
        Poll::Ready(Some(Ok(http_body::Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.rest.is_empty() && self.body.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        let mut hint = self.body.size_hint();
        let rest = self.rest.len() as u64;
        if let Some(upper) = hint.upper() {
            hint.set_upper(upper + rest);
        }
        hint.set_lower(hint.lower() + rest);
        hint
    }
}
