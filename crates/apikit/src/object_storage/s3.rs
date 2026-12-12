//! S3-compatible storage using Apache OpenDAL and its native reqwest transport.
//!
//! Credentials resolve at resource startup. Configuration never reads ambient
//! AWS credentials, starts a background task, creates buckets, or probes a service.
//! Applications must configure the bucket's incomplete-multipart lifecycle rule
//! for response loss, process death, or cleanup that cannot reach the service.

use super::{
    AdapterPage, Bytes, ObjectDownload, ObjectMetadata, ObjectStorage, ObjectStorageAdapter,
    PresignMethod, PresignOptions, PresignedRequest, PutReceipt, StorageError, StoragePolicy,
    UploadOptions,
};
use crate::core::{
    metrics::OperationMetrics,
    resilience::ResilienceManager,
    secrets::{resolve_secret, SecretProvider, SecretRef},
    CancellationToken, OperationContext, Registry, Resource, ResourceError,
};
use async_trait::async_trait;
use futures_util::StreamExt;
use opendal_core::{
    ErrorKind, Executor, HttpTransporter, Metadata, OperationContext as NativeContext, Operator,
    Writer,
};
use opendal_http_transport_reqwest::ReqwestTransport;
use opendal_service_s3::S3;
use reqsign_aws_v4::{Credential, StaticCredentialProvider};
use reqsign_core::{Context as CredentialContext, ProvideCredential, ProvideCredentialChain};
use reqwest013::{header::HeaderValue, Url};
use std::{
    collections::BTreeMap,
    fmt,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::time::Instant;

/// Explicit bucket/region and native-client limits. HTTPS is required by default.
/// Endpoint and bucket details are deliberately omitted from diagnostic output.
#[derive(Clone)]
pub struct S3Config {
    bucket: String,
    region: String,
    endpoint: Option<String>,
    allow_http_loopback: bool,
    virtual_hosted_style: bool,
    connect_timeout: Duration,
    request_timeout: Duration,
    shutdown_timeout: Duration,
}

impl S3Config {
    pub fn new(bucket: impl Into<String>, region: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            region: region.into(),
            endpoint: None,
            allow_http_loopback: false,
            virtual_hosted_style: false,
            connect_timeout: Duration::from_secs(3),
            request_timeout: Duration::from_secs(30),
            shutdown_timeout: Duration::from_secs(5),
        }
    }

    /// A trusted operator-supplied service origin, never a request-supplied URL.
    /// Userinfo, query, fragment and path prefixes are rejected before secret I/O.
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    /// Permit HTTP only for an explicitly configured numeric loopback address.
    /// This does not permit DNS names, private networks, or invalid TLS certificates.
    pub fn allow_http_loopback_test(mut self) -> Self {
        self.allow_http_loopback = true;
        self
    }

    pub fn with_virtual_hosted_style(mut self, enabled: bool) -> Self {
        self.virtual_hosted_style = enabled;
        self
    }

    pub fn with_timeouts(
        mut self,
        connect: Duration,
        request: Duration,
        shutdown: Duration,
    ) -> Self {
        self.connect_timeout = connect;
        self.request_timeout = request;
        self.shutdown_timeout = shutdown;
        self
    }

    fn validate(&self) -> Result<(), StorageError> {
        let valid_bucket = (3..=63).contains(&self.bucket.len())
            && self
                .bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
            && self.bucket.as_bytes()[0].is_ascii_alphanumeric()
            && self.bucket.as_bytes()[self.bucket.len() - 1].is_ascii_alphanumeric()
            && !self.bucket.contains("..")
            && !self.bucket.contains(".-")
            && !self.bucket.contains("-.")
            // The adapter's stateless key pagination requires the ordering of
            // general-purpose S3 buckets, not S3 Express directory buckets.
            && !self.bucket.ends_with("--x-s3")
            && self.bucket.parse::<IpAddr>().is_err();
        if !valid_bucket
            || (self.virtual_hosted_style && self.bucket.contains('.'))
            || self.region.is_empty()
            || self.region.len() > 128
            || !self
                .region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || self.connect_timeout.is_zero()
            || self.request_timeout.is_zero()
            || self.shutdown_timeout.is_zero()
            || self.connect_timeout > self.request_timeout
            || self.request_timeout > Duration::from_secs(3600)
            || self.shutdown_timeout > Duration::from_secs(300)
        {
            return Err(StorageError::InvalidConfig);
        }
        if let Some(endpoint) = &self.endpoint {
            if endpoint.len() > 2048
                || endpoint.bytes().any(|b| b.is_ascii_control())
                || endpoint.contains('\\')
                || endpoint.trim() != endpoint
            {
                return Err(StorageError::InvalidConfig);
            }
            // URL parsers normalize dot segments. Reject raw path prefixes
            // before that normalization can hide an ambiguous service origin.
            let authority = endpoint
                .split_once("://")
                .ok_or(StorageError::InvalidConfig)?
                .1;
            if authority
                .split_once('/')
                .is_some_and(|(_, suffix)| !suffix.is_empty())
            {
                return Err(StorageError::InvalidConfig);
            }
            let url = Url::parse(endpoint).map_err(|_| StorageError::InvalidConfig)?;
            if url.host_str().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || !matches!(url.path(), "" | "/")
            {
                return Err(StorageError::InvalidConfig);
            }
            let loopback = url
                .host_str()
                .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                .is_some_and(|address| address.is_loopback());
            if url.scheme() != "https"
                && !(url.scheme() == "http" && self.allow_http_loopback && loopback)
            {
                return Err(StorageError::InvalidConfig);
            }
            // A numeric loopback endpoint cannot resolve bucket.host virtual names.
            if url.scheme() == "http" && self.virtual_hosted_style {
                return Err(StorageError::InvalidConfig);
            }
        }
        Ok(())
    }
}

impl fmt::Debug for S3Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Config")
            .field("endpoint", &"[REDACTED]")
            .field("connect_timeout", &self.connect_timeout)
            .field("request_timeout", &self.request_timeout)
            .field("shutdown_timeout", &self.shutdown_timeout)
            .finish_non_exhaustive()
    }
}

/// References into the application's existing SecretProvider. No plaintext
/// credentials are stored here and no ambient AWS credential chain is enabled.
#[derive(Clone)]
pub struct S3Credentials {
    access_key: SecretRef,
    secret_key: SecretRef,
    session_token: Option<SecretRef>,
}

impl S3Credentials {
    pub fn new(access_key: SecretRef, secret_key: SecretRef) -> Self {
        Self {
            access_key,
            secret_key,
            session_token: None,
        }
    }

    pub fn with_session_token(mut self, reference: SecretRef) -> Self {
        self.session_token = Some(reference);
        self
    }
}

impl fmt::Debug for S3Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("S3Credentials([REDACTED])")
    }
}

/// One Resource Lifecycle owner for the configured S3 adapter and managed handle.
/// Startup constructs a client without remote mutations; default health is
/// explicitly unprobed. Credential rotation requires a new resource lifetime.
pub struct S3Resource {
    config: S3Config,
    credentials: S3Credentials,
    provider: Arc<dyn SecretProvider>,
    policy: StoragePolicy,
    metrics: Option<OperationMetrics>,
    resilience: Option<(Arc<ResilienceManager>, String)>,
}

impl S3Resource {
    pub fn new(
        config: S3Config,
        credentials: S3Credentials,
        provider: Arc<dyn SecretProvider>,
        policy: StoragePolicy,
    ) -> Self {
        Self {
            config,
            credentials,
            provider,
            policy,
            metrics: None,
            resilience: None,
        }
    }

    pub fn with_metrics(mut self, metrics: OperationMetrics) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// The application must also declare the ResilienceResource dependency on
    /// this resource's ResourceSpec so the shared graph preserves stop ordering.
    pub fn with_resilience(
        mut self,
        manager: Arc<ResilienceManager>,
        dependency: impl Into<String>,
    ) -> Self {
        self.resilience = Some((manager, dependency.into()));
        self
    }
}

#[async_trait]
impl Resource for S3Resource {
    type Handle = ObjectStorage;

    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        self.config.validate().map_err(|_| ResourceError)?;
        let context = OperationContext::new(
            Instant::now() + self.config.request_timeout,
            CancellationToken::new(),
        );
        self.start_with_context(registry, &context).await
    }

    async fn start_with_context(
        &self,
        _: &Registry,
        context: &OperationContext,
    ) -> Result<Self::Handle, ResourceError> {
        self.config.validate().map_err(|_| ResourceError)?;
        self.policy.validate().map_err(|_| ResourceError)?;
        context.check().map_err(|_| ResourceError)?;
        let adapter = S3Adapter::connect(
            &self.config,
            &self.credentials,
            self.provider.as_ref(),
            context,
            &self.policy,
        )
        .await
        .map_err(|_| ResourceError)?;
        let mut handle = ObjectStorage::new(Arc::new(adapter), self.policy.clone())
            .map_err(|_| ResourceError)?;
        if let Some(metrics) = &self.metrics {
            handle = handle
                .with_metrics(metrics.clone())
                .map_err(|_| ResourceError)?;
        }
        if let Some((manager, dependency)) = &self.resilience {
            handle = handle
                .with_resilience(manager.clone(), dependency.clone())
                .map_err(|_| ResourceError)?;
        }
        context.check().map_err(|_| ResourceError)?;
        Ok(handle)
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        let context = OperationContext::new(
            Instant::now() + self.config.shutdown_timeout,
            CancellationToken::new(),
        );
        handle.shutdown(&context).await.map_err(|_| ResourceError)
    }
}

// The upstream credential chain logs each provider's Debug. Keep native static
// credential resolution while ensuring those diagnostics cannot contain keys.
struct NativeCredentials(StaticCredentialProvider);

impl fmt::Debug for NativeCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NativeCredentials([REDACTED])")
    }
}

impl ProvideCredential for NativeCredentials {
    type Credential = Credential;

    async fn provide_credential(
        &self,
        context: &CredentialContext,
    ) -> reqsign_core::Result<Option<Credential>> {
        self.0.provide_credential(context).await
    }
}

// OpenDAL owns native S3 upload IDs, signing, HTTP and part receipts. This
// bounded table only retains its writers under opaque local handles. The
// ObjectStorage journal owns lifecycle and memory permits until close/abort.
struct NativeUpload {
    key: String,
    writer: Writer,
    next_index: usize,
    content_length: u64,
    accepted_bytes: u64,
}

struct S3Adapter {
    store: Operator,
    max_chunk_bytes: usize,
    part_size: usize,
    max_pending_uploads: usize,
    uploads: Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<NativeUpload>>>>,
}

impl S3Adapter {
    async fn connect(
        config: &S3Config,
        credentials: &S3Credentials,
        provider: &dyn SecretProvider,
        context: &OperationContext,
        policy: &StoragePolicy,
    ) -> Result<Self, StorageError> {
        config.validate()?;
        policy.validate()?;
        let access = resolve_secret(provider, &credentials.access_key, context)
            .await
            .map_err(|_| StorageError::Denied)?;
        let secret = resolve_secret(provider, &credentials.secret_key, context)
            .await
            .map_err(|_| StorageError::Denied)?;
        let token = match &credentials.session_token {
            Some(reference) => Some(
                resolve_secret(provider, reference, context)
                    .await
                    .map_err(|_| StorageError::Denied)?,
            ),
            None => None,
        };
        context.check()?;

        // Respect rustls's native process-default selection, as the existing
        // Redis adapter does. Applications compiling multiple/custom providers
        // must install their chosen provider before startup.
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let client = reqwest013::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(!config.allow_http_loopback)
            .redirect(reqwest013::redirect::Policy::none())
            .retry(reqwest013::retry::never())
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .no_zstd()
            .no_deflate()
            .http1_only()
            .pool_max_idle_per_host(0)
            .connect_timeout(config.connect_timeout)
            .timeout(config.request_timeout)
            .build()
            .map_err(|_| StorageError::InvalidConfig)?;
        let mut static_credentials =
            StaticCredentialProvider::new(access.expose(), secret.expose());
        if let Some(token) = &token {
            static_credentials = static_credentials.with_session_token(token.expose());
        }
        let mut builder = S3::default()
            .bucket(&config.bucket)
            .region(&config.region)
            .disable_config_load()
            .disable_ec2_metadata()
            .credential_provider_chain(
                ProvideCredentialChain::new().push(NativeCredentials(static_credentials)),
            );
        if config.virtual_hosted_style {
            builder = builder.enable_virtual_host_style();
        }
        if let Some(endpoint) = &config.endpoint {
            builder = builder.endpoint(endpoint);
        }
        // No RetryLayer, default transport registration or Tokio executor is
        // installed. Native concurrent(1) operations run in their caller.
        let native_context = NativeContext::from_parts(
            HttpTransporter::new(ReqwestTransport::new(client)),
            Executor::default(),
        );
        let store = Operator::new(builder)
            .map_err(|_| StorageError::InvalidConfig)?
            .with_context(native_context);
        context.check()?;
        Ok(Self {
            store,
            max_chunk_bytes: policy.max_chunk_bytes,
            part_size: policy.part_size,
            max_pending_uploads: policy.max_pending_uploads,
            uploads: Mutex::new(BTreeMap::new()),
        })
    }

    fn upload(
        &self,
        upload_id: &str,
    ) -> Result<Arc<tokio::sync::Mutex<NativeUpload>>, StorageError> {
        self.uploads
            .lock()
            .map_err(|_| StorageError::Closed)?
            .get(upload_id)
            .cloned()
            .ok_or(StorageError::NotFound)
    }

    fn forget_upload(&self, upload_id: &str) -> Result<(), StorageError> {
        self.uploads
            .lock()
            .map_err(|_| StorageError::Closed)?
            .remove(upload_id);
        Ok(())
    }
}

fn content_type(options: &UploadOptions) -> Result<Option<&str>, StorageError> {
    if let Some(content_type) = &options.content_type {
        if content_type.is_empty() || content_type.len() > 1024 {
            return Err(StorageError::InvalidMetadata);
        }
        HeaderValue::from_str(content_type).map_err(|_| StorageError::InvalidMetadata)?;
    }
    Ok(options.content_type.as_deref())
}

fn metadata(key: &str, meta: &Metadata) -> ObjectMetadata {
    ObjectMetadata {
        key: key.to_owned(),
        size: meta.content_length(),
        content_type: meta.content_type().map(str::to_owned),
        etag: meta.etag().map(str::to_owned),
        version: meta.version().map(str::to_owned),
        last_modified: meta.last_modified().map(Into::into),
    }
}

fn receipt(result: Metadata) -> PutReceipt {
    PutReceipt {
        etag: result.etag().map(str::to_owned),
        version: result.version().map(str::to_owned),
    }
}

// Native error payloads can include endpoints, keys, headers or service bodies.
// Keep only stable categories; do not retain sources in Debug/Display or tracing.
fn read_error(error: opendal_core::Error) -> StorageError {
    match error.kind() {
        ErrorKind::NotFound => StorageError::NotFound,
        ErrorKind::AlreadyExists => StorageError::AlreadyExists,
        ErrorKind::PermissionDenied => StorageError::Denied,
        ErrorKind::ConfigInvalid => StorageError::InvalidConfig,
        ErrorKind::IsADirectory | ErrorKind::NotADirectory => StorageError::InvalidKey,
        ErrorKind::Unsupported => StorageError::Unsupported,
        ErrorKind::ConditionNotMatch | ErrorKind::RangeNotSatisfied => StorageError::Integrity,
        ErrorKind::RateLimited => StorageError::Capacity,
        _ => StorageError::Unavailable,
    }
}

fn write_error(error: opendal_core::Error) -> StorageError {
    match read_error(error) {
        StorageError::Unavailable => StorageError::OutcomeUnknown,
        error => error,
    }
}

#[async_trait]
impl ObjectStorageAdapter for S3Adapter {
    async fn put(
        &self,
        key: &str,
        body: Bytes,
        options: &UploadOptions,
    ) -> Result<PutReceipt, StorageError> {
        if body.len() as u64 != options.content_length {
            return Err(StorageError::LengthMismatch);
        }
        if body.len() > self.part_size {
            return Err(StorageError::TooLarge);
        }
        let mut write = self.store.write_with(key, body).concurrent(1);
        if let Some(content_type) = content_type(options)? {
            write = write.content_type(content_type);
        }
        write.await.map(receipt).map_err(write_error)
    }

    async fn get(&self, key: &str) -> Result<ObjectDownload, StorageError> {
        let reader = self
            .store
            .reader_with(key)
            .concurrent(1)
            .await
            .map_err(read_error)?;
        // Leaving the native read chunk unset preserves a single HTTP GET;
        // metadata belongs to this same open response, without a separate HEAD.
        let mut source = reader.into_bytes_stream(..).await.map_err(read_error)?;
        let metadata = metadata(key, &source.metadata().await.map_err(read_error)?);
        let max_chunk_bytes = self.max_chunk_bytes;
        // Split the current native HTTP chunk by shared Bytes views. No full
        // object aggregation, producer task or read-ahead queue is introduced.
        let body = futures_util::stream::unfold(
            (source, Bytes::new()),
            move |(mut source, mut remainder)| async move {
                while remainder.is_empty() {
                    match source.next().await {
                        Some(Ok(chunk)) => remainder = chunk,
                        Some(Err(_)) => {
                            return Some((Err(StorageError::Unavailable), (source, remainder)))
                        }
                        None => return None,
                    }
                }
                let chunk = remainder.split_to(remainder.len().min(max_chunk_bytes));
                Some((Ok(chunk), (source, remainder)))
            },
        )
        .boxed();
        Ok(ObjectDownload { metadata, body })
    }

    async fn head(&self, key: &str) -> Result<ObjectMetadata, StorageError> {
        self.store
            .stat(key)
            .await
            .map(|meta| metadata(key, &meta))
            .map_err(read_error)
    }

    async fn list(
        &self,
        prefix: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<AdapterPage, StorageError> {
        if !(1..=1000).contains(&limit)
            || cursor.is_some_and(|cursor| cursor.len() > 8192 || !cursor.starts_with(prefix))
        {
            return Err(StorageError::InvalidConfig);
        }
        // Native start_after is a stateless key offset. The manager binds this
        // cursor to its tenant/prefix, and native limit bounds each service page.
        let mut listing = self.store.lister_with(prefix).recursive(true).limit(limit);
        if let Some(cursor) = cursor {
            listing = listing.start_after(cursor);
        }
        let mut source = listing.await.map_err(read_error)?;
        let mut objects = Vec::with_capacity(limit);
        while objects.len() < limit {
            let Some(entry) = source.next().await.transpose().map_err(read_error)? else {
                break;
            };
            if !entry.path().starts_with(prefix)
                || entry.path().len() > 1024
                || cursor.is_some_and(|cursor| entry.path() <= cursor)
                || objects
                    .last()
                    .is_some_and(|last: &ObjectMetadata| entry.path() <= last.key.as_str())
            {
                return Err(StorageError::Integrity);
            }
            objects.push(metadata(entry.path(), entry.metadata()));
        }
        // A full page may be followed by an empty final page. Avoid requesting
        // or retaining one extra native page just to determine whether it exists.
        let next = (objects.len() == limit)
            .then(|| objects.last().map(|object| object.key.clone()))
            .flatten();
        Ok(AdapterPage { objects, next })
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.store.delete(key).await.map_err(write_error)
    }

    async fn begin_multipart(
        &self,
        key: &str,
        options: &UploadOptions,
    ) -> Result<String, StorageError> {
        // No exact native chunk setting: the manager supplies bounded parts and
        // reserves both its own current part and the native writer's last part.
        let mut writer = self.store.writer_with(key).concurrent(1);
        if let Some(content_type) = content_type(options)? {
            writer = writer.content_type(content_type);
        }
        let writer = writer.await.map_err(write_error)?;
        let mut uploads = self.uploads.lock().map_err(|_| StorageError::Closed)?;
        if uploads.len() >= self.max_pending_uploads {
            return Err(StorageError::Capacity);
        }
        let upload_id = uuid::Uuid::new_v4().to_string();
        if uploads.contains_key(&upload_id) {
            return Err(StorageError::Capacity);
        }
        uploads.insert(
            upload_id.clone(),
            Arc::new(tokio::sync::Mutex::new(NativeUpload {
                key: key.to_owned(),
                writer,
                next_index: 0,
                content_length: options.content_length,
                accepted_bytes: 0,
            })),
        );
        Ok(upload_id)
    }

    async fn upload_part(
        &self,
        key: &str,
        upload_id: &str,
        index: usize,
        body: Bytes,
    ) -> Result<String, StorageError> {
        if index >= 10_000 || body.is_empty() || body.len() > self.part_size {
            return Err(StorageError::TooLarge);
        }
        let upload = self.upload(upload_id)?;
        let mut upload = upload.lock().await;
        if upload.key != key || upload.next_index != index {
            return Err(StorageError::Integrity);
        }
        let accepted = upload
            .accepted_bytes
            .checked_add(body.len() as u64)
            .filter(|accepted| *accepted <= upload.content_length)
            .ok_or(StorageError::LengthMismatch)?;
        if body.len() != self.part_size && accepted != upload.content_length {
            return Err(StorageError::LengthMismatch);
        }
        upload.writer.write(body).await.map_err(write_error)?;
        upload.accepted_bytes = accepted;
        upload.next_index += 1;
        // This is an opaque, ordered local acceptance receipt. OpenDAL retains
        // actual service ETags and may defer this part until the next write/close.
        Ok(index.to_string())
    }

    async fn complete_multipart(
        &self,
        key: &str,
        upload_id: &str,
        parts: Vec<String>,
    ) -> Result<PutReceipt, StorageError> {
        let upload = self.upload(upload_id)?;
        let mut upload = upload.lock().await;
        if upload.key != key
            || parts.len() != upload.next_index
            || parts.is_empty()
            || parts.len() > 10_000
            || parts.iter().enumerate().any(|(index, part)| {
                part.len() > 4
                    || !part.bytes().all(|byte| byte.is_ascii_digit())
                    || (part.len() > 1 && part.starts_with('0'))
                    || part.parse::<usize>().ok() != Some(index)
            })
        {
            return Err(StorageError::Integrity);
        }
        if upload.accepted_bytes != upload.content_length {
            return Err(StorageError::LengthMismatch);
        }
        let result = upload.writer.close().await.map_err(write_error)?;
        self.forget_upload(upload_id)?;
        Ok(receipt(result))
    }

    async fn abort_multipart(&self, key: &str, upload_id: &str) -> Result<(), StorageError> {
        let upload = match self.upload(upload_id) {
            Ok(upload) => upload,
            Err(StorageError::NotFound) => return Ok(()),
            Err(error) => return Err(error),
        };
        let mut upload = upload.lock().await;
        if upload.key != key {
            return Err(StorageError::Integrity);
        }
        match upload.writer.abort().await {
            Ok(()) => self.forget_upload(upload_id),
            Err(error) if error.kind() == ErrorKind::NotFound => self.forget_upload(upload_id),
            Err(error) => Err(write_error(error)),
        }
    }

    async fn presign(
        &self,
        key: &str,
        options: &PresignOptions,
    ) -> Result<PresignedRequest, StorageError> {
        // Direct uploads bypass the manager's byte accounting and cancellation.
        // This first adapter exposes GET capabilities only; callers use managed
        // uploads until an exact-size native upload policy is supported.
        if !matches!(options.method, PresignMethod::Get) {
            return Err(StorageError::Unsupported);
        }
        let expires_at = SystemTime::now()
            .checked_add(options.expires_in)
            .ok_or(StorageError::InvalidConfig)?;
        let request = self
            .store
            .presign_read(key, options.expires_in)
            .await
            .map_err(read_error)?;
        let mut headers = BTreeMap::new();
        for (name, value) in request.header() {
            let value = value.to_str().map_err(|_| StorageError::Integrity)?;
            if value.len() > 8192 || headers.len() >= 16 {
                return Err(StorageError::Integrity);
            }
            headers.insert(name.as_str().to_owned(), value.to_owned());
        }
        Ok(PresignedRequest::new(
            request.uri().to_string(),
            options.method.clone(),
            headers,
            expires_at,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::secrets::{SecretError, SecretValue};

    struct TestSecrets;

    #[async_trait]
    impl SecretProvider for TestSecrets {
        async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
            match reference.key() {
                "access" => SecretValue::new("synthetic-access".into()),
                "secret" => SecretValue::new("synthetic-secret".into()),
                _ => Err(SecretError::Missing),
            }
        }
    }

    fn credentials() -> S3Credentials {
        S3Credentials::new(
            SecretRef::parse("test:access").unwrap(),
            SecretRef::parse("test:secret").unwrap(),
        )
    }

    #[test]
    fn configuration_is_https_or_explicit_numeric_loopback_only() {
        for endpoint in [
            "http://storage.example.test",
            "http://127.0.0.1:9000",
            "https://user:password@storage.example.test",
            "https://storage.example.test/bucket",
            "https://storage.example.test/bucket/../",
            "https://storage.example.test?token=value",
            "https://storage.example.test#fragment",
            "file:///storage",
        ] {
            assert!(S3Config::new("bucket", "us-east-1")
                .with_endpoint(endpoint)
                .validate()
                .is_err());
        }
        for endpoint in ["http://127.0.0.1:9000", "http://[::1]:9000"] {
            assert!(S3Config::new("bucket", "us-east-1")
                .with_endpoint(endpoint)
                .allow_http_loopback_test()
                .validate()
                .is_ok());
        }
        for endpoint in ["http://localhost:9000", "http://10.0.0.1:9000"] {
            assert!(S3Config::new("bucket", "us-east-1")
                .with_endpoint(endpoint)
                .allow_http_loopback_test()
                .validate()
                .is_err());
        }
        assert!(S3Config::new("bucket", "us-east-1").validate().is_ok());
        assert!(S3Config::new("directory--zone--x-s3", "us-east-1")
            .validate()
            .is_err());
        assert!(S3Config::new("dotted.bucket", "us-east-1")
            .with_virtual_hosted_style(true)
            .validate()
            .is_err());
        assert!(S3Config::new("bucket", "us-east-1")
            .with_endpoint("https://storage.example.test")
            .validate()
            .is_ok());
    }

    #[test]
    fn native_errors_and_config_diagnostics_do_not_retain_sensitive_text() {
        let sensitive = "credential-and-object-secret";
        let error = read_error(opendal_core::Error::new(ErrorKind::NotFound, sensitive));
        assert!(!format!("{error:?} {error}").contains(sensitive));
        let config = S3Config::new(sensitive, sensitive).with_endpoint(sensitive);
        assert!(!format!("{config:?}").contains(sensitive));
        let credentials = NativeCredentials(
            StaticCredentialProvider::new(sensitive, sensitive).with_session_token(sensitive),
        );
        assert!(!format!("{credentials:?}").contains(sensitive));
    }

    #[tokio::test]
    async fn native_presigning_allows_get_and_rejects_unbounded_put_without_remote_io() {
        let context = OperationContext::new(
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        );
        let adapter = S3Adapter::connect(
            &S3Config::new("bucket", "us-east-1")
                .with_endpoint("https://unreachable-storage.invalid"),
            &credentials(),
            &TestSecrets,
            &context,
            &StoragePolicy::default(),
        )
        .await
        .unwrap();
        let request = adapter
            .presign(
                "tenants/test/document",
                &PresignOptions {
                    method: PresignMethod::Get,
                    expires_in: Duration::from_secs(60),
                },
            )
            .await
            .unwrap();
        let url = Url::parse(request.url()).unwrap();
        let headers = url
            .query_pairs()
            .find(|(name, _)| name.eq_ignore_ascii_case("x-amz-signedheaders"))
            .unwrap()
            .1;
        assert!(headers.split(';').any(|name| name == "host"));
        assert!(request.required_headers().is_empty());
        assert!(!format!("{request:?}").contains("synthetic"));
        assert!(!format!("{request:?}").contains("x-amz"));
        assert!(matches!(
            adapter
                .presign(
                    "tenants/test/document",
                    &PresignOptions {
                        method: PresignMethod::Put {
                            content_length: 17,
                            content_type: "application/octet-stream".into(),
                        },
                        expires_in: Duration::from_secs(60),
                    },
                )
                .await,
            Err(StorageError::Unsupported)
        ));
    }

    #[tokio::test]
    async fn invalid_configuration_is_rejected_before_secret_resolution() {
        struct UnreachableProvider;
        #[async_trait]
        impl SecretProvider for UnreachableProvider {
            async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
                panic!("configuration validation must precede provider I/O")
            }
        }
        let context = OperationContext::new(
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        );
        assert!(S3Adapter::connect(
            &S3Config::new("bucket", "us-east-1").with_endpoint("http://storage.invalid"),
            &credentials(),
            &UnreachableProvider,
            &context,
            &StoragePolicy::default(),
        )
        .await
        .is_err());
        assert!(S3Adapter::connect(
            &S3Config::new("bucket", "us-east-1"),
            &credentials(),
            &UnreachableProvider,
            &context,
            &StoragePolicy {
                max_pending_uploads: 0,
                ..StoragePolicy::default()
            },
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn native_writers_are_bounded_and_preserve_scope_until_abort() {
        let context = OperationContext::new(
            Instant::now() + Duration::from_secs(5),
            CancellationToken::new(),
        );
        let policy = StoragePolicy {
            max_pending_uploads: 1,
            ..StoragePolicy::default()
        };
        let adapter = S3Adapter::connect(
            &S3Config::new("bucket", "us-east-1")
                .with_endpoint("https://unreachable-storage.invalid"),
            &credentials(),
            &TestSecrets,
            &context,
            &policy,
        )
        .await
        .unwrap();
        let key = "tenants/test/document";
        let options = UploadOptions {
            content_length: 2 * policy.part_size as u64,
            content_type: None,
        };
        let id = adapter.begin_multipart(key, &options).await.unwrap();
        assert_eq!(
            adapter.begin_multipart(key, &options).await.unwrap_err(),
            StorageError::Capacity
        );
        assert_eq!(
            adapter.abort_multipart("tenants/other/document", &id).await,
            Err(StorageError::Integrity)
        );
        assert_eq!(
            adapter
                .upload_part(key, &id, 0, Bytes::from(vec![7; policy.part_size]))
                .await
                .unwrap(),
            "0"
        );
        assert!(matches!(
            adapter
                .complete_multipart(key, &id, vec!["00".into()])
                .await,
            Err(StorageError::Integrity)
        ));
        assert!(matches!(
            adapter.complete_multipart(key, &id, vec!["0".into()]).await,
            Err(StorageError::LengthMismatch)
        ));
        // One native part is still cached locally: no HTTP request is needed
        // before a second part or close, and abort releases this retained state.
        adapter.abort_multipart(key, &id).await.unwrap();
        adapter.abort_multipart(key, &id).await.unwrap();
        let next = adapter.begin_multipart(key, &options).await.unwrap();
        adapter.abort_multipart(key, &next).await.unwrap();
        assert!(adapter.uploads.lock().unwrap().is_empty());
    }
}
