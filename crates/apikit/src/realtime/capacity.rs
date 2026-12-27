//! Who may connect, and how many message bytes the application may hold.
//!
//! A connection reserves only a small base when it is admitted. Everything
//! beyond it is charged for as long as it is held, against the connection's own
//! limit, its tenant's and the application's, always in this order. A holder of
//! a complete charge never waits for another one. Only a message that arrives in
//! fragments, or whose compressed form has arrived, may hold a part and wait for
//! more; `send_timeout` ends that.
use super::{ConnectionError, ConnectionPolicy};
use crate::{AppError, PrincipalContext, TenantId};
use apikit_core::{
    identity::IssuerId,
    metrics::{Metrics, OperationKind, OperationMetrics, OperationOutcome},
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Instant,
};
use tokio::sync::Semaphore;

/// Application-wide admission for all registered WebSocket and SSE routes.
///
/// The byte limits count what connections hold: a small fixed base for each and
/// every message above it while it is received, queued, processed or sent. The
/// sum never exceeds them. These are logical message bytes, not RSS: decoded
/// values, TLS and the kernel's socket buffers are outside. HTTP byte transfers
/// use their separate HTTP request capacity pool.
#[derive(Clone, Debug, serde::Serialize)]
pub struct RealtimeCapacity {
    pub max_connections: usize,
    pub max_connections_per_tenant: usize,
    pub max_buffered_bytes: usize,
    pub max_buffered_bytes_per_tenant: usize,
    /// Active verified tenants, including one shared bucket for unscoped clients.
    pub max_active_tenants: usize,
}

impl Default for RealtimeCapacity {
    fn default() -> Self {
        Self {
            max_connections: 1024,
            max_connections_per_tenant: 128,
            max_buffered_bytes: 512 * 1024 * 1024,
            max_buffered_bytes_per_tenant: 128 * 1024 * 1024,
            max_active_tenants: 1024,
        }
    }
}

/// Messages up to this size are part of the base of an operation socket.
#[cfg(feature = "websocket")]
pub(crate) const SMALL_BYTES: usize = 1024;
/// What the native socket reads at once.
pub(crate) const READ_BYTES: usize = 16 * 1024;
/// The block it reads into, as long as no longer message arrives.
#[cfg(feature = "websocket")]
pub(crate) const READ_BLOCK_BYTES: usize = 3 * READ_BYTES;
/// How much longer than the limit a message may be and still be answered with
/// an error instead of the end of the connection.
pub(crate) const OVERSIZE_BYTES: usize = 16 * 1024;
/// The native buffers of one connection: the read block, two pieces of output
/// in a buffer that doubles, and one piece being written.
const WIRE_BYTES: usize = 144 * 1024;
/// What is compressed at once, at most 0.4 ms of work when measured.
#[cfg(feature = "websocket-compression")]
pub(crate) const PIECE_BYTES: usize = 32 * 1024;
/// What compression needs beside that: one compressed piece, one decoder
/// (47,552 bytes when measured) and the first 16 KiB it writes.
#[cfg(feature = "websocket-compression")]
const COMPRESSION_BYTES: usize = PIECE_BYTES + 48 * 1024 + READ_BYTES;
#[cfg(all(
    feature = "websocket",
    feature = "operations",
    not(feature = "websocket-compression")
))]
const COMPRESSION_BYTES: usize = 0;

impl RealtimeCapacity {
    pub fn check(&self) -> Result<(), AppError> {
        if self.max_connections == 0
            || self.max_connections > 65_536
            || self.max_connections_per_tenant == 0
            || self.max_connections_per_tenant > self.max_connections
            || self.max_buffered_bytes == 0
            || self.max_buffered_bytes > Semaphore::MAX_PERMITS
            || self.max_buffered_bytes_per_tenant == 0
            || self.max_buffered_bytes_per_tenant > self.max_buffered_bytes
            || self.max_active_tenants == 0
            || self.max_active_tenants > 65_536
        {
            return Err(AppError::Invalid(
                "invalid realtime aggregate capacity".into(),
            ));
        }
        Ok(())
    }

    /// Limits that contradict each other are found here, not by a client that
    /// is turned away.
    pub(crate) fn check_policy(
        &self,
        policy: &ConnectionPolicy,
        share: &Share,
    ) -> Result<(), AppError> {
        self.check()?;
        policy.check()?;
        let largest = policy
            .max_buffered_bytes
            .max(share.receiving_bytes(policy.max_message_bytes));
        let base = share.base;
        if base.saturating_add(largest) > self.max_buffered_bytes_per_tenant {
            return Err(AppError::Invalid(format!(
                "realtime capacity: one connection may need {} bytes, more than max_buffered_bytes_per_tenant ({})",
                base.saturating_add(largest),
                self.max_buffered_bytes_per_tenant
            )));
        }
        for (connections, bytes, name) in [
            (
                self.max_connections_per_tenant,
                self.max_buffered_bytes_per_tenant,
                "max_buffered_bytes_per_tenant",
            ),
            (
                self.max_connections,
                self.max_buffered_bytes,
                "max_buffered_bytes",
            ),
        ] {
            let connections = connections.min(policy.max_connections);
            if connections.saturating_mul(base) > bytes {
                return Err(AppError::Invalid(format!(
                    "realtime capacity: {connections} connections need at least {} bytes before any message, more than {name} ({bytes})",
                    connections.saturating_mul(base)
                )));
            }
        }
        Ok(())
    }
}

/// How the connections of one route use memory.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Share {
    /// Held by every connection whether or not anything is sent.
    base: usize,
    /// What one may hold beyond it, apart from the message it is receiving.
    ordinary: usize,
    /// The same for long replies, so that these cannot keep the others waiting.
    long: usize,
    /// Its clients may compress what they send.
    #[cfg(feature = "websocket")]
    compression: bool,
}

impl Share {
    #[cfg(all(test, feature = "websocket"))]
    pub(super) fn base(&self) -> usize {
        self.base
    }

    /// Every queued message is charged.
    pub(crate) fn queues(policy: &ConnectionPolicy) -> Self {
        Self {
            base: WIRE_BYTES,
            ordinary: policy.max_buffered_bytes,
            long: 0,
            #[cfg(feature = "websocket")]
            compression: false,
        }
    }

    /// The base has room for a small request and a small reply of every call, and
    /// for `ids`, what ids longer than usual take.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(crate) fn calls(
        policy: &ConnectionPolicy,
        long: usize,
        compression: bool,
        ids: usize,
    ) -> Self {
        let compressing = if compression { COMPRESSION_BYTES } else { 0 };
        Self {
            base: WIRE_BYTES + compressing + 2 * SMALL_BYTES * policy.queue_capacity + ids,
            ordinary: policy.max_buffered_bytes.saturating_sub(long),
            long,
            compression,
        }
    }

    /// The most one message can take while it arrives; see `wire`.
    fn receiving_bytes(&self, message: usize) -> usize {
        let message = message + OVERSIZE_BYTES;
        let arriving = 5 * message + 4 * READ_BYTES;
        #[cfg(feature = "websocket")]
        if self.compression {
            // And what it becomes, while the block it arrived in is held.
            return arriving + message;
        }
        arriving
    }
}

/// A limit that refused something, or made it wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Limit {
    RouteConnections,
    Connections,
    TenantConnections,
    Tenants,
    TenantMemory,
    Memory,
    #[cfg_attr(
        not(all(feature = "websocket", feature = "operations")),
        allow(dead_code)
    )]
    Unidentified,
}

impl Limit {
    const ALL: [Self; 7] = [
        Self::RouteConnections,
        Self::Connections,
        Self::TenantConnections,
        Self::Tenants,
        Self::TenantMemory,
        Self::Memory,
        Self::Unidentified,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::RouteConnections => "route_connections",
            Self::Connections => "connections",
            Self::TenantConnections => "tenant_connections",
            Self::Tenants => "tenants",
            Self::TenantMemory => "tenant_memory",
            Self::Memory => "memory",
            Self::Unidentified => "unidentified_connections",
        }
    }

    /// The setting to raise.
    const fn setting(self) -> &'static str {
        match self {
            Self::RouteConnections => "ConnectionPolicy::max_connections",
            Self::Connections => "RealtimeCapacity::max_connections",
            Self::TenantConnections => "RealtimeCapacity::max_connections_per_tenant",
            Self::Tenants => "RealtimeCapacity::max_active_tenants",
            Self::TenantMemory => "RealtimeCapacity::max_buffered_bytes_per_tenant",
            Self::Memory => "RealtimeCapacity::max_buffered_bytes",
            Self::Unidentified => "SignIn::waiting",
        }
    }
}

/// Tells the operator which limit was reached. The client never learns it.
struct Reached {
    metrics: OnceLock<[OperationMetrics; Limit::ALL.len()]>,
    started: Instant,
    /// Seconds since `started`, plus one, of the last log line of each limit.
    logged: [AtomicU64; Limit::ALL.len()],
}

impl Reached {
    fn note(&self, limit: Limit, connections: usize) {
        if let Some(metrics) = self.metrics.get() {
            metrics[limit as usize]
                .start()
                .finish(OperationOutcome::Rejected);
        }
        // One line a second: a full server must not fill its log as well.
        let now = self.started.elapsed().as_secs() + 1;
        let last = &self.logged[limit as usize];
        if last.swap(now, Ordering::Relaxed) != now {
            tracing::warn!(
                limit = limit.name(),
                setting = limit.setting(),
                connections,
                "realtime_limit_reached"
            );
        }
    }
}

type Tenant = Option<(IssuerId, TenantId)>;

struct Usage {
    connections: usize,
    memory: Arc<Semaphore>,
}

#[derive(Default)]
struct Ledger {
    connections: usize,
    tenants: HashMap<Tenant, Usage>,
}

pub(crate) struct ConnectionCapacity {
    pub(crate) connections: super::Connections,
    limits: RealtimeCapacity,
    memory: Arc<Semaphore>,
    ledger: Mutex<Ledger>,
    reached: Reached,
}

impl ConnectionCapacity {
    pub(crate) fn new(limits: RealtimeCapacity) -> Result<Self, AppError> {
        limits.check()?;
        Ok(Self {
            connections: super::Connections::default(),
            memory: Arc::new(Semaphore::new(limits.max_buffered_bytes)),
            limits,
            ledger: Mutex::new(Ledger::default()),
            reached: Reached {
                metrics: OnceLock::new(),
                started: Instant::now(),
                logged: Default::default(),
            },
        })
    }

    pub(crate) fn observe(
        &self,
        metrics: &Metrics,
    ) -> Result<(), apikit_core::metrics::MetricsError> {
        let [a, b, c, d, e, f, g] = Limit::ALL.map(|limit| {
            metrics.operation(
                OperationKind::Inbound,
                &format!("rt.limit {}", limit.name()),
            )
        });
        let _ = self.reached.metrics.set([a?, b?, c?, d?, e?, f?, g?]);
        Ok(())
    }

    pub(crate) fn note(&self, limit: Limit) {
        let connections = self.lock().connections;
        self.reached.note(limit, connections);
    }

    #[cfg(all(test, feature = "websocket"))]
    pub(super) fn free(&self) -> usize {
        self.memory.available_permits()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Ledger> {
        self.ledger
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn admit(
        self: &Arc<Self>,
        principal: Option<&PrincipalContext>,
        share: &Share,
    ) -> Result<Arc<Memory>, Limit> {
        let base = share.base;
        let tenant = tenant_of(principal);
        let mut ledger = self.lock();
        if ledger.connections >= self.limits.max_connections {
            return Err(Limit::Connections);
        }
        let memory = self.room(&ledger, &tenant, base, 0)?;
        if !take(&self.memory, base) {
            memory.add_permits(base);
            return Err(Limit::Memory);
        }
        ledger.connections += 1;
        ledger.join(&tenant, &memory);
        drop(ledger);
        Ok(self.memory_of(share, memory, tenant))
    }

    /// Count an admitted connection for the tenant of its caller, once that is
    /// known. `old` is no longer counted; what it still holds stays charged
    /// where it was until it is given back.
    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(super) fn identify(
        self: &Arc<Self>,
        old: &Arc<Memory>,
        principal: &PrincipalContext,
    ) -> Result<Arc<Memory>, Limit> {
        let tenant = tenant_of(Some(principal));
        if tenant == old.key {
            return Ok(old.clone());
        }
        let mut ledger = self.lock();
        // The place of a tenant that is left behind empty is free.
        let leaves = ledger
            .tenants
            .get(&old.key)
            .is_some_and(|usage| usage.connections == 1);
        let memory = self.room(&ledger, &tenant, old.share.base, leaves.into())?;
        ledger.join(&tenant, &memory);
        old.tenant.add_permits(old.share.base);
        ledger.leave(&old.key);
        old.counted.store(false, Ordering::Relaxed);
        drop(ledger);
        Ok(self.memory_of(&old.share, memory, tenant))
    }

    fn memory_of(
        self: &Arc<Self>,
        share: &Share,
        tenant: Arc<Semaphore>,
        key: Tenant,
    ) -> Arc<Memory> {
        Arc::new(Memory {
            ordinary: Semaphore::new(share.ordinary),
            long: Semaphore::new(share.long),
            tenant,
            capacity: self.clone(),
            share: *share,
            key,
            counted: AtomicBool::new(true),
        })
    }

    /// Takes `base` from the tenant when it may have another connection.
    fn room(
        &self,
        ledger: &Ledger,
        tenant: &Tenant,
        base: usize,
        leaving: usize,
    ) -> Result<Arc<Semaphore>, Limit> {
        let memory = match ledger.tenants.get(tenant) {
            Some(usage) if usage.connections >= self.limits.max_connections_per_tenant => {
                return Err(Limit::TenantConnections)
            }
            Some(usage) => usage.memory.clone(),
            None if ledger.tenants.len() - leaving >= self.limits.max_active_tenants => {
                return Err(Limit::Tenants)
            }
            None => Arc::new(Semaphore::new(self.limits.max_buffered_bytes_per_tenant)),
        };
        if !take(&memory, base) {
            return Err(Limit::TenantMemory);
        }
        Ok(memory)
    }
}

fn tenant_of(principal: Option<&PrincipalContext>) -> Tenant {
    let principal = principal?;
    let tenant = principal.tenant()?;
    Some((principal.issuer().clone(), tenant.clone()))
}

impl Ledger {
    fn join(&mut self, tenant: &Tenant, memory: &Arc<Semaphore>) {
        self.tenants
            .entry(tenant.clone())
            .or_insert_with(|| Usage {
                connections: 0,
                memory: memory.clone(),
            })
            .connections += 1;
    }

    fn leave(&mut self, tenant: &Tenant) {
        let usage = self.tenants.get_mut(tenant).expect("a counted tenant");
        usage.connections -= 1;
        if usage.connections == 0 {
            self.tenants.remove(tenant);
        }
    }
}

fn permits(bytes: usize) -> Option<u32> {
    u32::try_from(bytes).ok()
}

fn take(pool: &Semaphore, bytes: usize) -> bool {
    permits(bytes).is_some_and(|bytes| {
        pool.try_acquire_many(bytes)
            .map(|permit| permit.forget())
            .is_ok()
    })
}

/// The message bytes of one connection and its admission.
///
/// Retained binary payloads keep both, through clones and slices. Escaped
/// context or sender handles alone keep neither.
pub(crate) struct Memory {
    ordinary: Semaphore,
    long: Semaphore,
    tenant: Arc<Semaphore>,
    capacity: Arc<ConnectionCapacity>,
    share: Share,
    key: Tenant,
    /// Not any more once the connection was counted for another tenant.
    counted: AtomicBool,
}

impl Drop for Memory {
    fn drop(&mut self) {
        if !*self.counted.get_mut() {
            return;
        }
        self.tenant.add_permits(self.share.base);
        self.capacity.memory.add_permits(self.share.base);
        let mut ledger = self.capacity.lock();
        ledger.connections -= 1;
        ledger.leave(&self.key);
    }
}

/// Which of its own two allowances a connection uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Own {
    Ordinary,
    #[cfg_attr(
        not(all(feature = "websocket", feature = "operations")),
        allow(dead_code)
    )]
    Long,
}

/// Why bytes are not available now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    /// The connection itself holds as much as it may.
    Own,
    /// The tenant or the application does.
    Shared,
}

impl From<Unavailable> for ConnectionError {
    fn from(unavailable: Unavailable) -> Self {
        match unavailable {
            Unavailable::Own => Self::Backpressure,
            Unavailable::Shared => Self::Capacity,
        }
    }
}

impl Memory {
    fn own(&self, own: Own) -> &Semaphore {
        match own {
            Own::Ordinary => &self.ordinary,
            Own::Long => &self.long,
        }
    }

    /// For a queued message, a reply or a payload the application keeps.
    pub(crate) fn try_reserve(
        self: &Arc<Self>,
        own: Own,
        bytes: usize,
    ) -> Result<Charge, Unavailable> {
        let mut charge = self.claim(own, bytes)?;
        charge.take_shared(bytes)?;
        Ok(charge)
    }

    /// Only the connection's own part; the shared one must follow.
    pub(crate) fn claim(self: &Arc<Self>, own: Own, bytes: usize) -> Result<Charge, Unavailable> {
        if !take(self.own(own), bytes) {
            return Err(Unavailable::Own);
        }
        Ok(Charge {
            memory: self.clone(),
            of: own,
            own: bytes,
            pooled: 0,
        })
    }

    /// The same, waiting for its turn. Dropping the wait returns everything.
    pub(crate) async fn reserve(
        self: &Arc<Self>,
        own: Own,
        bytes: usize,
    ) -> Result<Charge, ConnectionError> {
        wait(self.own(own), bytes).await?;
        let mut charge = Charge {
            memory: self.clone(),
            of: own,
            own: bytes,
            pooled: 0,
        };
        charge.wait_shared(bytes).await?;
        Ok(charge)
    }

    /// For the one message a connection is receiving. It is not held against
    /// the connection's own limit: its own replies must not be able to stop the
    /// reading that would cancel them.
    #[cfg(feature = "websocket")]
    pub(crate) fn receive(self: &Arc<Self>) -> Charge {
        Charge {
            memory: self.clone(),
            of: Own::Ordinary,
            own: 0,
            pooled: 0,
        }
    }

    #[cfg(all(feature = "websocket", feature = "operations"))]
    pub(super) fn capacity(&self) -> &Arc<ConnectionCapacity> {
        &self.capacity
    }

    fn pools(&self) -> [(&Semaphore, Limit); 2] {
        [
            (&self.tenant, Limit::TenantMemory),
            (&self.capacity.memory, Limit::Memory),
        ]
    }
}

async fn wait(pool: &Semaphore, bytes: usize) -> Result<(), ConnectionError> {
    let bytes = permits(bytes).ok_or(ConnectionError::MessageTooLarge)?;
    pool.acquire_many(bytes)
        .await
        .map_err(|_| ConnectionError::Closed)?
        .forget();
    Ok(())
}

/// Bytes held; dropping it returns them.
pub(crate) struct Charge {
    memory: Arc<Memory>,
    of: Own,
    own: usize,
    pooled: usize,
}

impl Charge {
    #[cfg(feature = "websocket")]
    pub(crate) fn bytes(&self) -> usize {
        self.pooled
    }

    /// Take `more` from the shared pools, or nothing.
    pub(crate) fn take_shared(&mut self, more: usize) -> Result<(), Unavailable> {
        let [tenant, total] = self.memory.pools();
        for (index, (pool, limit)) in [tenant, total].into_iter().enumerate() {
            if !take(pool, more) {
                if index == 1 {
                    tenant.0.add_permits(more);
                }
                self.memory.capacity.note(limit);
                return Err(Unavailable::Shared);
            }
        }
        self.pooled += more;
        Ok(())
    }

    pub(crate) async fn wait_shared(&mut self, more: usize) -> Result<(), ConnectionError> {
        let memory = self.memory.clone();
        let [tenant, total] = memory.pools();
        for (pool, limit) in [tenant, total] {
            if pool.available_permits() < more {
                memory.capacity.note(limit);
            }
        }
        wait(tenant.0, more).await?;
        // Given back when this wait is dropped before the second one is over.
        let held = Held(tenant.0, more);
        wait(total.0, more).await?;
        std::mem::forget(held);
        self.pooled += more;
        Ok(())
    }

    /// Hold what `other` holds of the same connection as well.
    #[cfg(feature = "websocket")]
    pub(crate) fn absorb(&mut self, mut other: Self) {
        debug_assert!(Arc::ptr_eq(&self.memory, &other.memory) && self.of == other.of);
        self.own += std::mem::take(&mut other.own);
        self.pooled += std::mem::take(&mut other.pooled);
    }

    pub(crate) fn shrink_to(&mut self, bytes: usize) {
        let own = self.own.saturating_sub(bytes);
        let pooled = self.pooled.saturating_sub(bytes);
        self.give_back(own, pooled);
    }

    fn give_back(&mut self, own: usize, pooled: usize) {
        if own > 0 {
            self.own -= own;
            self.memory.own(self.of).add_permits(own);
        }
        if pooled > 0 {
            self.pooled -= pooled;
            for (pool, _) in self.memory.pools() {
                pool.add_permits(pooled);
            }
        }
    }
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.give_back(self.own, self.pooled);
    }
}

/// Pays for a buffer while it grows. The new block is charged before the old
/// one is given up, as both exist for a moment.
pub(crate) struct Growth {
    memory: Arc<Memory>,
    /// The longest content on the ordinary allowance, and on the long one.
    limits: [(Own, usize); 2],
    /// Charged with the content, such as the name of an event.
    besides: usize,
    charge: Option<Charge>,
}

impl Growth {
    pub(crate) fn new(memory: Arc<Memory>, ordinary: usize, long: usize) -> Self {
        Self {
            memory,
            limits: [(Own::Ordinary, ordinary), (Own::Long, long)],
            besides: 0,
            charge: None,
        }
    }

    pub(crate) fn besides(mut self, bytes: usize) -> Self {
        self.besides = bytes;
        self
    }

    /// The allowance content of this length belongs to.
    pub(crate) fn own(&self, length: usize) -> Option<(Own, usize)> {
        self.limits.into_iter().find(|(_, limit)| length <= *limit)
    }

    /// Room for `more` bytes; returns the new length allowed. The error says
    /// whether waiting for memory can help.
    pub(crate) fn grow(&mut self, bytes: &mut Vec<u8>, more: usize) -> Result<usize, bool> {
        let needed = bytes.len().saturating_add(more);
        let (own, limit) = self.own(needed).ok_or(false)?;
        let room = needed.max(2 * bytes.capacity()).max(256).min(limit);
        let charge = self
            .memory
            .try_reserve(own, room + self.besides)
            .map_err(|_| true)?;
        let mut grown = Vec::with_capacity(room);
        grown.extend_from_slice(bytes);
        *bytes = grown;
        self.charge = Some(charge);
        Ok(room)
    }

    pub(crate) fn into_charge(self) -> Option<Charge> {
        self.charge
    }
}

struct Held<'a>(&'a Semaphore, usize);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.add_permits(self.1);
    }
}

#[cfg(all(feature = "websocket", feature = "byte-streams"))]
pub(super) fn retained_bytes(data: axum::body::Bytes, charge: Charge) -> axum::body::Bytes {
    if data.is_empty() {
        // Empty native messages need no owned backing allocation or retained
        // charge. Their admission is still bounded by the incoming item queue.
        return axum::body::Bytes::new();
    }
    struct OwnedBytes {
        data: Box<[u8]>,
        _charge: Charge,
    }
    impl AsRef<[u8]> for OwnedBytes {
        fn as_ref(&self) -> &[u8] {
            &self.data
        }
    }
    // Recover the compact ingress allocation, preserving the charge through
    // later slicing. The forwarding path does not need this shared owner.
    axum::body::Bytes::from_owner(OwnedBytes {
        data: Vec::<u8>::from(data).into_boxed_slice(),
        _charge: charge,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn share() -> Share {
        Share::queues(&ConnectionPolicy {
            max_buffered_bytes: 4000,
            max_message_bytes: 1000,
            queue_capacity: 1,
            ..ConnectionPolicy::default()
        })
    }

    fn capacity(limits: RealtimeCapacity) -> Arc<ConnectionCapacity> {
        Arc::new(ConnectionCapacity::new(limits).unwrap())
    }

    #[test]
    fn a_refusal_names_the_limit_and_leaves_nothing_behind() {
        let base = share().base;
        for (limits, first, expected) in [
            (
                RealtimeCapacity {
                    max_connections: 1,
                    max_connections_per_tenant: 1,
                    ..RealtimeCapacity::default()
                },
                1,
                Limit::Connections,
            ),
            (
                RealtimeCapacity {
                    max_connections_per_tenant: 2,
                    ..RealtimeCapacity::default()
                },
                2,
                Limit::TenantConnections,
            ),
            (
                RealtimeCapacity {
                    max_buffered_bytes_per_tenant: 2 * base + 1,
                    ..RealtimeCapacity::default()
                },
                2,
                Limit::TenantMemory,
            ),
            (
                RealtimeCapacity {
                    max_buffered_bytes: 3 * base - 1,
                    max_buffered_bytes_per_tenant: 3 * base - 1,
                    ..RealtimeCapacity::default()
                },
                2,
                Limit::TenantMemory,
            ),
        ] {
            let capacity = capacity(limits);
            let held: Vec<_> = (0..first)
                .map(|_| capacity.admit(None, &share()).ok().unwrap())
                .collect();
            assert_eq!(capacity.admit(None, &share()).err(), Some(expected));
            drop(held);
            assert!(capacity.admit(None, &share()).is_ok());
            assert!(capacity.lock().tenants.is_empty());
            assert_eq!(
                capacity.memory.available_permits(),
                capacity.limits.max_buffered_bytes
            );
        }
    }

    #[tokio::test]
    async fn waits_are_bounded_by_the_total_and_return_what_they_took() {
        let base = share().base;
        let limits = RealtimeCapacity {
            max_buffered_bytes: 2 * base + 5000,
            max_buffered_bytes_per_tenant: 2 * base + 5000,
            ..RealtimeCapacity::default()
        };
        let capacity = capacity(limits);
        let one = capacity.admit(None, &share()).ok().unwrap();
        let two = capacity.admit(None, &share()).ok().unwrap();
        let mut held = one.try_reserve(Own::Ordinary, 3000).unwrap();
        assert_eq!(
            one.try_reserve(Own::Ordinary, 1001).err(),
            Some(Unavailable::Own)
        );
        assert_eq!(
            two.try_reserve(Own::Ordinary, 2001).err(),
            Some(Unavailable::Shared)
        );
        // The failed attempts gave back what they had.
        assert_eq!(two.ordinary.available_permits(), 4000);
        let mut waiting = Box::pin(two.reserve(Own::Ordinary, 2001));
        assert!(futures_util::poll!(waiting.as_mut()).is_pending());
        drop(waiting);
        assert_eq!(two.ordinary.available_permits(), 4000);
        assert_eq!(capacity.memory.available_permits(), 2000);
        let mut waiting = Box::pin(two.reserve(Own::Ordinary, 2001));
        assert!(futures_util::poll!(waiting.as_mut()).is_pending());
        held.shrink_to(2999);
        let got = waiting.await.unwrap();
        assert_eq!(capacity.memory.available_permits(), 0);
        drop((held, got, one, two));
        assert_eq!(
            capacity.memory.available_permits(),
            capacity.limits.max_buffered_bytes
        );
    }

    #[test]
    fn contradictory_limits_are_found_before_the_first_client() {
        let policy = ConnectionPolicy::default();
        RealtimeCapacity::default()
            .check_policy(&policy, &Share::queues(&policy))
            .unwrap();
        let crowded = ConnectionPolicy {
            max_connections: 10_000,
            ..policy.clone()
        };
        let many = RealtimeCapacity {
            max_connections: 10_000,
            ..RealtimeCapacity::default()
        };
        let error = many
            .check_policy(&crowded, &Share::queues(&crowded))
            .unwrap_err()
            .to_string();
        assert!(error.contains("10000 connections need"), "{error}");
        let small = RealtimeCapacity {
            max_buffered_bytes_per_tenant: 1024 * 1024,
            ..RealtimeCapacity::default()
        };
        let error = small
            .check_policy(&policy, &Share::queues(&policy))
            .unwrap_err()
            .to_string();
        assert!(error.contains("one connection may need"), "{error}");
    }
}
