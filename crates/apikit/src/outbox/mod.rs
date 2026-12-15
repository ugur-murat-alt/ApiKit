//! Transactional event staging and explicit, supervised durable delivery.
//!
//! A staged record is not committed, a local queue receipt is not delivery,
//! and a receiver acknowledgement does not prove its downstream transaction.
//! Every retry can repeat effects. See `docs/OUTBOX.md` and ADR 0026.

use apikit_core::{
    events::{valid_event_name, Event, EventEnvelope, EventError, EventMessage},
    OperationContext, OperationError,
};
use async_trait::async_trait;
use serde::Serialize;
use std::{fmt, time::Duration};

#[cfg(feature = "outbox-postgres")]
pub mod postgres;
mod runtime;
mod sinks;

pub use runtime::{Outbox, OutboxHandle, OutboxPolicy, OutboxRuntimeSnapshot};
pub use sinks::LocalEventDelivery;
#[cfg(feature = "webhooks")]
pub use sinks::WebhookOutboxDelivery;

pub const OUTBOX_FORMAT_VERSION: u32 = 1;
pub const MAX_RECORD_BYTES: usize = 1024 * 1024;
pub const MAX_CLAIM_BATCH: usize = 256;

/// Safe categories only: driver messages, payloads and credentials never enter
/// framework errors. A mutation returning OutcomeUnknown must be reconciled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OutboxError {
    #[error("invalid outbox configuration or stored record")]
    Invalid,
    #[error("outbox identity conflicts with immutable content or configuration")]
    Conflict,
    #[error("outbox storage unavailable")]
    Storage,
    #[error("outbox mutation outcome unknown; reconcile by stable key")]
    OutcomeUnknown,
    #[error("outbox lease expired or fencing token changed")]
    LeaseLost,
    #[error("outbox capacity exhausted")]
    Capacity,
    #[error("outbox has not started")]
    NotStarted,
    #[error("outbox already started")]
    AlreadyStarted,
    #[error("outbox is closed")]
    Closed,
    #[error("outbox task admission failed")]
    TaskAdmission,
    #[error("outbox delivery authorization failed")]
    Unauthorized,
    #[error(transparent)]
    Event(#[from] EventError),
    #[error(transparent)]
    Operation(#[from] OperationError),
}

/// Stable event identity plus a registered destination, scoped by the storage
/// adapter's trusted namespace. Keep the same key after any uncertain commit.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct OutboxKey {
    destination: String,
    event_id: String,
}

impl OutboxKey {
    pub fn new(
        destination: impl Into<String>,
        event_id: impl Into<String>,
    ) -> Result<Self, OutboxError> {
        let destination = destination.into();
        let event_id = event_id.into();
        if !valid_event_name(&destination)
            || uuid::Uuid::parse_str(&event_id)
                .ok()
                .is_none_or(|id| id.is_nil() || id.hyphenated().to_string() != event_id)
        {
            return Err(OutboxError::Invalid);
        }
        Ok(Self {
            destination,
            event_id,
        })
    }

    pub fn destination(&self) -> &str {
        &self.destination
    }
    pub fn event_id(&self) -> &str {
        &self.event_id
    }
}

impl fmt::Debug for OutboxKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboxKey")
            .field("destination", &self.destination)
            .finish_non_exhaustive()
    }
}

/// Persisted retry policy. Selecting `at_least_once` explicitly asserts that
/// the destination tolerates duplicate effects, including uncertain attempts.
/// The finite attempt limit includes the initial claim and expired leases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutboxRetry {
    max_attempts: u32,
    delay: Duration,
    retry_unknown: bool,
}

impl OutboxRetry {
    /// One claim only. Unknown effects remain Unknown for operator reconciliation.
    pub fn once() -> Self {
        Self {
            max_attempts: 1,
            delay: Duration::from_secs(1),
            retry_unknown: false,
        }
    }

    /// Bounded durable retries after retryable failures or unknown outcomes.
    /// Event ID and exact envelope bytes remain stable across every attempt.
    pub fn at_least_once(max_attempts: u32, delay: Duration) -> Result<Self, OutboxError> {
        Self::new(max_attempts, delay, true)
    }

    /// An explicit retry policy; `retry_unknown = false` requires manual
    /// reconciliation after a lease expires or delivery acknowledgement is lost.
    pub fn new(
        max_attempts: u32,
        delay: Duration,
        retry_unknown: bool,
    ) -> Result<Self, OutboxError> {
        if !(1..=1000).contains(&max_attempts)
            || delay < Duration::from_millis(1)
            || delay > Duration::from_secs(86_400)
            || !delay.subsec_nanos().is_multiple_of(1_000_000)
        {
            return Err(OutboxError::Invalid);
        }
        Ok(Self {
            max_attempts,
            delay,
            retry_unknown,
        })
    }

    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }
    pub fn delay(&self) -> Duration {
        self.delay
    }
    pub fn retry_unknown(&self) -> bool {
        self.retry_unknown
    }
}

/// A bounded typed envelope staged for one destination. This never serializes
/// or restores a principal capability. Immutable bytes are compared on duplicate
/// staging; reusing a key for different content is a conflict, not dedup success.
#[derive(Clone, Debug)]
pub struct OutboxRecord {
    key: OutboxKey,
    event: EventMessage,
    retry: OutboxRetry,
}

impl OutboxRecord {
    pub fn new<E: Event>(
        destination: impl Into<String>,
        event: &EventEnvelope<E>,
        retry: OutboxRetry,
    ) -> Result<Self, OutboxError> {
        let bytes = event.to_json(MAX_RECORD_BYTES)?;
        Self::from_bytes(destination, &bytes, retry)
    }

    pub fn from_message(
        destination: impl Into<String>,
        event: EventMessage,
        retry: OutboxRetry,
    ) -> Result<Self, OutboxError> {
        Self::from_bytes(destination, event.as_bytes(), retry)
    }

    fn from_bytes(
        destination: impl Into<String>,
        bytes: &[u8],
        retry: OutboxRetry,
    ) -> Result<Self, OutboxError> {
        // Decode exactly once at the durable boundary. This validates the same
        // byte/metadata limits and strips any process-local publisher authority.
        let event = EventMessage::from_json(bytes, MAX_RECORD_BYTES)?;
        let key = OutboxKey::new(destination, event.id())?;
        Ok(Self { key, event, retry })
    }

    pub fn key(&self) -> &OutboxKey {
        &self.key
    }
    pub fn event(&self) -> &EventMessage {
        &self.event
    }
    pub fn retry(&self) -> &OutboxRetry {
        &self.retry
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StageReceipt {
    /// Inserted in the caller's open transaction; no commit has been observed.
    Staged,
    /// The same immutable content exists in this transaction's visible state.
    AlreadyStaged,
}

/// Transactional writer extension boundary. Implementations must borrow an
/// actual transaction guard; accepting a pool/autocommit connection violates
/// this contract. Stage errors require rollback of the entire business unit.
/// Outer transaction commit/rollback and unknown-commit reconciliation belong
/// to the native SQL/transaction owner, never to `stage`.
#[async_trait]
pub trait OutboxWriter<T: Send>: Send + Sync {
    async fn stage(
        &self,
        transaction: &mut T,
        context: &OperationContext,
        record: &OutboxRecord,
    ) -> Result<StageReceipt, OutboxError>;
}

#[derive(Clone, Debug)]
pub struct ClaimRequest {
    pub destination: String,
    pub limit: usize,
    pub lease_duration: Duration,
}

impl ClaimRequest {
    pub fn validate(&self) -> Result<(), OutboxError> {
        if !valid_event_name(&self.destination)
            || !(1..=MAX_CLAIM_BATCH).contains(&self.limit)
            || self.lease_duration < Duration::from_millis(1)
            || self.lease_duration > Duration::from_secs(3600)
        {
            Err(OutboxError::Invalid)
        } else {
            Ok(())
        }
    }
}

/// Durable adapter/namespace incarnation. Adapters persist this identity across
/// restarts and change it when a namespace is recreated. It is not a tenant
/// credential; it prevents accidental cross-store lease mixing. Debug redacts it.
#[derive(Clone, PartialEq, Eq)]
pub struct OutboxScope(String);

impl OutboxScope {
    pub fn new(value: impl Into<String>) -> Result<Self, OutboxError> {
        let value = value.into();
        if uuid::Uuid::parse_str(&value)
            .ok()
            .is_none_or(|id| id.is_nil() || id.hyphenated().to_string() != value)
        {
            return Err(OutboxError::Invalid);
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for OutboxScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OutboxScope([REDACTED])")
    }
}

/// Claim evidence. The database clock is authoritative; the token increases
/// on every reclaim. A token fences storage state, never an external effect.
#[derive(Clone, Debug)]
pub struct OutboxLease {
    pub storage_scope: OutboxScope,
    pub record: OutboxRecord,
    pub fencing_token: u64,
    pub attempt: u32,
    pub expires_at_unix_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Acknowledgement {
    HandlerCompleted,
    RemoteAcknowledged,
    DurablyAccepted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "evidence", rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeliveryOutcome {
    Acknowledged(Acknowledgement),
    Retryable,
    Rejected,
    Unknown,
}

/// A delivery adapter must await its declared acknowledgement point. Queue
/// admission, task enqueue, a timeout or a lost response cannot acknowledge a
/// record. Authorize from current trusted data; persisted attribution is not a
/// credential. One logical send can reuse the existing ResilienceManager.
#[async_trait]
pub trait OutboxDelivery: Send + Sync {
    async fn deliver(&self, context: &OperationContext, record: &OutboxRecord) -> DeliveryOutcome;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum OutboxState {
    Pending,
    Leased,
    Retry,
    Delivered,
    Dead,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Settlement {
    Delivered,
    RetryScheduled,
    Dead,
    Unknown,
}

/// Safe read-only observation: no envelope, actor, tenant, secret, URL or raw
/// driver error. A snapshot is not a live monitor; stable IDs enable reconcile.
#[derive(Clone, Debug, Serialize)]
pub struct OutboxStatus {
    pub key: OutboxKey,
    pub state: OutboxState,
    pub attempts: u32,
    pub last_fencing_token: u64,
    pub lease_expires_at_unix_ms: Option<u64>,
    pub next_attempt_unix_ms: Option<u64>,
    pub last_outcome: Option<DeliveryOutcome>,
    /// Sticky evidence: an earlier attempt may have committed effects even if
    /// a later attempt returned a definite rejection.
    pub had_unknown_outcome: bool,
    pub updated_at_unix_ms: u64,
}

/// Durable storage protocol, separate from volatile Background Jobs storage.
/// All operations are namespaced, bounded and deadline/cancellation aware.
/// Claims atomically advance leases/fences; expired owners cannot renew/settle.
/// Lost mutation responses are OutcomeUnknown and must be reconciled, not
/// blindly repeated. A future adapter must document durability and retention.
#[async_trait]
pub trait OutboxStore: Send + Sync + 'static {
    async fn claim(
        &self,
        context: &OperationContext,
        request: &ClaimRequest,
    ) -> Result<Vec<OutboxLease>, OutboxError>;
    async fn settle(
        &self,
        context: &OperationContext,
        lease: &OutboxLease,
        outcome: DeliveryOutcome,
    ) -> Result<Settlement, OutboxError>;
    async fn renew(
        &self,
        context: &OperationContext,
        lease: &OutboxLease,
        duration: Duration,
    ) -> Result<OutboxLease, OutboxError>;
    async fn get(
        &self,
        context: &OperationContext,
        key: &OutboxKey,
    ) -> Result<Option<OutboxStatus>, OutboxError>;
    async fn list(
        &self,
        context: &OperationContext,
        limit: usize,
    ) -> Result<Vec<OutboxStatus>, OutboxError>;
}
