//! Thin ownership adapters around Axum's existing listener and Tokio sockets.
use crate::{request::RequestControl, AppError, AppTasks, LifecycleConfig};
use axum::{
    extract::ConnectInfo,
    serve::{IncomingStream, Listener},
    Extension, Router,
};
use std::{
    future::{Future, IntoFuture},
    io,
    net::SocketAddr,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore},
};
use tokio_util::sync::CancellationToken;
use tower::Layer;

/// What the kernel may hold unsent on a connection of an application with an
/// operation socket. Such a socket decides anew before every message what goes
/// next, and that decision is worth nothing behind megabytes the kernel took
/// already. What is under way to the client is not limited by it.
#[cfg(all(feature = "websocket", feature = "operations"))]
pub(crate) const UNSENT_BYTES: u32 = 32 * 1024;

/// What differs from an ordinary listener.
pub(crate) struct Sockets {
    /// See [`UNSENT_BYTES`].
    pub unsent: Option<u32>,
    /// Every request gets the address of its socket.
    pub tell_address: bool,
}

pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    control: RequestControl,
    limits: &LifecycleConfig,
    tasks: &AppTasks,
    sockets: Sockets,
    cancellation: CancellationToken,
) -> Result<(), AppError> {
    let connections = Arc::new(Semaphore::new(limits.max_connections));
    let listener = BoundedListener {
        listener,
        connections: connections.clone(),
        control: control.clone(),
        unsent: sockets.unsent,
    };
    let graceful = CancellationToken::new();
    let stop = graceful.clone().cancelled_owned();
    let mut server: Pin<Box<dyn Future<Output = io::Result<()>> + Send>> = if sockets.tell_address {
        let connected = tower::service_fn(move |stream: IncomingStream<'_, BoundedListener>| {
            let address = Extension(ConnectInfo(*stream.remote_addr()));
            std::future::ready(Ok(address.layer(router.clone())))
        });
        Box::pin(
            axum::serve(listener, connected)
                .with_graceful_shutdown(stop)
                .into_future(),
        )
    } else {
        Box::pin(
            axum::serve(listener, router)
                .with_graceful_shutdown(stop)
                .into_future(),
        )
    };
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
    let active_connections = limits
        .max_connections
        .saturating_sub(connections.available_permits());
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

struct BoundedListener {
    listener: TcpListener,
    connections: Arc<Semaphore>,
    control: RequestControl,
    unsent: Option<u32>,
}

/// Not every system has this option. Without it nothing fails; short messages
/// wait longer behind long ones on a slow link.
fn limit_unsent(stream: &TcpStream, bytes: u32) {
    #[cfg(all(
        feature = "operations",
        any(target_os = "linux", target_os = "android")
    ))]
    if let Err(error) = socket2::SockRef::from(stream).set_tcp_notsent_lowat(bytes) {
        tracing::trace!(%error, "failed to set TCP_NOTSENT_LOWAT");
    }
    #[cfg(not(all(
        feature = "operations",
        any(target_os = "linux", target_os = "android")
    )))]
    let _ = (stream, bytes);
}

impl Listener for BoundedListener {
    type Io = OwnedConnection;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        // Backpressure precedes accept: there is no task or reject/spin loop per
        // queued client. Axum drops this waiter on graceful shutdown. The kernel
        // listen backlog is outside this application connection bound.
        let permit = self
            .connections
            .clone()
            .acquire_owned()
            .await
            .expect("connection admission semaphore is never closed");
        // Retain Axum's native accept-error logging/backoff behavior.
        let (stream, addr) = <TcpListener as Listener>::accept(&mut self.listener).await;
        // Streaming bodies may discover EOF only after a payload has been
        // written. Do not delay their final chunk, SSE event or WS control
        // frame behind Nagle's acknowledgement-dependent small-write batching.
        if let Err(error) = stream.set_nodelay(true) {
            tracing::trace!(%error, "failed to enable TCP_NODELAY");
        }
        if let Some(bytes) = self.unsent {
            limit_unsent(&stream, bytes);
        }
        (
            OwnedConnection {
                stream,
                forced: Box::pin(self.control.forced_waiter()),
                _permit: permit,
            },
            addr,
        )
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.listener.local_addr()
    }
}

struct OwnedConnection {
    stream: TcpStream,
    forced: Pin<Box<dyn Future<Output = ()> + Send>>,
    _permit: OwnedSemaphorePermit,
}

impl OwnedConnection {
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

impl AsyncRead for OwnedConnection {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if let Err(error) = this.check(cx) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut this.stream).poll_read(cx, buffer)
    }
}

impl AsyncWrite for OwnedConnection {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        if let Err(error) = this.check(cx) {
            return Poll::Ready(Err(error));
        }
        Pin::new(&mut this.stream).poll_write(cx, buffer)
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
        Pin::new(&mut this.stream).poll_shutdown(cx)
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
        Pin::new(&mut this.stream).poll_write_vectored(cx, buffers)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn accepted_connection_keeps_native_latency_option_and_drain_ownership() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let connections = Arc::new(Semaphore::new(1));
        let control = RequestControl::new(1);
        let mut listener = BoundedListener {
            listener,
            connections: connections.clone(),
            control: control.clone(),
            unsent: None,
        };
        let ((mut connection, _), client) =
            tokio::join!(listener.accept(), TcpStream::connect(address));
        let _client = client.unwrap();
        assert!(connection.stream.nodelay().unwrap());
        assert_eq!(connections.available_permits(), 0);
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
        assert_eq!(connections.available_permits(), 1);
    }
}
