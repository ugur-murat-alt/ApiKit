//! Bounded local atomic coordination using Moka, without capacity eviction.
use super::{
    cache::{CacheError, CacheStore, CacheValue, ScopedKey},
    coordination::{CompareExchange, CoordinationConfig, CoordinationStore, EntryExpiry},
};
use crate::core::{Registry, Resource, ResourceError};
use async_trait::async_trait;
use moka::{future::Cache, Expiry};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, MutexGuard, OwnedSemaphorePermit, Semaphore, SemaphorePermit};

#[derive(Clone)]
struct Entry {
    value: CacheValue,
    deadline: Option<Instant>,
    // Replacements share the same admission slot. Moka can retain an old value
    // briefly during maintenance; that only reduces available capacity.
    slot: Arc<OwnedSemaphorePermit>,
}

struct RecordExpiry;

impl Expiry<String, Entry> for RecordExpiry {
    fn expire_after_create(
        &self,
        _: &String,
        value: &Entry,
        created_at: Instant,
    ) -> Option<Duration> {
        value
            .deadline
            .map(|d| d.saturating_duration_since(created_at))
    }

    fn expire_after_update(
        &self,
        _: &String,
        value: &Entry,
        updated_at: Instant,
        _: Option<Duration>,
    ) -> Option<Duration> {
        value
            .deadline
            .map(|d| d.saturating_duration_since(updated_at))
    }
}

pub struct MemoryCoordinationResource(pub CoordinationConfig);

pub struct MemoryCoordinationStore {
    inner: Cache<String, Entry>,
    config: CoordinationConfig,
    slots: Arc<Semaphore>,
    admission: Semaphore,
    gate: Mutex<()>,
    closed: AtomicBool,
}

impl MemoryCoordinationStore {
    async fn enter(&self) -> Result<(SemaphorePermit<'_>, MutexGuard<'_, ()>), CacheError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        let permit = self
            .admission
            .try_acquire()
            .map_err(|_| CacheError::Capacity)?;
        let guard = self.gate.lock().await;
        if self.closed.load(Ordering::Acquire) {
            return Err(CacheError::Closed);
        }
        Ok((permit, guard))
    }

    async fn replace(
        &self,
        key: &ScopedKey,
        current: Option<Entry>,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<(), CacheError> {
        let Some(value) = replacement else {
            self.inner.invalidate(key.as_str()).await;
            self.inner.run_pending_tasks().await;
            return Ok(());
        };
        let deadline = match expiry {
            EntryExpiry::Persistent => None,
            EntryExpiry::After(ttl) => Some(
                Instant::now()
                    .checked_add(ttl)
                    .ok_or(CacheError::InvalidConfig)?,
            ),
            EntryExpiry::Keep => current.as_ref().ok_or(CacheError::InvalidConfig)?.deadline,
        };
        let slot = match current {
            Some(entry) => entry.slot,
            None => {
                // Reap native Moka expirations before considering new admission.
                // No live record is evicted to make space for an arbitrary key.
                self.inner.run_pending_tasks().await;
                Arc::new(
                    self.slots
                        .clone()
                        .try_acquire_owned()
                        .map_err(|_| CacheError::Capacity)?,
                )
            }
        };
        self.inner
            .insert(
                key.as_str().to_owned(),
                Entry {
                    value,
                    deadline,
                    slot,
                },
            )
            .await;
        Ok(())
    }
}

#[async_trait]
impl CacheStore for MemoryCoordinationStore {
    fn ttl(&self) -> Duration {
        self.config.default_ttl
    }

    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        self.config.check(key, None, EntryExpiry::Keep)?;
        let (_permit, _guard) = self.enter().await?;
        Ok(self.inner.get(key.as_str()).await.map(|entry| entry.value))
    }

    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        let expiry = EntryExpiry::After(self.config.default_ttl);
        self.config.check(key, Some(&value), expiry)?;
        let (_permit, _guard) = self.enter().await?;
        let current = self.inner.get(key.as_str()).await;
        self.replace(key, current, Some(value), expiry).await
    }

    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        self.config.check(key, None, EntryExpiry::Keep)?;
        let (_permit, _guard) = self.enter().await?;
        self.replace(key, None, None, EntryExpiry::Keep).await
    }
}

#[async_trait]
impl CoordinationStore for MemoryCoordinationStore {
    async fn compare_exchange(
        &self,
        key: &ScopedKey,
        expected: Option<CacheValue>,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<CompareExchange, CacheError> {
        self.config.check(key, replacement.as_ref(), expiry)?;
        if expected
            .as_ref()
            .is_some_and(|v| v.len() > self.config.max_value_bytes)
        {
            return Err(CacheError::Oversized);
        }
        let (_permit, _guard) = self.enter().await?;
        let current = self.inner.get(key.as_str()).await;
        if current.as_ref().map(|entry| &entry.value) != expected.as_ref() {
            return Ok(CompareExchange::Conflict(current.map(|entry| entry.value)));
        }
        self.replace(key, current, replacement, expiry).await?;
        Ok(CompareExchange::Applied)
    }
}

#[async_trait]
impl Resource for MemoryCoordinationResource {
    type Handle = MemoryCoordinationStore;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.0.validate().map_err(|_| ResourceError)?;
        Ok(MemoryCoordinationStore {
            // Moka manages storage and expiration. The semaphore is a strict
            // admission bound, avoiding best-effort size eviction of claims.
            inner: Cache::builder().expire_after(RecordExpiry).build(),
            config: self.0.clone(),
            slots: Arc::new(Semaphore::new(self.0.max_keys)),
            admission: Semaphore::new(self.0.max_inflight),
            gate: Mutex::new(()),
            closed: AtomicBool::new(false),
        })
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        handle.closed.store(true, Ordering::Release);
        handle.admission.close();
        let _guard = handle.gate.lock().await;
        handle.inner.invalidate_all();
        handle.inner.run_pending_tasks().await;
        Ok(())
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        if handle.closed.load(Ordering::Acquire) {
            Err(ResourceError)
        } else {
            Ok(Some(()))
        }
    }
}
