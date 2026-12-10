//! Explicit, scoped idempotency over the shared atomic cache contract.
//!
//! The claim is written before application work and is never removed on drop,
//! timeout or cancellation. Pending and unknown outcomes have no automatic TTL;
//! only a known replay response expires. This bounds duplicate suppression to the
//! configured retention window and backend durability, not to exactly-once work.
use crate::{
    integrations::{
        cache::{CacheError, CacheValue, ScopedKey},
        coordination::{CompareExchange, CoordinationStore, EntryExpiry},
        OperationBudget, OperationError,
    },
    ApiError,
};
use axum::{
    body::Body,
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fmt,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_HEADERS: usize = 32;
const MAX_FINGERPRINT_HEADERS_BYTES: usize = 64 * 1024;
const MAX_REPRESENTATION_BYTES: usize = 16 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 128 * 1024;
const RECORD_MAGIC: &[u8; 5] = b"AKID1";

/// Explicit policy for an application-declared idempotent operation.
///
/// `processing_timeout` changes a pending response into an unknown-outcome
/// response. It never releases the claim, and it does not cancel application
/// work. The request lifecycle still owns the actual absolute deadline.
#[derive(Clone, Debug)]
pub struct IdempotencyPolicy {
    pub replay_ttl: Duration,
    pub processing_timeout: Duration,
    pub retry_after: Duration,
    pub max_key_bytes: usize,
    pub max_request_body_bytes: usize,
    pub max_response_body_bytes: usize,
    pub max_response_header_bytes: usize,
    /// Extra request headers whose exact values affect the operation. Content
    /// type, content encoding and host are always fingerprinted automatically.
    pub fingerprint_headers: Vec<HeaderName>,
    /// Only these response headers may be replayed. Authentication, cookies,
    /// framing, hop-by-hop and request-correlation headers are forbidden.
    pub replay_headers: Vec<HeaderName>,
}

impl Default for IdempotencyPolicy {
    fn default() -> Self {
        Self {
            replay_ttl: Duration::from_secs(24 * 3600),
            processing_timeout: Duration::from_secs(30),
            retry_after: Duration::from_secs(1),
            max_key_bytes: 128,
            max_request_body_bytes: 256 * 1024,
            max_response_body_bytes: 128 * 1024,
            max_response_header_bytes: 8 * 1024,
            fingerprint_headers: vec![
                header::ACCEPT,
                header::ACCEPT_LANGUAGE,
                header::ACCEPT_ENCODING,
                header::IF_MATCH,
                header::IF_NONE_MATCH,
            ],
            replay_headers: vec![header::CONTENT_TYPE, header::LOCATION],
        }
    }
}

impl IdempotencyPolicy {
    pub fn validate(&self) -> Result<(), IdempotencyError> {
        let bounded_duration =
            |value: Duration, maximum: Duration| value.as_millis() > 0 && value <= maximum;
        if !bounded_duration(self.replay_ttl, Duration::from_secs(365 * 24 * 3600))
            || !bounded_duration(self.processing_timeout, Duration::from_secs(3600))
            || !bounded_duration(self.retry_after, Duration::from_secs(3600))
            || !(1..=256).contains(&self.max_key_bytes)
            || !(1..=MAX_REPRESENTATION_BYTES).contains(&self.max_request_body_bytes)
            || !(1..=MAX_REPRESENTATION_BYTES).contains(&self.max_response_body_bytes)
            || !(1..=16 * 1024).contains(&self.max_response_header_bytes)
            || self.fingerprint_headers.len() > MAX_HEADERS
            || self.replay_headers.len() > MAX_HEADERS
        {
            return Err(IdempotencyError::InvalidPolicy);
        }
        let mut names = HashSet::new();
        for name in &self.fingerprint_headers {
            if !names.insert(name.as_str()) || forbidden_fingerprint_header(name) {
                return Err(IdempotencyError::InvalidPolicy);
            }
        }
        names.clear();
        for name in &self.replay_headers {
            if !names.insert(name.as_str()) || forbidden_replay_header(name) {
                return Err(IdempotencyError::InvalidPolicy);
            }
        }
        Ok(())
    }

    /// HTTP delay-seconds, rounded up so a subsecond delay never becomes zero.
    pub fn retry_after_seconds(&self) -> u64 {
        self.retry_after.as_secs() + u64::from(self.retry_after.subsec_nanos() > 0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IdempotencyError {
    #[error("invalid idempotency policy")]
    InvalidPolicy,
    #[error("invalid idempotency key")]
    InvalidKey,
    #[error("idempotency request exceeds its configured bound")]
    RequestTooLarge,
    #[error("idempotency response exceeds its configured bound")]
    ResponseTooLarge,
    #[error("response cannot be safely replayed")]
    ResponseNotReplayable,
    #[error("idempotency key was used for a different request")]
    FingerprintConflict,
    #[error("idempotency state is invalid")]
    InvalidRecord,
    #[error("idempotency claim no longer owns the operation")]
    ClaimLost,
    #[error("idempotency outcome needs application reconciliation")]
    ReconciliationRequired,
    #[error("idempotency clock unavailable")]
    Clock,
    #[error(transparent)]
    Cache(#[from] CacheError),
    #[error(transparent)]
    Budget(#[from] OperationError),
}

impl From<IdempotencyError> for ApiError {
    fn from(error: IdempotencyError) -> Self {
        let (status, code, detail) = match error {
            IdempotencyError::InvalidKey => (
                StatusCode::BAD_REQUEST,
                "idempotency_key_invalid",
                "A valid idempotency key is required.",
            ),
            IdempotencyError::RequestTooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "idempotency_request_too_large",
                "Request exceeds the idempotency capture limit.",
            ),
            IdempotencyError::FingerprintConflict => (
                StatusCode::CONFLICT,
                "idempotency_fingerprint_conflict",
                "This idempotency key belongs to a different request.",
            ),
            IdempotencyError::ReconciliationRequired => (
                StatusCode::CONFLICT,
                "idempotency_outcome_unknown",
                "The operation outcome requires application reconciliation.",
            ),
            IdempotencyError::Budget(OperationError::Deadline)
            | IdempotencyError::Cache(CacheError::Budget(OperationError::Deadline)) => (
                StatusCode::GATEWAY_TIMEOUT,
                "idempotency_deadline",
                "Idempotency storage exceeded the operation deadline.",
            ),
            IdempotencyError::InvalidPolicy | IdempotencyError::InvalidRecord => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "idempotency_state_invalid",
                "Idempotency state is unavailable.",
            ),
            _ => (
                StatusCode::SERVICE_UNAVAILABLE,
                "idempotency_unavailable",
                "The operation outcome could not be safely recorded or retrieved.",
            ),
        };
        ApiError::new(status, code, detail)
    }
}

impl IntoResponse for IdempotencyError {
    fn into_response(self) -> Response {
        ApiError::from(self).into_response()
    }
}

/// Opaque digest of the exact method, target, body and selected headers.
/// Canonicalization of application-specific request semantics is not inferred.
#[derive(Clone, PartialEq, Eq)]
pub struct RequestFingerprint([u8; 32]);

impl fmt::Debug for RequestFingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("RequestFingerprint([redacted])")
    }
}

/// Bounded response snapshot. Build it with [`Idempotency::capture_response`].
/// Neither response payloads nor header values appear in Debug output.
#[derive(Clone)]
pub struct ReplayResponse {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl ReplayResponse {
    pub fn status(&self) -> StatusCode {
        self.status
    }

    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }
}

impl fmt::Debug for ReplayResponse {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ReplayResponse")
            .field("status", &self.status)
            .field("body_bytes", &self.body.len())
            .finish_non_exhaustive()
    }
}

impl IntoResponse for ReplayResponse {
    fn into_response(self) -> Response {
        let mut response = Response::new(Body::from(self.body));
        *response.status_mut() = self.status;
        *response.headers_mut() = self.headers;
        response.headers_mut().insert(
            HeaderName::from_static("idempotency-replayed"),
            HeaderValue::from_static("true"),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
}

/// Not cloneable: successful claim ownership is transferred into one completion
/// or unknown-outcome write. Dropping it intentionally leaves a persistent claim.
pub struct IdempotencyClaim {
    key: ScopedKey,
    expected: CacheValue,
    record: Record,
}

impl fmt::Debug for IdempotencyClaim {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("IdempotencyClaim([redacted])")
    }
}

#[derive(Debug)]
pub enum ClaimOutcome {
    Claimed(IdempotencyClaim),
    Replay(ReplayResponse),
    InProgress,
    OutcomeUnknown,
}

/// Administrative compare-and-set fence. Obtained from a bounded inspection,
/// never from an unauthenticated request header or from the idempotency key.
pub struct ReconciliationFence(String);

impl fmt::Debug for ReconciliationFence {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ReconciliationFence([redacted])")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InspectionState {
    InProgress,
    OutcomeUnknown,
    Completed,
}

#[derive(Debug)]
pub struct IdempotencyInspection {
    pub fence: ReconciliationFence,
    pub state: InspectionState,
}

/// The application must establish the outcome from its authoritative business
/// system. A timeout, error, expired processing deadline or missing replay is
/// never evidence for `NoEffectAndExecutionStopped`.
#[derive(Debug)]
pub enum ReconciledOutcome {
    Completed(ReplayResponse),
    NoEffectAndExecutionStopped,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    fingerprint: [u8; 32],
    fence: String,
    state: StoredState,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum StoredState {
    Pending {
        unknown_after_ms: u64,
    },
    Unknown,
    Completed {
        status: u16,
        headers: Vec<(String, Vec<u8>)>,
    },
}

/// No loader, handler retry, polling waiter or detached background work is
/// created. One instance can serve many routes; keys must include an immutable
/// operation identity and authorized tenant/principal scope supplied by the app.
pub struct Idempotency {
    store: Arc<dyn CoordinationStore>,
    policy: IdempotencyPolicy,
}

impl Idempotency {
    pub fn new(
        store: Arc<dyn CoordinationStore>,
        policy: IdempotencyPolicy,
    ) -> Result<Self, IdempotencyError> {
        policy.validate()?;
        Ok(Self { store, policy })
    }

    pub fn policy(&self) -> &IdempotencyPolicy {
        &self.policy
    }

    /// Hash the opaque client key before combining it with the application's
    /// trusted scope. The raw client key is never used as a storage key.
    pub fn key_digest(&self, key: &str) -> Result<String, IdempotencyError> {
        if key.is_empty()
            || key.len() > self.policy.max_key_bytes
            || !key.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        {
            return Err(IdempotencyError::InvalidKey);
        }
        let digest = Sha256::digest(key.as_bytes());
        use fmt::Write;
        let mut encoded = String::with_capacity(64);
        for byte in digest {
            write!(&mut encoded, "{byte:02x}").map_err(|_| IdempotencyError::InvalidKey)?;
        }
        Ok(encoded)
    }

    pub fn fingerprint(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<RequestFingerprint, IdempotencyError> {
        if body.len() > self.policy.max_request_body_bytes {
            return Err(IdempotencyError::RequestTooLarge);
        }
        let target = uri.to_string();
        if target.len() > 16 * 1024 {
            return Err(IdempotencyError::RequestTooLarge);
        }
        let mut digest = Sha256::new();
        hash_part(&mut digest, b"apikit-idempotency-fingerprint-v1");
        hash_part(&mut digest, method.as_str().as_bytes());
        hash_part(&mut digest, target.as_bytes());
        hash_part(&mut digest, body);
        let mut names = vec![header::CONTENT_TYPE, header::CONTENT_ENCODING, header::HOST];
        for name in &self.policy.fingerprint_headers {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        // A policy's order is not part of its representation contract.
        names.sort_unstable_by(|left, right| left.as_str().cmp(right.as_str()));
        let mut bytes = 0usize;
        for name in names {
            hash_part(&mut digest, name.as_str().as_bytes());
            let values = headers.get_all(&name);
            let count = values.iter().count() as u64;
            digest.update(count.to_be_bytes());
            for value in values.iter() {
                bytes = bytes.saturating_add(value.as_bytes().len());
                if bytes > MAX_FINGERPRINT_HEADERS_BYTES {
                    return Err(IdempotencyError::RequestTooLarge);
                }
                hash_part(&mut digest, value.as_bytes());
            }
        }
        Ok(RequestFingerprint(digest.finalize().into()))
    }

    /// Capture only a successful, bounded response. A non-success status cannot
    /// establish that the application produced no external side effect.
    pub fn capture_response(
        &self,
        status: StatusCode,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<ReplayResponse, IdempotencyError> {
        if !status.is_success()
            || status == StatusCode::PARTIAL_CONTENT
            || ((status == StatusCode::NO_CONTENT || status == StatusCode::RESET_CONTENT)
                && !body.is_empty())
            || headers.contains_key(header::SET_COOKIE)
            || headers.contains_key(header::CONTENT_ENCODING)
            || headers.contains_key(header::CONTENT_RANGE)
            || headers.contains_key(header::CONNECTION)
        {
            return Err(IdempotencyError::ResponseNotReplayable);
        }
        if body.len() > self.policy.max_response_body_bytes {
            return Err(IdempotencyError::ResponseTooLarge);
        }
        let mut selected = HeaderMap::new();
        let mut size = 0usize;
        for name in &self.policy.replay_headers {
            for value in headers.get_all(name).iter() {
                size = size.saturating_add(name.as_str().len() + value.as_bytes().len());
                if size > self.policy.max_response_header_bytes {
                    return Err(IdempotencyError::ResponseTooLarge);
                }
                selected.append(name.clone(), value.clone());
            }
        }
        Ok(ReplayResponse {
            status,
            headers: selected,
            body: body.to_vec(),
        })
    }

    pub async fn begin(
        &self,
        key: &ScopedKey,
        fingerprint: RequestFingerprint,
        budget: &OperationBudget,
    ) -> Result<ClaimOutcome, IdempotencyError> {
        budget.check()?;
        let unknown_after_ms = now_ms()?
            .checked_add(self.policy.processing_timeout.as_millis() as u64)
            .ok_or(IdempotencyError::Clock)?;
        let record = Record {
            fingerprint: fingerprint.0,
            fence: uuid::Uuid::new_v4().to_string(),
            state: StoredState::Pending { unknown_after_ms },
        };
        let expected = encode_record(&record, &[])?;
        // Exactly one attempt. A failed acknowledgement may still mean the
        // persistent claim was stored, so the caller must not execute work.
        match budget
            .run(self.store.compare_exchange(
                key,
                None,
                Some(expected.clone()),
                EntryExpiry::Persistent,
            ))
            .await??
        {
            CompareExchange::Applied => Ok(ClaimOutcome::Claimed(IdempotencyClaim {
                key: key.clone(),
                expected,
                record,
            })),
            CompareExchange::Conflict(Some(current)) => self.classify(&current, &fingerprint),
            // An adapter cannot claim a definite occupied-key conflict without
            // the value observed at the same atomic decision point.
            CompareExchange::Conflict(None) => Err(IdempotencyError::InvalidRecord),
        }
    }

    pub async fn complete(
        &self,
        claim: IdempotencyClaim,
        response: ReplayResponse,
        budget: &OperationBudget,
    ) -> Result<(), IdempotencyError> {
        let response = self.capture_response(response.status, &response.headers, &response.body)?;
        let record = Record {
            state: completed_state(&response),
            ..claim.record
        };
        let value = encode_record(&record, &response.body)?;
        self.replace(
            &claim.key,
            claim.expected,
            Some(value),
            EntryExpiry::After(self.policy.replay_ttl),
            budget,
        )
        .await
    }

    /// Optional explicit transition when an owner observes an ambiguous result.
    /// If this write fails or its waiter is dropped, the persistent pending
    /// record still prevents execution by a later duplicate request.
    pub async fn mark_unknown(
        &self,
        claim: IdempotencyClaim,
        budget: &OperationBudget,
    ) -> Result<(), IdempotencyError> {
        let record = Record {
            state: StoredState::Unknown,
            ..claim.record
        };
        let value = encode_record(&record, &[])?;
        self.replace(
            &claim.key,
            claim.expected,
            Some(value),
            EntryExpiry::Persistent,
            budget,
        )
        .await
    }

    /// Administrative inspection only; protect it with application authorization.
    /// No administrative HTTP endpoint is installed by this module.
    pub async fn inspect(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
    ) -> Result<Option<IdempotencyInspection>, IdempotencyError> {
        let Some(current) = budget.run(self.store.get(key)).await?? else {
            return Ok(None);
        };
        let (record, _) = decode_record(&current, self.max_record_bytes())?;
        let state = inspection_state(&record.state)?;
        Ok(Some(IdempotencyInspection {
            fence: ReconciliationFence(record.fence),
            state,
        }))
    }

    /// Reconcile an abandoned/unknown operation using an inspected fence and
    /// authoritative application evidence. Releasing a claim requires proof
    /// that no effect occurred AND no old execution can still produce one.
    /// Completed entries are never released through this API.
    pub async fn reconcile(
        &self,
        key: &ScopedKey,
        fence: &ReconciliationFence,
        outcome: ReconciledOutcome,
        budget: &OperationBudget,
    ) -> Result<(), IdempotencyError> {
        let current = budget
            .run(self.store.get(key))
            .await??
            .ok_or(IdempotencyError::ClaimLost)?;
        let (mut record, _) = decode_record(&current, self.max_record_bytes())?;
        if record.fence != fence.0 {
            return Err(IdempotencyError::ClaimLost);
        }
        if inspection_state(&record.state)? != InspectionState::OutcomeUnknown {
            return Err(IdempotencyError::ReconciliationRequired);
        }
        match outcome {
            ReconciledOutcome::Completed(response) => {
                let response =
                    self.capture_response(response.status, &response.headers, &response.body)?;
                record.state = completed_state(&response);
                let value = encode_record(&record, &response.body)?;
                self.replace(
                    key,
                    current,
                    Some(value),
                    EntryExpiry::After(self.policy.replay_ttl),
                    budget,
                )
                .await
            }
            ReconciledOutcome::NoEffectAndExecutionStopped => {
                self.replace(key, current, None, EntryExpiry::Persistent, budget)
                    .await
            }
        }
    }

    async fn replace(
        &self,
        key: &ScopedKey,
        expected: CacheValue,
        replacement: Option<CacheValue>,
        expiry: EntryExpiry,
        budget: &OperationBudget,
    ) -> Result<(), IdempotencyError> {
        match budget
            .run(
                self.store
                    .compare_exchange(key, Some(expected), replacement, expiry),
            )
            .await??
        {
            CompareExchange::Applied => Ok(()),
            CompareExchange::Conflict(_) => Err(IdempotencyError::ClaimLost),
        }
    }

    fn max_record_bytes(&self) -> usize {
        self.policy.max_response_body_bytes + MAX_METADATA_BYTES + RECORD_MAGIC.len() + 4
    }

    fn classify(
        &self,
        bytes: &[u8],
        fingerprint: &RequestFingerprint,
    ) -> Result<ClaimOutcome, IdempotencyError> {
        let (record, body) = decode_record(bytes, self.max_record_bytes())?;
        if record.fingerprint != fingerprint.0 {
            return Err(IdempotencyError::FingerprintConflict);
        }
        match record.state {
            StoredState::Pending { unknown_after_ms } => {
                if now_ms()? >= unknown_after_ms {
                    Ok(ClaimOutcome::OutcomeUnknown)
                } else {
                    Ok(ClaimOutcome::InProgress)
                }
            }
            StoredState::Unknown => Ok(ClaimOutcome::OutcomeUnknown),
            StoredState::Completed { status, headers } => {
                let status =
                    StatusCode::from_u16(status).map_err(|_| IdempotencyError::InvalidRecord)?;
                let mut selected = HeaderMap::new();
                for (name, value) in headers {
                    let name = HeaderName::from_bytes(name.as_bytes())
                        .map_err(|_| IdempotencyError::InvalidRecord)?;
                    if !self.policy.replay_headers.contains(&name) {
                        return Err(IdempotencyError::InvalidRecord);
                    }
                    let value = HeaderValue::from_bytes(&value)
                        .map_err(|_| IdempotencyError::InvalidRecord)?;
                    selected.append(name, value);
                }
                self.capture_response(status, &selected, body)
                    .map(ClaimOutcome::Replay)
                    .map_err(|_| IdempotencyError::InvalidRecord)
            }
        }
    }
}

fn hash_part(digest: &mut Sha256, value: &[u8]) {
    digest.update((value.len() as u64).to_be_bytes());
    digest.update(value);
}

fn now_ms() -> Result<u64, IdempotencyError> {
    let value = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| IdempotencyError::Clock)?
        .as_millis();
    u64::try_from(value).map_err(|_| IdempotencyError::Clock)
}

fn inspection_state(state: &StoredState) -> Result<InspectionState, IdempotencyError> {
    Ok(match state {
        StoredState::Pending { unknown_after_ms } if now_ms()? < *unknown_after_ms => {
            InspectionState::InProgress
        }
        StoredState::Pending { .. } | StoredState::Unknown => InspectionState::OutcomeUnknown,
        StoredState::Completed { .. } => InspectionState::Completed,
    })
}

fn completed_state(response: &ReplayResponse) -> StoredState {
    StoredState::Completed {
        status: response.status.as_u16(),
        headers: response
            .headers
            .iter()
            .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
            .collect(),
    }
}

fn encode_record(record: &Record, body: &[u8]) -> Result<CacheValue, IdempotencyError> {
    let metadata = serde_json::to_vec(record).map_err(|_| IdempotencyError::InvalidRecord)?;
    if metadata.len() > MAX_METADATA_BYTES {
        return Err(IdempotencyError::ResponseTooLarge);
    }
    let mut result = Vec::with_capacity(RECORD_MAGIC.len() + 4 + metadata.len() + body.len());
    result.extend_from_slice(RECORD_MAGIC);
    result.extend_from_slice(&(metadata.len() as u32).to_be_bytes());
    result.extend_from_slice(&metadata);
    result.extend_from_slice(body);
    Ok(Arc::from(result))
}

fn decode_record(bytes: &[u8], maximum: usize) -> Result<(Record, &[u8]), IdempotencyError> {
    let prefix = RECORD_MAGIC.len() + 4;
    if bytes.len() < prefix || bytes.len() > maximum || &bytes[..RECORD_MAGIC.len()] != RECORD_MAGIC
    {
        return Err(IdempotencyError::InvalidRecord);
    }
    let size = u32::from_be_bytes(
        bytes[RECORD_MAGIC.len()..prefix]
            .try_into()
            .map_err(|_| IdempotencyError::InvalidRecord)?,
    ) as usize;
    if size > MAX_METADATA_BYTES || size > bytes.len() - prefix {
        return Err(IdempotencyError::InvalidRecord);
    }
    let record: Record = serde_json::from_slice(&bytes[prefix..prefix + size])
        .map_err(|_| IdempotencyError::InvalidRecord)?;
    if uuid::Uuid::parse_str(&record.fence).is_err() {
        return Err(IdempotencyError::InvalidRecord);
    }
    let body = &bytes[prefix + size..];
    if !matches!(&record.state, StoredState::Completed { .. }) && !body.is_empty() {
        return Err(IdempotencyError::InvalidRecord);
    }
    Ok((record, body))
}

fn hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}

fn forbidden_fingerprint_header(name: &HeaderName) -> bool {
    hop_by_hop(name)
        || matches!(
            name.as_str(),
            "authorization" | "cookie" | "idempotency-key" | "x-request-id"
        )
}

fn forbidden_replay_header(name: &HeaderName) -> bool {
    hop_by_hop(name)
        || matches!(
            name.as_str(),
            "authorization"
                | "www-authenticate"
                | "cookie"
                | "set-cookie"
                | "content-length"
                | "content-encoding"
                | "date"
                | "age"
                | "x-request-id"
                | "idempotency-replayed"
                | "cache-control"
        )
}
