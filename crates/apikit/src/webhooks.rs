//! Standard Webhooks delivery and verification over the existing managed HTTP client.
//!
//! No worker, retry scheduler or durable queue is installed. Await sending in an
//! existing operation or supervised event handler. A successful HTTP response is
//! an acknowledgement, not proof of a durable business transaction. Local replay
//! protection cannot provide exactly-once effects or survive a process restart.

use crate::{
    axum::http::{header::CONTENT_TYPE, HeaderMap, HeaderValue, Method},
    core::{
        events::{Event, EventEnvelope},
        identity::{PrincipalContext, TenantId},
        metrics::{Metrics, OperationKind, OperationMetrics, OperationOutcome},
        resilience::ResilienceError,
        secrets::{resolve_secret, SecretProvider, SecretRef},
        OperationContext, OperationError,
    },
    integrations::http::{OutboundClient, OutboundError, OutboundRequest},
};
use base64::Engine;
use serde::Serialize;
use sha2::{Digest, Sha256};
use standardwebhooks::{
    Webhook, HEADER_WEBHOOK_ID, HEADER_WEBHOOK_SIGNATURE, HEADER_WEBHOOK_TIMESTAMP,
};
use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::Semaphore, time::Instant};
use tracing::Instrument;

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_KEYS: usize = 4;
const MAX_HEADER_BYTES: usize = 1024;

/// Safe categories; errors never include credentials, payloads or driver text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WebhookError {
    #[error("invalid webhook configuration")]
    InvalidConfiguration,
    #[error("invalid webhook headers")]
    InvalidHeaders,
    #[error("webhook body exceeds configured bound")]
    BodyTooLarge,
    #[error("webhook capacity exhausted")]
    Capacity,
    #[error("webhook signing secret unavailable or invalid")]
    Secret,
    #[error("webhook signature invalid")]
    Signature,
    #[error("webhook timestamp outside the permitted window")]
    Timestamp,
    #[error("webhook already completed in this local retention window")]
    Duplicate,
    #[error("webhook is being processed")]
    InFlight,
    #[error("webhook identifier reused with a different body")]
    Conflict,
    #[error("webhook event contract does not match")]
    EventContract,
    #[error("webhook operation cancelled")]
    Cancelled,
    #[error("webhook operation deadline elapsed")]
    Deadline,
    #[error("webhook outbound request failed")]
    Outbound,
}

impl WebhookError {
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidConfiguration => "webhook_configuration",
            Self::InvalidHeaders => "webhook_headers",
            Self::BodyTooLarge => "webhook_body_limit",
            Self::Capacity => "webhook_capacity",
            Self::Secret => "webhook_secret",
            Self::Signature => "webhook_signature",
            Self::Timestamp => "webhook_timestamp",
            Self::Duplicate => "webhook_duplicate",
            Self::InFlight => "webhook_in_flight",
            Self::Conflict => "webhook_conflict",
            Self::EventContract => "webhook_event_contract",
            Self::Cancelled => "webhook_cancelled",
            Self::Deadline => "webhook_deadline",
            Self::Outbound => "webhook_outbound",
        }
    }
}

impl From<OperationError> for WebhookError {
    fn from(error: OperationError) -> Self {
        match error {
            OperationError::Cancelled => Self::Cancelled,
            OperationError::Deadline => Self::Deadline,
        }
    }
}

/// All clones share admission. Timestamp tolerance can tighten the upstream
/// library's five-minute window; it cannot disable or widen verification.
#[derive(Clone, Debug)]
pub struct WebhookPolicy {
    pub max_body_bytes: usize,
    pub max_in_flight: usize,
    pub timestamp_tolerance: Duration,
}

impl Default for WebhookPolicy {
    fn default() -> Self {
        Self {
            max_body_bytes: 2 * 1024 * 1024,
            max_in_flight: 32,
            timestamp_tolerance: Duration::from_secs(300),
        }
    }
}

impl WebhookPolicy {
    pub fn validate(&self) -> Result<(), WebhookError> {
        if !(1..=MAX_BODY_BYTES).contains(&self.max_body_bytes)
            || !(1..=65_536).contains(&self.max_in_flight)
            || !(1..=300).contains(&self.timestamp_tolerance.as_secs())
            || self.timestamp_tolerance.subsec_nanos() != 0
        {
            return Err(WebhookError::InvalidConfiguration);
        }
        Ok(())
    }
}

/// Sanitized deployment-time discovery. No URL, path, tenant or secret reference.
#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct WebhookContract {
    pub name: String,
    pub direction: &'static str,
    pub format: &'static str,
    pub max_body_bytes: usize,
    pub max_in_flight: usize,
    pub retry_opt_in: bool,
    pub deduplication: &'static str,
}

impl WebhookContract {
    /// Declare an outbound integration before resources start. Discovery is a
    /// declaration, not a delivery probe or evidence of receiver availability.
    pub fn outbound(
        name: impl Into<String>,
        policy: &WebhookPolicy,
        retry_opt_in: bool,
    ) -> Result<Self, WebhookError> {
        policy.validate()?;
        let contract = Self {
            name: name.into(),
            direction: "outbound",
            format: "standard-webhooks-v1",
            max_body_bytes: policy.max_body_bytes,
            max_in_flight: policy.max_in_flight,
            retry_opt_in,
            deduplication: "receiver_application_owned",
        };
        contract.validate()?;
        Ok(contract)
    }

    pub fn validate(&self) -> Result<(), WebhookError> {
        if !valid_name(&self.name)
            || self.format != "standard-webhooks-v1"
            || !(1..=MAX_BODY_BYTES).contains(&self.max_body_bytes)
            || !(1..=65_536).contains(&self.max_in_flight)
            || !matches!(
                (self.direction, self.deduplication),
                ("inbound", "bounded_process_local") | ("outbound", "receiver_application_owned")
            )
            || (self.direction == "inbound" && self.retry_opt_in)
        {
            return Err(WebhookError::InvalidConfiguration);
        }
        Ok(())
    }
}

fn valid_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn valid_id(value: &str) -> bool {
    valid_name(value) && !value.contains('.')
}

fn validate_keys(keys: &[SecretRef]) -> Result<(), WebhookError> {
    if keys.is_empty()
        || keys.len() > MAX_KEYS
        || keys
            .iter()
            .enumerate()
            .any(|(index, key)| keys[..index].contains(key))
    {
        return Err(WebhookError::InvalidConfiguration);
    }
    Ok(())
}

async fn resolve_key(
    provider: &dyn SecretProvider,
    reference: &SecretRef,
    context: &OperationContext,
) -> Result<Webhook, WebhookError> {
    let secret =
        resolve_secret(provider, reference, context)
            .await
            .map_err(|error| match error {
                crate::core::secrets::SecretError::Operation(error) => error.into(),
                _ => WebhookError::Secret,
            })?;
    let encoded = secret
        .expose()
        .strip_prefix("whsec_")
        .filter(|value| value.len() <= 88)
        .ok_or(WebhookError::Secret)?;
    // Decode into a fixed stack buffer to enforce the standard's key bound
    // before passing ownership to the existing implementation.
    let mut bytes = [0_u8; 66];
    let length = base64::engine::general_purpose::STANDARD
        .decode_slice(encoded, &mut bytes)
        .map_err(|_| WebhookError::Secret)?;
    if !(24..=64).contains(&length) {
        return Err(WebhookError::Secret);
    }
    Webhook::from_bytes(bytes[..length].to_vec()).map_err(|_| WebhookError::Secret)
}

fn unix_time(now: SystemTime) -> Result<i64, WebhookError> {
    now.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .ok_or(WebhookError::Timestamp)
}

/// Resolves signing material on every logical delivery. A rotation list signs
/// with each configured key; neither secret values nor providers are logged.
#[derive(Clone)]
pub struct WebhookSigner {
    provider: Arc<dyn SecretProvider>,
    keys: Arc<Vec<SecretRef>>,
    policy: WebhookPolicy,
    permits: Arc<Semaphore>,
}

impl fmt::Debug for WebhookSigner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookSigner")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl WebhookSigner {
    pub fn new(
        provider: Arc<dyn SecretProvider>,
        keys: Vec<SecretRef>,
        policy: WebhookPolicy,
    ) -> Result<Self, WebhookError> {
        policy.validate()?;
        validate_keys(&keys)?;
        Ok(Self {
            provider,
            keys: Arc::new(keys),
            permits: Arc::new(Semaphore::new(policy.max_in_flight)),
            policy,
        })
    }

    pub async fn sign(
        &self,
        id: &str,
        body: &[u8],
        context: &OperationContext,
    ) -> Result<HeaderMap, WebhookError> {
        self.sign_at(id, body, SystemTime::now(), context).await
    }

    /// The supplied clock is trusted application/test configuration, never a
    /// timestamp copied from an incoming request.
    pub async fn sign_at(
        &self,
        id: &str,
        body: &[u8],
        now: SystemTime,
        context: &OperationContext,
    ) -> Result<HeaderMap, WebhookError> {
        context.check()?;
        if !valid_id(id) {
            return Err(WebhookError::InvalidHeaders);
        }
        if body.len() > self.policy.max_body_bytes {
            return Err(WebhookError::BodyTooLarge);
        }
        let _permit = self
            .permits
            .try_acquire()
            .map_err(|_| WebhookError::Capacity)?;
        let timestamp = unix_time(now)?;
        let mut signatures = Vec::with_capacity(self.keys.len());
        for key in self.keys.iter() {
            let webhook = resolve_key(self.provider.as_ref(), key, context).await?;
            signatures.push(
                webhook
                    .sign(id, timestamp, body)
                    .map_err(|_| WebhookError::Signature)?,
            );
            context.check()?;
        }
        let mut headers = HeaderMap::new();
        headers.insert(
            HEADER_WEBHOOK_ID,
            HeaderValue::from_str(id).map_err(|_| WebhookError::InvalidHeaders)?,
        );
        headers.insert(
            HEADER_WEBHOOK_TIMESTAMP,
            HeaderValue::from_str(&timestamp.to_string())
                .map_err(|_| WebhookError::InvalidHeaders)?,
        );
        let mut signature = HeaderValue::from_str(&signatures.join(" "))
            .map_err(|_| WebhookError::InvalidHeaders)?;
        signature.set_sensitive(true);
        headers.insert(HEADER_WEBHOOK_SIGNATURE, signature);
        Ok(headers)
    }
}

/// Immutable logical delivery input. Reuse this value for an explicit later
/// retry; it preserves the identifier and exact body bytes.
#[derive(Clone)]
pub struct WebhookDelivery {
    id: String,
    body: Arc<[u8]>,
    trace: Option<crate::TraceContext>,
}

impl fmt::Debug for WebhookDelivery {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookDelivery")
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl WebhookDelivery {
    pub fn new(id: impl Into<String>, body: Vec<u8>) -> Result<Self, WebhookError> {
        let id = id.into();
        if !valid_id(&id) {
            return Err(WebhookError::InvalidHeaders);
        }
        if body.len() > MAX_BODY_BYTES {
            return Err(WebhookError::BodyTooLarge);
        }
        Ok(Self {
            id,
            body: body.into(),
            trace: None,
        })
    }

    pub fn from_event<E: Event>(
        envelope: &EventEnvelope<E>,
        max_bytes: usize,
    ) -> Result<Self, WebhookError> {
        let body = envelope
            .to_json(max_bytes.min(MAX_BODY_BYTES))
            .map_err(|_| WebhookError::EventContract)?;
        let mut delivery = Self::new(envelope.id(), body)?;
        delivery.trace = Some(envelope.trace_context());
        Ok(delivery)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    /// A bounded HTTP exchange returned 2xx; application durability is unknown.
    Delivered,
    /// A complete non-2xx HTTP response was received.
    Rejected,
    /// Transport/deadline/cancellation can conceal a remote committed effect.
    Unknown,
    /// Local validation, signing or admission failed before network dispatch.
    NotSent,
}

#[derive(Clone, Debug, Serialize)]
#[non_exhaustive]
pub struct DeliveryReport {
    pub status: DeliveryStatus,
    pub http_status: Option<u16>,
    pub error_code: Option<&'static str>,
}

impl DeliveryReport {
    fn failed(status: DeliveryStatus, error: WebhookError) -> Self {
        Self {
            status,
            http_status: None,
            error_code: Some(error.code()),
        }
    }
}

/// Awaited facade over one named managed destination. There is no persistent
/// delivery record or retry queue. Attempts are measured by the managed HTTP
/// client; this facade does not infer per-delivery counts from shared metrics.
#[derive(Clone)]
pub struct WebhookSender {
    name: String,
    client: OutboundClient,
    signer: WebhookSigner,
    destination: String,
    path: String,
    repeatable: bool,
    metrics: Option<OperationMetrics>,
    permits: Arc<Semaphore>,
}

impl fmt::Debug for WebhookSender {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookSender")
            .field("name", &self.name)
            .field("repeatable", &self.repeatable)
            .finish_non_exhaustive()
    }
}

impl WebhookSender {
    pub fn new(
        name: impl Into<String>,
        client: OutboundClient,
        signer: WebhookSigner,
        destination: impl Into<String>,
        path: impl Into<String>,
    ) -> Result<Self, WebhookError> {
        let name = name.into();
        let destination = destination.into();
        let path = path.into();
        if !valid_name(&name)
            || !valid_name(&destination)
            || path.len() > 8192
            || !path.starts_with('/')
            || path.starts_with("//")
            || path
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b'\\')
        {
            return Err(WebhookError::InvalidConfiguration);
        }
        let permits = Arc::new(Semaphore::new(signer.policy.max_in_flight));
        Ok(Self {
            name,
            client,
            signer,
            destination,
            path,
            repeatable: false,
            metrics: None,
            permits,
        })
    }

    /// Assert that receiver-side application idempotency makes uncertain
    /// deliveries safe to repeat. The named destination must additionally opt
    /// into the existing ResilienceManager retry policy. No retry is installed
    /// here, and no second retry loop can multiply attempts.
    pub fn repeatable_delivery(mut self) -> Self {
        self.repeatable = true;
        self
    }

    pub fn metrics(mut self, metrics: &Metrics) -> Result<Self, WebhookError> {
        self.metrics = Some(
            metrics
                .operation(OperationKind::Outbound, &format!("webhook.{}", self.name))
                .map_err(|_| WebhookError::InvalidConfiguration)?,
        );
        Ok(self)
    }

    pub fn contract(&self) -> WebhookContract {
        WebhookContract {
            name: self.name.clone(),
            direction: "outbound",
            format: "standard-webhooks-v1",
            max_body_bytes: self.signer.policy.max_body_bytes,
            max_in_flight: self.signer.policy.max_in_flight,
            retry_opt_in: self.repeatable,
            deduplication: "receiver_application_owned",
        }
    }

    pub async fn send(
        &self,
        delivery: &WebhookDelivery,
        context: &OperationContext,
    ) -> DeliveryReport {
        let observation = self.metrics.as_ref().map(OperationMetrics::start);
        let span = tracing::info_span!("webhook.send", webhook = %self.name);
        // The existing HTTP retry loop preserves request bytes and headers.
        // Bound its complete budget by the signature freshness window too.
        let context = context.child(Instant::now() + self.signer.policy.timestamp_tolerance);
        let result = async {
            let _permit = match self.permits.try_acquire() {
                Ok(permit) => permit,
                Err(_) => {
                    return DeliveryReport::failed(DeliveryStatus::NotSent, WebhookError::Capacity)
                }
            };
            let mut headers = match self
                .signer
                .sign(&delivery.id, &delivery.body, &context)
                .await
            {
                Ok(headers) => headers,
                Err(error) => return DeliveryReport::failed(DeliveryStatus::NotSent, error),
            };
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            let mut request = OutboundRequest::new(&self.destination, Method::POST, &self.path)
                .headers(headers)
                .body(delivery.body.to_vec());
            if let Some(trace) = &delivery.trace {
                request = request.trace_context(trace.clone());
            }
            if self.repeatable {
                request = request.repeatable();
            }
            match self.client.execute(request, &context).await {
                Ok(response) => DeliveryReport {
                    status: if response.status().is_success() {
                        DeliveryStatus::Delivered
                    } else {
                        DeliveryStatus::Rejected
                    },
                    http_status: Some(response.status().as_u16()),
                    error_code: None,
                },
                Err(error) => {
                    // Initial admission/configuration rejection is known to
                    // precede an attempt. A circuit can open between retries,
                    // and closing can interrupt a write: those remain unknown.
                    let status = match error {
                        OutboundError::InvalidPolicy
                        | OutboundError::UnknownDestination
                        | OutboundError::InvalidRequest
                        | OutboundError::Capacity
                        | OutboundError::Resilience(
                            ResilienceError::InvalidPolicy
                            | ResilienceError::UnknownDependency
                            | ResilienceError::Capacity,
                        ) => DeliveryStatus::NotSent,
                        _ => DeliveryStatus::Unknown,
                    };
                    let safe_error = match error {
                        OutboundError::Operation(error)
                        | OutboundError::Resilience(ResilienceError::Operation(error)) => {
                            error.into()
                        }
                        OutboundError::TransportTimeout
                        | OutboundError::Resilience(ResilienceError::AttemptTimeout) => {
                            WebhookError::Deadline
                        }
                        _ => WebhookError::Outbound,
                    };
                    DeliveryReport::failed(status, safe_error)
                }
            }
        }
        .instrument(span)
        .await;
        if let Some(observation) = observation {
            observation.finish(match result.status {
                DeliveryStatus::Delivered => OperationOutcome::Success,
                DeliveryStatus::Rejected => OperationOutcome::ClientError,
                DeliveryStatus::NotSent => OperationOutcome::Rejected,
                DeliveryStatus::Unknown => OperationOutcome::Failure,
            });
        }
        result
    }
}

/// A trusted configuration namespace. Never construct tenant scope from an
/// unsigned request header/body. Rotation keeps the same key_scope so a previous
/// signature cannot bypass an existing completed claim.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WebhookScope {
    endpoint: String,
    key_scope: String,
    tenant: Option<TenantId>,
}

impl fmt::Debug for WebhookScope {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookScope")
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl WebhookScope {
    pub fn new(
        endpoint: impl Into<String>,
        key_scope: impl Into<String>,
    ) -> Result<Self, WebhookError> {
        let endpoint = endpoint.into();
        let key_scope = key_scope.into();
        if !valid_name(&endpoint) || !valid_name(&key_scope) {
            return Err(WebhookError::InvalidConfiguration);
        }
        Ok(Self {
            endpoint,
            key_scope,
            tenant: None,
        })
    }

    pub fn tenant(mut self, tenant: TenantId) -> Self {
        self.tenant = Some(tenant);
        self
    }

    /// Establish local tenant scope from an already verified principal. This
    /// does not transfer that principal's permissions to the remote webhook.
    pub fn for_principal(mut self, principal: &PrincipalContext) -> Result<Self, WebhookError> {
        principal
            .check_validity()
            .map_err(|_| WebhookError::InvalidConfiguration)?;
        self.tenant = Some(
            principal
                .tenant()
                .cloned()
                .ok_or(WebhookError::InvalidConfiguration)?,
        );
        Ok(self)
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct DedupKey {
    scope: WebhookScope,
    id: String,
}

struct DedupEntry {
    fingerprint: [u8; 32],
    completed_until: Option<Instant>,
}

struct DedupState {
    entries: Mutex<HashMap<DedupKey, DedupEntry>>,
    capacity: usize,
    retention: Duration,
}

/// Bounded process-local coordination. Pending claims never expire or evict;
/// their RAII owners release them on drop. Completed records expire after the
/// configured monotonic TTL (minimum ten minutes). Capacity failure is explicit.
#[derive(Clone)]
pub struct InMemoryWebhookDedup {
    state: Arc<DedupState>,
}

impl fmt::Debug for InMemoryWebhookDedup {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("InMemoryWebhookDedup")
            .field("capacity", &self.state.capacity)
            .field("retention", &self.state.retention)
            .finish_non_exhaustive()
    }
}

impl InMemoryWebhookDedup {
    pub fn new(capacity: usize, retention: Duration) -> Result<Self, WebhookError> {
        if !(1..=65_536).contains(&capacity)
            || retention < Duration::from_secs(600)
            || retention > Duration::from_secs(86_400)
        {
            return Err(WebhookError::InvalidConfiguration);
        }
        Ok(Self {
            state: Arc::new(DedupState {
                entries: Mutex::new(HashMap::new()),
                capacity,
                retention,
            }),
        })
    }

    fn claim(
        &self,
        scope: &WebhookScope,
        id: &str,
        body: &[u8],
    ) -> Result<WebhookClaim, WebhookError> {
        let key = DedupKey {
            scope: scope.clone(),
            id: id.into(),
        };
        let fingerprint: [u8; 32] = Sha256::digest(body).into();
        let now = Instant::now();
        let mut entries = self.entries();
        entries.retain(|_, entry| entry.completed_until.is_none_or(|until| until > now));
        if let Some(existing) = entries.get(&key) {
            return Err(if existing.fingerprint != fingerprint {
                WebhookError::Conflict
            } else if existing.completed_until.is_some() {
                WebhookError::Duplicate
            } else {
                WebhookError::InFlight
            });
        }
        if entries.len() >= self.state.capacity {
            return Err(WebhookError::Capacity);
        }
        entries.insert(
            key.clone(),
            DedupEntry {
                fingerprint,
                completed_until: None,
            },
        );
        Ok(WebhookClaim {
            dedup: self.clone(),
            key: Some(key),
        })
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<DedupKey, DedupEntry>> {
        self.state
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

struct WebhookClaim {
    dedup: InMemoryWebhookDedup,
    key: Option<DedupKey>,
}

impl WebhookClaim {
    fn complete(mut self) {
        if let Some(key) = self.key.take() {
            if let Some(entry) = self.dedup.entries().get_mut(&key) {
                entry.completed_until = Some(Instant::now() + self.dedup.state.retention);
            }
        }
    }
}

impl Drop for WebhookClaim {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.dedup.entries().remove(&key);
        }
    }
}

/// Authenticated raw bytes plus an exclusive local claim. `complete` is an
/// explicit application assertion after successful handling. Dropping releases
/// the claim and permits another attempt, even if a business effect already
/// committed: handlers still require their own idempotency/transaction policy.
pub struct VerifiedWebhook<'a> {
    id: String,
    timestamp: i64,
    body: &'a [u8],
    scope: WebhookScope,
    claim: WebhookClaim,
}

impl fmt::Debug for VerifiedWebhook<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VerifiedWebhook")
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl VerifiedWebhook<'_> {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn timestamp(&self) -> i64 {
        self.timestamp
    }

    pub fn body(&self) -> &[u8] {
        self.body
    }

    /// Verifies the typed envelope version/name, stable ID and trusted tenant
    /// scope. Wire actor/tenant fields remain attribution, not authentication.
    pub fn event<E: Event>(&self) -> Result<EventEnvelope<E>, WebhookError> {
        let envelope = EventEnvelope::<E>::from_json(self.body, self.body.len())
            .map_err(|_| WebhookError::EventContract)?;
        if envelope.id() != self.id
            || envelope.tenant() != self.scope.tenant.as_ref().map(TenantId::as_str)
        {
            return Err(WebhookError::EventContract);
        }
        Ok(envelope)
    }

    pub fn complete(self) {
        self.claim.complete();
    }
}

/// Verification admits bounded concurrent calls and claims only after successful
/// library verification. JSON parsing is deliberately after signature validation.
#[derive(Clone)]
pub struct WebhookVerifier {
    scope: WebhookScope,
    provider: Arc<dyn SecretProvider>,
    keys: Arc<Vec<SecretRef>>,
    policy: WebhookPolicy,
    dedup: InMemoryWebhookDedup,
    permits: Arc<Semaphore>,
    metrics: Option<OperationMetrics>,
}

impl fmt::Debug for WebhookVerifier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WebhookVerifier")
            .field("scope", &self.scope)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

impl WebhookVerifier {
    pub fn new(
        scope: WebhookScope,
        provider: Arc<dyn SecretProvider>,
        keys: Vec<SecretRef>,
        policy: WebhookPolicy,
        dedup: InMemoryWebhookDedup,
    ) -> Result<Self, WebhookError> {
        policy.validate()?;
        validate_keys(&keys)?;
        Ok(Self {
            scope,
            provider,
            keys: Arc::new(keys),
            permits: Arc::new(Semaphore::new(policy.max_in_flight)),
            policy,
            dedup,
            metrics: None,
        })
    }

    pub fn metrics(mut self, metrics: &Metrics) -> Result<Self, WebhookError> {
        self.metrics = Some(
            metrics
                .operation(
                    OperationKind::Authentication,
                    &format!("webhook.{}", self.scope.endpoint),
                )
                .map_err(|_| WebhookError::InvalidConfiguration)?,
        );
        Ok(self)
    }

    pub fn contract(&self) -> WebhookContract {
        WebhookContract {
            name: self.scope.endpoint.clone(),
            direction: "inbound",
            format: "standard-webhooks-v1",
            max_body_bytes: self.policy.max_body_bytes,
            max_in_flight: self.policy.max_in_flight,
            retry_opt_in: false,
            deduplication: "bounded_process_local",
        }
    }

    pub async fn verify<'a>(
        &self,
        headers: &HeaderMap,
        body: &'a [u8],
        context: &OperationContext,
    ) -> Result<VerifiedWebhook<'a>, WebhookError> {
        self.verify_at(headers, body, SystemTime::now(), context)
            .await
    }

    /// Inject only a trusted application/test clock; never the request timestamp.
    pub async fn verify_at<'a>(
        &self,
        headers: &HeaderMap,
        body: &'a [u8],
        now: SystemTime,
        context: &OperationContext,
    ) -> Result<VerifiedWebhook<'a>, WebhookError> {
        let observation = self.metrics.as_ref().map(OperationMetrics::start);
        let span = tracing::info_span!("webhook.verify", webhook = %self.scope.endpoint);
        let result = async {
            context.check()?;
            if body.len() > self.policy.max_body_bytes {
                return Err(WebhookError::BodyTooLarge);
            }
            let _permit = self
                .permits
                .try_acquire()
                .map_err(|_| WebhookError::Capacity)?;
            let id = one_header(headers, HEADER_WEBHOOK_ID)?;
            if !valid_id(id) {
                return Err(WebhookError::InvalidHeaders);
            }
            let raw_timestamp = one_header(headers, HEADER_WEBHOOK_TIMESTAMP)?;
            let timestamp: i64 = raw_timestamp
                .parse()
                .map_err(|_| WebhookError::InvalidHeaders)?;
            if timestamp < 0 || raw_timestamp != timestamp.to_string() {
                return Err(WebhookError::InvalidHeaders);
            }
            let signature = one_header(headers, HEADER_WEBHOOK_SIGNATURE)?;
            if signature.split(' ').count() > MAX_KEYS {
                return Err(WebhookError::InvalidHeaders);
            }
            let now = unix_time(now)?;
            if now.abs_diff(timestamp) > self.policy.timestamp_tolerance.as_secs() {
                return Err(WebhookError::Timestamp);
            }
            let mut verified = false;
            for key in self.keys.iter() {
                let webhook = resolve_key(self.provider.as_ref(), key, context).await?;
                // The library owns all signing and constant-time comparisons.
                verified |= webhook.verify_with_timestamp(body, headers, now).is_ok();
                context.check()?;
            }
            if !verified {
                return Err(WebhookError::Signature);
            }
            let claim = self.dedup.claim(&self.scope, id, body)?;
            context.check()?;
            Ok(VerifiedWebhook {
                id: id.into(),
                timestamp,
                body,
                scope: self.scope.clone(),
                claim,
            })
        }
        .instrument(span)
        .await;
        if let Some(observation) = observation {
            observation.finish(match &result {
                Ok(_) => OperationOutcome::Success,
                Err(WebhookError::Cancelled) => OperationOutcome::Cancelled,
                Err(WebhookError::Deadline) => OperationOutcome::Deadline,
                Err(WebhookError::Secret) => OperationOutcome::Failure,
                Err(_) => OperationOutcome::Rejected,
            });
        }
        result
    }
}

fn one_header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, WebhookError> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or(WebhookError::InvalidHeaders)?;
    if values.next().is_some() || value.is_empty() || value.len() > MAX_HEADER_BYTES {
        return Err(WebhookError::InvalidHeaders);
    }
    value.to_str().map_err(|_| WebhookError::InvalidHeaders)
}
