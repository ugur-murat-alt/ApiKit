//! Atomic coordination on existing cache backends, separate from evictable data.
//!
//! Never use an ordinary evicting cache or an L1/L2 composition to implement this
//! contract. A successful claim must remain observable until explicit removal or
//! its selected expiry. Backend loss still invalidates that assumption; this is
//! not a transaction with application side effects or an exactly-once guarantee.
use super::cache::{CacheError, CacheStore, CacheValue, ScopedKey};
use async_trait::async_trait;
use std::time::Duration;

/// Explicit bounds for one deployment-owned coordination namespace.
#[derive(Clone, Debug)]
pub struct CoordinationConfig {
    pub max_keys: usize,
    pub max_key_bytes: usize,
    pub max_value_bytes: usize,
    pub default_ttl: Duration,
    pub max_inflight: usize,
}

impl Default for CoordinationConfig {
    fn default() -> Self {
        Self {
            max_keys: 4096,
            max_key_bytes: 1024,
            max_value_bytes: 256 * 1024,
            default_ttl: Duration::from_secs(60),
            max_inflight: 128,
        }
    }
}

impl CoordinationConfig {
    pub fn validate(&self) -> Result<(), CacheError> {
        if !(1..=65536).contains(&self.max_keys)
            || !(1..=4096).contains(&self.max_key_bytes)
            || !(1..=16 * 1024 * 1024).contains(&self.max_value_bytes)
            || !(1..=65536).contains(&self.max_inflight)
            || !valid_ttl(self.default_ttl)
        {
            return Err(CacheError::InvalidConfig);
        }
        Ok(())
    }

    pub(crate) fn check(
        &self,
        key: &ScopedKey,
        value: Option<&CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<(), CacheError> {
        if key.as_str().len() > self.max_key_bytes
            || value.is_some_and(|v| v.len() > self.max_value_bytes)
        {
            return Err(CacheError::Oversized);
        }
        if matches!(expiry, EntryExpiry::After(ttl) if !valid_ttl(ttl)) {
            return Err(CacheError::InvalidConfig);
        }
        Ok(())
    }
}

pub(crate) fn valid_ttl(ttl: Duration) -> bool {
    ttl >= Duration::from_millis(1) && ttl <= Duration::from_secs(365 * 24 * 3600)
}

pub(crate) fn ttl_millis(ttl: Duration) -> u64 {
    // Validated TTLs fit u64; round up so Redis never expires early.
    ttl.as_millis() as u64 + u64::from(!ttl.subsec_nanos().is_multiple_of(1_000_000))
}

/// Expiry applies only after a successful comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryExpiry {
    After(Duration),
    /// In-flight and unknown outcomes require explicit application reconciliation.
    Persistent,
    /// Keep the existing authoritative backend expiry; invalid for a new value.
    Keep,
}

#[derive(Clone)]
pub enum CompareExchange {
    Applied,
    /// A definitive mismatch, with the value observed by that atomic operation.
    /// This is the only mutation outcome callers may safely retry automatically.
    Conflict(Option<CacheValue>),
}

impl std::fmt::Debug for CompareExchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Applied => f.write_str("Applied"),
            Self::Conflict(value) => f
                .debug_struct("Conflict")
                .field("value_bytes", &value.as_ref().map(|v| v.len()))
                .finish(),
        }
    }
}

/// Linearizable compare-and-swap within one store/namespace. Live admitted keys
/// must never be evicted for capacity. New keys fail closed when capacity is full.
///
/// A failed command, cancellation or timeout may have taken effect; do not retry
/// it automatically. The caller supplies its existing OperationBudget around all
/// I/O. CacheStore put/invalidate are explicit administrative escape hatches and
/// must not be used to overwrite or delete live claims or active quota windows.
#[async_trait]
pub trait CoordinationStore: CacheStore {
    async fn compare_exchange(
        &self,
        key: &ScopedKey,
        expected: Option<CacheValue>,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
    ) -> Result<CompareExchange, CacheError>;
}
