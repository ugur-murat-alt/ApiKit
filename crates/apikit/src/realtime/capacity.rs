use super::{ConnectionError, ConnectionPolicy};
use crate::{AppError, PrincipalContext, TenantId};
use apikit_core::identity::IssuerId;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// Application-wide admission for all registered WebSocket and SSE routes.
///
/// Each connection reserves its entire configured queue/working window before
/// the native transport or codec starts. These are logical byte bounds, not RSS
/// limits. HTTP byte transfers use their separate HTTP request capacity pool.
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

    pub(crate) fn check_policy(&self, policy: &ConnectionPolicy) -> Result<(), AppError> {
        self.check()?;
        policy.check()?;
        if window_bytes(policy) > self.max_buffered_bytes_per_tenant {
            return Err(AppError::Invalid(
                "realtime connection buffer window exceeds aggregate or tenant capacity".into(),
            ));
        }
        Ok(())
    }
}

// Native read/write work is separate from messages retained in application
// queues. Reserve both complete message buffers plus the bounded native read
// and control-frame allowance; native allocator/OS overhead is not estimated.
fn window_bytes(policy: &ConnectionPolicy) -> usize {
    policy.max_buffered_bytes + 2 * policy.max_message_bytes + 16 * 1024 + 1024
}

#[derive(Default)]
struct Usage {
    connections: usize,
    bytes: usize,
}

#[derive(Default)]
struct Ledger {
    total: Usage,
    tenants: HashMap<Option<(IssuerId, TenantId)>, Usage>,
}

pub(crate) struct ConnectionCapacity {
    limits: RealtimeCapacity,
    ledger: Mutex<Ledger>,
}

impl ConnectionCapacity {
    pub(crate) fn new(limits: RealtimeCapacity) -> Result<Self, AppError> {
        limits.check()?;
        Ok(Self {
            limits,
            ledger: Mutex::new(Ledger::default()),
        })
    }

    pub(super) fn admit(
        self: &Arc<Self>,
        principal: Option<&PrincipalContext>,
        policy: &ConnectionPolicy,
    ) -> Result<Arc<ByteWindow>, ConnectionError> {
        let bytes = window_bytes(policy);
        let mut ledger = self
            .ledger
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let key = principal.and_then(|principal| {
            principal
                .tenant()
                .map(|tenant| (principal.issuer().clone(), tenant.clone()))
        });
        if ledger.total.connections >= self.limits.max_connections
            || bytes
                > self
                    .limits
                    .max_buffered_bytes
                    .saturating_sub(ledger.total.bytes)
            || (!ledger.tenants.contains_key(&key)
                && ledger.tenants.len() >= self.limits.max_active_tenants)
        {
            return Err(ConnectionError::Capacity);
        }
        if let Some(usage) = ledger.tenants.get(&key) {
            if usage.connections >= self.limits.max_connections_per_tenant
                || bytes
                    > self
                        .limits
                        .max_buffered_bytes_per_tenant
                        .saturating_sub(usage.bytes)
            {
                return Err(ConnectionError::Capacity);
            }
        } else if bytes > self.limits.max_buffered_bytes_per_tenant {
            return Err(ConnectionError::Capacity);
        }
        ledger.total.connections += 1;
        ledger.total.bytes += bytes;
        let usage = ledger.tenants.entry(key.clone()).or_default();
        usage.connections += 1;
        usage.bytes += bytes;
        drop(ledger);
        Ok(Arc::new(ByteWindow {
            slots: Arc::new(Semaphore::new(policy.max_buffered_bytes)),
            _charge: CapacityCharge {
                capacity: self.clone(),
                tenant: key,
                bytes,
            },
        }))
    }
}

struct CapacityCharge {
    capacity: Arc<ConnectionCapacity>,
    tenant: Option<(IssuerId, TenantId)>,
    bytes: usize,
}

impl Drop for CapacityCharge {
    fn drop(&mut self) {
        let mut ledger = self
            .capacity
            .ledger
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        ledger.total.connections -= 1;
        ledger.total.bytes -= self.bytes;
        let usage = ledger
            .tenants
            .get_mut(&self.tenant)
            .expect("owned tenant capacity");
        usage.connections -= 1;
        usage.bytes -= self.bytes;
        if usage.connections == 0 {
            debug_assert_eq!(usage.bytes, 0);
            ledger.tenants.remove(&self.tenant);
        }
    }
}

/// The admission window follows retained binary Bytes through clones/slices.
/// Escaped context or sender handles alone do not retain the window.
pub(super) struct ByteWindow {
    slots: Arc<Semaphore>,
    _charge: CapacityCharge,
}

impl ByteWindow {
    #[cfg(feature = "websocket")]
    pub(super) fn try_reserve(
        self: &Arc<Self>,
        bytes: usize,
    ) -> Result<ByteReservation, ConnectionError> {
        let permits = u32::try_from(bytes).map_err(|_| ConnectionError::MessageTooLarge)?;
        let permit = self
            .slots
            .clone()
            .try_acquire_many_owned(permits)
            .map_err(|_| ConnectionError::Backpressure)?;
        Ok(ByteReservation {
            permit,
            _window: self.clone(),
        })
    }

    pub(super) async fn reserve(
        self: &Arc<Self>,
        bytes: usize,
    ) -> Result<ByteReservation, ConnectionError> {
        let permits = u32::try_from(bytes).map_err(|_| ConnectionError::MessageTooLarge)?;
        let permit = self
            .slots
            .clone()
            .acquire_many_owned(permits)
            .await
            .map_err(|_| ConnectionError::Closed)?;
        Ok(ByteReservation {
            permit,
            _window: self.clone(),
        })
    }
}

pub(super) struct ByteReservation {
    permit: OwnedSemaphorePermit,
    _window: Arc<ByteWindow>,
}

impl ByteReservation {
    pub(super) fn shrink_to(&mut self, bytes: usize) {
        let unused = self.permit.num_permits().saturating_sub(bytes);
        drop(self.permit.split(unused));
    }
}

#[cfg(all(feature = "websocket", feature = "byte-streams"))]
pub(super) fn retained_bytes(
    data: axum::body::Bytes,
    reservation: ByteReservation,
) -> axum::body::Bytes {
    if data.is_empty() {
        // Empty native messages need no owned backing allocation or retained
        // charge. Their admission is still bounded by the incoming item queue.
        return axum::body::Bytes::new();
    }
    struct OwnedBytes {
        data: Box<[u8]>,
        _reservation: ByteReservation,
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
        _reservation: reservation,
    })
}
