//! The open connections, so that the application can end those of a caller
//! whose access was taken away.
//!
//! A caller is verified before the connection is known here. What is revoked in
//! between must reach it as well, so every verification first takes a ticket.
//! While one is out, revocations are kept, and a new connection is judged by
//! those that are newer than its ticket. It is entered under the same lock, so
//! a later revocation finds it among the open ones.
use super::{ConnectionContext, ConnectionError};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
};

/// Revocations kept for callers who are being verified. When there are more,
/// the callers who would need the oldest one have to connect again.
const MAX_KEPT: usize = 1024;

type Selects = Arc<dyn Fn(&ConnectionContext) -> bool + Send + Sync>;

#[derive(Clone)]
struct Revocation {
    number: u64,
    reason: ConnectionError,
    selects: Selects,
}

#[derive(Default)]
struct Registry {
    /// Tickets, revocations and connections share one numbering.
    last: u64,
    verifying: BTreeSet<u64>,
    kept: VecDeque<Revocation>,
    /// The newest revocation that was given up for want of room.
    forgotten: u64,
    open: HashMap<u64, Arc<ConnectionContext>>,
}

impl Registry {
    fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }
}

/// The WebSocket and SSE connections of this process; see
/// [`AppState::connections`](crate::AppState::connections).
#[derive(Clone, Default)]
pub struct Connections(Arc<Mutex<Registry>>);

impl Connections {
    /// End the connections `selects` picks, for example after an account was
    /// closed or a permission was taken away. Returns how many were open.
    ///
    /// Change the permission first, where the authenticator reads it, then call
    /// this. A connection that is just being made is then either verified with
    /// the new permission or picked here; it is refused with status 403 and
    /// `code`. An authenticator that caches must forget its answer before.
    ///
    /// Once this returns, no message is sent and no call is started on these
    /// connections; what the network already has cannot be recalled. Running
    /// calls are cancelled, but work given to `Call::finish` goes on. A
    /// WebSocket closes with status 1008 and `code` as its reason, of which at
    /// most 123 bytes fit. The events of a live operation end with `code` and
    /// `detail`.
    ///
    /// Callers who have not signed in yet are judged when they do. Other
    /// processes, HTTP requests and gRPC streams are not affected.
    ///
    /// ```
    /// # use apikit_rs::{prelude::*, auth::PrincipalId};
    /// # async fn close_account(state: AppState, account: PrincipalId) {
    /// // accounts.close(&account).await?;
    /// state.connections().end_where("account_closed", "Your account was closed.", move |connection| {
    ///     connection.principal().is_some_and(|caller| *caller.identity() == account)
    /// });
    /// # }
    /// ```
    pub fn end_where(
        &self,
        code: &'static str,
        detail: &'static str,
        selects: impl Fn(&ConnectionContext) -> bool + Send + Sync + 'static,
    ) -> usize {
        let selects: Selects = Arc::new(selects);
        let reason = ConnectionError::Revoked { code, detail };
        let mut registry = self.lock();
        if !registry.verifying.is_empty() {
            let number = registry.next();
            if registry.kept.len() == MAX_KEPT {
                let oldest = registry.kept.pop_front();
                registry.forgotten = oldest.map_or(0, |oldest| oldest.number);
            }
            registry.kept.push_back(Revocation {
                number,
                reason,
                selects: selects.clone(),
            });
        }
        // The application's function does not run under the lock.
        let open: Vec<_> = registry.open.values().cloned().collect();
        drop(registry);
        open.iter()
            .filter(|connection| selects(connection) && connection.fail(reason))
            .count()
    }

    /// Those that are open at this moment, in no order, for example to show users
    /// their devices. Callers who have not signed in yet are not among them.
    ///
    /// Each has a [`request_id`](ConnectionContext::request_id) of its own by
    /// which [`end_where`](Self::end_where) can pick it later. Of a connection
    /// that ends meanwhile only the description is kept.
    pub fn list(&self) -> Vec<ConnectionContext> {
        let open: Vec<_> = self.lock().open.values().cloned().collect();
        open.iter()
            .filter(|connection| !connection.is_ended())
            .map(|connection| (**connection).clone())
            .collect()
    }

    /// How many are open.
    pub fn count(&self) -> usize {
        self.lock().open.len()
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Before a caller is verified.
    pub(crate) fn ticket(&self) -> Ticket {
        let mut registry = self.lock();
        let number = registry.next();
        registry.verifying.insert(number);
        drop(registry);
        Ticket {
            connections: self.clone(),
            number,
        }
    }

    /// Enter a connection whose caller is known, or say why it must not open.
    /// Without a ticket nobody was verified.
    pub(super) fn open(
        &self,
        ticket: Option<&Ticket>,
        context: &ConnectionContext,
    ) -> Result<Open, ConnectionError> {
        let mut registry = self.lock();
        let number = registry.next();
        registry.open.insert(number, Arc::new(context.clone()));
        let missed = ticket.is_some_and(|ticket| ticket.number < registry.forgotten);
        let kept: Vec<_> = ticket
            .into_iter()
            .flat_map(|ticket| {
                let newer = |revocation: &&Revocation| revocation.number > ticket.number;
                registry.kept.iter().filter(newer)
            })
            .cloned()
            .collect();
        drop(registry);
        // From here on `end_where` finds it.
        let open = Open {
            connections: self.clone(),
            number,
        };
        if missed {
            return Err(ConnectionError::Capacity);
        }
        if let Some(revocation) = kept.iter().find(|it| (it.selects)(context)) {
            return Err(revocation.reason);
        }
        if context.is_ended() {
            return Err(context.cancellation_error());
        }
        Ok(open)
    }
}

/// Held while a caller is being verified.
pub(crate) struct Ticket {
    connections: Connections,
    number: u64,
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut registry = self.connections.lock();
        registry.verifying.remove(&self.number);
        let oldest = registry.verifying.first().copied().unwrap_or(u64::MAX);
        while registry.kept.front().is_some_and(|it| it.number < oldest) {
            registry.kept.pop_front();
        }
    }
}

/// An entered connection; dropping it takes it out.
pub(super) struct Open {
    connections: Connections,
    number: u64,
}

impl Drop for Open {
    fn drop(&mut self) {
        let context = self.connections.lock().open.remove(&self.number);
        drop(context);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TraceContext;
    use tokio::time::Instant;
    use tokio_util::sync::CancellationToken;

    fn context(id: &str) -> ConnectionContext {
        ConnectionContext {
            principal: None,
            trace: TraceContext::new_root(),
            request_id: id.into(),
            deadline: Instant::now() + std::time::Duration::from_secs(60),
            cancellation: CancellationToken::new(),
            common: Arc::new(crate::realtime::Common::new(None)),
            last_event_id: None,
            client: None,
        }
    }

    fn end(connections: &Connections, id: &'static str) -> usize {
        connections.end_where("ended", "", move |context| context.request_id() == id)
    }

    fn kept(connections: &Connections) -> usize {
        connections.lock().kept.len()
    }

    #[tokio::test]
    async fn revocations_are_kept_only_for_those_who_may_need_them() {
        let connections = Connections::default();
        end(&connections, "nobody");
        assert_eq!(kept(&connections), 0);
        let first = connections.ticket();
        end(&connections, "a");
        let second = connections.ticket();
        end(&connections, "b");
        assert_eq!(kept(&connections), 2);
        let open = |ticket, id| connections.open(Some(ticket), &context(id));
        assert!(open(&first, "a").is_err() && open(&first, "b").is_err());
        assert!(open(&second, "a").is_ok() && open(&second, "b").is_err());
        drop(first);
        assert_eq!(kept(&connections), 1);
        // One that was given up, such as a handshake the client left.
        drop(second);
        assert_eq!((kept(&connections), connections.count()), (0, 0));
    }

    #[tokio::test]
    async fn whoever_missed_a_revocation_has_to_come_again() {
        let connections = Connections::default();
        let early = connections.ticket();
        end(&connections, "a");
        let late = connections.ticket();
        for _ in 0..MAX_KEPT {
            end(&connections, "b");
        }
        assert_eq!(kept(&connections), MAX_KEPT);
        let error = connections.open(Some(&early), &context("c")).err();
        assert_eq!(error, Some(ConnectionError::Capacity));
        let open = connections.open(Some(&late), &context("c")).ok().unwrap();
        assert_eq!(connections.count(), 1);
        drop((early, late, open));
        assert_eq!((kept(&connections), connections.count()), (0, 0));
        assert!(connections
            .open(Some(&connections.ticket()), &context("c"))
            .is_ok());
    }
}
