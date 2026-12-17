//! Byte permits are part of the existing HTTP request/body owner, not a worker.
use crate::{ApiError, AppError, ByteStreamContract, PrincipalContext};
use axum::body::Bytes;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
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
    tenants: Mutex<BTreeMap<TenantKey, Arc<TenantCapacity>>>,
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
        upload: usize,
        download: usize,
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
            if let Some(tenant) = tenants.get(&key) {
                tenant.clone()
            } else {
                // Reuse idle scopes without rebuilding their semaphores. A new
                // scope may evict only map-owned entries: retained payloads keep
                // their BufferWindow and tenant alive even after request EOF.
                tenants.retain(|_, tenant| Arc::strong_count(tenant) > 1);
                if tenants.len() >= self.policy.max_tenants {
                    return Err(capacity_error());
                }
                let tenant = Arc::new(TenantCapacity {
                    slots: Arc::new(Semaphore::new(self.policy.max_transfers_per_tenant)),
                    bytes: Arc::new(Semaphore::new(self.policy.max_buffered_bytes_per_tenant)),
                });
                tenants.insert(key, tenant.clone());
                tenant
            }
        };
        let tenant_slot = tenant
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| capacity_error())?;
        let window_bytes = upload.checked_add(download).ok_or_else(capacity_error)?;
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
            _slots: TransferSlots {
                _global: global_slot,
                _tenant: tenant_slot,
            },
            window: Window::new(BufferWindow {
                _global: global_bytes,
                _tenant: tenant_bytes,
                _scope: tenant,
                upload: Semaphore::new(upload),
                download: Semaphore::new(download),
            }),
        })
    }
}

struct TransferSlots {
    _global: OwnedSemaphorePermit,
    _tenant: OwnedSemaphorePermit,
}

pub(crate) struct ByteAdmission {
    _slots: TransferSlots,
    window: Window,
}

// A retained slice can outlive both the transfer and its worker. Only the
// last owner can return storage. Drop every permit and tenant reference
// before recycling the empty slot, including across different applications.
std::thread_local! {
    static EMPTY_WINDOW: std::cell::Cell<Option<Arc<Option<BufferWindow>>>> = const { std::cell::Cell::new(None) };
}

#[derive(Clone)]
pub(super) struct Window(Arc<Option<BufferWindow>>);

impl Window {
    fn new(window: BufferWindow) -> Self {
        if let Ok(Some(mut spare)) = EMPTY_WINDOW.try_with(std::cell::Cell::take) {
            if let Some(slot) = Arc::get_mut(&mut spare) {
                *slot = Some(window);
                return Self(spare);
            }
        }
        Self(Arc::new(Some(window)))
    }

    fn active(&self) -> &BufferWindow {
        self.0.as_ref().as_ref().expect("live byte window")
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(slot) = Arc::get_mut(&mut self.0) {
            drop(slot.take());
            let _ = EMPTY_WINDOW.try_with(|spare| spare.set(Some(self.0.clone())));
        }
    }
}

struct BufferWindow {
    _global: OwnedSemaphorePermit,
    _tenant: OwnedSemaphorePermit,
    _scope: Arc<TenantCapacity>,
    upload: Semaphore,
    download: Semaphore,
}

impl ByteAdmission {
    pub(super) fn upload(&self) -> BufferBudget {
        BufferBudget::Upload(self.window.clone())
    }

    pub(super) fn download(&self) -> BufferBudget {
        BufferBudget::Download(self.window.clone())
    }
}

// Both directional semaphores live in the one allocation already retained by
// every payload. Only the admission owns transfer slots.
#[derive(Clone)]
pub(super) enum BufferBudget {
    Upload(Window),
    Download(Window),
}

impl BufferBudget {
    fn local(&self) -> &Semaphore {
        match self {
            Self::Upload(window) => &window.active().upload,
            Self::Download(window) => &window.active().download,
        }
    }

    pub(super) fn try_reserve(&self, size: usize) -> Option<BytePermit> {
        let permit = self
            .local()
            .try_acquire_many(u32::try_from(size).ok()?)
            .ok()?;
        let owned = BytePermit {
            budget: self.clone(),
            reserved: size,
        };
        permit.forget();
        Some(owned)
    }

    pub(super) async fn reserve(self, size: usize) -> Result<BytePermit, ()> {
        let count = u32::try_from(size).map_err(|_| ())?;
        self.local()
            .acquire_many(count)
            .await
            .map_err(|_| ())?
            .forget();
        Ok(BytePermit {
            budget: self,
            reserved: size,
        })
    }
}

// A borrowed Tokio permit cannot outlive the call. Transfer its exact count
// to this non-cloneable owner before yielding or handing bytes to the caller.
pub(super) struct BytePermit {
    budget: BufferBudget,
    reserved: usize,
}

impl Drop for BytePermit {
    fn drop(&mut self) {
        self.budget.local().add_permits(self.reserved);
    }
}

impl BytePermit {
    pub(super) fn compact(mut self, bytes: Bytes) -> Bytes {
        if bytes.is_empty() {
            return Bytes::new();
        }
        let unused = self.reserved - bytes.len();
        if unused != 0 {
            self.reserved = bytes.len();
            self.budget.local().add_permits(unused);
        }
        // The native conversion reuses unique buffers and copies shared/owner
        // views as needed. Boxing removes spare capacity, including the prefix
        // of a consumed slice; returned clones/slices keep the full reservation.
        Bytes::from_owner(Payload {
            bytes: Vec::<u8>::from(bytes).into_boxed_slice(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{AuthenticationMethod, IssuerId, PrincipalId, SubjectId, TenantId};
    use std::sync::atomic::{AtomicBool, Ordering};

    fn capacity() -> ByteCapacity {
        ByteCapacity::new(ByteCapacityPolicy {
            max_transfers: 2,
            max_transfers_per_tenant: 1,
            max_buffered_bytes: 12,
            max_buffered_bytes_per_tenant: 8,
            max_tenants: 1,
        })
    }

    fn principal(tenant: &str) -> PrincipalContext {
        PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("fixture").unwrap(),
                SubjectId::new("service").unwrap(),
            ),
            Some(TenantId::new(tenant).unwrap()),
            [],
            [],
            AuthenticationMethod::ApiKey,
            None,
        )
        .unwrap()
    }

    #[test]
    fn reuse_only_empty_windows_and_reset_both_directions() {
        let first = capacity();
        let admission = first.admit(None, 6, 2).unwrap();
        let address = Arc::as_ptr(&admission.window.0);
        let retained = admission.upload().try_reserve(6).unwrap();
        drop(admission);
        assert_eq!(first.bytes.available_permits(), 4);
        drop(retained);
        assert_eq!(first.bytes.available_permits(), 12);
        let other = capacity();
        let next = other.admit(None, 1, 7).unwrap();
        assert_eq!(address, Arc::as_ptr(&next.window.0));
        assert!(next.upload().try_reserve(2).is_none());
        assert!(next.download().try_reserve(7).is_some());
        std::thread::spawn(move || drop(next)).join().unwrap();
        assert_eq!(other.bytes.available_permits(), 12);
    }

    #[test]
    fn repeated_scopes_preserve_limits_and_retained_slices_prevent_eviction() {
        let capacity = capacity();
        let first = principal("first");
        let second = principal("second");
        for _ in 0..3 {
            let admission = capacity.admit(Some(&first), 4, 0).unwrap();
            assert!(capacity.admit(Some(&first), 4, 0).is_err());
            drop(admission);
        }
        let admission = capacity.admit(Some(&first), 4, 0).unwrap();
        let buffer = admission.upload();
        let bytes = buffer
            .try_reserve(4)
            .unwrap()
            .compact(Bytes::from_static(b"abcd"));
        let retained = bytes.slice(..1);
        drop(bytes);
        drop(buffer);
        drop(admission);

        // Payloads retain their byte window, but not their transfer slot.
        let next = capacity.admit(Some(&first), 4, 0).unwrap();
        // Global slots and bytes still have room; the sole tenant scope is live.
        assert!(capacity.admit(Some(&second), 4, 0).is_err());
        drop(next);
        drop(retained);

        let other = capacity.admit(Some(&second), 4, 0).unwrap();
        assert!(capacity.admit(Some(&first), 4, 0).is_err());
        drop(other);
        drop(capacity.admit(Some(&first), 4, 0).unwrap());
        // The unscoped public bucket has the same finite admission semantics.
        let public = capacity.admit(None, 4, 0).unwrap();
        assert!(capacity.admit(Some(&first), 4, 0).is_err());
        drop(public);
        assert!(capacity.admit(Some(&first), 4, 0).is_ok());
    }

    #[tokio::test]
    async fn duplex_windows_isolate_waiters_and_return_exact_credit() {
        let capacity = capacity();
        let admission = capacity.admit(None, 5, 3).unwrap();
        let upload = admission.upload();
        let download = admission.download();
        let bytes = upload
            .try_reserve(5)
            .unwrap()
            .compact(Bytes::from_static(b"abc"));
        let tail = upload.try_reserve(2).unwrap();
        assert!(upload.try_reserve(1).is_none());
        let other = download.try_reserve(3).unwrap();
        assert!(download.try_reserve(1).is_none());
        {
            let mut cancelled = std::pin::pin!(upload.clone().reserve(5));
            assert!(futures_util::poll!(cancelled.as_mut()).is_pending());
            drop(tail);
        }
        let partial = upload.try_reserve(2).unwrap();
        drop(bytes);
        let rest = futures_util::FutureExt::now_or_never(upload.clone().reserve(3))
            .unwrap()
            .unwrap();
        assert!(upload.try_reserve(1).is_none());
        drop((rest, partial));
        let full = upload.try_reserve(5).unwrap();
        assert!(upload.try_reserve(1).is_none());
        assert!(download.try_reserve(1).is_none());
        drop((full, other));
        assert!(download.try_reserve(3).is_some());
    }

    #[test]
    fn compact_reuses_unique_buffer_and_charges_retained_slices() {
        let capacity = capacity();
        let admission = capacity.admit(None, 4, 0).unwrap();
        let buffer = admission.upload();
        let bytes = Bytes::from(Vec::from(&b"abcd"[..]).into_boxed_slice());
        let original = bytes.as_ptr();
        let bytes = buffer.try_reserve(4).unwrap().compact(bytes);
        assert_eq!(bytes.as_ptr(), original, "reuse an exact unique allocation");
        assert_eq!(bytes.as_ref(), b"abcd");
        let retained = bytes.clone().slice(..1);
        drop(bytes);
        assert!(buffer.try_reserve(1).is_none());
        drop(retained);
        assert!(buffer.try_reserve(4).is_some());
    }

    #[test]
    fn compact_detaches_short_view_from_oversized_owner() {
        struct Observed {
            bytes: Vec<u8>,
            dropped: Arc<AtomicBool>,
        }
        impl AsRef<[u8]> for Observed {
            fn as_ref(&self) -> &[u8] {
                &self.bytes
            }
        }
        impl Drop for Observed {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        let capacity = capacity();
        let admission = capacity.admit(None, 4, 0).unwrap();
        let buffer = admission.upload();
        let dropped = Arc::new(AtomicBool::new(false));
        let source = Bytes::from_owner(Observed {
            bytes: vec![0x5a; 64 * 1024],
            dropped: dropped.clone(),
        });
        let view = source.slice(60 * 1024..60 * 1024 + 4);
        drop(source);
        assert!(!dropped.load(Ordering::SeqCst));
        let bytes = buffer.try_reserve(4).unwrap().compact(view);
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(bytes.as_ref(), b"ZZZZ");
        assert!(buffer.try_reserve(1).is_none());
        drop(bytes);
        assert!(buffer.try_reserve(4).is_some());

        // Unlike from_owner, a unique offset view can reclaim its original
        // Vec. Exercise the native prefix move and spare-capacity compaction.
        let source = Bytes::from(vec![0x5a; 64 * 1024]);
        let view = source.slice(60 * 1024..60 * 1024 + 4);
        drop(source);
        let bytes = buffer.try_reserve(4).unwrap().compact(view);
        assert_eq!(bytes.as_ref(), b"ZZZZ");
        assert!(buffer.try_reserve(1).is_none());
        drop(bytes);
        assert!(buffer.try_reserve(4).is_some());
    }
}
