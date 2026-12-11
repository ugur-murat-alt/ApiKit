//! Typed, transport-independent event contracts. Admission is not processing,
//! durable storage or exactly-once delivery. Serialized attribution is not an
//! authentication credential and never reconstructs a `PrincipalContext`.

use crate::{
    identity::PrincipalContext, trace_context::TraceContext, OperationContext, OperationError,
};
use async_trait::async_trait;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::{
    fmt,
    io::Write,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

pub const EVENT_ENVELOPE_VERSION: u32 = 1;
pub const MAX_EVENT_BYTES: usize = 16 * 1024 * 1024;

/// Versions are explicit application contracts. Breaking payload changes need
/// a new positive version; adapters must not silently coerce or upcast them.
pub trait Event: Serialize + DeserializeOwned + Send + Sync + 'static {
    const NAME: &'static str;
    const VERSION: u32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EventError {
    #[error("invalid event contract or configuration")]
    InvalidConfiguration,
    #[error("invalid event envelope")]
    InvalidEnvelope,
    #[error("event type or version does not match")]
    ContractMismatch,
    #[error("event exceeds the configured byte limit")]
    TooLarge,
    #[error("event serialization failed")]
    Serialization,
    #[error("event admission capacity exhausted")]
    Capacity,
    #[error("event bus has not started")]
    NotStarted,
    #[error("event bus is closing")]
    Closed,
    #[error("event bus already started")]
    AlreadyStarted,
    #[error("no matching event subscriber")]
    NoSubscribers,
    #[error("event subscription or contract is duplicated")]
    DuplicateRegistration,
    #[error("event authorization failed")]
    Unauthorized,
    #[error("event task admission failed")]
    TaskAdmission,
    #[error("event metric registration failed")]
    Metrics,
    #[error("event handler failed")]
    HandlerFailed,
    #[error(transparent)]
    Operation(#[from] OperationError),
}

/// Static catalog entry. Dynamic payloads and actor identifiers are excluded.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct EventDescriptor {
    name: String,
    version: u32,
}

impl EventDescriptor {
    pub fn new(name: impl Into<String>, version: u32) -> Result<Self, EventError> {
        let name = name.into();
        if !valid_event_name(&name) || version == 0 {
            return Err(EventError::InvalidConfiguration);
        }
        Ok(Self { name, version })
    }

    pub fn of<E: Event>() -> Result<Self, EventError> {
        Self::new(E::NAME, E::VERSION)
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn version(&self) -> u32 {
        self.version
    }
}

pub fn valid_event_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

#[derive(Clone, Serialize, Deserialize)]
struct Metadata {
    envelope_version: u32,
    id: String,
    event_type: String,
    version: u32,
    source: String,
    occurred_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    tenant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor: Option<String>,
    traceparent: String,
}

impl Metadata {
    fn validate(&self) -> Result<(), EventError> {
        if self.envelope_version != EVENT_ENVELOPE_VERSION
            || !valid_event_name(&self.event_type)
            || !valid_event_name(&self.source)
            || self.version == 0
            || self.occurred_at_ms == 0
            || self.occurred_at_ms >= 253_402_300_800_000
            || uuid::Uuid::parse_str(&self.id)
                .ok()
                .is_none_or(|id| id.is_nil() || id.hyphenated().to_string() != self.id)
            || self
                .tenant
                .as_ref()
                .is_some_and(|value| crate::identity::TenantId::new(value.clone()).is_err())
            || self.actor.as_ref().is_some_and(|value| {
                value.len() != 64
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            || TraceContext::parse(&self.traceparent, None).is_err()
        {
            return Err(EventError::InvalidEnvelope);
        }
        Ok(())
    }
}

/// Immutable wire data and optional *local* trusted publisher identity.
/// `Debug` omits payload and attribution. Deserialize through `from_json` to
/// enforce the byte, envelope, name and exact typed-version boundaries.
#[derive(Serialize)]
pub struct EventEnvelope<E> {
    #[serde(flatten)]
    metadata: Metadata,
    #[serde(rename = "data")]
    payload: E,
    #[serde(skip)]
    principal: Option<Arc<PrincipalContext>>,
}

#[derive(Deserialize)]
struct WireEnvelope<E> {
    #[serde(flatten)]
    metadata: Metadata,
    data: E,
}

impl<E: Event> EventEnvelope<E> {
    pub fn new(source: impl Into<String>, payload: E) -> Result<Self, EventError> {
        let descriptor = EventDescriptor::of::<E>()?;
        let source = source.into();
        if !valid_event_name(&source) {
            return Err(EventError::InvalidConfiguration);
        }
        let occurred_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| EventError::InvalidEnvelope)?
            .as_millis()
            .try_into()
            .map_err(|_| EventError::InvalidEnvelope)?;
        Ok(Self {
            metadata: Metadata {
                envelope_version: EVENT_ENVELOPE_VERSION,
                id: uuid::Uuid::new_v4().to_string(),
                event_type: descriptor.name,
                version: descriptor.version,
                source,
                occurred_at_ms,
                tenant: None,
                actor: None,
                traceparent: TraceContext::new_root().traceparent(),
            },
            payload,
            principal: None,
        })
    }

    /// Call only with an identity established by the application's verifier.
    /// This replaces wire attribution; it never promotes deserialized claims.
    pub fn with_principal(mut self, principal: &PrincipalContext) -> Result<Self, EventError> {
        principal
            .check_validity()
            .map_err(|_| EventError::Unauthorized)?;
        self.metadata.tenant = principal.tenant().map(|tenant| tenant.as_str().to_owned());
        self.metadata.actor = Some(principal.identity().opaque_key());
        self.principal = Some(Arc::new(principal.clone()));
        Ok(self)
    }

    pub fn with_trace_context(mut self, context: &TraceContext) -> Self {
        self.metadata.traceparent = context.child().traceparent();
        self
    }

    pub fn id(&self) -> &str {
        &self.metadata.id
    }
    pub fn event_type(&self) -> &str {
        &self.metadata.event_type
    }
    pub fn version(&self) -> u32 {
        self.metadata.version
    }
    pub fn source(&self) -> &str {
        &self.metadata.source
    }
    pub fn occurred_at_ms(&self) -> u64 {
        self.metadata.occurred_at_ms
    }
    pub fn tenant(&self) -> Option<&str> {
        self.metadata.tenant.as_deref()
    }
    pub fn actor(&self) -> Option<&str> {
        self.metadata.actor.as_deref()
    }
    pub fn payload(&self) -> &E {
        &self.payload
    }
    pub fn into_payload(self) -> E {
        self.payload
    }
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.principal.as_deref()
    }
    pub fn trace_context(&self) -> TraceContext {
        // Metadata is validated at the only construction/decoding boundaries.
        TraceContext::parse(&self.metadata.traceparent, None)
            .expect("validated event trace context")
    }

    pub fn to_json(&self, max_bytes: usize) -> Result<Vec<u8>, EventError> {
        encode(self, max_bytes)
    }

    pub fn from_json(bytes: &[u8], max_bytes: usize) -> Result<Self, EventError> {
        let wire: WireEnvelope<E> = decode(bytes, max_bytes)?;
        wire.metadata.validate()?;
        if wire.metadata.event_type != E::NAME || wire.metadata.version != E::VERSION {
            return Err(EventError::ContractMismatch);
        }
        EventDescriptor::of::<E>()?;
        Ok(Self {
            metadata: wire.metadata,
            payload: wire.data,
            principal: None,
        })
    }

    pub fn into_message(self, max_bytes: usize) -> Result<EventMessage, EventError> {
        let bytes = self.to_json(max_bytes)?;
        Ok(EventMessage {
            metadata: self.metadata,
            bytes: bytes.into(),
            principal: self.principal,
        })
    }
}

impl<E> fmt::Debug for EventEnvelope<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventEnvelope")
            .field("event_type", &self.metadata.event_type)
            .field("version", &self.metadata.version)
            .finish_non_exhaustive()
    }
}

/// A validated, bounded serialized envelope for adapter boundaries. Clones
/// share bytes. Raw decoding never establishes local publisher identity.
#[derive(Clone)]
pub struct EventMessage {
    metadata: Metadata,
    bytes: Arc<[u8]>,
    principal: Option<Arc<PrincipalContext>>,
}

impl EventMessage {
    pub fn from_json(bytes: &[u8], max_bytes: usize) -> Result<Self, EventError> {
        let wire: WireEnvelope<serde_json::Value> = decode(bytes, max_bytes)?;
        wire.metadata.validate()?;
        Ok(Self {
            metadata: wire.metadata,
            bytes: bytes.into(),
            principal: None,
        })
    }
    pub fn decode<E: Event>(&self) -> Result<EventEnvelope<E>, EventError> {
        let mut envelope = EventEnvelope::<E>::from_json(&self.bytes, self.bytes.len())?;
        envelope.principal = self.principal.clone();
        Ok(envelope)
    }
    pub fn id(&self) -> &str {
        &self.metadata.id
    }
    pub fn event_type(&self) -> &str {
        &self.metadata.event_type
    }
    pub fn version(&self) -> u32 {
        self.metadata.version
    }
    pub fn source(&self) -> &str {
        &self.metadata.source
    }
    pub fn tenant(&self) -> Option<&str> {
        self.metadata.tenant.as_deref()
    }
    pub fn actor(&self) -> Option<&str> {
        self.metadata.actor.as_deref()
    }
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn principal(&self) -> Option<&PrincipalContext> {
        self.principal.as_deref()
    }
    pub fn trace_context(&self) -> TraceContext {
        TraceContext::parse(&self.metadata.traceparent, None)
            .expect("validated event trace context")
    }
}

impl fmt::Debug for EventMessage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventMessage")
            .field("event_type", &self.metadata.event_type)
            .field("version", &self.metadata.version)
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}

/// Describes only the adapter's acceptance/delivery model. None of these
/// variants is an exactly-once business-effect guarantee.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventDeliveryGuarantee {
    /// One local attempt per accepted subscription while this process survives.
    VolatileAtMostOneAttempt,
    /// The adapter may redeliver; durable retention/ack scope must be documented.
    AtLeastOnce,
}

#[derive(Clone, Debug, Serialize)]
pub struct PublishReceipt {
    pub event_id: String,
    pub accepted_handlers: usize,
    pub guarantee: EventDeliveryGuarantee,
}

/// Common publisher boundary for the local bus and opt-in broker integrations.
/// Adapters must state durability, acknowledgement and cancellation uncertainty,
/// enforce finite admission and use the application's existing task owner.
#[async_trait]
pub trait EventPublisher: Send + Sync {
    fn delivery_guarantee(&self) -> EventDeliveryGuarantee;
    async fn publish_message(
        &self,
        context: &OperationContext,
        event: EventMessage,
    ) -> Result<PublishReceipt, EventError>;
}

/// Consumer callback for native adapters. Success means this callback completed;
/// acknowledgement/replay and external transaction effects remain adapter/app policy.
#[async_trait]
pub trait EventHandler: Send + Sync {
    async fn handle(
        &self,
        context: &OperationContext,
        event: EventMessage,
    ) -> Result<(), EventError>;
}

/// Build-time subscription contract. It starts no I/O or worker by itself.
/// The registering adapter must enforce its own declared consumer/queue bounds.
pub trait EventSubscriber {
    fn register_handler(
        &mut self,
        name: &str,
        descriptor: EventDescriptor,
        handler: Arc<dyn EventHandler>,
    ) -> Result<(), EventError>;
}

fn decode<T: DeserializeOwned>(bytes: &[u8], max_bytes: usize) -> Result<T, EventError> {
    validate_limit(max_bytes)?;
    if bytes.len() > max_bytes {
        return Err(EventError::TooLarge);
    }
    serde_json::from_slice(bytes).map_err(|_| EventError::InvalidEnvelope)
}

fn validate_limit(max_bytes: usize) -> Result<(), EventError> {
    if max_bytes == 0 || max_bytes > MAX_EVENT_BYTES {
        Err(EventError::InvalidConfiguration)
    } else {
        Ok(())
    }
}

fn encode(value: &impl Serialize, max_bytes: usize) -> Result<Vec<u8>, EventError> {
    validate_limit(max_bytes)?;
    let mut writer = BoundedWriter {
        bytes: Vec::with_capacity(max_bytes.min(4096)),
        max_bytes,
        overflow: false,
    };
    if serde_json::to_writer(&mut writer, value).is_err() {
        return Err(if writer.overflow {
            EventError::TooLarge
        } else {
            EventError::Serialization
        });
    }
    Ok(writer.bytes)
}

struct BoundedWriter {
    bytes: Vec<u8>,
    max_bytes: usize,
    overflow: bool,
}
impl Write for BoundedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.max_bytes.saturating_sub(self.bytes.len()) {
            self.overflow = true;
            return Err(std::io::Error::other("event byte limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
