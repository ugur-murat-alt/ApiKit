//! Matched public byte workload: `byte_streams_bench apikit|native 127.0.0.1:0`.
//! Native mode uses Axum/Tokio bounds directly, never APIKit byte/connection
//! wrappers. This measures deterministic payload/digest/echo work, not login,
//! arbitrary user-producer failures, TLS or production-duration acceptance.
use axum::{
    body::{Body, Bytes, HttpBody},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path, Request, State,
    },
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    serve::ListenerExt,
    Router,
};
use http_body_util::BodyExt;
use hyper::body::{Frame, SizeHint};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    sync::{watch, OwnedSemaphorePermit, Semaphore},
    time::{Instant, Sleep},
};

const TOTAL: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const BUFFER: usize = 128 * 1024;
const GLOBAL: usize = 16 * 1024 * 1024;
const TENANT: usize = 8 * 1024 * 1024;
const SLOTS: usize = 64;
const LIFETIME: Duration = Duration::from_secs(10);
const WS_WINDOW: usize = BUFFER + 2 * CHUNK + 17 * 1024;

fn payload(size: usize) -> Body {
    Body::from_stream(futures_util::stream::unfold(size, |remaining| async move {
        if remaining == 0 {
            return None;
        }
        let bytes = remaining.min(CHUNK);
        Some((
            Ok::<_, io::Error>(Bytes::from(vec![0x5a; bytes])),
            remaining - bytes,
        ))
    }))
}

fn validate_size(size: usize) -> Result<usize, StatusCode> {
    if size as u64 > TOTAL {
        Err(StatusCode::PAYLOAD_TOO_LARGE)
    } else {
        Ok(size)
    }
}

fn api() -> apikit::Api {
    use apikit::{
        byte_streams::{ByteCapacityPolicy, ByteDownload, ByteUpload},
        realtime::{ConnectionPolicy, RealtimeCapacity},
        Access, Api, ByteStreamContract, Config, Contract, Endpoint, HttpMethod,
    };
    let limits = ByteStreamContract::new(TOTAL, CHUNK, BUFFER);
    let downloads = |path| {
        Endpoint::new(HttpMethod::Get, path, Access::Public, 200).contract(
            Contract::default().response_bytes(limits).path_parameter(
                "size",
                serde_json::json!({"type":"integer","minimum":0,"maximum":TOTAL}),
            ),
        )
    };
    Api::new("E2 public stream benchmark")
        .config(Config {
            request_timeout: LIFETIME,
            max_concurrent_requests: SLOTS,
            max_body_bytes: TOTAL as usize,
        })
        .byte_capacity(ByteCapacityPolicy {
            max_transfers: SLOTS,
            max_transfers_per_tenant: SLOTS,
            max_buffered_bytes: GLOBAL,
            max_buffered_bytes_per_tenant: TENANT,
            max_tenants: 1,
        })
        .realtime_capacity(RealtimeCapacity {
            max_connections: SLOTS,
            max_connections_per_tenant: SLOTS,
            max_buffered_bytes: GLOBAL,
            max_buffered_bytes_per_tenant: TENANT,
            max_active_tenants: 1,
        })
        .route(
            downloads("/known/{size}"),
            |Path(size): Path<usize>| async move {
                let size = validate_size(size).map_err(|_| {
                    apikit::ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "payload_too_large",
                        "The byte transfer exceeds its limit.",
                    )
                })?;
                if size == 0 {
                    ByteDownload::bytes(Bytes::new(), TOTAL)
                } else {
                    ByteDownload::stream_with_length(payload(size), size as u64, TOTAL, CHUNK)
                }
            },
        )
        .route(
            downloads("/unknown/{size}"),
            |Path(size): Path<usize>| async move {
                let size = validate_size(size).map_err(|_| {
                    apikit::ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "payload_too_large",
                        "The byte transfer exceeds its limit.",
                    )
                })?;
                ByteDownload::stream(payload(size), TOTAL, CHUNK)
            },
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/upload", Access::Public, 200).contract(
                Contract::default()
                    .request_bytes(limits)
                    .response_bytes(limits),
            ),
            |mut input: ByteUpload<TOTAL>| async move {
                let mut digest = Sha256::new();
                while let Some(bytes) = input.next_chunk().await? {
                    digest.update(&bytes);
                }
                ByteDownload::bytes(Bytes::copy_from_slice(&digest.finalize()), TOTAL)
            },
        )
        .websocket_binary(
            Endpoint::new(HttpMethod::Get, "/echo", Access::Public, 101),
            ConnectionPolicy {
                max_connections: SLOTS,
                max_lifetime: LIFETIME,
                idle_timeout: LIFETIME,
                heartbeat_interval: Duration::from_secs(15),
                heartbeat_timeout: LIFETIME,
                send_timeout: LIFETIME,
                queue_capacity: 2,
                max_message_bytes: CHUNK,
                max_buffered_bytes: BUFFER,
                ..ConnectionPolicy::default()
            },
            |_, mut connection| async move {
                while let Some(bytes) = connection.recv().await? {
                    connection.send(bytes).await?;
                }
                Ok(())
            },
        )
}

// The public benchmark has exactly one unscoped tenant. The native baseline
// represents that same bounded scope with a separate semaphore, not a bypass.
struct Pool {
    slots: Arc<Semaphore>,
    tenant_slots: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    tenant_bytes: Arc<Semaphore>,
}
impl Pool {
    fn new() -> Self {
        Self {
            slots: Arc::new(Semaphore::new(SLOTS)),
            tenant_slots: Arc::new(Semaphore::new(SLOTS)),
            bytes: Arc::new(Semaphore::new(GLOBAL)),
            tenant_bytes: Arc::new(Semaphore::new(TENANT)),
        }
    }
    fn slots(&self) -> Result<[OwnedSemaphorePermit; 2], StatusCode> {
        Ok([
            self.slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
            self.tenant_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
        ])
    }
}

#[derive(Clone)]
struct NativeState {
    http: Arc<Pool>,
    ws: Arc<Pool>,
    stop: watch::Receiver<bool>,
}

struct Transfer {
    _slots: [OwnedSemaphorePermit; 2],
    window: Arc<HttpWindow>,
    deadline: Instant,
    stop: watch::Receiver<bool>,
}
struct HttpWindow {
    _bytes: [OwnedSemaphorePermit; 2],
}
impl Transfer {
    fn new(state: &NativeState, window_bytes: usize) -> Result<Arc<Self>, StatusCode> {
        if *state.stop.borrow() {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        let slots = state.http.slots()?;
        // Complete request + response windows are admitted together. No
        // cross-transfer partial buffer reservation can wait on another transfer.
        let window = HttpWindow {
            _bytes: [
                state
                    .http
                    .tenant_bytes
                    .clone()
                    .try_acquire_many_owned(window_bytes as u32)
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
                state
                    .http
                    .bytes
                    .clone()
                    .try_acquire_many_owned(window_bytes as u32)
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
            ],
        };
        Ok(Arc::new(Self {
            _slots: slots,
            window: Arc::new(window),
            deadline: Instant::now() + LIFETIME,
            stop: state.stop.clone(),
        }))
    }
    fn buffer(&self) -> NativeBuffer {
        NativeBuffer {
            window: self.window.clone(),
            local: Arc::new(Semaphore::new(BUFFER)),
        }
    }
}

#[derive(Clone)]
struct NativeBuffer {
    window: Arc<HttpWindow>,
    local: Arc<Semaphore>,
}
impl NativeBuffer {
    fn try_reserve(&self, count: usize) -> Option<Permits> {
        let count = u32::try_from(count).ok()?;
        Some(Permits {
            permit: self.local.clone().try_acquire_many_owned(count).ok()?,
            _window: self.window.clone(),
        })
    }
    async fn reserve(&self, count: usize) -> io::Result<Permits> {
        let count = u32::try_from(count).map_err(|_| failed())?;
        Ok(Permits {
            permit: self
                .local
                .clone()
                .acquire_many_owned(count)
                .await
                .map_err(|_| failed())?,
            _window: self.window.clone(),
        })
    }
}

struct Permits {
    permit: OwnedSemaphorePermit,
    _window: Arc<HttpWindow>,
}
impl Permits {
    fn compact(mut self, data: Bytes) -> Bytes {
        if data.is_empty() {
            return Bytes::new();
        }
        drop(self.permit.split(self.permit.num_permits() - data.len()));
        struct Owned {
            data: Box<[u8]>,
            _permits: Permits,
        }
        impl AsRef<[u8]> for Owned {
            fn as_ref(&self) -> &[u8] {
                &self.data
            }
        }
        Bytes::from_owner(Owned {
            // Use the same native ownership conversion available to the
            // managed path. Shared/sliced input still becomes a sized payload.
            data: Vec::<u8>::from(data).into_boxed_slice(),
            _permits: self,
        })
    }
}

fn failed() -> io::Error {
    io::Error::other("native bounded transfer failed")
}
type Wait<T> = Pin<Box<dyn Future<Output = T> + Send>>;
fn cancelled(mut stop: watch::Receiver<bool>) -> Wait<()> {
    Box::pin(async move {
        while !*stop.borrow() {
            if stop.changed().await.is_err() {
                return;
            }
        }
    })
}

/// Native bounded deterministic source. Length and final EOF are known by
/// construction; there is no arbitrary producer whose late error can be hidden.
struct NativeBody {
    transfer: Arc<Transfer>,
    budget: NativeBuffer,
    remaining: usize,
    known: bool,
    digest: Option<Bytes>,
    deadline: Pin<Box<Sleep>>,
    cancelled: Wait<()>,
    waiting: Option<Wait<io::Result<Permits>>>,
    done: bool,
}
impl NativeBody {
    fn new(transfer: Arc<Transfer>, size: usize, known: bool, digest: Option<Bytes>) -> Self {
        Self {
            deadline: Box::pin(tokio::time::sleep_until(transfer.deadline)),
            cancelled: cancelled(transfer.stop.clone()),
            budget: transfer.buffer(),
            transfer,
            remaining: size,
            known,
            digest,
            waiting: None,
            done: false,
        }
    }
    fn terminate(&mut self) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        self.done = true;
        self.waiting = None;
        self.digest = None;
        Poll::Ready(Some(Err(failed())))
    }
}
impl HttpBody for NativeBody {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        if self.done {
            return Poll::Ready(None);
        }
        if self.deadline.as_mut().poll(cx).is_ready() || self.cancelled.as_mut().poll(cx).is_ready()
        {
            return self.terminate();
        }
        if self.remaining == 0 {
            self.done = true;
            return Poll::Ready(None);
        }
        let count = self.remaining.min(CHUNK);
        let permit = if let Some(waiting) = &mut self.waiting {
            match waiting.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(permit)) => {
                    self.waiting = None;
                    permit
                }
                Poll::Ready(Err(_)) => return self.terminate(),
            }
        } else if let Some(permit) = self.budget.try_reserve(CHUNK) {
            permit
        } else {
            let budget = self.budget.clone();
            self.waiting = Some(Box::pin(async move { budget.reserve(CHUNK).await }));
            cx.waker().wake_by_ref();
            return Poll::Pending;
        };
        let source = self
            .digest
            .take()
            .unwrap_or_else(|| Bytes::from(vec![0x5a; count]));
        if source.len() > CHUNK || source.len() != count {
            return self.terminate();
        }
        let bytes = permit.compact(source);
        if Instant::now() >= self.transfer.deadline || *self.transfer.stop.borrow() {
            return self.terminate();
        }
        self.remaining -= bytes.len();
        self.done = self.remaining == 0;
        Poll::Ready(Some(Ok(Frame::data(bytes))))
    }
    fn is_end_stream(&self) -> bool {
        self.done
    }
    fn size_hint(&self) -> SizeHint {
        if self.known {
            SizeHint::with_exact(self.remaining as u64)
        } else {
            SizeHint::default()
        }
    }
}

fn native_response(
    transfer: Arc<Transfer>,
    size: usize,
    known: bool,
    digest: Option<Bytes>,
) -> Response {
    let mut response = Body::new(NativeBody::new(transfer, size, known, digest)).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/octet-stream"),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    if known {
        response
            .headers_mut()
            .insert(header::CONTENT_LENGTH, size.into());
    }
    response
}

async fn native_known(
    State(state): State<NativeState>,
    Path(size): Path<usize>,
) -> Result<Response, StatusCode> {
    Ok(native_response(
        Transfer::new(&state, BUFFER)?,
        validate_size(size)?,
        true,
        None,
    ))
}
async fn native_unknown(
    State(state): State<NativeState>,
    Path(size): Path<usize>,
) -> Result<Response, StatusCode> {
    Ok(native_response(
        Transfer::new(&state, BUFFER)?,
        validate_size(size)?,
        false,
        None,
    ))
}

async fn native_upload(
    State(state): State<NativeState>,
    request: Request,
) -> Result<Response, StatusCode> {
    let transfer = Transfer::new(&state, 2 * BUFFER)?;
    let budget = transfer.buffer();
    let headers = request.headers();
    if headers.get_all(header::CONTENT_TYPE).iter().count() != 1
        || !headers.get(header::CONTENT_TYPE).is_some_and(|v| {
            v.as_bytes()
                .eq_ignore_ascii_case(b"application/octet-stream")
        })
        || headers.contains_key(header::CONTENT_ENCODING)
        || headers.contains_key(header::CONTENT_RANGE)
    {
        return Err(StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
    if headers.get_all(header::CONTENT_LENGTH).iter().count() > 1
        || (headers.contains_key(header::CONTENT_LENGTH)
            && headers.contains_key(header::TRANSFER_ENCODING))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let expected = headers
        .get(header::CONTENT_LENGTH)
        .map(|v| {
            v.to_str()
                .ok()
                .filter(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
                .and_then(|v| v.parse::<u64>().ok())
                .ok_or(StatusCode::BAD_REQUEST)
        })
        .transpose()?;
    if expected.is_some_and(|bytes| bytes > TOTAL) {
        return Err(StatusCode::PAYLOAD_TOO_LARGE);
    }
    let mut body = request.into_body();
    let operation = async {
        let mut received = 0_u64;
        let mut digest = Sha256::new();
        loop {
            let permit = if let Some(permit) = budget.try_reserve(CHUNK) {
                permit
            } else {
                budget
                    .reserve(CHUNK)
                    .await
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
            };
            let Some(frame) = body.frame().await else {
                break;
            };
            let frame = frame.map_err(|_| StatusCode::BAD_REQUEST)?;
            let Ok(bytes) = frame.into_data() else {
                continue;
            };
            received = received
                .checked_add(bytes.len() as u64)
                .ok_or(StatusCode::PAYLOAD_TOO_LARGE)?;
            if received > TOTAL || bytes.len() > CHUNK {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            if expected.is_some_and(|expected| received > expected) {
                return Err(StatusCode::BAD_REQUEST);
            }
            let owned = permit.compact(bytes);
            digest.update(&owned);
        }
        if expected.is_some_and(|expected| expected != received) {
            return Err(StatusCode::BAD_REQUEST);
        }
        Ok(Bytes::copy_from_slice(&digest.finalize()))
    };
    let digest = tokio::select! {
        biased;
        _ = cancelled(state.stop.clone()) => return Err(StatusCode::SERVICE_UNAVAILABLE),
        result = tokio::time::timeout_at(transfer.deadline, operation) => result.map_err(|_| StatusCode::REQUEST_TIMEOUT)??,
    };
    if Instant::now() >= transfer.deadline || *state.stop.borrow() {
        return Err(StatusCode::REQUEST_TIMEOUT);
    }
    Ok(native_response(transfer, digest.len(), true, Some(digest)))
}

struct WsAdmission {
    _slots: [OwnedSemaphorePermit; 2],
    _bytes: [OwnedSemaphorePermit; 2],
    local: Arc<Semaphore>,
    deadline: Instant,
}
impl WsAdmission {
    fn new(state: &NativeState) -> Result<Arc<Self>, StatusCode> {
        Ok(Arc::new(Self {
            _slots: state.ws.slots()?,
            _bytes: [
                state
                    .ws
                    .tenant_bytes
                    .clone()
                    .try_acquire_many_owned(WS_WINDOW as u32)
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
                state
                    .ws
                    .bytes
                    .clone()
                    .try_acquire_many_owned(WS_WINDOW as u32)
                    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?,
            ],
            local: Arc::new(Semaphore::new(BUFFER)),
            deadline: Instant::now() + LIFETIME,
        }))
    }
    fn compact(self: &Arc<Self>, data: &[u8]) -> io::Result<Bytes> {
        if data.len() > CHUNK {
            return Err(failed());
        }
        if data.is_empty() {
            return Ok(Bytes::new());
        }
        struct Owned {
            data: Box<[u8]>,
            _bytes: OwnedSemaphorePermit,
            _admission: Arc<WsAdmission>,
        }
        impl AsRef<[u8]> for Owned {
            fn as_ref(&self) -> &[u8] {
                &self.data
            }
        }
        let permit = self
            .local
            .clone()
            .try_acquire_many_owned(data.len() as u32)
            .map_err(|_| failed())?;
        Ok(Bytes::from_owner(Owned {
            data: data.into(),
            _bytes: permit,
            _admission: self.clone(),
        }))
    }
}

async fn native_ws(
    State(state): State<NativeState>,
    request: axum::http::HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, StatusCode> {
    let _handshake = state.http.slots()?;
    if request.contains_key(header::ORIGIN) {
        return Err(StatusCode::FORBIDDEN);
    }
    let admission = WsAdmission::new(&state)?;
    Ok(upgrade
        .read_buffer_size(16 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(CHUNK + 1024)
        .max_message_size(CHUNK)
        .max_frame_size(CHUNK)
        .on_upgrade(move |socket| native_echo(socket, admission, state.stop)))
}

async fn native_echo(
    mut socket: WebSocket,
    admission: Arc<WsAdmission>,
    stop: watch::Receiver<bool>,
) {
    let operation = async {
        while let Some(message) = socket.recv().await {
            if Instant::now() >= admission.deadline {
                return Err(failed());
            }
            match message.map_err(|_| failed())? {
                Message::Binary(bytes) => {
                    let input = admission.compact(&bytes)?;
                    let output = admission.compact(&input)?;
                    drop(input);
                    if Instant::now() >= admission.deadline {
                        return Err(failed());
                    }
                    socket
                        .send(Message::Binary(output))
                        .await
                        .map_err(|_| failed())?;
                }
                Message::Text(_) => return Err(failed()),
                Message::Ping(_) => {
                    use futures_util::SinkExt;
                    socket.flush().await.map_err(|_| failed())?;
                }
                Message::Pong(_) => {}
                Message::Close(_) => break,
            }
        }
        Ok::<_, io::Error>(())
    };
    tokio::select! {
        biased;
        _ = cancelled(stop) => {},
        _ = tokio::time::timeout_at(admission.deadline, operation) => {},
    }
    let _ = tokio::time::timeout(
        Duration::from_millis(100),
        socket.send(Message::Close(None)),
    )
    .await;
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().ok_or("expected apikit or native")?;
    let address: SocketAddr = args
        .next()
        .unwrap_or_else(|| "127.0.0.1:0".into())
        .parse()?;
    if args.next().is_some() || !matches!(mode.as_str(), "apikit" | "native") {
        return Err("invalid benchmark arguments".into());
    }
    if !address.ip().is_loopback() {
        return Err("benchmark listener must be loopback".into());
    }
    let listener = tokio::net::TcpListener::bind(address).await?;
    let address = listener.local_addr()?;
    if mode == "apikit" {
        let running = api().build().await?;
        println!("LISTEN {address}");
        running
            .serve_listener_with_shutdown(listener, apikit::core::CancellationToken::new())
            .await?;
    } else {
        let (stop, stopped) = watch::channel(false);
        let state = NativeState {
            http: Arc::new(Pool::new()),
            ws: Arc::new(Pool::new()),
            stop: stopped,
        };
        let router = Router::new()
            .route("/known/{size}", get(native_known))
            .route("/unknown/{size}", get(native_unknown))
            .route("/upload", post(native_upload))
            .route("/echo", get(native_ws))
            .with_state(state.clone());
        println!("LISTEN {address}");
        // Match the managed listener's native low-latency socket policy.
        let listener = listener.tap_io(|stream| {
            stream.set_nodelay(true).expect("native TCP_NODELAY");
        });
        axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = tokio::signal::ctrl_c().await;
                let _ = stop.send(true);
            })
            .await?;
        // Upgraded sockets retain native admission through close/drop. Wait for
        // them as well; cleanup timeout is a process failure, never a success.
        let _drained = tokio::time::timeout(
            LIFETIME,
            state.ws.slots.clone().acquire_many_owned(SLOTS as u32),
        )
        .await??;
    }
    Ok(())
}
