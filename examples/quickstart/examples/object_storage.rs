//! Tenant-scoped file management over the optional native S3 adapter.
//! See docs/OBJECT-STORAGE.md. Factory construction performs no remote I/O.
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalContext,
        PrincipalId, SubjectId, TenantId,
    },
    axum::{
        body::Body,
        extract::{Path, Request, State},
        http::{header, HeaderValue, StatusCode, Uri},
        response::{IntoResponse, Response},
        Extension, Json,
    },
    core::{metrics::OperationKind, ResourceKey},
    metrics::Metrics,
    object_storage::{
        s3::{S3Config, S3Credentials, S3Resource},
        ByteStream, Bytes, ObjectStorage, PresignMethod, PresignOptions, StorageError,
        StoragePolicy, UploadOptions,
    },
    secrets::{EnvironmentSecretProvider, SecretRef},
    Access, Api, ApiError, ApiResult, AppState, Config, Contract, Endpoint, HeaderSpec,
    HeaderValueError, HttpMethod, RequestCancellation, RequestContext, RequestHeader, RoutePolicy,
};
use apikit_cli::{FixtureStep, HeaderSource, RequestSpec, TestFixture, TestSuite};
use futures_util::{stream, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    net::IpAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const FILES: ResourceKey<ObjectStorage> = ResourceKey::new("files");
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_UPLOAD_CHUNK_BYTES: usize = 256 * 1024;
const FIXTURE_CONTENT: &str = r#"{"message":"streamed-object"}"#;
static NEXT_SCOPE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
struct ObjectSize(u64);

impl HeaderSpec for ObjectSize {
    const NAME: &'static str = "x-object-size";
    const MAX_BYTES: usize = 10;

    fn schema() -> Value {
        json!({"type": "string", "pattern": "^[0-9]{1,10}$"})
    }

    fn parse(value: &str) -> Result<Self, HeaderValueError> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(HeaderValueError);
        }
        let bytes = value.parse::<u64>().map_err(|_| HeaderValueError)?;
        if bytes > MAX_FILE_BYTES {
            return Err(HeaderValueError);
        }
        Ok(Self(bytes))
    }
}

struct Settings {
    bucket: String,
    region: String,
    endpoint: Option<String>,
    namespace: String,
    tenant: TenantId,
    session_token: bool,
    isolated: bool,
}

impl Settings {
    fn from_environment() -> Result<Self, ()> {
        let bucket = std::env::var("APIKIT_S3_BUCKET").unwrap_or_default();
        let endpoint = std::env::var("APIKIT_S3_ENDPOINT").ok();
        let isolated = std::env::var("APIKIT_OBJECT_TEST").as_deref() == Ok("1");
        if isolated {
            let uri = endpoint
                .as_deref()
                .ok_or(())?
                .parse::<Uri>()
                .map_err(|_| ())?;
            let loopback = uri
                .host()
                .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
                .is_some_and(|address| address.is_loopback());
            if uri.scheme_str() != Some("http") || !loopback || !bucket.starts_with("apikit-test-")
            {
                return Err(());
            }
        }
        Ok(Self {
            bucket,
            region: std::env::var("APIKIT_S3_REGION").unwrap_or_else(|_| "us-east-1".into()),
            endpoint,
            namespace: std::env::var("APIKIT_OBJECT_NAMESPACE").unwrap_or_else(|_| "files".into()),
            tenant: TenantId::new(
                std::env::var("APIKIT_OBJECT_TENANT").unwrap_or_else(|_| "example-tenant".into()),
            )
            .map_err(|_| ())?,
            session_token: std::env::var_os("APIKIT_S3_SESSION_TOKEN").is_some(),
            isolated,
        })
    }

    fn namespace(&self) -> String {
        if !self.isolated {
            return self.namespace.clone();
        }
        // A separate namespace for every CLI factory; cleanup never targets a bucket.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        format!(
            "test-{}-{nanos}-{}",
            std::process::id(),
            NEXT_SCOPE.fetch_add(1, Ordering::Relaxed)
        )
    }
}

fn factory(settings: &Settings) -> Api {
    let provider = Arc::new(EnvironmentSecretProvider);
    let mut config = S3Config::new(&settings.bucket, &settings.region);
    if let Some(endpoint) = &settings.endpoint {
        config = config.with_endpoint(endpoint);
    }
    if settings.isolated {
        config = config.allow_http_loopback_test();
    }
    let mut credentials = S3Credentials::new(
        SecretRef::parse("env:APIKIT_S3_ACCESS_KEY").expect("static secret reference"),
        SecretRef::parse("env:APIKIT_S3_SECRET_KEY").expect("static secret reference"),
    );
    if settings.session_token {
        credentials = credentials.with_session_token(
            SecretRef::parse("env:APIKIT_S3_SESSION_TOKEN").expect("static secret reference"),
        );
    }
    let policy = StoragePolicy {
        namespace: settings.namespace(),
        max_object_bytes: MAX_FILE_BYTES,
        max_upload_bytes: MAX_FILE_BYTES,
        max_download_bytes: MAX_FILE_BYTES,
        max_in_flight: 4,
        max_buffer_bytes: 32 * 1024 * 1024,
        max_chunk_bytes: MAX_UPLOAD_CHUNK_BYTES,
        max_pending_uploads: 8,
        ..StoragePolicy::default()
    };
    let metrics = Metrics::new(64).expect("finite metric catalog");
    let storage = S3Resource::new(config, credentials, provider.clone(), policy).with_metrics(
        metrics
            .operation(OperationKind::Outbound, "object-storage")
            .expect("static metric registration"),
    );
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("file-example-keys").expect("static issuer"),
            SubjectId::new("file-client").expect("static subject"),
        ),
        Some(settings.tenant.clone()),
        [],
        [
            "objects:read",
            "objects:write",
            "objects:delete",
            "objects:share",
        ]
        .into_iter()
        .map(|name| Permission::new(name).expect("static permission")),
        AuthenticationMethod::ApiKey,
        None,
    )
    .expect("static verified credential assignment");
    let authenticator = ApiKeyAuthenticator::new(
        "x-api-key",
        provider,
        vec![ApiKeyCredential::new(
            SecretRef::parse("env:APIKIT_OBJECT_KEY").expect("static secret reference"),
            principal,
        )],
    )
    .expect("static verifier configuration");
    let protected =
        RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant());
    Api::new("Tenant file management")
        .config(Config {
            request_timeout: Duration::from_secs(60),
            max_concurrent_requests: 16,
            max_body_bytes: MAX_FILE_BYTES as usize,
        })
        .resource_key(&FILES, storage)
        .metrics(metrics)
        .authenticator(authenticator)
        .isolated_test_environment(settings.isolated)
        .route_with_policy(
            file_endpoint(HttpMethod::Put, "/v1/files/{name}", "objects:write", 200),
            &protected,
            upload,
        )
        .request_header::<ObjectSize>(HttpMethod::Put, "/v1/files/{name}")
        .route_with_policy(
            file_endpoint(HttpMethod::Get, "/v1/files/{name}", "objects:read", 200),
            &protected,
            download,
        )
        .route_with_policy(
            file_endpoint(
                HttpMethod::Get,
                "/v1/files/{name}/metadata",
                "objects:read",
                200,
            ),
            &protected,
            metadata,
        )
        .route_with_policy(
            file_endpoint(
                HttpMethod::Delete,
                "/v1/files/{name}",
                "objects:delete",
                204,
            ),
            &protected,
            delete,
        )
        .route_with_policy(
            file_endpoint(HttpMethod::Get, "/v1/files", "objects:read", 200),
            &protected,
            list,
        )
        .route_with_policy(
            file_endpoint(
                HttpMethod::Get,
                "/v1/files/{name}/download-url",
                "objects:share",
                200,
            ),
            &protected,
            download_url,
        )
}

fn file_endpoint(method: HttpMethod, path: &str, permission: &str, success: u16) -> Endpoint {
    let mut contract = Contract::default();
    if path.contains("{name}") {
        contract = contract.path_parameter("name", json!({"type": "string"}));
    }
    Endpoint::new(method, path, Access::Permission(permission.into()), success).contract(contract)
}

fn private_json(value: impl Serialize) -> Response {
    let mut response = Json(value).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn upload_stream(body: Body) -> ByteStream {
    Box::pin(stream::try_unfold(
        (body.into_data_stream(), Bytes::new()),
        |(mut source, mut pending)| async move {
            if pending.is_empty() {
                let Some(frame) = source.next().await else {
                    return Ok(None);
                };
                pending = frame.map_err(|_| StorageError::Input)?;
            }
            // HTTP frames have no storage-chunk bound. Share the current frame's
            // allocation and consume it before polling upstream again; this does
            // not bound allocations already made by the body producer.
            let chunk = pending.split_to(pending.len().min(MAX_UPLOAD_CHUNK_BYTES));
            Ok::<_, StorageError>(Some((chunk, (source, pending))))
        },
    ))
}

async fn upload(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Extension(principal): Extension<PrincipalContext>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
    RequestHeader(size): RequestHeader<ObjectSize>,
    request: Request,
) -> ApiResult<Response> {
    let storage = FILES
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .map(|value| {
            value
                .to_str()
                .map(str::to_owned)
                .map_err(|_| ApiError::invalid("Invalid media type."))
        })
        .transpose()?;
    let body = upload_stream(request.into_body());
    let receipt = storage
        .upload(
            &principal,
            &name,
            UploadOptions {
                content_length: size.0,
                content_type,
            },
            body,
            &context.operation_context(&cancellation),
        )
        .await?;
    Ok(private_json(receipt))
}

async fn download(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Extension(principal): Extension<PrincipalContext>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<Response> {
    let storage = FILES
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    let download = storage
        .download(&principal, &name, &context.operation_context(&cancellation))
        .await?;
    let content_type = download
        .metadata
        .content_type
        .as_deref()
        .and_then(|value| HeaderValue::from_str(value).ok())
        .unwrap_or_else(|| HeaderValue::from_static("application/octet-stream"));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, download.metadata.size.to_string())
        .header(header::CONTENT_DISPOSITION, "attachment")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(download.body))
        .map_err(|_| ApiError::internal())
}

async fn metadata(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Extension(principal): Extension<PrincipalContext>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<Response> {
    let storage = FILES
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    Ok(private_json(
        storage
            .metadata(&principal, &name, &context.operation_context(&cancellation))
            .await?,
    ))
}

async fn delete(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Extension(principal): Extension<PrincipalContext>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<StatusCode> {
    let storage = FILES
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    storage
        .delete(&principal, &name, &context.operation_context(&cancellation))
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list(
    State(state): State<AppState>,
    Extension(principal): Extension<PrincipalContext>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<Response> {
    let storage = FILES
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    let page = storage
        .list(
            &principal,
            "",
            100,
            None,
            &context.operation_context(&cancellation),
        )
        .await?;
    Ok(private_json(json!({
        "objects": page.objects,
        "continuation_available": page.next.is_some()
    })))
}

fn signed_response(request: apikit::object_storage::PresignedRequest) -> ApiResult<Response> {
    let method = match request.method() {
        PresignMethod::Get => "GET",
        PresignMethod::Put { .. } => "PUT",
    };
    let expires_at = request
        .expires_at()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ApiError::internal())?
        .as_secs();
    Ok(private_json(json!({
        "url": request.url(),
        "method": method,
        "required_headers": request.required_headers(),
        "expires_at": expires_at
    })))
}

async fn download_url(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Extension(principal): Extension<PrincipalContext>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<Response> {
    let storage = FILES
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    signed_response(
        storage
            .presign(
                &principal,
                &name,
                PresignOptions {
                    method: PresignMethod::Get,
                    expires_in: Duration::from_secs(60),
                },
                &context.operation_context(&cancellation),
            )
            .await?,
    )
}

fn authenticated(method: &str, path: &str) -> RequestSpec {
    let mut request = RequestSpec::new(method, path);
    request.headers.insert(
        "x-api-key".into(),
        HeaderSource::Env {
            env: "APIKIT_OBJECT_KEY".into(),
        },
    );
    request
}

fn fixture_upload() -> FixtureStep {
    let mut request = authenticated("PUT", "/v1/files/fixture.json");
    request.raw_body = Some(FIXTURE_CONTENT.into());
    request.headers.insert(
        "x-object-size".into(),
        HeaderSource::Literal(FIXTURE_CONTENT.len().to_string()),
    );
    FixtureStep::new(request, 200)
}

fn with_file(mut case: TestFixture) -> TestFixture {
    case.setup.push(fixture_upload());
    case.teardown.push(FixtureStep::new(
        authenticated("DELETE", "/v1/files/fixture.json"),
        204,
    ));
    case
}

fn fixtures() -> TestSuite {
    let mut upload = TestFixture::new("files.upload", fixture_upload().request, 200);
    let mut uploaded_body = FixtureStep::new(authenticated("GET", "/v1/files/fixture.json"), 200);
    uploaded_body
        .checks
        .json
        .insert("/message".into(), json!("streamed-object"));
    upload.teardown.push(uploaded_body);
    upload.teardown.push(FixtureStep::new(
        authenticated("DELETE", "/v1/files/fixture.json"),
        204,
    ));
    let mut roundtrip = with_file(TestFixture::new(
        "files.roundtrip",
        authenticated("GET", "/v1/files/fixture.json"),
        200,
    ));
    roundtrip
        .checks
        .json
        .insert("/message".into(), json!("streamed-object"));
    roundtrip
        .checks
        .headers
        .insert("content-disposition".into(), "attachment".into());
    roundtrip
        .checks
        .headers
        .insert("x-content-type-options".into(), "nosniff".into());
    let mut metadata = with_file(TestFixture::new(
        "files.metadata",
        authenticated("GET", "/v1/files/fixture.json/metadata"),
        200,
    ));
    metadata
        .checks
        .json
        .insert("/size".into(), json!(FIXTURE_CONTENT.len()));
    metadata
        .checks
        .json
        .insert("/key".into(), json!("fixture.json"));
    let mut list = with_file(TestFixture::new(
        "files.list",
        authenticated("GET", "/v1/files"),
        200,
    ));
    list.checks
        .json
        .insert("/objects/0/key".into(), json!("fixture.json"));
    list.checks
        .json
        .insert("/continuation_available".into(), json!(false));
    let mut deletion = TestFixture::new(
        "files.delete",
        authenticated("DELETE", "/v1/files/fixture.json"),
        204,
    );
    deletion.setup.push(fixture_upload());
    deletion.teardown.push(FixtureStep::new(
        authenticated("GET", "/v1/files/fixture.json/metadata"),
        404,
    ));
    // Teardown is also attempted after a failed deletion assertion.
    deletion.teardown.push(FixtureStep::new(
        authenticated("DELETE", "/v1/files/fixture.json"),
        204,
    ));
    let mut signed = with_file(TestFixture::new(
        "files.download-url",
        authenticated("GET", "/v1/files/fixture.json/download-url"),
        200,
    ));
    signed
        .checks
        .headers
        .insert("cache-control".into(), "no-store".into());
    signed.checks.json.insert("/method".into(), json!("GET"));
    let mut wrong_size = fixture_upload().request;
    wrong_size.headers.insert(
        "x-object-size".into(),
        HeaderSource::Literal((FIXTURE_CONTENT.len() + 1).to_string()),
    );
    let mut mismatch = TestFixture::new("files.length-mismatch", wrong_size, 400);
    mismatch.teardown.push(FixtureStep::new(
        authenticated("GET", "/v1/files/fixture.json/metadata"),
        404,
    ));
    TestSuite::new()
        .case(upload)
        .case(roundtrip)
        .case(metadata)
        .case(list)
        .case(deletion)
        .case(signed)
        .case(mismatch)
        .case(TestFixture::new(
            "files.unauthenticated",
            RequestSpec::new("GET", "/v1/files"),
            401,
        ))
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let settings = match Settings::from_environment() {
        Ok(settings) => settings,
        Err(()) => {
            eprintln!("Invalid object-storage example settings; see docs/OBJECT-STORAGE.md.");
            return std::process::ExitCode::from(2);
        }
    };
    std::process::ExitCode::from(
        apikit_cli::run_with_factory(|| factory(&settings), fixtures()).await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn upload_stream_splits_one_large_native_frame_without_copying() {
        let mut payload = vec![0_u8; 2 * MAX_UPLOAD_CHUNK_BYTES + 13];
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        let bytes = Bytes::from(payload);

        // Demonstrate the actual Body::from(Bytes) source is one oversized frame.
        let mut native = Body::from(bytes.clone()).into_data_stream();
        let native_frame = native
            .next()
            .await
            .expect("native frame")
            .expect("body data");
        assert_eq!(native_frame.len(), bytes.len());
        assert!(native_frame.len() > 2 * MAX_UPLOAD_CHUNK_BYTES);
        assert!(native.next().await.is_none());

        let mut normalized = upload_stream(Body::from(bytes.clone()));
        let mut consumed = 0;
        let mut chunks = 0;
        while let Some(chunk) = normalized.next().await {
            let chunk = chunk.expect("normalized data");
            assert!(!chunk.is_empty());
            assert!(chunk.len() <= MAX_UPLOAD_CHUNK_BYTES);
            let end = consumed + chunk.len();
            assert!(end <= bytes.len());
            assert_eq!(chunk.as_ref(), &bytes[consumed..end]);
            assert_eq!(chunk.as_ptr(), bytes[consumed..].as_ptr());
            consumed = end;
            chunks += 1;
        }
        assert_eq!(consumed, bytes.len());
        assert_eq!(chunks, 3);
        assert!(normalized.next().await.is_none());
    }

    #[tokio::test]
    async fn upload_stream_maps_source_errors_to_input() {
        let body = Body::from_stream(stream::iter([
            Ok(Bytes::from_static(b"before-error")),
            Err(std::io::Error::other("body failed")),
            Ok(Bytes::from_static(b"after-error")),
        ]));
        let mut normalized = upload_stream(body);
        assert_eq!(
            normalized.next().await.expect("first chunk").expect("data"),
            Bytes::from_static(b"before-error")
        );
        assert!(matches!(
            normalized.next().await,
            Some(Err(StorageError::Input))
        ));
        assert!(normalized.next().await.is_none());
    }
}
