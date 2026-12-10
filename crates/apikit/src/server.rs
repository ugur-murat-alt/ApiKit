//! Thin ownership adapters around Axum's existing listener and Tokio sockets.
use crate::{app::shutdown_signal, request::RequestControl, AppError, AppTasks, LifecycleConfig};
use axum::{serve::Listener, Router};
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

pub(crate) async fn serve(
    listener: TcpListener,
    router: Router,
    control: RequestControl,
    limits: &LifecycleConfig,
    tasks: &AppTasks,
    cancellation: CancellationToken,
) -> Result<(), AppError> {
    let connections = Arc::new(Semaphore::new(limits.max_connections));
    let listener = BoundedListener {
        listener,
        connections: connections.clone(),
        forced: control.forced.clone(),
    };
    let graceful = CancellationToken::new();
    let server = axum::serve(listener, router)
        .with_graceful_shutdown(graceful.clone().cancelled_owned())
        .into_future();
    tokio::pin!(server);
    tokio::select! {
        biased;
        result = &mut server => return result.map_err(AppError::Io),
        _ = cancellation.cancelled() => {},
        _ = shutdown_signal() => {},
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
    control.forced.cancel();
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
    forced: CancellationToken,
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
        (
            OwnedConnection {
                stream,
                forced: Box::pin(self.forced.clone().cancelled_owned()),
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
