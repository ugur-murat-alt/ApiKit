//! Tells the application how a connection of an operation socket ended.
use super::socket::Session;
use crate::{
    realtime::{CloseReason, ConnectionContext, ConnectionError},
    AppState,
};
use std::{
    panic::{catch_unwind, AssertUnwindSafe},
    sync::Arc,
};

pub(super) type Hears = Arc<dyn Fn(&SocketEnd<'_>) + Send + Sync>;

/// Who ended a connection, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EndedBy {
    /// The client closed it, with this code if it gave one. A browser that leaves
    /// the page sends 1001. The text is the client's own.
    Client(Option<CloseReason>),
    /// The client was gone without a word: its program or its network failed, or
    /// its close could not be read any more.
    Lost,
    /// This server, for example at a limit or because access was taken away.
    Server(ConnectionError),
    /// The relay, with [`Outgoing::close`](super::Outgoing::close).
    Relay(CloseReason),
}

/// The end of one connection, for `OperationSocket::on_end`.
pub struct SocketEnd<'a> {
    state: &'a AppState,
    connection: &'a ConnectionContext,
    session: Option<&'a Session>,
    by: &'a EndedBy,
}

impl SocketEnd<'_> {
    pub fn by(&self) -> &EndedBy {
        self.by
    }

    /// Without a principal when nobody had signed in.
    pub fn connection(&self) -> &ConnectionContext {
        self.connection
    }

    pub fn state(&self) -> &AppState {
        self.state
    }

    /// The state of `OperationSocket::session`, if it came to that.
    pub fn session<S: Send + Sync + 'static>(&self) -> Option<&S> {
        self.session?.downcast_ref()
    }
}

/// Tells it once, when it is dropped: also when the task of the connection is.
pub(super) struct Ended {
    pub(super) hears: Hears,
    pub(super) state: AppState,
    pub(super) connection: ConnectionContext,
    pub(super) session: Option<Session>,
    pub(super) by: EndedBy,
}

impl Drop for Ended {
    fn drop(&mut self) {
        let end = SocketEnd {
            state: &self.state,
            connection: &self.connection,
            session: self.session.as_ref(),
            by: &self.by,
        };
        if catch_unwind(AssertUnwindSafe(|| (self.hears)(&end))).is_err() {
            tracing::error!("operation_socket_end_panicked");
        }
    }
}
