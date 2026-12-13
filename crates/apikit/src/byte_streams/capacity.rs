//! Byte permits are part of the existing HTTP request/body owner, not a worker.
use crate::{ApiError, AppError, ByteStreamContract, PrincipalContext};
use axum::body::Bytes;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// One application-wide HTTP byte pool, shared by every declared byte route.
/// Realtime connections have their own explicitly configured capacity pool.
/// Limits cover APIKit-retained payload buffers, not allocator or socket RSS.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ByteCapacityPolicy {
    pub max_transfers: usize,
    pub max_transfers_per_tenant: usize,
    pub max_buffered_bytes: usize,
    pub max_buffered_bytes_per_tenant: usize,
    pub max_tenants: usize,
}

impl Default for ByteCapacityPolicy {
    fn default() -> Self {
        Self {
            max_transfers: 128,
            max_transfers_per_tenant: 16,
            max_buffered_bytes: 16 * 1024 * 1024,
            max_buffered_bytes_per_tenant: 2 * 1024 * 1024,
            max_tenants: 1024,
        }
    }
}

impl ByteCapacityPolicy {
    pub(crate) fn check(&self) -> Result<(), AppError> {
        if self.max_transfers == 0
            || self.max_transfers > 65_536
            || self.max_transfers_per_tenant == 0
            || self.max_transfers_per_tenant > self.max_transfers
            || self.max_buffered_bytes == 0
            || self.max_buffered_bytes > 1024 * 1024 * 1024
            || self.max_buffered_bytes_per_tenant == 0
            || self.max_buffered_bytes_per_tenant > self.max_buffered_bytes
            || self.max_tenants == 0
            || self.max_tenants > 65_536
        {
            return Err(AppError::Invalid(
                "invalid HTTP byte capacity policy".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn check_contract(&self, limits: ByteStreamContract) -> Result<(), AppError> {
        limits.check()?;
        if limits.max_buffer_bytes > self.max_buffered_bytes_per_tenant {
            return Err(AppError::Invalid(
                "HTTP byte buffer window exceeds the global or tenant capacity".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn capacity_error() -> ApiError {
    ApiError::new(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "byte_capacity",
        "Byte transfer capacity is unavailable.",
    )
}

// An issuer-qualified tenant prevents unrelated trusted issuers sharing a quota
// namespace. Principals without a tenant and public routes use one bounded bucket.
type TenantKey = Option<(String, String)>;

pub(crate) struct ByteCapacity {
    policy: ByteCapacityPolicy,
    slots: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
    tenants: Mutex<BTreeMap<TenantKey, Weak<TenantCapacity>>>,
}

struct TenantCapacity {
    slots: Arc<Semaphore>,
    bytes: Arc<Semaphore>,
}

impl ByteCapacity {
    pub(crate) fn new(policy: ByteCapacityPolicy) -> Self {
        Self {
            slots: Arc::new(Semaphore::new(policy.max_transfers)),
            bytes: Arc::new(Semaphore::new(policy.max_buffered_bytes)),
            policy,
            tenants: Mutex::new(BTreeMap::new()),
        }
    }

    pub(crate) fn admit(
        &self,
        principal: Option<&PrincipalContext>,
        window_bytes: usize,
    ) -> Result<ByteAdmission, ApiError> {
        let global_slot = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| capacity_error())?;
        let key = principal.and_then(|p| {
            p.tenant()
                .map(|tenant| (p.issuer().as_str().to_owned(), tenant.as_str().to_owned()))
        });
        let tenant = {
            let mut tenants = self
                .tenants
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(tenant) = tenants.get(&key).and_then(Weak::upgrade) {
                tenant
            } else {
                // Inactive keys are swept on every new scope admission. The map
                // is finite even when no subsequent request arrives to sweep it.
                tenants.retain(|_, tenant| tenant.strong_count() != 0);
                if tenants.len() >= self.policy.max_tenants {
                    return Err(capacity_error());
                }
                let tenant = Arc::new(TenantCapacity {
                    slots: Arc::new(Semaphore::new(self.policy.max_transfers_per_tenant)),
                    bytes: Arc::new(Semaphore::new(self.policy.max_buffered_bytes_per_tenant)),
                });
                tenants.insert(key, Arc::downgrade(&tenant));
                tenant
            }
        };
        let tenant_slot = tenant
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| capacity_error())?;
        let bytes = u32::try_from(window_bytes).map_err(|_| capacity_error())?;
        // Reserve both directional windows atomically from the caller's point
        // of view, before its handler can hold output while polling an upload.
        // No cross-request partial window wait can deadlock a duplex producer.
        let tenant_bytes = tenant
            .bytes
            .clone()
            .try_acquire_many_owned(bytes)
            .map_err(|_| capacity_error())?;
        let global_bytes = self
            .bytes
            .clone()
            .try_acquire_many_owned(bytes)
            .map_err(|_| capacity_error())?;
        Ok(ByteAdmission {
            _slots: Arc::new(TransferSlots {
                _global: global_slot,
                _tenant: tenant_slot,
            }),
            window: Arc::new(BufferWindow {
                _global: global_bytes,
                _tenant: tenant_bytes,
                _scope: tenant,
            }),
        })
    }
}

struct TransferSlots {
    _global: OwnedSemaphorePermit,
    _tenant: OwnedSemaphorePermit,
}

#[derive(Clone)]
pub(crate) struct ByteAdmission {
    _slots: Arc<TransferSlots>,
    window: Arc<BufferWindow>,
}

struct BufferWindow {
    _global: OwnedSemaphorePermit,
    _tenant: OwnedSemaphorePermit,
    _scope: Arc<TenantCapacity>,
}

impl ByteAdmission {
    pub(crate) fn buffer(&self, limits: ByteStreamContract) -> BufferBudget {
        BufferBudget {
            window: self.window.clone(),
            local: Arc::new(Semaphore::new(limits.max_buffer_bytes)),
        }
    }
}

#[derive(Clone)]
pub(crate) struct BufferBudget {
    window: Arc<BufferWindow>,
    local: Arc<Semaphore>,
}

impl BufferBudget {
    pub(crate) fn try_reserve(&self, size: usize) -> Option<BytePermit> {
        let count = u32::try_from(size).ok()?;
        let local = self.local.clone().try_acquire_many_owned(count).ok()?;
        Some(BytePermit {
            permit: local,
            _window: self.window.clone(),
        })
    }

    pub(crate) async fn reserve(self, size: usize) -> Result<BytePermit, ()> {
        let count = u32::try_from(size).map_err(|_| ())?;
        let local = self.local.acquire_many_owned(count).await.map_err(|_| ())?;
        Ok(BytePermit {
            permit: local,
            _window: self.window,
        })
    }
}

pub(crate) struct BytePermit {
    permit: OwnedSemaphorePermit,
    _window: Arc<BufferWindow>,
}

impl BytePermit {
    pub(crate) fn compact(mut self, bytes: Bytes) -> Bytes {
        if bytes.is_empty() {
            return Bytes::new();
        }
        let unused = self.permit.num_permits() - bytes.len();
        drop(self.permit.split(unused));
        // A short slice may retain a huge producer allocation. Copy into a sized
        // owned payload before retaining it; slices/clones keep these permits.
        Bytes::from_owner(Payload {
            bytes: bytes.as_ref().into(),
            _permit: self,
        })
    }
}

struct Payload {
    bytes: Box<[u8]>,
    _permit: BytePermit,
}
impl AsRef<[u8]> for Payload {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}
