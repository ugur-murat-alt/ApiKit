//! Provider-neutral contracts. Implementations are trusted infrastructure adapters.
use crate::core::{resilience::ResilienceError, OperationError};
use async_trait::async_trait;
pub use axum::body::Bytes;
use futures_util::Stream;
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fmt,
    pin::Pin,
    time::{Duration, SystemTime},
};

pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, StorageError>> + Send + 'static>>;

/// Categorical errors never contain credentials, object keys, provider bodies or URLs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum StorageError {
    #[error("invalid object storage configuration")]
    InvalidConfig,
    #[error("invalid object key")]
    InvalidKey,
    #[error("invalid object metadata")]
    InvalidMetadata,
    #[error("object storage access denied")]
    Denied,
    #[error("object storage identity expired")]
    Expired,
    #[error("object not found")]
    NotFound,
    #[error("object already exists")]
    AlreadyExists,
    #[error("object storage capacity exhausted")]
    Capacity,
    #[error("object storage closed")]
    Closed,
    #[error("object transfer exceeds configured size")]
    TooLarge,
    #[error("object stream chunk exceeds configured size")]
    ChunkTooLarge,
    #[error("object stream length does not match declared length")]
    LengthMismatch,
    #[error("object input stream failed")]
    Input,
    #[error("object storage unavailable")]
    Unavailable,
    #[error("object storage operation unsupported")]
    Unsupported,
    #[error("object storage response integrity failed")]
    Integrity,
    #[error("multipart cleanup remains pending")]
    CleanupFailed,
    #[error("object mutation outcome unknown; reconcile before retry")]
    OutcomeUnknown,
    #[error(transparent)]
    Operation(#[from] OperationError),
    #[error(transparent)]
    Resilience(#[from] ResilienceError),
}

#[derive(Clone, Serialize)]
#[non_exhaustive]
pub struct ObjectMetadata {
    /// Tenant-relative at the managed boundary; full provider key in adapters.
    pub key: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub etag: Option<String>,
    pub version: Option<String>,
    pub last_modified: Option<SystemTime>,
}

impl ObjectMetadata {
    pub fn new(key: impl Into<String>, size: u64) -> Self {
        Self {
            key: key.into(),
            size,
            content_type: None,
            etag: None,
            version: None,
            last_modified: None,
        }
    }
}

impl fmt::Debug for ObjectMetadata {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectMetadata")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug)]
pub struct UploadOptions {
    /// Required exact size, checked against actual stream bytes before completion.
    pub content_length: u64,
    pub content_type: Option<String>,
}

#[derive(Clone, Default, Serialize)]
#[non_exhaustive]
pub struct PutReceipt {
    pub etag: Option<String>,
    pub version: Option<String>,
}

impl fmt::Debug for PutReceipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PutReceipt { .. }")
    }
}

pub struct ObjectDownload {
    pub metadata: ObjectMetadata,
    pub body: ByteStream,
}

impl fmt::Debug for ObjectDownload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectDownload")
            .field("size", &self.metadata.size)
            .finish_non_exhaustive()
    }
}

pub struct AdapterPage {
    pub objects: Vec<ObjectMetadata>,
    pub next: Option<String>,
}

/// In-process opaque pagination state. A cursor cannot be reused for another scope.
#[derive(Clone)]
pub struct ListCursor {
    pub(super) prefix: String,
    pub(super) token: String,
}

impl fmt::Debug for ListCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ListCursor([REDACTED])")
    }
}

#[derive(Debug)]
pub struct ListPage {
    pub objects: Vec<ObjectMetadata>,
    pub next: Option<ListCursor>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresignMethod {
    Get,
    /// Exact signed length/type, never an unrestricted PUT capability.
    Put {
        content_length: u64,
        content_type: String,
    },
}

#[derive(Clone, Debug)]
pub struct PresignOptions {
    pub method: PresignMethod,
    pub expires_in: Duration,
}

/// Bearer capability: deliberately no Serialize or revealing Debug/Display.
pub struct PresignedRequest {
    url: String,
    method: PresignMethod,
    required_headers: BTreeMap<String, String>,
    expires_at: SystemTime,
}

impl PresignedRequest {
    /// Trusted adapter boundary; callers explicitly expose the capability with `url()`.
    pub fn new(
        url: String,
        method: PresignMethod,
        required_headers: BTreeMap<String, String>,
        expires_at: SystemTime,
    ) -> Self {
        Self {
            url,
            method,
            required_headers,
            expires_at,
        }
    }
    pub fn url(&self) -> &str {
        &self.url
    }
    pub fn method(&self) -> &PresignMethod {
        &self.method
    }
    pub fn required_headers(&self) -> &BTreeMap<String, String> {
        &self.required_headers
    }
    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }
}

impl fmt::Debug for PresignedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PresignedRequest([REDACTED])")
    }
}

/// No implicit retries, detached tasks or unbounded buffering. Adapter methods
/// execute inside the manager's operation budget; writes may have committed on
/// timeout or transport failure. Multipart IDs/part receipts must be <= 8 KiB.
/// Returned streams use chunks <= the configured native client's body chunk cap;
/// the manager rejects oversized chunks. The adapter owns native protocol logic.
#[async_trait]
pub trait ObjectStorageAdapter: Send + Sync + 'static {
    async fn put(
        &self,
        key: &str,
        body: Bytes,
        options: &UploadOptions,
    ) -> Result<PutReceipt, StorageError>;
    async fn get(&self, key: &str) -> Result<ObjectDownload, StorageError>;
    async fn head(&self, key: &str) -> Result<ObjectMetadata, StorageError>;
    async fn list(
        &self,
        prefix: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<AdapterPage, StorageError>;
    async fn delete(&self, key: &str) -> Result<(), StorageError>;
    async fn begin_multipart(
        &self,
        key: &str,
        options: &UploadOptions,
    ) -> Result<String, StorageError>;
    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        index: usize,
        body: Bytes,
    ) -> Result<String, StorageError>;
    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: Vec<String>,
    ) -> Result<PutReceipt, StorageError>;
    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StorageError>;
    async fn presign(
        &self,
        key: &str,
        options: &PresignOptions,
    ) -> Result<PresignedRequest, StorageError>;
}

impl From<StorageError> for crate::ApiError {
    fn from(error: StorageError) -> Self {
        use axum::http::StatusCode;
        let (status, code) = match error {
            StorageError::InvalidKey
            | StorageError::InvalidMetadata
            | StorageError::LengthMismatch
            | StorageError::Input => (StatusCode::BAD_REQUEST, "storage_invalid_input"),
            StorageError::Denied => (StatusCode::FORBIDDEN, "storage_denied"),
            StorageError::Expired => (StatusCode::UNAUTHORIZED, "storage_identity_expired"),
            StorageError::NotFound => (StatusCode::NOT_FOUND, "storage_not_found"),
            StorageError::AlreadyExists => (StatusCode::CONFLICT, "storage_conflict"),
            StorageError::TooLarge | StorageError::ChunkTooLarge => {
                (StatusCode::PAYLOAD_TOO_LARGE, "storage_size_limit")
            }
            StorageError::Operation(OperationError::Deadline) => {
                (StatusCode::GATEWAY_TIMEOUT, "storage_deadline")
            }
            StorageError::Capacity => (StatusCode::SERVICE_UNAVAILABLE, "storage_capacity"),
            StorageError::Closed | StorageError::Operation(OperationError::Cancelled) => {
                (StatusCode::SERVICE_UNAVAILABLE, "storage_cancelled")
            }
            StorageError::OutcomeUnknown => (StatusCode::BAD_GATEWAY, "storage_outcome_unknown"),
            StorageError::CleanupFailed => (StatusCode::BAD_GATEWAY, "storage_cleanup_pending"),
            StorageError::Resilience(error) => return error.into(),
            StorageError::InvalidConfig | StorageError::Unsupported => {
                (StatusCode::INTERNAL_SERVER_ERROR, "storage_configuration")
            }
            StorageError::Unavailable | StorageError::Integrity => {
                (StatusCode::BAD_GATEWAY, "storage_failed")
            }
        };
        Self::new(status, code, error.to_string())
    }
}
