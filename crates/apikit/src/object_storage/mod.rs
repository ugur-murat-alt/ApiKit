//! Optional, bounded object storage on the existing resource/operation lifecycle.
//! No worker, global client, implicit retry or new runtime is installed.
mod types;
pub use types::*;
#[cfg(feature = "object-storage-s3")]
pub mod s3;

use crate::core::{
    identity::PrincipalContext,
    metrics::{
        MetricsError, OperationKind, OperationMetrics, OperationObservation, OperationOutcome,
    },
    resilience::{AttemptError, OperationMode, ResilienceManager},
    CancellationToken, OperationContext, OperationError, Registry, Resource, ResourceError,
};
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use futures_util::{stream, StreamExt};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fmt,
    future::Future,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{Notify, OwnedSemaphorePermit, Semaphore, TryAcquireError},
    time::Instant,
};

const MIB: usize = 1024 * 1024;
const MAX_TOKEN: usize = 8192;
const MAX_PARTS: usize = 10_000;

#[derive(Clone, Debug)]
pub struct StoragePermissions {
    pub read: String,
    pub write: String,
    pub delete: String,
    /// Additional permission required for either kind of bearer capability.
    pub presign: String,
}

impl Default for StoragePermissions {
    fn default() -> Self {
        Self {
            read: "objects:read".into(),
            write: "objects:write".into(),
            delete: "objects:delete".into(),
            presign: "objects:share".into(),
        }
    }
}

/// Bounds shared by every cloned handle. Memory accounts for APIKit-owned part
/// assembly and admitted chunks, not the caller's allocations or native TLS/OS
/// buffers. Transfers have exact size and absolute deadline limits, not a
/// distributed bandwidth/rate quota. Presigned transfers bypass this process.
#[derive(Clone, Debug)]
pub struct StoragePolicy {
    pub namespace: String,
    pub max_object_bytes: u64,
    pub max_upload_bytes: u64,
    pub max_download_bytes: u64,
    pub max_in_flight: usize,
    pub max_buffer_bytes: usize,
    pub part_size: usize,
    pub max_chunk_bytes: usize,
    pub max_list_entries: usize,
    pub max_pending_uploads: usize,
    pub timeout: Duration,
    pub cleanup_timeout: Duration,
    pub max_presign_ttl: Duration,
    pub permissions: StoragePermissions,
}

impl Default for StoragePolicy {
    fn default() -> Self {
        Self {
            namespace: "objects".into(),
            max_object_bytes: 256 * MIB as u64,
            max_upload_bytes: 256 * MIB as u64,
            max_download_bytes: 256 * MIB as u64,
            max_in_flight: 8,
            max_buffer_bytes: 64 * MIB,
            part_size: 5 * MIB,
            max_chunk_bytes: 256 * 1024,
            max_list_entries: 1000,
            max_pending_uploads: 16,
            timeout: Duration::from_secs(60),
            cleanup_timeout: Duration::from_secs(5),
            max_presign_ttl: Duration::from_secs(900),
            permissions: StoragePermissions::default(),
        }
    }
}

impl StoragePolicy {
    pub fn validate(&self) -> Result<(), StorageError> {
        if self.namespace.is_empty()
            || self.namespace.len() > 64
            || !self
                .namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            || self.max_object_bytes == 0
            || self.max_upload_bytes == 0
            || self.max_download_bytes == 0
            || self.max_upload_bytes > self.max_object_bytes
            || self.max_download_bytes > self.max_object_bytes
            || !(1..=4096).contains(&self.max_in_flight)
            || !(5 * MIB..=64 * MIB).contains(&self.part_size)
            || !(1..=MIB).contains(&self.max_chunk_bytes)
            || self.max_buffer_bytes < self.part_size + self.max_chunk_bytes
            || self.max_buffer_bytes > 1024 * MIB
            || self.max_upload_bytes.div_ceil(self.part_size as u64) > MAX_PARTS as u64
            || !(1..=1000).contains(&self.max_list_entries)
            || !(1..=4096).contains(&self.max_pending_uploads)
            || self.timeout.is_zero()
            || self.timeout > Duration::from_secs(3600)
            || self.cleanup_timeout.is_zero()
            || self.cleanup_timeout > Duration::from_secs(60)
            || self.max_presign_ttl < Duration::from_secs(1)
            || self.max_presign_ttl > Duration::from_secs(3600)
            || [
                &self.permissions.read,
                &self.permissions.write,
                &self.permissions.delete,
                &self.permissions.presign,
            ]
            .iter()
            .any(|name| name.is_empty() || name.len() > 128 || name.chars().any(char::is_control))
        {
            return Err(StorageError::InvalidConfig);
        }
        Ok(())
    }
}

struct PendingUpload {
    key: String,
    upload_id: Option<String>,
    attempted: bool,
    busy: bool,
    _slot: OwnedSemaphorePermit,
    // Native writers can retain a part after the caller future is dropped.
    // Keep its reservation until confirmed cleanup/completion, not caller drop.
    _memory: Option<OwnedSemaphorePermit>,
}

struct Inner {
    adapter: Mutex<Option<Arc<dyn ObjectStorageAdapter>>>,
    policy: StoragePolicy,
    admission: Arc<Semaphore>,
    memory: Arc<Semaphore>,
    multipart_slots: Arc<Semaphore>,
    pending: Mutex<BTreeMap<u64, PendingUpload>>,
    next_upload: AtomicU64,
    closing: CancellationToken,
    active: AtomicUsize,
    idle: Notify,
    uploaded: AtomicU64,
    downloaded: AtomicU64,
    cleanup_failures: AtomicU64,
    unknown_uploads: AtomicU64,
    metrics: Option<OperationMetrics>,
    resilience: Option<(Arc<ResilienceManager>, String)>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Clone)]
pub struct ObjectStorage {
    inner: Arc<Inner>,
}

impl fmt::Debug for ObjectStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectStorage")
            .field("snapshot", &self.snapshot())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[non_exhaustive]
pub struct StorageSnapshot {
    pub active_operations: usize,
    pub reserved_buffer_bytes: usize,
    pub pending_multipart_uploads: usize,
    /// Payload bytes of uploads whose final commit was observed successfully.
    /// Buffered parts, failed/uncertain commits and protocol overhead are excluded.
    pub uploaded_bytes: u64,
    /// Payload bytes yielded to a download consumer, including partial downloads.
    pub downloaded_bytes: u64,
    pub cleanup_failures: u64,
    /// Initiation dropped/failed without an observable upload ID. Bucket lifecycle
    /// cleanup is required; a zero value is not proof against remote orphan parts.
    pub unknown_multipart_outcomes: u64,
    pub closed: bool,
}

struct OperationLease {
    inner: Arc<Inner>,
    _permit: OwnedSemaphorePermit,
    _memory: Option<OwnedSemaphorePermit>,
    observation: Option<OperationObservation>,
}

impl OperationLease {
    fn finish<T>(&mut self, result: &Result<T, StorageError>) {
        if let Some(observation) = self.observation.take() {
            observation.finish(match result {
                Ok(_) => OperationOutcome::Success,
                Err(StorageError::Operation(OperationError::Deadline)) => {
                    OperationOutcome::Deadline
                }
                Err(StorageError::Operation(OperationError::Cancelled) | StorageError::Closed) => {
                    OperationOutcome::Cancelled
                }
                Err(
                    StorageError::Capacity
                    | StorageError::Denied
                    | StorageError::Expired
                    | StorageError::TooLarge
                    | StorageError::ChunkTooLarge,
                ) => OperationOutcome::Rejected,
                Err(_) => OperationOutcome::Failure,
            });
        }
    }
}

impl Drop for OperationLease {
    fn drop(&mut self) {
        self.inner.active.fetch_sub(1, Ordering::AcqRel);
        self.inner.idle.notify_waiters();
    }
}

/// Drop retains known IDs in the bounded cleanup journal. It never spawns work.
struct MultipartLease {
    inner: Arc<Inner>,
    slot: Option<u64>,
}

impl MultipartLease {
    fn completed(&mut self) {
        if let Some(slot) = self.slot.take() {
            lock(&self.inner.pending).remove(&slot);
        }
    }
}

impl Drop for MultipartLease {
    fn drop(&mut self) {
        if let Some(slot) = self.slot {
            let mut pending = lock(&self.inner.pending);
            if let Some(entry) = pending.get_mut(&slot) {
                if entry.upload_id.is_some() {
                    entry.busy = false;
                } else {
                    let attempted = entry.attempted;
                    pending.remove(&slot);
                    if attempted {
                        self.inner.unknown_uploads.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    }
}

impl ObjectStorage {
    pub fn new(
        adapter: Arc<dyn ObjectStorageAdapter>,
        policy: StoragePolicy,
    ) -> Result<Self, StorageError> {
        policy.validate()?;
        Ok(Self {
            inner: Arc::new(Inner {
                admission: Arc::new(Semaphore::new(policy.max_in_flight)),
                memory: Arc::new(Semaphore::new(policy.max_buffer_bytes)),
                multipart_slots: Arc::new(Semaphore::new(policy.max_pending_uploads)),
                adapter: Mutex::new(Some(adapter)),
                policy,
                pending: Mutex::new(BTreeMap::new()),
                next_upload: AtomicU64::new(0),
                closing: CancellationToken::new(),
                active: AtomicUsize::new(0),
                idle: Notify::new(),
                uploaded: AtomicU64::new(0),
                downloaded: AtomicU64::new(0),
                cleanup_failures: AtomicU64::new(0),
                unknown_uploads: AtomicU64::new(0),
                metrics: None,
                resilience: None,
            }),
        })
    }

    /// Configure before cloning/registration. Reuses the existing finite outbound
    /// metric kind, avoiding changes to exhaustive public core enum contracts.
    pub fn with_metrics(mut self, metrics: OperationMetrics) -> Result<Self, MetricsError> {
        if metrics.kind() != OperationKind::Outbound {
            return Err(MetricsError::WrongKind);
        }
        Arc::get_mut(&mut self.inner)
            .ok_or(MetricsError::InvalidName)?
            .metrics = Some(metrics);
        Ok(self)
    }

    /// Only metadata reads are replayable here. Streams and mutations never retry;
    /// the application owns higher-level reconciliation and business idempotency.
    pub fn with_resilience(
        mut self,
        manager: Arc<ResilienceManager>,
        name: String,
    ) -> Result<Self, StorageError> {
        if name.is_empty() || name.len() > 128 || manager.snapshot(&name).is_err() {
            return Err(StorageError::InvalidConfig);
        }
        Arc::get_mut(&mut self.inner)
            .ok_or(StorageError::InvalidConfig)?
            .resilience = Some((manager, name));
        Ok(self)
    }

    pub fn snapshot(&self) -> StorageSnapshot {
        StorageSnapshot {
            active_operations: self.inner.active.load(Ordering::Acquire),
            reserved_buffer_bytes: self.inner.policy.max_buffer_bytes
                - self.inner.memory.available_permits(),
            pending_multipart_uploads: lock(&self.inner.pending).len(),
            uploaded_bytes: self.inner.uploaded.load(Ordering::Relaxed),
            downloaded_bytes: self.inner.downloaded.load(Ordering::Relaxed),
            cleanup_failures: self.inner.cleanup_failures.load(Ordering::Relaxed),
            unknown_multipart_outcomes: self.inner.unknown_uploads.load(Ordering::Relaxed),
            closed: self.inner.closing.is_cancelled(),
        }
    }

    fn adapter(&self) -> Result<Arc<dyn ObjectStorageAdapter>, StorageError> {
        lock(&self.inner.adapter)
            .clone()
            .ok_or(StorageError::Closed)
    }

    fn admit(&self, bytes: usize) -> Result<OperationLease, StorageError> {
        if self.inner.closing.is_cancelled() {
            return Err(StorageError::Closed);
        }
        let observation = self.inner.metrics.as_ref().map(OperationMetrics::start);
        let permits = (|| {
            let permit = self
                .inner
                .admission
                .clone()
                .try_acquire_owned()
                .map_err(admission_error)?;
            let memory = if bytes == 0 {
                None
            } else {
                Some(
                    self.inner
                        .memory
                        .clone()
                        .try_acquire_many_owned(bytes as u32)
                        .map_err(admission_error)?,
                )
            };
            Ok((permit, memory))
        })();
        let (permit, memory) = match permits {
            Ok(permits) => permits,
            Err(error) => {
                if let Some(observation) = observation {
                    observation.finish(OperationOutcome::Rejected);
                }
                return Err(error);
            }
        };
        self.inner.active.fetch_add(1, Ordering::AcqRel);
        Ok(OperationLease {
            inner: self.inner.clone(),
            _permit: permit,
            _memory: memory,
            observation,
        })
    }

    fn scope(
        &self,
        principal: &PrincipalContext,
        permission: &str,
    ) -> Result<String, StorageError> {
        principal
            .check_validity()
            .map_err(|_| StorageError::Expired)?;
        if !principal.has_permission(permission) {
            return Err(StorageError::Denied);
        }
        let tenant = principal.tenant().ok_or(StorageError::Denied)?;
        Ok(format!(
            "{}/tenants/{}/",
            self.inner.policy.namespace,
            URL_SAFE_NO_PAD.encode(tenant.as_str().as_bytes())
        ))
    }

    fn context(
        &self,
        principal: &PrincipalContext,
        context: &OperationContext,
    ) -> Result<OperationContext, StorageError> {
        context.check()?;
        let mut deadline = Instant::now() + self.inner.policy.timeout;
        if let Some(expiry) = principal.expires_at() {
            let remaining = expiry
                .duration_since(SystemTime::now())
                .map_err(|_| StorageError::Expired)?;
            deadline = deadline.min(
                Instant::now()
                    .checked_add(remaining)
                    .ok_or(StorageError::Expired)?,
            );
        }
        Ok(context.child(deadline))
    }

    async fn within<T>(
        &self,
        context: &OperationContext,
        future: impl Future<Output = Result<T, StorageError>>,
    ) -> Result<T, StorageError> {
        tokio::select! {
            biased;
            _ = self.inner.closing.cancelled() => Err(StorageError::Closed),
            result = context.run(future) => result?,
        }
    }

    /// Upload with bounded part assembly and sequential native multipart parts.
    /// Small objects use one PUT; larger objects reserve assembly plus one native
    /// retained part, never a full file.
    pub async fn upload(
        &self,
        principal: &PrincipalContext,
        key: &str,
        options: UploadOptions,
        mut body: ByteStream,
        context: &OperationContext,
    ) -> Result<PutReceipt, StorageError> {
        let scope = self.scope(principal, &self.inner.policy.permissions.write)?;
        validate_key(key, false)?;
        validate_content_type(options.content_type.as_deref())?;
        let policy = &self.inner.policy;
        if options.content_length > policy.max_object_bytes.min(policy.max_upload_bytes) {
            return Err(StorageError::TooLarge);
        }
        let context = self.context(principal, context)?;
        let multipart = options.content_length > policy.part_size as u64;
        // Multipart receipts and both native/neutral part vectors are also finite
        // retained state. Charge their upper bound before initiating remote I/O.
        let receipts = if multipart {
            (options.content_length.div_ceil(policy.part_size as u64) as usize)
                .checked_mul(MAX_TOKEN + 2 * std::mem::size_of::<String>())
                .ok_or(StorageError::TooLarge)?
        } else {
            0
        };
        let native_part = if multipart { policy.part_size } else { 0 };
        let reserve = policy
            .part_size
            .min(usize::try_from(options.content_length).unwrap_or(usize::MAX))
            .checked_add(policy.max_chunk_bytes)
            .and_then(|value| value.checked_add(native_part))
            .and_then(|value| value.checked_add(receipts))
            .ok_or(StorageError::TooLarge)?;
        if reserve > policy.max_buffer_bytes {
            return Err(StorageError::Capacity);
        }
        let mut lease = self.admit(0)?;
        let adapter = self.adapter()?;
        // A subsequent caller may reclaim IDs left by a dropped upload; cleanup
        // uses this admitted operation and never launches an independent task.
        let cleanup_context = context.child(Instant::now() + policy.cleanup_timeout);
        let _ = self.cleanup_ready(&adapter, &cleanup_context).await;
        // Reclaim abandoned native writers before trying to reserve another
        // transfer buffer; otherwise a full pending budget could prevent its
        // own opportunistic cleanup indefinitely.
        let memory = self
            .inner
            .memory
            .clone()
            .try_acquire_many_owned(reserve as u32)
            .map_err(admission_error);
        match memory {
            Ok(memory) => lease._memory = Some(memory),
            Err(error) => {
                lease.finish::<()>(&Err(error));
                return Err(error);
            }
        }
        let full_key = format!("{scope}{key}");
        let mut multipart_lease = if multipart {
            let slot_permit = self
                .inner
                .multipart_slots
                .clone()
                .try_acquire_owned()
                .map_err(admission_error)?;
            let slot = self
                .inner
                .next_upload
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
                .map_err(|_| StorageError::Capacity)?;
            lock(&self.inner.pending).insert(
                slot,
                PendingUpload {
                    key: full_key.clone(),
                    upload_id: None,
                    attempted: false,
                    busy: true,
                    _slot: slot_permit,
                    _memory: lease._memory.take(),
                },
            );
            Some(MultipartLease {
                inner: self.inner.clone(),
                slot: Some(slot),
            })
        } else {
            None
        };
        let result = async {
            let upload_id = if let Some(journal) = &multipart_lease {
                let slot = journal.slot.ok_or(StorageError::Integrity)?;
                Some(
                    self.within(&context, async {
                        lock(&self.inner.pending)
                            .get_mut(&slot)
                            .ok_or(StorageError::Closed)?
                            .attempted = true;
                        let id = adapter.begin_multipart(&full_key, &options).await?;
                        if id.is_empty() || id.len() > MAX_TOKEN {
                            return Err(StorageError::Integrity);
                        }
                        // Capture before OperationContext's post-completion deadline
                        // check, which may otherwise discard a successfully created ID.
                        lock(&self.inner.pending)
                            .get_mut(&slot)
                            .ok_or(StorageError::Closed)?
                            .upload_id = Some(id.clone());
                        Ok(id)
                    })
                    .await?,
                )
            } else {
                None
            };
            let mut buffer = Vec::with_capacity(
                policy
                    .part_size
                    .min(usize::try_from(options.content_length).unwrap_or(usize::MAX)),
            );
            let mut received = 0_u64;
            let mut parts = Vec::new();
            while let Some(chunk) = self
                .within(&context, async { Ok(body.next().await) })
                .await?
            {
                principal
                    .check_validity()
                    .map_err(|_| StorageError::Expired)?;
                let mut chunk = chunk?;
                if chunk.len() > policy.max_chunk_bytes {
                    return Err(StorageError::ChunkTooLarge);
                }
                received = received
                    .checked_add(chunk.len() as u64)
                    .ok_or(StorageError::TooLarge)?;
                if received > options.content_length {
                    return Err(StorageError::LengthMismatch);
                }
                while !chunk.is_empty() {
                    let count = chunk.len().min(policy.part_size - buffer.len());
                    buffer.extend_from_slice(&chunk.split_to(count));
                    if buffer.len() == policy.part_size {
                        if let Some(id) = &upload_id {
                            let bytes = Bytes::from(std::mem::take(&mut buffer));
                            let receipt = self
                                .within(
                                    &context,
                                    adapter.upload_part(&full_key, id, parts.len(), bytes),
                                )
                                .await?;
                            validate_receipt(&receipt)?;
                            parts.push(receipt);
                            // `received` includes the rest of the current
                            // chunk. Reserve only bytes still to assemble,
                            // including that remainder: a final exact part
                            // needs no replacement allocation at all.
                            let remaining = options.content_length - received + chunk.len() as u64;
                            buffer = Vec::with_capacity(
                                policy
                                    .part_size
                                    .min(usize::try_from(remaining).unwrap_or(usize::MAX)),
                            );
                        }
                    }
                }
            }
            if received != options.content_length {
                return Err(StorageError::LengthMismatch);
            }
            principal
                .check_validity()
                .map_err(|_| StorageError::Expired)?;
            if let Some(id) = upload_id {
                if !buffer.is_empty() {
                    let bytes = Bytes::from(buffer);
                    let receipt = self
                        .within(
                            &context,
                            adapter.upload_part(&full_key, &id, parts.len(), bytes),
                        )
                        .await?;
                    validate_receipt(&receipt)?;
                    parts.push(receipt);
                } else {
                    drop(buffer);
                }
                self.within(&context, async {
                    let receipt = adapter.complete_multipart(&full_key, &id, parts).await?;
                    if let Some(journal) = &mut multipart_lease {
                        journal.completed();
                    }
                    validate_put_receipt(&receipt)?;
                    Ok(receipt)
                })
                .await
                .map_err(mutation_error)
            } else {
                let receipt = self
                    .within(
                        &context,
                        adapter.put(&full_key, Bytes::from(buffer), &options),
                    )
                    .await
                    .map_err(mutation_error)?;
                // The PUT has already been dispatched. An invalid receipt does
                // not establish rollback; keep the same uncertainty contract
                // as multipart completion so callers reconcile before retry.
                validate_put_receipt(&receipt).map_err(mutation_error)?;
                Ok(receipt)
            }
        }
        .await;
        if result.is_ok() {
            self.inner
                .uploaded
                .fetch_add(options.content_length, Ordering::Relaxed);
        }
        // Inline cleanup on error has its own bounded owner budget; request
        // cancellation must not prevent an abort. Drop retains evidence if this
        // cleanup future itself is abandoned.
        drop(multipart_lease);
        if result.is_err() {
            let cleanup = OperationContext::new(
                Instant::now() + policy.cleanup_timeout,
                CancellationToken::new(),
            );
            let _ = self.cleanup_ready(&adapter, &cleanup).await;
        }
        lease.finish(&result);
        result
    }

    pub async fn metadata(
        &self,
        principal: &PrincipalContext,
        key: &str,
        context: &OperationContext,
    ) -> Result<ObjectMetadata, StorageError> {
        let scope = self.scope(principal, &self.inner.policy.permissions.read)?;
        validate_key(key, false)?;
        let context = self.context(principal, context)?;
        let mut lease = self.admit(0)?;
        let adapter = self.adapter()?;
        let full = format!("{scope}{key}");
        let result = self
            .within(&context, async {
                let result = if let Some((manager, name)) = &self.inner.resilience {
                    let last = Mutex::new(None);
                    let result = manager
                        .execute(name, &context, OperationMode::Repeatable, || async {
                            adapter.head(&full).await.map_err(|error| {
                                *lock(&last) = Some(error);
                                if error == StorageError::Unavailable {
                                    AttemptError::Transient
                                } else {
                                    AttemptError::Permanent
                                }
                            })
                        })
                        .await;
                    match result {
                        Ok(value) => Ok(value),
                        Err(
                            crate::core::resilience::ResilienceError::Permanent
                            | crate::core::resilience::ResilienceError::Transient,
                        ) => Err(lock(&last).unwrap_or(StorageError::Unavailable)),
                        Err(error) => Err(StorageError::Resilience(error)),
                    }
                } else {
                    adapter.head(&full).await
                };
                let mut meta = result?;
                validate_metadata(&meta)?;
                if meta.key != full {
                    return Err(StorageError::Integrity);
                }
                meta.key = key.into();
                Ok(meta)
            })
            .await;
        lease.finish(&result);
        result
    }

    /// Capacity, memory reservation and metrics remain owned by the stream until
    /// EOF/error/drop. Pulling the stream provides backpressure without a queue.
    pub async fn download(
        &self,
        principal: &PrincipalContext,
        key: &str,
        context: &OperationContext,
    ) -> Result<ObjectDownload, StorageError> {
        let scope = self.scope(principal, &self.inner.policy.permissions.read)?;
        validate_key(key, false)?;
        let context = self.context(principal, context)?;
        let mut lease = self.admit(self.inner.policy.max_chunk_bytes)?;
        let adapter = self.adapter()?;
        let full = format!("{scope}{key}");
        let response = self.within(&context, adapter.get(&full)).await;
        let mut response = match response {
            Ok(response) => response,
            Err(error) => {
                lease.finish::<()>(&Err(error));
                return Err(error);
            }
        };
        let validation = (|| {
            validate_metadata(&response.metadata)?;
            if response.metadata.key != full {
                return Err(StorageError::Integrity);
            }
            if response.metadata.size
                > self
                    .inner
                    .policy
                    .max_object_bytes
                    .min(self.inner.policy.max_download_bytes)
            {
                return Err(StorageError::TooLarge);
            }
            Ok(())
        })();
        if let Err(error) = validation {
            lease.finish::<()>(&Err(error));
            return Err(error);
        }
        response.metadata.key = key.into();
        let state = DownloadState {
            storage: self.clone(),
            principal: principal.clone(),
            context,
            body: response.body,
            remaining: response.metadata.size,
            lease: Some(lease),
            terminal: false,
        };
        let body = Box::pin(stream::unfold(state, |mut state| async move {
            if state.terminal {
                return None;
            }
            let next = match state.principal.check_validity() {
                Err(_) => Err(StorageError::Expired),
                Ok(()) => {
                    state
                        .storage
                        .within(&state.context, async { Ok(state.body.next().await) })
                        .await
                }
            };
            match next {
                Ok(Some(Ok(bytes))) => {
                    let error = if bytes.len() > state.storage.inner.policy.max_chunk_bytes {
                        Some(StorageError::ChunkTooLarge)
                    } else if bytes.len() as u64 > state.remaining {
                        Some(StorageError::LengthMismatch)
                    } else {
                        None
                    };
                    if let Some(error) = error {
                        state.finish(&Err(error));
                        Some((Err(error), state))
                    } else {
                        state.remaining -= bytes.len() as u64;
                        state
                            .storage
                            .inner
                            .downloaded
                            .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        Some((Ok(bytes), state))
                    }
                }
                Ok(None) if state.remaining == 0 => {
                    state.finish(&Ok(()));
                    None
                }
                Ok(None) => {
                    let error = StorageError::LengthMismatch;
                    state.finish(&Err(error));
                    Some((Err(error), state))
                }
                Ok(Some(Err(error))) | Err(error) => {
                    state.finish(&Err(error));
                    Some((Err(error), state))
                }
            }
        }));
        Ok(ObjectDownload {
            metadata: response.metadata,
            body,
        })
    }

    pub async fn delete(
        &self,
        principal: &PrincipalContext,
        key: &str,
        context: &OperationContext,
    ) -> Result<(), StorageError> {
        let scope = self.scope(principal, &self.inner.policy.permissions.delete)?;
        validate_key(key, false)?;
        let context = self.context(principal, context)?;
        let mut lease = self.admit(0)?;
        let adapter = self.adapter()?;
        let result = self
            .within(&context, adapter.delete(&format!("{scope}{key}")))
            .await
            .map_err(mutation_error);
        lease.finish(&result);
        result
    }

    pub async fn list(
        &self,
        principal: &PrincipalContext,
        prefix: &str,
        limit: usize,
        cursor: Option<&ListCursor>,
        context: &OperationContext,
    ) -> Result<ListPage, StorageError> {
        let scope = self.scope(principal, &self.inner.policy.permissions.read)?;
        validate_key(prefix, true)?;
        if limit == 0 || limit > self.inner.policy.max_list_entries {
            return Err(StorageError::InvalidConfig);
        }
        let full = format!("{scope}{prefix}");
        if cursor.is_some_and(|cursor| cursor.prefix != full) {
            return Err(StorageError::Denied);
        }
        let context = self.context(principal, context)?;
        // Bound returned metadata as well as item count, before requesting a page.
        let mut lease = self.admit(limit.checked_mul(20 * 1024).ok_or(StorageError::TooLarge)?)?;
        let adapter = self.adapter()?;
        let result = self
            .within(&context, async {
                let page = adapter
                    .list(&full, limit, cursor.map(|cursor| cursor.token.as_str()))
                    .await?;
                if page.objects.len() > limit
                    || page
                        .next
                        .as_ref()
                        .is_some_and(|token| token.is_empty() || token.len() > MAX_TOKEN)
                {
                    return Err(StorageError::Integrity);
                }
                let mut objects = page.objects;
                for meta in &mut objects {
                    validate_metadata(meta)?;
                    if !meta.key.starts_with(&full) {
                        return Err(StorageError::Integrity);
                    }
                    let key = meta
                        .key
                        .strip_prefix(&scope)
                        .ok_or(StorageError::Integrity)?;
                    validate_key(key, false).map_err(|_| StorageError::Integrity)?;
                    meta.key = key.into();
                }
                Ok(ListPage {
                    objects,
                    next: page.next.map(|token| ListCursor {
                        prefix: full,
                        token,
                    }),
                })
            })
            .await;
        lease.finish(&result);
        result
    }

    pub async fn presign(
        &self,
        principal: &PrincipalContext,
        key: &str,
        mut options: PresignOptions,
        context: &OperationContext,
    ) -> Result<PresignedRequest, StorageError> {
        let scope = self.scope(principal, &self.inner.policy.permissions.presign)?;
        validate_key(key, false)?;
        let permission = match &options.method {
            PresignMethod::Get => &self.inner.policy.permissions.read,
            PresignMethod::Put {
                content_length,
                content_type,
            } => {
                if *content_length
                    > self
                        .inner
                        .policy
                        .max_object_bytes
                        .min(self.inner.policy.max_upload_bytes)
                {
                    return Err(StorageError::TooLarge);
                }
                validate_content_type(Some(content_type))?;
                &self.inner.policy.permissions.write
            }
        };
        if !principal.has_permission(permission) {
            return Err(StorageError::Denied);
        }
        if options.expires_in < Duration::from_secs(1)
            || options.expires_in > self.inner.policy.max_presign_ttl
        {
            return Err(StorageError::InvalidConfig);
        }
        options.expires_in = Duration::from_secs(options.expires_in.as_secs());
        if let Some(expiry) = principal.expires_at() {
            let remaining = expiry
                .duration_since(SystemTime::now())
                .map_err(|_| StorageError::Expired)?
                .as_secs()
                .saturating_sub(1);
            if remaining == 0 {
                return Err(StorageError::Expired);
            }
            options.expires_in = options.expires_in.min(Duration::from_secs(remaining));
        }
        let context = self.context(principal, context)?;
        let mut lease = self.admit(0)?;
        let adapter = self.adapter()?;
        let result = self
            .within(&context, async {
                let result = adapter.presign(&format!("{scope}{key}"), &options).await?;
                principal
                    .check_validity()
                    .map_err(|_| StorageError::Expired)?;
                if principal.expires_at().is_some_and(|expiry| {
                    SystemTime::now()
                        .checked_add(options.expires_in)
                        .is_none_or(|end| end > expiry)
                }) {
                    return Err(StorageError::Expired);
                }
                if result.method() != &options.method
                    || result.url().len() > 16 * 1024
                    || result.required_headers().len() > 16
                {
                    return Err(StorageError::Integrity);
                }
                if let PresignMethod::Put {
                    content_length,
                    content_type,
                } = &options.method
                {
                    if result.required_headers().get("content-length")
                        != Some(&content_length.to_string())
                        || result.required_headers().get("content-type") != Some(content_type)
                    {
                        return Err(StorageError::Integrity);
                    }
                }
                Ok(result)
            })
            .await;
        lease.finish(&result);
        result
    }

    /// Explicit owner maintenance, also invoked by upload and resource shutdown.
    /// This never enumerates or deletes unrelated remote uploads.
    pub async fn cleanup_pending(&self, context: &OperationContext) -> Result<usize, StorageError> {
        context.check()?;
        let context = context.child(Instant::now() + self.inner.policy.cleanup_timeout);
        let mut lease = self.admit(0)?;
        let adapter = self.adapter()?;
        let result = self.cleanup_ready(&adapter, &context).await;
        lease.finish(&result);
        result
    }

    async fn cleanup_ready(
        &self,
        adapter: &Arc<dyn ObjectStorageAdapter>,
        context: &OperationContext,
    ) -> Result<usize, StorageError> {
        let slots: Vec<u64> = lock(&self.inner.pending)
            .iter()
            .filter_map(|(slot, entry)| (!entry.busy && entry.upload_id.is_some()).then_some(*slot))
            .collect();
        let mut cleaned = 0;
        let mut failed = false;
        for slot in slots {
            let candidate = {
                let mut pending = lock(&self.inner.pending);
                pending
                    .get_mut(&slot)
                    .filter(|entry| !entry.busy)
                    .and_then(|entry| {
                        let id = entry.upload_id.clone()?;
                        entry.busy = true;
                        Some((entry.key.clone(), id))
                    })
            };
            let Some((key, id)) = candidate else {
                continue;
            };
            let mut lease = MultipartLease {
                inner: self.inner.clone(),
                slot: Some(slot),
            };
            let result = context.run(adapter.abort_multipart(&key, &id)).await;
            match result {
                Ok(Ok(())) | Ok(Err(StorageError::NotFound)) => {
                    lease.completed();
                    cleaned += 1;
                }
                _ => {
                    failed = true;
                    self.inner.cleanup_failures.fetch_add(1, Ordering::Relaxed);
                }
            }
            context.check()?;
        }
        if failed {
            Err(StorageError::CleanupFailed)
        } else {
            Ok(cleaned)
        }
    }

    /// Stops all clones, cancels cooperative I/O, waits for accepted stream
    /// owners, then aborts known multipart IDs before dropping the native client.
    /// Unconsumed retained streams make shutdown fail visibly at its deadline.
    pub async fn shutdown(&self, context: &OperationContext) -> Result<(), StorageError> {
        self.inner.closing.cancel();
        self.inner.admission.close();
        self.inner.memory.close();
        self.inner.multipart_slots.close();
        context
            .run(async {
                loop {
                    let notified = self.inner.idle.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if self.inner.active.load(Ordering::Acquire) == 0 {
                        break;
                    }
                    notified.await;
                }
            })
            .await?;
        if let Ok(adapter) = self.adapter() {
            self.cleanup_ready(&adapter, context).await?;
        }
        if !lock(&self.inner.pending).is_empty() {
            return Err(StorageError::CleanupFailed);
        }
        lock(&self.inner.adapter).take();
        Ok(())
    }
}

struct DownloadState {
    storage: ObjectStorage,
    principal: PrincipalContext,
    context: OperationContext,
    body: ByteStream,
    remaining: u64,
    lease: Option<OperationLease>,
    terminal: bool,
}

impl DownloadState {
    fn finish(&mut self, result: &Result<(), StorageError>) {
        self.terminal = true;
        // Release the native response immediately, even if the caller retains
        // this already-failed outer stream without polling it again.
        self.body = Box::pin(stream::empty());
        if let Some(mut lease) = self.lease.take() {
            lease.finish(result);
        }
    }
}

/// Register a trusted custom adapter in the existing resource DAG. S3Resource
/// additionally resolves secrets lazily during start_with_context.
pub struct ObjectStorageResource {
    adapter: Arc<dyn ObjectStorageAdapter>,
    policy: StoragePolicy,
}

impl ObjectStorageResource {
    pub fn new(adapter: Arc<dyn ObjectStorageAdapter>, policy: StoragePolicy) -> Self {
        Self { adapter, policy }
    }
}

#[async_trait]
impl Resource for ObjectStorageResource {
    type Handle = ObjectStorage;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        ObjectStorage::new(self.adapter.clone(), self.policy.clone()).map_err(|_| ResourceError)
    }
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        let context = OperationContext::new(
            Instant::now() + self.policy.cleanup_timeout,
            CancellationToken::new(),
        );
        handle.shutdown(&context).await.map_err(|_| ResourceError)
    }
}

fn admission_error(error: TryAcquireError) -> StorageError {
    match error {
        TryAcquireError::Closed => StorageError::Closed,
        TryAcquireError::NoPermits => StorageError::Capacity,
    }
}

fn mutation_error(error: StorageError) -> StorageError {
    match error {
        StorageError::Unavailable
        | StorageError::Operation(_)
        | StorageError::Closed
        | StorageError::Integrity => StorageError::OutcomeUnknown,
        error => error,
    }
}

fn validate_key(key: &str, prefix: bool) -> Result<(), StorageError> {
    if (key.is_empty() && !prefix)
        || key.len() > 512
        || key.starts_with('/')
        || (!prefix && key.ends_with('/'))
        || key.bytes().any(|byte| {
            !(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/'))
        })
        || key.split('/').enumerate().any(|(index, part)| {
            part == "."
                || part == ".."
                || (part.is_empty()
                    && !(prefix && (key.is_empty() || index == key.split('/').count() - 1)))
        })
    {
        return Err(StorageError::InvalidKey);
    }
    Ok(())
}

fn validate_content_type(value: Option<&str>) -> Result<(), StorageError> {
    if value.is_some_and(|value| {
        value.is_empty()
            || value.len() > 256
            || !value.is_ascii()
            || value.bytes().any(|b| b < 0x20 || b == 0x7f)
            || !value.contains('/')
    }) {
        return Err(StorageError::InvalidMetadata);
    }
    Ok(())
}

fn validate_receipt(value: &str) -> Result<(), StorageError> {
    if value.is_empty() || value.len() > MAX_TOKEN || value.chars().any(char::is_control) {
        Err(StorageError::Integrity)
    } else {
        Ok(())
    }
}

fn validate_put_receipt(receipt: &PutReceipt) -> Result<(), StorageError> {
    for value in [&receipt.etag, &receipt.version].into_iter().flatten() {
        validate_receipt(value)?;
    }
    Ok(())
}

fn validate_metadata(meta: &ObjectMetadata) -> Result<(), StorageError> {
    if meta.key.len() > 1024 {
        return Err(StorageError::Integrity);
    }
    validate_content_type(meta.content_type.as_deref()).map_err(|_| StorageError::Integrity)?;
    for value in [&meta.etag, &meta.version].into_iter().flatten() {
        validate_receipt(value)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
