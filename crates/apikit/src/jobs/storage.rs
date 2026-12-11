//! Extension contract for a future, explicitly selected durable backend.
//!
//! The v1 `Jobs` executor does not call this trait and has no durable mode.
//! Implementing this interface alone does not change its delivery guarantees.
//! A backend belongs to an ordinary ResourceGraph resource; any dispatcher must
//! use the application's existing TaskSupervisor, deadlines and bounded workers.
use apikit_core::OperationContext;
use async_trait::async_trait;
use std::{fmt, time::Duration};

/// Hard protocol limits. An adapter may impose stricter limits and quotas.
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
pub const MAX_CLAIM_BATCH: usize = 256;

/// JSON bytes with bounded construction and redacted Debug. Explicit access
/// does not imply permission to put application data in logs or CLI reports.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredJson(Vec<u8>);

impl StoredJson {
    pub fn new(bytes: Vec<u8>) -> Result<Self, JobStoreError> {
        if bytes.is_empty()
            || bytes.len() > MAX_DOCUMENT_BYTES
            || serde_json::from_slice::<serde_json::Value>(&bytes).is_err()
        {
            return Err(JobStoreError::Invalid);
        }
        Ok(Self(bytes))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for StoredJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredJson")
            .field("bytes", &self.0.len())
            .finish_non_exhaustive()
    }
}

/// An application-generated durable idempotency key, scoped to one backend
/// namespace. Reusing it with different immutable content must conflict.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct StoredJobId(String);

impl StoredJobId {
    pub fn new(value: impl Into<String>) -> Result<Self, JobStoreError> {
        let value = value.into();
        if !valid_name(&value) {
            return Err(JobStoreError::Invalid);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for StoredJobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StoredJobId([redacted])")
    }
}

/// Versioned input for one logical durable submission. Wall-clock milliseconds
/// are persisted; a process-local Tokio Instant must never be serialized.
/// Tenant authority must be reconstructed from trusted application data on
/// execution, not inferred from untrusted payload fields or the job ID.
#[derive(Clone, Debug)]
pub struct StoredJob {
    pub id: StoredJobId,
    pub job_name: String,
    pub schema_version: u32,
    pub payload: StoredJson,
    pub not_before_unix_ms: u64,
    pub expires_at_unix_ms: u64,
    /// Includes the initial execution. Repeatability is still an explicit
    /// registered application policy; this value cannot enable it implicitly.
    pub max_attempts: u8,
}

impl StoredJob {
    pub fn validate(&self) -> Result<(), JobStoreError> {
        if !valid_name(&self.job_name)
            || self.job_name.len() > 120
            || self.schema_version == 0
            || self.expires_at_unix_ms <= self.not_before_unix_ms
            || !(1..=8).contains(&self.max_attempts)
        {
            return Err(JobStoreError::Invalid);
        }
        Ok(())
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueReceipt {
    /// Durable commit has completed according to the backend's documented
    /// durability configuration. A buffered write cannot return this receipt.
    Committed,
    /// The same ID and immutable content are already durably present.
    AlreadyPresent,
}

/// A backend issues strictly increasing fencing tokens on each claim/reclaim.
/// Old owners cannot settle or renew after expiry, cancellation or a new claim.
/// Fencing protects queue state; external effects need their own transaction or
/// idempotency/fencing mechanism supplied by the application.
#[derive(Clone, Debug)]
pub struct JobLease {
    pub job: StoredJob,
    pub fencing_token: u64,
    pub attempt: u8,
    pub lease_expires_at_unix_ms: u64,
}

impl JobLease {
    pub fn validate(&self) -> Result<(), JobStoreError> {
        self.job.validate()?;
        if self.fencing_token == 0
            || !(1..=self.job.max_attempts).contains(&self.attempt)
            || self.lease_expires_at_unix_ms <= self.job.not_before_unix_ms
            || self.lease_expires_at_unix_ms > self.job.expires_at_unix_ms
        {
            return Err(JobStoreError::Invalid);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ClaimRequest {
    pub max_jobs: usize,
    pub lease_duration: Duration,
}

impl ClaimRequest {
    pub fn validate(self) -> Result<(), JobStoreError> {
        if !(1..=MAX_CLAIM_BATCH).contains(&self.max_jobs)
            || self.lease_duration.is_zero()
            || self.lease_duration > Duration::from_secs(3600)
        {
            return Err(JobStoreError::Invalid);
        }
        Ok(())
    }
}

/// Categorical failure evidence; no raw driver or handler text is persisted by
/// the contract. A business timeout can conceal a committed external effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredFailure {
    Permanent,
    AttemptsExhausted,
    TimedOut,
    Panicked,
    ResultTooLarge,
}

#[derive(Clone, Debug)]
pub enum JobSettlement {
    Succeeded(StoredJson),
    Failed(StoredFailure),
    Cancelled,
    /// Retry stays in the same durable record. The backend rejects this if the
    /// attempt limit/deadline is exhausted; callers must assert repeatability.
    RetryAt {
        not_before_unix_ms: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredJobState {
    Queued,
    Leased,
    Succeeded,
    Failed,
    Cancelled,
}

/// Reconciliation evidence for both enqueue and settlement. The last fencing
/// token remains available after terminal settlement so a caller can determine
/// which claim produced the stored outcome. Retention is a backend policy.
#[derive(Clone, Debug)]
pub struct StoredJobRecord {
    pub job: StoredJob,
    pub state: StoredJobState,
    pub attempts: u8,
    pub last_fencing_token: u64,
    pub lease_expires_at_unix_ms: Option<u64>,
    pub next_attempt_unix_ms: Option<u64>,
    pub result: Option<StoredJson>,
    pub failure: Option<StoredFailure>,
}

impl StoredJobRecord {
    pub fn validate(&self) -> Result<(), JobStoreError> {
        self.job.validate()?;
        let valid_state = match self.state {
            StoredJobState::Queued => {
                self.next_attempt_unix_ms.is_some_and(|due| {
                    due >= self.job.not_before_unix_ms && due < self.job.expires_at_unix_ms
                }) && self.result.is_none()
                    && self.failure.is_none()
            }
            StoredJobState::Leased => {
                self.attempts > 0
                    && self.lease_expires_at_unix_ms.is_some_and(|expiry| {
                        expiry > self.job.not_before_unix_ms
                            && expiry <= self.job.expires_at_unix_ms
                    })
                    && self.result.is_none()
                    && self.failure.is_none()
            }
            StoredJobState::Succeeded => {
                self.attempts > 0 && self.result.is_some() && self.failure.is_none()
            }
            StoredJobState::Failed => self.failure.is_some() && self.result.is_none(),
            StoredJobState::Cancelled => self.result.is_none() && self.failure.is_none(),
        };
        if !valid_state
            || self.attempts > self.job.max_attempts
            || (self.attempts == 0) != (self.last_fencing_token == 0)
            || (self.state != StoredJobState::Leased && self.lease_expires_at_unix_ms.is_some())
            || (self.state != StoredJobState::Queued && self.next_attempt_unix_ms.is_some())
        {
            return Err(JobStoreError::Invalid);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReceipt {
    /// Pending work is fenced from future claims; active leases are invalidated.
    /// This cannot establish rollback of an already executing external effect.
    CancellationRecorded,
    AlreadyTerminal,
    NotFound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum JobStoreError {
    #[error("invalid bounded job store request")]
    Invalid,
    #[error("job store capacity exhausted")]
    Capacity,
    #[error("job ID conflicts with stored content")]
    Conflict,
    #[error("job lease is stale or expired")]
    StaleLease,
    #[error("job store operation rejected before commit")]
    Unavailable,
    /// The caller cannot know whether the write committed. Never convert this
    /// into a fresh ID or automatic execution; reconcile the original ID.
    #[error("job store commit outcome is unknown")]
    OutcomeUnknown,
    #[error("job store operation was cancelled before any commit")]
    Cancelled,
}

/// Durable storage protocol, not an installed scheduler or an exactly-once
/// promise. Adapters must document backend durability settings, namespace ACLs,
/// total pending/history quotas, retention, expiry/recovery and clock authority.
///
/// Every method must check the supplied absolute deadline/cancellation and own
/// no detached work. Validate records, batch sizes and lease bounds before I/O.
/// If cancellation/deadline follows a possible commit, return OutcomeUnknown.
/// Transient network errors must not erase pending/uncertain records.
///
/// `claim` must atomically select only due, unexpired, uncancelled records with
/// remaining attempts, increment the attempt and fence the prior lease. Its
/// result is at most max_jobs and fits the adapter's byte quota. Empty means
/// no eligible work. Expired leases can be reclaimed only under the declared
/// repeatability/recovery policy. Distributed ordering is not promised.
///
/// `settle` and `renew` use atomic compare-and-set on the current lease token and
/// expiry. Ack only after the handler's outcome is known. Crash between a domain
/// commit and ack can redeliver and duplicate effects. This interface offers no
/// atomic transaction with business data, Event Bus or Transactional Outbox.
#[async_trait]
pub trait JobStore: Send + Sync + 'static {
    async fn enqueue(
        &self,
        context: &OperationContext,
        job: &StoredJob,
    ) -> Result<EnqueueReceipt, JobStoreError>;

    /// Lookup supports reconciliation of an unknown enqueue/settlement using
    /// the same ID and retained last fencing token/outcome. A missing record
    /// after the documented retention window is not proof it never executed.
    /// Completed records must remain distinguishable from absent records for
    /// the backend's explicitly documented idempotency retention window.
    async fn lookup(
        &self,
        context: &OperationContext,
        id: &StoredJobId,
    ) -> Result<Option<StoredJobRecord>, JobStoreError>;

    async fn claim(
        &self,
        context: &OperationContext,
        request: ClaimRequest,
    ) -> Result<Vec<JobLease>, JobStoreError>;

    /// The resulting expiry cannot exceed the job deadline; the token remains
    /// unchanged. The backend's clock decides expiry, not the worker's clock.
    async fn renew(
        &self,
        context: &OperationContext,
        lease: &JobLease,
        duration: Duration,
    ) -> Result<JobLease, JobStoreError>;

    async fn settle(
        &self,
        context: &OperationContext,
        lease: &JobLease,
        settlement: JobSettlement,
    ) -> Result<(), JobStoreError>;

    async fn cancel(
        &self,
        context: &OperationContext,
        id: &StoredJobId,
    ) -> Result<CancelReceipt, JobStoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored() -> StoredJob {
        StoredJob {
            id: StoredJobId::new("private-id").unwrap(),
            job_name: "report.generate".into(),
            schema_version: 1,
            payload: StoredJson::new(br#"{"secret":"private-value"}"#.to_vec()).unwrap(),
            not_before_unix_ms: 10,
            expires_at_unix_ms: 100,
            max_attempts: 2,
        }
    }

    #[test]
    fn validates_protocol_bounds_and_fencing_without_exposing_payload() {
        let mut job = stored();
        job.validate().unwrap();
        let debug = format!("{job:?}");
        assert!(!debug.contains("private-value"));
        assert!(!debug.contains("private-id"));
        job.schema_version = 0;
        assert_eq!(job.validate(), Err(JobStoreError::Invalid));
        job = stored();
        job.expires_at_unix_ms = job.not_before_unix_ms;
        assert_eq!(job.validate(), Err(JobStoreError::Invalid));
        let mut lease = JobLease {
            job: stored(),
            fencing_token: 1,
            attempt: 1,
            lease_expires_at_unix_ms: 80,
        };
        lease.validate().unwrap();
        lease.fencing_token = 0;
        assert_eq!(lease.validate(), Err(JobStoreError::Invalid));
        lease.fencing_token = 2;
        lease.attempt = 3;
        assert_eq!(lease.validate(), Err(JobStoreError::Invalid));
    }

    #[test]
    fn rejects_unbounded_claims_and_invalid_json() {
        for max_jobs in [0, MAX_CLAIM_BATCH + 1] {
            assert_eq!(
                ClaimRequest {
                    max_jobs,
                    lease_duration: Duration::from_secs(1)
                }
                .validate(),
                Err(JobStoreError::Invalid)
            );
        }
        assert!(StoredJson::new(vec![b' '; MAX_DOCUMENT_BYTES + 1]).is_err());
        assert!(StoredJson::new(b"not json".to_vec()).is_err());
        assert!(StoredJobId::new("line\nbreak").is_err());
        assert!(StoredJobId::new("x".repeat(129)).is_err());
    }

    #[test]
    fn reconciliation_retains_fencing_and_result_with_consistent_state() {
        let mut record = StoredJobRecord {
            job: stored(),
            state: StoredJobState::Succeeded,
            attempts: 1,
            last_fencing_token: 7,
            lease_expires_at_unix_ms: None,
            next_attempt_unix_ms: None,
            result: Some(StoredJson::new(b"true".to_vec()).unwrap()),
            failure: None,
        };
        record.validate().unwrap();
        record.last_fencing_token = 0;
        assert_eq!(record.validate(), Err(JobStoreError::Invalid));
        record.last_fencing_token = 7;
        record.state = StoredJobState::Queued;
        assert_eq!(record.validate(), Err(JobStoreError::Invalid));
    }
}
