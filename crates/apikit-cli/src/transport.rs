//! Both transports use the real application router and own their bounded I/O.
use apikit::axum::{
    body::{to_bytes, Body},
    extract::ConnectInfo,
    http::{header, HeaderMap, HeaderValue, Request},
    middleware::map_request,
    Extension, Router,
};
use hyper::body::Body as _;
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use std::{
    future::poll_fn,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};
use tower::{Layer, ServiceExt};

const MAX_RESPONSE: usize = 1024 * 1024;
const MAX_INPUT: usize = 2 * 1024 * 1024;

pub(crate) struct ResponseData {
    pub status: u16,
    pub ms: f64,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
    pub trace: Vec<apikit::TraceEvent>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub exchange_failures: Vec<String>,
}

/// The application's routes for requests made in this process or over loopback.
/// These reach it by an address of this machine and cannot name a host, so an
/// application with a list of allowed ones gets a name from that list.
pub(crate) fn router(running: &apikit::RunningApi) -> Router {
    let router = running.router();
    let Some(hosts) = running.allowed_hosts() else {
        return router;
    };
    let host = HeaderValue::from_str(&hosts.example()).expect("a checked host");
    router.layer(map_request(move |mut request: Request<Body>| {
        // HTTP/2 names it there.
        if let Some(path) = request.uri().path_and_query().cloned() {
            *request.uri_mut() = path.into();
        }
        request.headers_mut().insert(header::HOST, host.clone());
        std::future::ready(request)
    }))
}

pub(crate) async fn dispatch(
    router: Router,
    mut request: Request<Body>,
    local: bool,
    deadline: Duration,
    resources: Option<Arc<apikit::RunningApi>>,
) -> Result<ResponseData, String> {
    if local {
        let listener = local_listener().await?;
        return dispatch_local(router, request, deadline, resources, listener).await;
    }
    let trace = apikit::TraceCapture::default();
    request.extensions_mut().insert(trace.clone());
    let started = Instant::now();
    let result = tokio::time::timeout(deadline, async {
        let response = router
            .oneshot(request)
            .await
            .map_err(|_| "router service failure")?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = copy_response(response.into_body()).await?;
        trace.record("response_body", "read");
        Ok(ResponseData {
            status,
            ms: started.elapsed().as_secs_f64() * 1000.0,
            headers,
            body,
            trace: trace.events(),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            exchange_failures: Vec::new(),
        })
    })
    .await;
    result.map_err(|_| "request and response body deadline exceeded".to_string())?
}

async fn copy_response(mut body: Body) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    while let Some(frame) = poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let frame = frame.map_err(|_| "response exceeds CLI limit or body read failed")?;
        if let Ok(chunk) = frame.into_data() {
            if chunk.len() > MAX_RESPONSE.saturating_sub(bytes.len()) {
                return Err("response exceeds CLI limit or body read failed".into());
            }
            // Release the managed frame's byte permits before polling again.
            // BodyExt::collect/to_bytes would retain all frame owners until EOF
            // and can exhaust a stream's much smaller working-buffer budget.
            bytes.extend_from_slice(&chunk);
        }
    }
    Ok(bytes)
}

/// A local connection retains the app until its handler/body future has ended.
/// Normal dispatch joins that connection before the last caller unwraps it.
/// On cancellation the facade's drop cleanup runs only after the last lease is
/// released, so asynchronous task abortion cannot race resource teardown.
pub(crate) async fn shutdown(running: Arc<apikit::RunningApi>) -> Result<(), ()> {
    let running = Arc::try_unwrap(running).map_err(|_| ())?;
    running.shutdown().await.map_err(|_| ())
}

/// This handle owns the only HTTP/1 connection and its handler/body futures.
/// Aborting an `axum::serve` accept loop would not abort its spawned connections.
/// A dropped caller therefore aborts this directly-owned connection instead.
pub(crate) struct OwnedServer(tokio::task::JoinHandle<Result<(), String>>);
impl Drop for OwnedServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Reserve the real authority for all requests in one isolated fixture case.
/// Holding the listener prevents a bind/rebind race between fixture phases.
pub(crate) async fn local_listener() -> Result<Arc<tokio::net::TcpListener>, String> {
    tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map(Arc::new)
        .map_err(|_| "could not bind loopback test listener".into())
}

pub(crate) async fn dispatch_local(
    router: Router,
    request: Request<Body>,
    deadline: Duration,
    resources: Option<Arc<apikit::RunningApi>>,
    listener: Arc<tokio::net::TcpListener>,
) -> Result<ResponseData, String> {
    let (parts, body) = request.into_parts();
    let body = if parts
        .extensions
        .get::<crate::inputs::ByteBodyMarker>()
        .is_some()
    {
        // The fixture validated every chunk and its cumulative bound before
        // startup. Keep the producer under this native request/deadline instead
        // of collecting it and silently turning a chunked case into one body.
        reqwest::Body::wrap_stream(body.into_data_stream())
    } else {
        reqwest::Body::from(
            to_bytes(body, MAX_INPUT)
                .await
                .map_err(|_| "request exceeds local test limit")?,
        )
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .http1_only()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(deadline)
        .build()
        .map_err(|_| "could not create local client")?;
    let address = listener
        .local_addr()
        .map_err(|_| "could not read loopback listener address")?;
    let (server, stop) = spawn_local_server(router, deadline, resources, listener);
    let started = Instant::now();
    let result: Result<ResponseData, String> = async {
        let mut response = client
            .request(parts.method, format!("http://{address}{}", parts.uri))
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|_| "loopback HTTP request failed or exceeded deadline")?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let mut data = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "loopback response body failed or exceeded deadline")?
        {
            if chunk.len() > MAX_RESPONSE.saturating_sub(data.len()) {
                return Err("response exceeds CLI limit".into());
            }
            data.extend_from_slice(&chunk);
        }
        Ok(ResponseData {
            status,
            ms: started.elapsed().as_secs_f64() * 1000.0,
            headers,
            body: data,
            trace: Vec::new(),
            #[cfg(any(feature = "websocket", feature = "sse"))]
            exchange_failures: Vec::new(),
        })
    }
    .await;
    drop(client);
    finish_local_server(server, stop, result).await
}

pub(crate) fn spawn_local_server(
    router: Router,
    deadline: Duration,
    resources: Option<Arc<apikit::RunningApi>>,
    listener: Arc<tokio::net::TcpListener>,
) -> (OwnedServer, tokio::sync::oneshot::Sender<()>) {
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = OwnedServer(tokio::spawn(async move {
        // Declare the lease before the connection so cancellation drops its
        // handler/body first. The caller may already have dropped its owner.
        let _resources = resources;
        // A dispatch accepts exactly one local request. The fixture owner may
        // retain the listener for its next phase, but this task owns only one
        // connection future, with no detached accept/request tasks or keep-alive.
        let connection = async move {
            let (stream, peer) = listener
                .accept()
                .await
                .map_err(|_| "could not accept loopback connection".to_string())?;
            drop(listener);
            // As the application's own server does.
            let router = Extension(ConnectInfo(peer)).layer(router);
            let mut protocol = hyper::server::conn::http1::Builder::new();
            protocol
                .keep_alive(false)
                .header_read_timeout(None)
                .max_buf_size(128 * 1024);
            let connection =
                protocol.serve_connection(TokioIo::new(stream), TowerToHyperService::new(router));
            #[cfg(feature = "websocket")]
            let connection = connection.with_upgrades();
            connection
                .await
                .map_err(|_| "loopback HTTP connection failed".to_string())
        };
        tokio::select! {
            // Client completion or cancellation drops the owned connection,
            // including a pending handler or a pending response-body stream.
            _ = stopped => Ok(()),
            result = tokio::time::timeout(deadline, connection) => match result {
                Ok(result) => result,
                Err(_) => Err("loopback server request deadline exceeded".into()),
            },
        }
    }));
    (server, stop)
}

pub(crate) async fn finish_local_server<T>(
    mut server: OwnedServer,
    stop: tokio::sync::oneshot::Sender<()>,
    result: Result<T, String>,
) -> Result<T, String> {
    let _ = stop.send(());
    match tokio::time::timeout(Duration::from_secs(2), &mut server.0).await {
        Ok(Ok(Ok(()))) => result,
        Ok(Ok(Err(error))) => {
            // Keep the original client/body failure if it already explains the
            // request. The server still completed before resource teardown.
            if result.is_err() {
                result
            } else {
                Err(error)
            }
        }
        Ok(Err(_)) => Err("loopback server task failed".into()),
        Err(_) => {
            server.0.abort();
            let _ = tokio::time::timeout(Duration::from_secs(2), &mut server.0).await;
            Err("loopback server shutdown failed".into())
        }
    }
}

#[cfg(feature = "grpc")]
pub(crate) async fn dispatch_grpc(
    router: Router,
    request: Request<Body>,
    deadline: Duration,
    resources: Arc<apikit::RunningApi>,
    listener: Arc<tokio::net::TcpListener>,
    exchange: &crate::GrpcExchange,
) -> Result<crate::grpc::GrpcResponse, String> {
    let address = listener
        .local_addr()
        .map_err(|_| "could not read loopback listener address")?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let scope = GrpcTaskScope::new(
        resources.tasks().clone(),
        tokio::time::Instant::now() + deadline,
    );
    let server = OwnedServer(tokio::spawn(async move {
        let _resources = resources;
        let connection = async {
            let (stream, _) = listener
                .accept()
                .await
                .map_err(|_| "could not accept loopback gRPC connection".to_string())?;
            let mut protocol = hyper::server::conn::http2::Builder::new(scope.executor.clone());
            protocol
                .max_concurrent_streams(1)
                .max_send_buf_size(64 * 1024);
            protocol
                .serve_connection(TokioIo::new(stream), TowerToHyperService::new(router))
                .await
                .map_err(|_| "loopback gRPC connection failed".to_string())
        };
        let result = tokio::select! {
            _ = stopped => Ok(()),
            result = tokio::time::timeout(deadline, connection) => match result {
                Ok(result) => result,
                Err(_) => Err("loopback gRPC server deadline exceeded".into()),
            },
        };
        // H2 stream futures are owned by the existing application supervisor.
        // Join their connection-local cancellation before fixture teardown.
        scope.finish().await?;
        result
    }));
    let result = tokio::time::timeout(
        deadline,
        crate::grpc::dispatch(request, address, exchange, deadline),
    )
    .await
    .map_err(|_| "gRPC exchange deadline exceeded".to_string())
    .and_then(|result| result);
    finish_local_server(server, stop, result).await
}

#[cfg(feature = "grpc")]
#[derive(Clone)]
struct GrpcExecutor {
    tasks: apikit::AppTasks,
    cancel: apikit::core::CancellationToken,
    active: Arc<std::sync::atomic::AtomicUsize>,
    changed: Arc<tokio::sync::Notify>,
    rejected: Arc<std::sync::atomic::AtomicBool>,
    deadline: tokio::time::Instant,
}

#[cfg(feature = "grpc")]
struct GrpcTaskScope {
    executor: GrpcExecutor,
}
#[cfg(feature = "grpc")]
impl GrpcTaskScope {
    fn new(tasks: apikit::AppTasks, deadline: tokio::time::Instant) -> Self {
        Self {
            executor: GrpcExecutor {
                tasks,
                cancel: apikit::core::CancellationToken::new(),
                active: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                changed: Arc::new(tokio::sync::Notify::new()),
                rejected: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                deadline,
            },
        }
    }
    async fn finish(&self) -> Result<(), String> {
        self.executor.cancel.cancel();
        tokio::time::timeout(Duration::from_secs(1), async {
            while self
                .executor
                .active
                .load(std::sync::atomic::Ordering::Acquire)
                != 0
            {
                self.executor.changed.notified().await;
            }
        })
        .await
        .map_err(|_| "gRPC supervised stream cleanup exceeded its deadline".to_string())?;
        if self
            .executor
            .rejected
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err("gRPC stream exceeded application task capacity".into());
        }
        Ok(())
    }
}
#[cfg(feature = "grpc")]
impl Drop for GrpcTaskScope {
    fn drop(&mut self) {
        self.executor.cancel.cancel();
    }
}

#[cfg(feature = "grpc")]
struct GrpcTaskLease(GrpcExecutor);
#[cfg(feature = "grpc")]
impl Drop for GrpcTaskLease {
    fn drop(&mut self) {
        self.0
            .active
            .fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        self.0.changed.notify_one();
    }
}
#[cfg(feature = "grpc")]
impl<F> hyper::rt::Executor<F> for GrpcExecutor
where
    F: std::future::Future + Send + 'static,
    F::Output: Send,
{
    fn execute(&self, future: F) {
        self.active
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let lease = GrpcTaskLease(self.clone());
        let cancel = self.cancel.clone();
        if self
            .tasks
            .spawn_until(
                "cli.grpc.stream",
                self.deadline,
                move |owner_cancel| async move {
                    let _lease = lease;
                    tokio::select! {
                        _ = owner_cancel.cancelled() => {},
                        _ = cancel.cancelled() => {},
                        _ = future => {},
                    }
                    Ok(())
                },
            )
            .is_err()
        {
            self.rejected
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

#[cfg(any(feature = "websocket", feature = "sse"))]
pub(crate) async fn dispatch_exchange(
    router: Router,
    request: Request<Body>,
    deadline: Duration,
    resources: Option<Arc<apikit::RunningApi>>,
    listener: Arc<tokio::net::TcpListener>,
    exchange: &crate::RealtimeExchange,
) -> Result<ResponseData, String> {
    let address = listener
        .local_addr()
        .map_err(|_| "could not read loopback listener address")?;
    let (server, stop) = spawn_local_server(router, deadline, resources, listener);
    let result = tokio::time::timeout(
        deadline,
        crate::exchange::dispatch(request, address, exchange),
    )
    .await
    .map_err(|_| "realtime exchange deadline exceeded".to_string())
    .and_then(|result| result);
    match result {
        Ok(completed) => {
            #[cfg(feature = "sse")]
            let client = completed.client;
            let result = finish_local_server(server, stop, completed.response).await;
            // The server body/producer is now dropped or its failure reported.
            // Only then close the intentionally unfinished native SSE response.
            #[cfg(feature = "sse")]
            drop(client);
            result
        }
        Err(error) => finish_local_server(server, stop, Err(error)).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apikit::axum::routing::get;
    use std::sync::Arc;
    use tokio::sync::Notify;

    struct HandlerGuard(Arc<Notify>);
    impl Drop for HandlerGuard {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    fn pending_router(entered: Arc<Notify>, dropped: Arc<Notify>) -> Router {
        Router::new().route(
            "/pending",
            get(move || {
                let entered = entered.clone();
                let dropped = dropped.clone();
                async move {
                    let _guard = HandlerGuard(dropped);
                    entered.notify_one();
                    std::future::pending::<&'static str>().await
                }
            }),
        )
    }

    fn pending_request() -> Request<Body> {
        Request::builder()
            .uri("/pending")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn loopback_deadline_drops_handler_before_dispatch_returns() {
        let entered = Arc::new(Notify::new());
        let dropped = Arc::new(Notify::new());
        let router = pending_router(entered.clone(), dropped.clone());
        let call = tokio::spawn(dispatch(
            router,
            pending_request(),
            true,
            Duration::from_secs(2),
            None,
        ));
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        assert!(call.await.unwrap().is_err());
        // notify_one keeps a permit: the handler must already have been dropped,
        // rather than continuing after the resource owner resumes cleanup.
        assert!(tokio::time::timeout(Duration::ZERO, dropped.notified())
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn cancelling_loopback_dispatch_does_not_detach_the_handler() {
        let entered = Arc::new(Notify::new());
        let dropped = Arc::new(Notify::new());
        let router = pending_router(entered.clone(), dropped.clone());
        let call = tokio::spawn(dispatch(
            router,
            pending_request(),
            true,
            Duration::from_secs(10),
            None,
        ));
        tokio::time::timeout(Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        call.abort();
        match call.await {
            Err(error) => assert!(error.is_cancelled()),
            Ok(_) => panic!("loopback dispatch was expected to be cancelled"),
        }
        tokio::time::timeout(Duration::from_secs(2), dropped.notified())
            .await
            .unwrap();
    }

    #[cfg(feature = "sse")]
    mod sse_ownership {
        use super::super::*;
        use apikit::axum::{body::Bytes, http::Response, routing::get};
        use hyper::body::{Body as HttpBody, Frame};
        use serde_json::json;
        use std::{
            pin::Pin,
            sync::{
                atomic::{AtomicBool, Ordering},
                Mutex,
            },
            task::{Context, Poll},
        };
        use tokio::sync::mpsc;

        type Chunk = Result<Bytes, std::io::Error>;

        struct StreamBody {
            chunks: mpsc::Receiver<Chunk>,
            dropped: Arc<AtomicBool>,
        }

        impl HttpBody for StreamBody {
            type Data = Bytes;
            type Error = std::io::Error;

            fn poll_frame(
                self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
                self.get_mut()
                    .chunks
                    .poll_recv(cx)
                    .map(|chunk| chunk.map(|chunk| chunk.map(Frame::data)))
            }
        }

        impl Drop for StreamBody {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }

        fn streaming_router(chunks: mpsc::Receiver<Chunk>, dropped: Arc<AtomicBool>) -> Router {
            let chunks = Arc::new(Mutex::new(Some(chunks)));
            Router::new().route(
                "/stream",
                get(move || {
                    let chunks = chunks.clone();
                    let dropped = dropped.clone();
                    async move {
                        let chunks = chunks.lock().unwrap().take().unwrap();
                        Response::builder()
                            .header("content-type", "text/event-stream")
                            .body(Body::new(StreamBody { chunks, dropped }))
                            .unwrap()
                    }
                }),
            )
        }

        async fn prefix_probe(
            chunks: mpsc::Receiver<Chunk>,
            dropped: Arc<AtomicBool>,
        ) -> (
            crate::exchange::ExchangeResult,
            OwnedServer,
            tokio::sync::oneshot::Sender<()>,
        ) {
            let listener = local_listener().await.unwrap();
            let address = listener.local_addr().unwrap();
            let (server, stop) = spawn_local_server(
                streaming_router(chunks, dropped),
                Duration::from_secs(5),
                None,
                listener,
            );
            let request = Request::builder()
                .uri("/stream")
                .body(Body::empty())
                .unwrap();
            let exchange = crate::RealtimeExchange::Sse {
                receive: vec![json!({"value": 7})],
            };
            let completed = tokio::time::timeout(
                Duration::from_secs(2),
                crate::exchange::dispatch(request, address, &exchange),
            )
            .await
            .unwrap()
            .unwrap();
            let response = completed.response.as_ref().unwrap();
            assert_eq!(response.status, 200);
            assert!(response.exchange_failures.is_empty());
            (completed, server, stop)
        }

        #[tokio::test]
        async fn sse_prefix_keeps_native_client_open_until_server_body_is_dropped() {
            let (sender, receiver) = mpsc::channel(2);
            let dropped = Arc::new(AtomicBool::new(false));
            sender
                .send(Ok(Bytes::from_static(b"data: {\"value\":7}\n\n")))
                .await
                .unwrap();
            let (mut completed, server, stop) = prefix_probe(receiver, dropped.clone()).await;
            assert!(!dropped.load(Ordering::SeqCst));

            // The fixture already observed its expected prefix. The native peer
            // must still be usable while the server owns a longer, open stream.
            let tail = Bytes::from(format!("data: \"{}\"\n\n", "x".repeat(16 * 1024)));
            let tail_len = tail.len();
            sender.send(Ok(tail)).await.unwrap();
            let native = &mut completed.client.as_mut().unwrap().0;
            tokio::time::timeout(Duration::from_secs(2), async {
                let mut bytes = 0;
                while bytes < tail_len {
                    bytes += native.chunk().await.unwrap().unwrap().len();
                }
            })
            .await
            .unwrap();
            assert!(!dropped.load(Ordering::SeqCst));

            let client = completed.client.take();
            let response = finish_local_server(server, stop, completed.response)
                .await
                .unwrap();
            // The producer has been dropped while the response/client lease is
            // still held, so no client-initiated reset can race this shutdown.
            assert!(dropped.load(Ordering::SeqCst));
            assert!(client.is_some());
            assert_eq!(response.status, 200);
            drop(client);
        }

        #[tokio::test]
        async fn owned_server_body_failure_still_overrides_a_successful_sse_prefix() {
            let (sender, receiver) = mpsc::channel(2);
            let dropped = Arc::new(AtomicBool::new(false));
            sender
                .send(Ok(Bytes::from_static(b"data: {\"value\":7}\n\n")))
                .await
                .unwrap();
            let (mut completed, server, stop) = prefix_probe(receiver, dropped.clone()).await;
            sender
                .send(Err(std::io::Error::other("private native body failure")))
                .await
                .unwrap();
            // Make the native body error precede the deliberate stop signal.
            // is_finished observes completion without consuming the join result.
            tokio::time::timeout(Duration::from_secs(2), async {
                while !server.0.is_finished() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let client = completed.client.take();
            let result = finish_local_server(server, stop, completed.response).await;
            assert!(dropped.load(Ordering::SeqCst));
            assert!(client.is_some());
            match result {
                Err(error) => assert_eq!(error, "loopback HTTP connection failed"),
                Ok(_) => panic!("a real server body failure must remain a runtime error"),
            }
            drop(client);
        }
    }
}
