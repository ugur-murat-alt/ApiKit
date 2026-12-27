//! Thin ownership adapters around Axum's existing listener and Tokio sockets.
use crate::{
    idle::{Activity, ApiMakeService, Idle},
    request::RequestControl,
    AppError, AppTasks, LifecycleConfig,
};
use axum::{
    serve::{Listener, ListenerExt, TapIo},
    Router,
};
use std::{
    future::{Future, IntoFuture},
    io,
    mem::MaybeUninit,
    net::SocketAddr,
    pin::{pin, Pin},
    sync::Arc,
    task::{ready, Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{Instant, Sleep},
};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

/// What the kernel may hold unsent on a connection of an application with an
/// operation socket. Such a socket decides anew before every message what goes
/// next, and that decision is worth nothing behind megabytes the kernel took
/// already. What is under way to the client is not limited by it.
#[cfg(all(feature = "websocket", feature = "operations"))]
pub(crate) const UNSENT_BYTES: u32 = 32 * 1024;

/// Without such a socket. The kernel says that there is room again only once this
/// little waits, or once a good part of the megabytes it may take has left: a
/// slow client would seem to take nothing for minutes.
const UNSENT_ELSEWHERE: u32 = 128 * 1024;

/// What the system gets in one write. Linux takes what there is room for. Windows
/// takes all of it at once and says nothing until all of it has left, so that a slow
/// client would seem to take nothing.
const ONE_WRITE: Option<usize> = if cfg!(windows) { Some(64 * 1024) } else { None };

/// How long a client that was answered before it had sent everything may go on
/// sending: without a byte, and in all.
const LINGER_QUIET: Duration = Duration::from_secs(5);
const LINGER: Duration = Duration::from_secs(30);
/// The same once the application ends. It does not wait for one that stands still.
const LINGER_QUIET_AT_END: Duration = Duration::from_millis(300);
const LINGER_AT_END: Duration = Duration::from_secs(1);

/// The open connections of an application, whoever accepts them.
#[derive(Clone)]
pub(crate) struct Sockets {
    places: Arc<Semaphore>,
    capacity: u32,
    unsent: u32,
    /// How long a client may take nothing.
    stall: Duration,
    head: Duration,
    idle: Duration,
    linger: LingerLimits,
    /// Every request gets the address of its socket.
    tell_address: bool,
}

impl Sockets {
    pub(crate) fn new(limits: &LifecycleConfig, unsent: Option<u32>, tell_address: bool) -> Self {
        let capacity = u32::try_from(limits.max_connections).unwrap_or(u32::MAX);
        Self {
            places: Arc::new(Semaphore::new(capacity as usize)),
            capacity,
            unsent: unsent.unwrap_or(UNSENT_ELSEWHERE),
            stall: limits.stall_timeout,
            head: limits.head_timeout,
            idle: limits.idle_timeout,
            linger: LingerLimits {
                quiet: LINGER_QUIET.min(limits.idle_timeout),
                most: LINGER,
                // Over before the connection would count as cut off.
                at_end: LINGER_AT_END.min(limits.drain_timeout / 2),
            },
            tell_address,
        }
    }

    pub(crate) fn open(&self) -> usize {
        (self.capacity as usize).saturating_sub(self.places.available_permits())
    }

    async fn all_closed(&self) {
        let _ = self.places.acquire_many(self.capacity).await;
    }

    /// Nothing accepts any more, and requests and workers have ended. What is
    /// left waits for a client that asks for nothing or takes nothing. Gives how
    /// many had to be cut off here; whoever did it earlier has reported that.
    pub(crate) async fn settle(&self, control: &RequestControl, limits: &LifecycleConfig) -> usize {
        let (grace, _) = control.begin_drain(limits.drain_timeout, limits.abort_timeout);
        let mut cut_off = 0;
        if !control.is_forced() {
            if tokio::time::timeout_at(grace, self.all_closed())
                .await
                .is_ok()
            {
                return 0;
            }
            cut_off = self.open();
            control.force();
        }
        // The common cutoff may have passed while workers ended.
        let closed = tokio::time::timeout(limits.abort_timeout, self.all_closed()).await;
        if closed.is_err() {
            tracing::error!(connections = self.open(), "connections_outlive_shutdown");
        }
        cut_off
    }

    pub(crate) fn listen(&self, listener: TcpListener, control: RequestControl) -> ApiListener {
        let bounded = BoundedListener {
            listener: Some(listener),
            sockets: self.clone(),
            control,
        };
        bounded.tap_io(|_| {})
    }
}

pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    control: RequestControl,
    limits: &LifecycleConfig,
    tasks: &AppTasks,
    sockets: &Sockets,
    cancellation: CancellationToken,
) -> Result<(), AppError> {
    let listener = sockets.listen(listener, control.clone());
    let graceful = CancellationToken::new();
    let stop = graceful.clone().cancelled_owned();
    let service = ApiMakeService::new(router, sockets.tell_address);
    let server = axum::serve(listener, service).with_graceful_shutdown(stop);
    let mut server = pin!(server.into_future());
    tokio::select! {
        biased;
        result = &mut server => return result.map_err(AppError::Io),
        _ = cancellation.cancelled() => {},
    }
    tasks.close_admission();
    let (grace, deadline) = control.begin_drain(limits.drain_timeout, limits.abort_timeout);
    graceful.cancel();
    if let Ok(result) = tokio::time::timeout_at(grace, &mut server).await {
        return result.map_err(AppError::Io);
    }
    // Dropping Axum's serving future alone does not own/stop its spawned
    // connection futures. Wake every pending read/write and request/body first.
    let active_requests = control.active();
    let active_connections = sockets.open();
    control.force();
    if let Ok(Err(error)) = tokio::time::timeout_at(deadline, &mut server).await {
        tracing::error!(%error, "forced_http_drain_failed");
    }
    // Force was necessary: report it even if every socket joined by the final
    // cutoff. This is not a successful graceful drain or a rollback guarantee.
    Err(AppError::DrainTimeout {
        active_requests,
        active_connections,
    })
}

/// A listener for a program that serves [`RunningApi::router`] itself; see
/// [`RunningApi::listener`].
///
/// It is an [`axum::serve::Listener`]: give it to `axum::serve`, or call
/// `accept` in a loop of your own.
///
/// [`RunningApi::router`]: crate::RunningApi::router
/// [`RunningApi::listener`]: crate::RunningApi::listener
// Axum gives the address of a socket to `into_make_service_with_connect_info`
// only for its own listener types, and this is one.
pub type ApiListener = TapIo<BoundedListener, fn(&mut ApiConnection)>;

pub struct BoundedListener {
    /// Until the application ends.
    listener: Option<TcpListener>,
    sockets: Sockets,
    control: RequestControl,
}

/// Not every system has this option. Without it nothing fails; short messages
/// wait longer behind long ones on a slow link.
fn limit_unsent(stream: &TcpStream, bytes: u32) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Err(error) = socket2::SockRef::from(stream).set_tcp_notsent_lowat(bytes) {
        tracing::trace!(%error, "failed to set TCP_NOTSENT_LOWAT");
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = (stream, bytes);
}

impl Listener for BoundedListener {
    type Io = ApiConnection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        if let Some(listener) = &mut self.listener {
            tokio::select! {
                biased;
                _ = self.control.draining.cancelled() => {},
                accepted = accept(listener, &self.sockets, &self.control) => return accepted,
            }
        }
        // New clients are refused instead of waiting for nobody.
        self.listener = None;
        std::future::pending().await
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener
            .as_ref()
            .ok_or(io::ErrorKind::NotConnected)?
            .local_addr()
    }
}

async fn accept(
    listener: &mut TcpListener,
    sockets: &Sockets,
    control: &RequestControl,
) -> (ApiConnection, SocketAddr) {
    // Backpressure precedes accept: there is no task or reject/spin loop per
    // queued client. Axum drops this waiter on graceful shutdown. The kernel
    // listen backlog is outside this application connection bound.
    let permit = sockets
        .places
        .clone()
        .acquire_owned()
        .await
        .expect("connection admission semaphore is never closed");
    // Retain Axum's native accept-error logging/backoff behavior.
    let (stream, addr) = <TcpListener as Listener>::accept(listener).await;
    // Streaming bodies may discover EOF only after a payload has been
    // written. Do not delay their final chunk, SSE event or WS control
    // frame behind Nagle's acknowledgement-dependent small-write batching.
    if let Err(error) = stream.set_nodelay(true) {
        tracing::trace!(%error, "failed to enable TCP_NODELAY");
    }
    limit_unsent(&stream, sockets.unsent);
    let connection = ApiConnection {
        stream,
        forced: Box::pin(control.forced_waiter()),
        stall: Stall {
            limit: sockets.stall,
            timer: None,
            waits: false,
        },
        idle: Idle::new(sockets.head, sockets.idle, sockets.stall),
        linger: None,
        linger_limits: sockets.linger,
        draining: control.draining.clone(),
        _permit: permit,
    };
    (connection, addr)
}

/// A connection an [`ApiListener`] accepted. It takes one of
/// [`LifecycleConfig::max_connections`] until it is dropped, and fails once the
/// time the application has to end is over.
pub struct ApiConnection {
    stream: TcpStream,
    forced: Pin<Box<dyn Future<Output = ()> + Send>>,
    stall: Stall,
    idle: Idle,
    linger: Option<Linger>,
    linger_limits: LingerLimits,
    draining: CancellationToken,
    _permit: OwnedSemaphorePermit,
}

#[derive(Clone, Copy)]
struct LingerLimits {
    quiet: Duration,
    most: Duration,
    at_end: Duration,
}

/// The answer is out and nothing more is written, but the client may still be sending
/// what nobody reads. Closing now would make the system answer that with a reset, which
/// takes the answer away from a client that did not read it yet. So it is read and
/// thrown away for a while (RFC 9112, 9.6).
struct Linger {
    /// Until the application ends.
    draining: Option<Pin<Box<WaitForCancellationFutureOwned>>>,
    limits: LingerLimits,
    end: Instant,
    timer: Pin<Box<Sleep>>,
}

impl Linger {
    fn new(draining: CancellationToken, limits: LingerLimits) -> Self {
        let now = Instant::now();
        let quiet = limits.quiet.min(limits.most);
        Self {
            draining: Some(Box::pin(draining.cancelled_owned())),
            limits,
            end: now + limits.most,
            timer: Box::pin(tokio::time::sleep_until(now + quiet)),
        }
    }

    /// Until the client has left or had its time.
    fn poll(&mut self, cx: &mut Context<'_>, stream: &mut (impl AsyncRead + Unpin)) -> Poll<()> {
        let draining = self.draining.as_mut();
        if draining.is_some_and(|draining| draining.as_mut().poll(cx).is_ready()) {
            self.draining = None;
            self.end = self.end.min(Instant::now() + self.limits.at_end);
            self.limits.quiet = self.limits.quiet.min(LINGER_QUIET_AT_END);
            let next = self.timer.deadline();
            let next = next.min(self.end).min(Instant::now() + self.limits.quiet);
            self.timer.as_mut().reset(next);
        }
        // Asked here as well: a client that is always faster than this uses up what a
        // task may do at once, and then the timer never says that it is over.
        if Instant::now() >= self.end {
            return Poll::Ready(());
        }
        let mut arrived = false;
        loop {
            let mut bytes = [MaybeUninit::uninit(); 16 * 1024];
            let mut buffer = ReadBuf::uninit(&mut bytes);
            match Pin::new(&mut *stream).poll_read(cx, &mut buffer) {
                Poll::Ready(Ok(())) if !buffer.filled().is_empty() => arrived = true,
                Poll::Ready(_) => return Poll::Ready(()),
                Poll::Pending => break,
            }
        }
        if arrived {
            let next = Instant::now() + self.limits.quiet;
            self.timer.as_mut().reset(next.min(self.end));
        }
        self.timer.as_mut().poll(cx)
    }
}

/// Notices a client that takes nothing. A server with something to write does
/// nothing else for that connection, so nobody but the socket can.
struct Stall {
    limit: Duration,
    /// Only for connections that ever waited.
    timer: Option<Pin<Box<Sleep>>>,
    waits: bool,
}

impl Stall {
    fn check<T>(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if written.is_ready() {
            self.waits = false;
            return written;
        }
        let limit = self.limit;
        let timer = self
            .timer
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        if !self.waits {
            self.waits = true;
            timer.as_mut().reset(Instant::now() + limit);
        }
        if timer.as_mut().poll(cx).is_pending() {
            return Poll::Pending;
        }
        self.waits = false;
        tracing::debug!("connection_stalled");
        Poll::Ready(Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "the client takes nothing",
        )))
    }
}

impl ApiConnection {
    pub(crate) fn activity(&self) -> &Arc<Activity> {
        self.idle.activity()
    }

    fn written<T>(
        &mut self,
        cx: &mut Context<'_>,
        written: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if self.stall.waits && written.is_ready() {
            // The client had something to do until now.
            self.activity().begins_now();
        }
        self.stall.check(cx, written)
    }

    fn check(&mut self, cx: &mut Context<'_>) -> io::Result<()> {
        if self.forced.as_mut().poll(cx).is_ready() {
            Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "server drain deadline exceeded",
            ))
        } else {
            Ok(())
        }
    }
}

/// The first buffers that have at most `most` bytes together, or the start of the
/// first one if that alone has more. Never nothing if there is something: that would
/// look like a closed connection.
fn fitting<'a, 'b>(
    buffers: &'b [io::IoSlice<'a>],
    most: Option<usize>,
) -> Result<&'b [io::IoSlice<'a>], &'b [u8]> {
    let Some(most) = most else {
        return Ok(buffers);
    };
    if let Some(large) = buffers.iter().find(|it| !it.is_empty()) {
        if large.len() > most {
            return Err(&large[..most]);
        }
    }
    let mut length = 0;
    let whole = buffers.iter().take_while(|buffer| {
        length += buffer.len();
        length <= most
    });
    Ok(&buffers[..whole.count()])
}

impl AsyncRead for ApiConnection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Err(error) = this.check(cx) {
            return Poll::Ready(Err(error));
        }
        let before = buffer.filled().len();
        let read = Pin::new(&mut this.stream).poll_read(cx, buffer);
        if read.is_ready() {
            this.idle.arrived(&buffer.filled()[before..]);
        } else if this.idle.is_over(cx, this.stall.waits) {
            // As if the client had closed it: no error, and nothing to answer.
            return Poll::Ready(Ok(()));
        }
        read
    }
}

impl AsyncWrite for ApiConnection {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if let Err(error) = this.check(cx) {
            return Poll::Ready(Err(error));
        }
        let buffer = ONE_WRITE.map_or(buffer, |most| &buffer[..buffer.len().min(most)]);
        let written = Pin::new(&mut this.stream).poll_write(cx, buffer);
        this.written(cx, written)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Err(error) = this.check(cx) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut this.stream).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Err(error) = this.check(cx) {
            return Poll::Ready(Err(error));
        }
        if this.linger.is_none() {
            ready!(Pin::new(&mut this.stream).poll_shutdown(cx))?;
            if !this.activity().sends() {
                return Poll::Ready(Ok(()));
            }
            let draining = this.draining.clone();
            this.linger = Some(Linger::new(draining, this.linger_limits));
        }
        let linger = this.linger.as_mut().expect("set above");
        linger.poll(cx, &mut this.stream).map(Ok)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if let Err(error) = this.check(cx) {
            return Poll::Ready(Err(error));
        }
        let stream = Pin::new(&mut this.stream);
        let written = match fitting(buffers, ONE_WRITE) {
            Ok(buffers) => stream.poll_write_vectored(cx, buffers),
            Err(start) => stream.poll_write(cx, start),
        };
        this.written(cx, written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn one_write_takes_no_more_than_it_may() {
        let lengths = |sizes: &[usize], most| {
            let bytes = [7; 9];
            let slices = sizes.iter().map(|size| io::IoSlice::new(&bytes[..*size]));
            let slices: Vec<_> = slices.collect();
            match fitting(&slices, most) {
                Ok(buffers) => (true, buffers.iter().map(|it| it.len()).sum()),
                Err(start) => (false, start.len()),
            }
        };
        assert_eq!(lengths(&[], Some(5)), (true, 0));
        assert_eq!(lengths(&[2, 3, 1], Some(5)), (true, 5));
        assert_eq!(lengths(&[2, 4], Some(5)), (true, 2));
        assert_eq!(lengths(&[0, 6], Some(5)), (false, 5));
        assert_eq!(lengths(&[6, 1], Some(5)), (false, 5));
        assert_eq!(lengths(&[6, 1], None), (true, 7));
    }

    #[tokio::test]
    async fn accepted_connection_keeps_native_latency_option_and_drain_ownership() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let limits = LifecycleConfig {
            max_connections: 1,
            ..LifecycleConfig::default()
        };
        let sockets = Sockets::new(&limits, None, false);
        let control = RequestControl::new(1);
        let mut listener = sockets.listen(listener, control.clone());
        let ((mut connection, _), client) =
            tokio::join!(listener.accept(), TcpStream::connect(address));
        let _client = client.unwrap();
        assert!(connection.stream.nodelay().unwrap());
        assert_eq!(sockets.open(), 1);
        control.force();
        assert_eq!(
            connection
                .write_all(b"late frame")
                .await
                .unwrap_err()
                .kind(),
            io::ErrorKind::ConnectionAborted
        );
        drop(connection);
        assert_eq!(sockets.open(), 0);
    }

    /// There is always more to read, so the task never gets to its timer.
    #[tokio::test]
    async fn a_client_that_is_faster_than_the_server_has_its_time_too() {
        let limits = LingerLimits {
            quiet: Duration::from_millis(100),
            most: Duration::from_millis(300),
            at_end: Duration::from_millis(100),
        };
        let mut endless = tokio::io::repeat(7);
        // Before it is made, which is when its time begins.
        let began = Instant::now();
        let mut linger = Linger::new(CancellationToken::new(), limits);
        // Counted here: a timeout around it would not get its turn either.
        let over = std::future::poll_fn(|cx| {
            assert!(began.elapsed() < limits.most * 10, "it goes on");
            linger.poll(cx, &mut endless)
        });
        over.await;
        assert!(began.elapsed() >= limits.most);
    }

    /// Also of one that never stops sending, slowly or faster than it is read.
    #[tokio::test]
    async fn what_nobody_reads_is_taken_for_a_bounded_time() {
        let limits = LingerLimits {
            quiet: Duration::from_millis(1200),
            most: Duration::from_millis(2000),
            at_end: Duration::from_millis(600),
        };
        for (pause, ends, expected) in [
            (Some(5), false, limits.most),
            (None, false, limits.most),
            (Some(5), true, limits.at_end),
            (Some(60_000), false, limits.quiet),
            (Some(60_000), true, LINGER_QUIET_AT_END),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            // Of its own, so that it can be faster than this one.
            std::thread::spawn(move || {
                use std::io::Write;
                let mut client = std::net::TcpStream::connect(address).unwrap();
                while client.write_all(&[7; 256 * 1024]).is_ok() {
                    if let Some(pause) = pause {
                        std::thread::sleep(Duration::from_millis(pause));
                    }
                }
            });
            let (mut stream, _) = listener.accept().await.unwrap();
            let draining = CancellationToken::new();
            let mut linger = Linger::new(draining.clone(), limits);
            if ends {
                draining.cancel();
            }
            let began = Instant::now();
            let over = std::future::poll_fn(|cx| linger.poll(cx, &mut stream));
            let over = tokio::time::timeout(Duration::from_secs(5), over).await;
            over.expect("bounded");
            let took = began.elapsed();
            let late = expected + Duration::from_millis(250);
            assert!(took >= expected && took < late, "{pause:?} {took:?}");
        }
    }

    #[cfg(all(
        feature = "websocket",
        feature = "operations",
        any(target_os = "linux", target_os = "android")
    ))]
    #[tokio::test]
    async fn a_program_with_its_own_server_gets_the_same_sockets() {
        use crate::{operations::*, realtime::ConnectionPolicy, Access, Api, Endpoint, HttpMethod};
        for socket in [true, false] {
            let mut api = Api::new("own-server");
            if socket {
                let endpoint = Endpoint::new(HttpMethod::Get, "/calls", Access::Public, 101);
                let policy = ConnectionPolicy {
                    send_timeout: Duration::from_secs(900),
                    ..ConnectionPolicy::default()
                };
                let calls = Operations::new().add(
                    Operation::new("one", Access::Public),
                    |_: Call, (): ()| async { Ok(1) },
                );
                api = api
                    .operations(calls)
                    .operation_socket(endpoint, OperationSocket::new(policy));
            }
            let running = api.build().await.unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let mut listener = running.listener(listener);
            let ((connection, _), client) =
                tokio::join!(listener.accept(), TcpStream::connect(address));
            let _client = client.unwrap();
            assert!(connection.stream.nodelay().unwrap());
            // A socket with more patience than the application keeps it.
            let patience = Duration::from_secs(if socket { 900 } else { 300 });
            assert_eq!(connection.stall.limit, patience);
            let unsent = socket2::SockRef::from(&connection.stream).tcp_notsent_lowat();
            assert_eq!(unsent.unwrap() == UNSENT_BYTES, socket);
            drop(connection);
            running.shutdown().await.unwrap();
        }
    }
}
