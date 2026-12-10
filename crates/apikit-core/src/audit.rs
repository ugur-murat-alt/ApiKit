//! Opt-in typed audit delivery. This is neither a debug logger nor an audit
//! database. Durability/retention/integrity belong to the supplied sink.
use crate::{
    identity::PrincipalContext,
    trace_context::{SpanId, TraceContext, TraceId},
    OperationContext, OperationError, Registry, Resource, ResourceError,
};
use async_trait::async_trait;
use serde::Serialize;
use std::{
    fmt,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Semaphore, time::Instant};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const MAX_IDENTIFIER_BYTES: usize = 128;
const MAX_CODE_BYTES: usize = 64;
pub const MAX_AUDIT_CONCURRENCY: usize = 1024;

/// App-vetted opaque identifier, not a credential, email, URL or free-form text.
/// Construction limits shape/size, not whether an application chose a secret.
/// Debug always hides identifiers and the default delivery policy redacts them.
#[derive(Clone)]
pub struct AuditIdentifier(Zeroizing<String>);

impl AuditIdentifier {
    pub fn new(value: impl Into<String>) -> Result<Self, AuditError> {
        let value = Zeroizing::new(value.into());
        if value.is_empty()
            || value.len() > MAX_IDENTIFIER_BYTES
            || !value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':')
            })
        {
            return Err(AuditError::InvalidField);
        }
        Ok(Self(value))
    }
}

impl fmt::Debug for AuditIdentifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuditIdentifier([REDACTED])")
    }
}

/// Static application vocabulary. There is intentionally no arbitrary message,
/// metadata map, request body or error text in an audit event.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct AuditCode(&'static str);

impl AuditCode {
    pub fn new(value: &'static str) -> Result<Self, AuditError> {
        if value.is_empty()
            || value.len() > MAX_CODE_BYTES
            || !value.as_bytes()[0].is_ascii_lowercase()
            || !value.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'_' | b'-' | b'.')
            })
        {
            return Err(AuditError::InvalidField);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &'static str {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuditActorKind {
    Anonymous,
    User,
    Service,
    System,
}

#[derive(Clone, Debug)]
pub struct AuditActor {
    kind: AuditActorKind,
    id: Option<AuditIdentifier>,
    tenant: Option<AuditIdentifier>,
}

impl AuditActor {
    pub fn anonymous() -> Self {
        Self {
            kind: AuditActorKind::Anonymous,
            id: None,
            tenant: None,
        }
    }

    pub fn identified(kind: AuditActorKind, id: AuditIdentifier) -> Result<Self, AuditError> {
        if kind == AuditActorKind::Anonymous {
            return Err(AuditError::InvalidField);
        }
        Ok(Self {
            kind,
            id: Some(id),
            tenant: None,
        })
    }

    /// Derive an actor only from a current verified principal. The bounded actor
    /// ID includes both issuer and subject; tenant comes from the same verified
    /// context. Credentials and claims are never copied into the audit record.
    /// Choosing User or Service remains an application decision, not an
    /// inference from the credential scheme. Delivery redaction still applies.
    pub fn from_principal(
        kind: AuditActorKind,
        principal: &PrincipalContext,
    ) -> Result<Self, AuditError> {
        principal
            .check_validity()
            .map_err(|_| AuditError::InvalidField)?;
        let mut actor = Self::identified(
            kind,
            AuditIdentifier::new(principal.identity().opaque_key())?,
        )?;
        if let Some(tenant) = principal.tenant() {
            actor = actor.with_tenant(AuditIdentifier::new(tenant.as_str())?);
        }
        Ok(actor)
    }

    pub fn with_tenant(mut self, tenant: AuditIdentifier) -> Self {
        self.tenant = Some(tenant);
        self
    }
}

#[derive(Clone, Debug)]
pub struct AuditResourceRef {
    kind: AuditCode,
    id: Option<AuditIdentifier>,
}

impl AuditResourceRef {
    pub fn new(kind: AuditCode) -> Self {
        Self { kind, id: None }
    }

    pub fn with_identifier(mut self, identifier: AuditIdentifier) -> Self {
        self.id = Some(identifier);
        self
    }
}

/// Unknown is distinct from failure: cancellation/timeout cannot prove whether
/// a business operation committed. The application supplies the true outcome.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuditOutcome {
    Succeeded,
    Denied,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct AuditCorrelation {
    pub trace_id: TraceId,
    pub span_id: SpanId,
}

impl From<&TraceContext> for AuditCorrelation {
    fn from(context: &TraceContext) -> Self {
        Self {
            trace_id: context.trace_id(),
            span_id: context.span_id(),
        }
    }
}

/// Not serializable: prepare a record or use AuditTrail to apply an explicit
/// redaction policy before persistence. Cloning preserves its delivery identity,
/// allowing a sink to implement deduplication without promising exactly-once.
#[derive(Clone, Debug)]
pub struct AuditEvent {
    event_id: TraceId,
    observed_unix_ms: u64,
    actor: AuditActor,
    action: AuditCode,
    resource: AuditResourceRef,
    outcome: AuditOutcome,
    correlation: Option<AuditCorrelation>,
}

impl AuditEvent {
    pub fn new(
        actor: AuditActor,
        action: AuditCode,
        resource: AuditResourceRef,
        outcome: AuditOutcome,
    ) -> Self {
        let observed_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64;
        Self {
            event_id: TraceContext::new_root().trace_id(),
            observed_unix_ms,
            actor,
            action,
            resource,
            outcome,
            correlation: None,
        }
    }

    pub fn with_correlation(mut self, context: &TraceContext) -> Self {
        self.correlation = Some(context.into());
        self
    }

    pub fn event_id(&self) -> TraceId {
        self.event_id
    }

    /// Prepare a serializable record using the default identifier redaction.
    ///
    /// This synchronous, bounded operation performs no I/O and returns no
    /// durability receipt. The caller must persist the record inside its own
    /// business transaction if atomic audit persistence is required. Keep that
    /// transaction under the same operation deadline; preparation neither
    /// reserves sink capacity nor extends the deadline.
    pub fn prepare(self, context: &OperationContext) -> Result<AuditRecord, AuditError> {
        self.prepare_with_redaction(AuditRedaction::default(), context)
    }

    /// Prepare with an explicit identifier policy. Event constructors already
    /// validate the bounded vocabulary/identifier shapes. Preserving opaque
    /// identifiers remains an application decision, including access controls
    /// on the storage receiving the prepared record.
    pub fn prepare_with_redaction(
        self,
        redaction: AuditRedaction,
        context: &OperationContext,
    ) -> Result<AuditRecord, AuditError> {
        context.check()?;
        let record = AuditRecord::from_event(self, redaction);
        context.check()?;
        Ok(record)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuditRedaction {
    /// Default: actor, tenant and target identifiers become [REDACTED].
    #[default]
    AllIdentifiers,
    /// Explicitly persist app-vetted opaque identifiers. Codes/correlation
    /// remain typed; this never enables free-form strings or credential fields.
    PreserveOpaqueIdentifiers,
}

/// Fully materialized record after policy application. The fields may be
/// serialized by a persistence adapter; Debug still hides all identifiers.
#[derive(Clone, Serialize)]
pub struct AuditRecord {
    pub record_version: u8,
    pub event_id: TraceId,
    pub observed_unix_ms: u64,
    pub actor_kind: AuditActorKind,
    pub actor_id: Option<String>,
    pub tenant_id: Option<String>,
    pub action: AuditCode,
    pub resource_kind: AuditCode,
    pub resource_id: Option<String>,
    pub outcome: AuditOutcome,
    pub correlation: Option<AuditCorrelation>,
}

impl fmt::Debug for AuditRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuditRecord")
            .field("record_version", &self.record_version)
            .field("event_id", &self.event_id)
            .field("actor_kind", &self.actor_kind)
            .field("actor_id", &self.actor_id.as_ref().map(|_| "[REDACTED]"))
            .field("tenant_id", &self.tenant_id.as_ref().map(|_| "[REDACTED]"))
            .field("action", &self.action)
            .field("resource_kind", &self.resource_kind)
            .field(
                "resource_id",
                &self.resource_id.as_ref().map(|_| "[REDACTED]"),
            )
            .field("outcome", &self.outcome)
            .field("correlation", &self.correlation)
            .finish()
    }
}

impl AuditRecord {
    fn from_event(event: AuditEvent, redaction: AuditRedaction) -> Self {
        let identifier = |value: Option<AuditIdentifier>| {
            value.map(|value| match redaction {
                AuditRedaction::AllIdentifiers => "[REDACTED]".to_owned(),
                AuditRedaction::PreserveOpaqueIdentifiers => value.0.to_string(),
            })
        };
        Self {
            record_version: 1,
            event_id: event.event_id,
            observed_unix_ms: event.observed_unix_ms,
            actor_kind: event.actor.kind,
            actor_id: identifier(event.actor.id),
            tenant_id: identifier(event.actor.tenant),
            action: event.action,
            resource_kind: event.resource.kind,
            resource_id: identifier(event.resource.id),
            outcome: event.outcome,
            correlation: event.correlation,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AuditDurability {
    /// Adapter accepted it into its own explicitly bounded buffer. Not durable.
    Buffered,
    /// Adapter attests durable storage according to its documented contract.
    Durable,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub struct AuditReceipt {
    pub event_id: TraceId,
    pub durability: AuditDurability,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuditSinkError {
    #[error("audit sink unavailable")]
    Unavailable,
    #[error("audit record rejected")]
    Rejected,
    #[error("audit persistence outcome unknown")]
    OutcomeUnknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuditError {
    #[error("invalid audit configuration")]
    InvalidConfiguration,
    #[error("invalid audit field")]
    InvalidField,
    #[error("audit capacity exhausted")]
    Capacity,
    #[error("audit trail is closed")]
    Closed,
    #[error(transparent)]
    Sink(#[from] AuditSinkError),
    /// Once append started, this does not establish whether persistence happened.
    #[error(transparent)]
    Operation(#[from] OperationError),
}

/// Optional persistence adapter. No sink is installed by default. Implementors
/// must be cooperative and cancellation-safe, preserve event_id, bound internal
/// buffers/tasks, redact driver diagnostics, and document durability/retention.
/// There is no implicit retry. For background delivery use an explicitly owned
/// TaskSupervisor and bounded application queue; this trait spawns no tasks.
#[async_trait]
pub trait AuditSink: Send + Sync + 'static {
    async fn append(
        &self,
        record: &AuditRecord,
        context: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError>;

    async fn flush(&self, context: &OperationContext) -> Result<(), AuditSinkError>;
}

struct AuditInner {
    sink: Arc<dyn AuditSink>,
    slots: Arc<Semaphore>,
    capacity: u32,
    closed: AtomicBool,
    redaction: AuditRedaction,
}

/// Direct bounded delivery: a permit spans append, with no waiting admission,
/// retry or framework-owned queue. The caller decides whether a failed audit
/// write must fail its business operation; no fail-open policy is hidden here.
#[derive(Clone)]
pub struct AuditTrail {
    inner: Arc<AuditInner>,
}

impl AuditTrail {
    pub fn new(sink: Arc<dyn AuditSink>, capacity: usize) -> Result<Self, AuditError> {
        Self::with_redaction(sink, capacity, AuditRedaction::default())
    }

    pub fn with_redaction(
        sink: Arc<dyn AuditSink>,
        capacity: usize,
        redaction: AuditRedaction,
    ) -> Result<Self, AuditError> {
        if !(1..=MAX_AUDIT_CONCURRENCY).contains(&capacity) {
            return Err(AuditError::InvalidConfiguration);
        }
        Ok(Self {
            inner: Arc::new(AuditInner {
                sink,
                slots: Arc::new(Semaphore::new(capacity)),
                capacity: capacity as u32,
                closed: AtomicBool::new(false),
                redaction,
            }),
        })
    }

    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Prepare using this trail's redaction policy without appending to its
    /// sink. Closed trails reject preparation. This does not admit a sink write
    /// or reserve a permit; the caller owns persistence and its lifecycle.
    /// For sink-free transactional audit, use [`AuditEvent::prepare`] directly.
    pub fn prepare(
        &self,
        event: AuditEvent,
        context: &OperationContext,
    ) -> Result<AuditRecord, AuditError> {
        context.check()?;
        if self.is_closed() {
            return Err(AuditError::Closed);
        }
        let record = event.prepare_with_redaction(self.inner.redaction, context)?;
        if self.is_closed() {
            return Err(AuditError::Closed);
        }
        Ok(record)
    }

    pub async fn record(
        &self,
        event: AuditEvent,
        context: &OperationContext,
    ) -> Result<AuditReceipt, AuditError> {
        context.check()?;
        if self.is_closed() {
            return Err(AuditError::Closed);
        }
        let _permit = self
            .inner
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| AuditError::Capacity)?;
        let record = self.prepare(event, context)?;
        let durability = context
            .run(self.inner.sink.append(&record, context))
            .await??;
        Ok(AuditReceipt {
            event_id: record.event_id,
            durability,
        })
    }

    /// Close admission, wait for accepted writes, then flush using the same
    /// caller deadline. Dropping this wait keeps the trail closed; it can be
    /// resumed with that original deadline. It does not undo persisted records.
    pub async fn shutdown(&self, context: &OperationContext) -> Result<(), AuditError> {
        self.close();
        let drain = context
            .run(
                self.inner
                    .slots
                    .clone()
                    .acquire_many_owned(self.inner.capacity),
            )
            .await?
            .map_err(|_| AuditError::Closed)?;
        context.run(self.inner.sink.flush(context)).await??;
        drop(drain);
        Ok(())
    }
}

/// Optional lifecycle owner for an application-supplied audit sink. Declare its
/// storage resource as a dependency so reverse shutdown flushes audit first.
/// The graph's stop deadline may further shorten this local shutdown allowance.
pub struct AuditResource {
    trail: AuditTrail,
    shutdown_timeout: Duration,
}

impl AuditResource {
    pub fn new(trail: AuditTrail, shutdown_timeout: Duration) -> Result<Self, AuditError> {
        if shutdown_timeout.is_zero() || shutdown_timeout > Duration::from_secs(3600) {
            return Err(AuditError::InvalidConfiguration);
        }
        Ok(Self {
            trail,
            shutdown_timeout,
        })
    }
}

#[async_trait]
impl Resource for AuditResource {
    type Handle = AuditTrail;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        if self.trail.is_closed() {
            return Err(ResourceError);
        }
        Ok(self.trail.clone())
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        let context = OperationContext::new(
            Instant::now() + self.shutdown_timeout,
            CancellationToken::new(),
        );
        handle.shutdown(&context).await.map_err(|_| ResourceError)
    }
}
