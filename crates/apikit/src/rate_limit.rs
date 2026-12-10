//! Explicit fixed-lifetime quotas over bounded atomic coordination backends.
//!
//! A window starts at the first accepted request; only backend expiry refills it.
//! Definite CAS contention can retry within a finite bound. An unavailable or
//! cancelled command may already have charged quota and is never replayed.
use crate::integrations::{
    cache::{CacheError, CacheValue, ScopedKey},
    coordination::{ttl_millis, valid_ttl, CompareExchange, CoordinationStore, EntryExpiry},
    OperationBudget,
};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RatePolicy {
    limit: u64,
    window: Duration,
}

impl RatePolicy {
    pub fn new(limit: u64, window: Duration) -> Result<Self, CacheError> {
        if limit == 0 || !valid_ttl(window) {
            return Err(CacheError::InvalidConfig);
        }
        Ok(Self {
            limit,
            window: Duration::from_millis(ttl_millis(window)),
        })
    }

    pub fn limit(self) -> u64 {
        self.limit
    }

    pub fn window(self) -> Duration {
        self.window
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateDecision {
    Allowed {
        remaining: u64,
    },
    /// A conservative upper bound, rounded upward for HTTP Retry-After. Using
    /// the full window avoids client clock skew promising an early refill.
    Limited {
        retry_after: Duration,
    },
}

impl RateDecision {
    pub fn retry_after_seconds(self) -> Option<u64> {
        match self {
            Self::Allowed { .. } => None,
            Self::Limited { retry_after } => Some(
                retry_after
                    .as_secs()
                    .saturating_add(u64::from(retry_after.subsec_nanos() > 0))
                    .max(1),
            ),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Window {
    version: u8,
    limit: u64,
    window_ms: u64,
    used: u64,
}

/// Own one shared limiter for a configured rule. Keys are supplied by trusted
/// policy binding, not by unverified identity or forwarding headers.
pub struct RateLimiter {
    store: Arc<dyn CoordinationStore>,
    policy: RatePolicy,
    admission: Semaphore,
}

impl RateLimiter {
    pub fn new(
        store: Arc<dyn CoordinationStore>,
        policy: RatePolicy,
        max_inflight: usize,
    ) -> Result<Self, CacheError> {
        if !(1..=65536).contains(&max_inflight) {
            return Err(CacheError::InvalidConfig);
        }
        Ok(Self {
            store,
            policy,
            admission: Semaphore::new(max_inflight),
        })
    }

    pub fn policy(&self) -> RatePolicy {
        self.policy
    }

    pub async fn check(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
    ) -> Result<RateDecision, CacheError> {
        budget.check()?;
        let _permit = self
            .admission
            .try_acquire()
            .map_err(|_| CacheError::Capacity)?;
        let mut expected = budget.run(self.store.get(key)).await??;
        // Definite conflicts did not consume quota, so another comparison is
        // safe. Busy keys still have a finite work bound and no sleeping queue.
        for _ in 0..32 {
            budget.check()?;
            let mut window = match &expected {
                Some(bytes) => {
                    if bytes.len() > 256 {
                        return Err(CacheError::Unavailable);
                    }
                    let window: Window =
                        serde_json::from_slice(bytes).map_err(|_| CacheError::Unavailable)?;
                    if window.version != 1
                        || window.limit != self.policy.limit
                        || window.window_ms != self.policy.window.as_millis() as u64
                        || window.used == 0
                        || window.used > window.limit
                    {
                        return Err(CacheError::InvalidConfig);
                    }
                    window
                }
                None => Window {
                    version: 1,
                    limit: self.policy.limit,
                    window_ms: self.policy.window.as_millis() as u64,
                    used: 0,
                },
            };
            if window.used >= self.policy.limit {
                return Ok(RateDecision::Limited {
                    retry_after: self.policy.window,
                });
            }
            window.used += 1;
            let value: CacheValue =
                Arc::from(serde_json::to_vec(&window).map_err(|_| CacheError::Unavailable)?);
            let expiry = if expected.is_some() {
                EntryExpiry::Keep
            } else {
                EntryExpiry::After(self.policy.window)
            };
            match budget
                .run(
                    self.store
                        .compare_exchange(key, expected, Some(value), expiry),
                )
                .await??
            {
                CompareExchange::Applied => {
                    return Ok(RateDecision::Allowed {
                        remaining: self.policy.limit - window.used,
                    });
                }
                CompareExchange::Conflict(current) => expected = current,
            }
        }
        Err(CacheError::Capacity)
    }
}
