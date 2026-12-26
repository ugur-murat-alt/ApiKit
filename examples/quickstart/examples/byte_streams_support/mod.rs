//! Shared authorized reference. Native frames are transport chunks, not records.
//! Uploads are hashed after complete EOF; this example commits no stored object.
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalContext,
        PrincipalId, ResourceContext, ResourceId, ResourceKind, SubjectId, TenantId,
    },
    axum::{
        body::{Body, Bytes},
        Extension, Json,
    },
    byte_streams::{ByteCapacityPolicy, ByteDownload, ByteUpload},
    realtime::{ConnectionError, ConnectionPolicy, RealtimeCapacity},
    secrets::{EnvironmentSecretProvider, SecretRef},
    Access, Api, ApiResult, ByteStreamContract, Config, Contract, Endpoint, HttpMethod,
    LifecycleConfig, RoutePolicy,
};
use apikit_cli::{
    ByteBody, HeaderSource, RealtimeExchange, RequestSpec, ResponseChecks, RunnerServices,
    TestFixture, TestSuite,
};
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::{Duration, SystemTime},
};

pub const MAX_UPLOAD_BYTES: u64 = 1024 * 1024;
pub const DOWNLOAD_BYTES: usize = 64 * 1024;
pub const CHUNK_BYTES: usize = 4096;
pub const PRIMARY_KEY_ENV: &str = "APIKIT_BYTE_KEY";
pub const OTHER_KEY_ENV: &str = "APIKIT_BYTE_OTHER_KEY";
pub const FIXTURE_BYTES: &[u8] = &[0, 255, 1, 128, 2, 127, 0, 42];

pub fn tenant() -> TenantId {
    TenantId::new("byte-example-primary").expect("static tenant")
}

pub fn resource() -> ResourceContext {
    ResourceContext::new(
        ResourceKind::new("byte-reference").expect("static resource kind"),
        ResourceId::new("deterministic-object").expect("static object ID"),
    )
    .tenant(tenant())
}

fn principal(other_tenant: bool) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("byte-example-key-registry").expect("static issuer"),
            SubjectId::new(if other_tenant {
                "other-client"
            } else {
                "primary-client"
            })
            .expect("static subject"),
        ),
        Some(if other_tenant {
            TenantId::new("byte-example-other").expect("static other tenant")
        } else {
            tenant()
        }),
        [],
        ["bytes:read", "bytes:write", "bytes:exchange"]
            .map(|name| Permission::new(name).expect("static permission")),
        AuthenticationMethod::ApiKey,
        Some(SystemTime::now() + Duration::from_secs(300)),
    )
    .expect("application-controlled API-key identity assignment")
}

pub fn factory() -> Api {
    // These are trusted credential assignments. Only the real verifier installs
    // a principal after validating a request's secret against the provider.
    let mut credentials = vec![ApiKeyCredential::new(
        SecretRef::parse("env:APIKIT_BYTE_KEY").expect("static reference"),
        principal(false),
    )];
    if std::env::var_os(OTHER_KEY_ENV).is_some() {
        credentials.push(ApiKeyCredential::new(
            SecretRef::parse("env:APIKIT_BYTE_OTHER_KEY").expect("static reference"),
            principal(true),
        ));
    }
    let authenticator = ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(EnvironmentSecretProvider),
        credentials,
    )
    .expect("static verifier configuration");
    let protected =
        RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant());
    let upload_limits = ByteStreamContract::new(MAX_UPLOAD_BYTES, 64 * 1024, 128 * 1024);
    let download_limits =
        ByteStreamContract::new(DOWNLOAD_BYTES as u64, CHUNK_BYTES, CHUNK_BYTES * 2);
    let connection = ConnectionPolicy {
        max_connections: 8,
        max_lifetime: Some(Duration::from_secs(30)),
        idle_timeout: Duration::from_secs(10),
        heartbeat_interval: Duration::from_secs(5),
        heartbeat_timeout: Duration::from_secs(2),
        send_timeout: Duration::from_secs(2),
        queue_capacity: 8,
        max_message_bytes: CHUNK_BYTES,
        max_buffered_bytes: CHUNK_BYTES * 8,
        ..Default::default()
    };
    Api::new("Authorized byte and binary message reference")
        .isolated_test_environment(true)
        .config(Config {
            request_timeout: Duration::from_secs(10),
            max_concurrent_requests: 16,
            max_body_bytes: MAX_UPLOAD_BYTES as usize,
        })
        .lifecycle(LifecycleConfig {
            drain_timeout: Duration::from_secs(3),
            abort_timeout: Duration::from_secs(1),
            max_connections: 16,
            ..Default::default()
        })
        .authenticator(authenticator)
        .byte_capacity(ByteCapacityPolicy {
            max_transfers: 16,
            max_transfers_per_tenant: 8,
            max_buffered_bytes: 2 * 1024 * 1024,
            max_buffered_bytes_per_tenant: 1024 * 1024,
            max_tenants: 8,
        })
        .realtime_capacity(RealtimeCapacity {
            max_connections: 8,
            max_connections_per_tenant: 4,
            max_buffered_bytes: 1024 * 1024,
            max_buffered_bytes_per_tenant: 256 * 1024,
            max_active_tenants: 8,
        })
        .route_with_policy(
            Endpoint::new(
                HttpMethod::Post,
                "/v1/bytes/digest",
                Access::Permission("bytes:write".into()),
                200,
            )
            .contract(
                Contract::default()
                    .operation("byte_digest", "Hash a complete bounded upload")
                    .request_bytes(upload_limits)
                    .response_json(json!({
                        "type":"object", "required":["bytes","sha256","persisted","declared_length"],
                        "properties":{"bytes":{"type":"integer"},"sha256":{"type":"string"},
                            "persisted":{"const":false},"declared_length":{"type":["integer","null"]}}
                    })),
            ),
            &protected,
            digest,
        )
        .route_with_policy(
            Endpoint::new(
                HttpMethod::Get,
                "/v1/bytes/known",
                Access::Permission("bytes:read".into()),
                200,
            )
            .contract(
                Contract::default()
                    .operation(
                        "byte_download_known",
                        "Stream a known-length generated object",
                    )
                    .response_bytes(download_limits),
            ),
            &protected,
            download_known,
        )
        .route_with_policy(
            Endpoint::new(
                HttpMethod::Get,
                "/v1/bytes/unknown",
                Access::Permission("bytes:read".into()),
                200,
            )
            .contract(
                Contract::default()
                    .operation(
                        "byte_download_unknown",
                        "Stream an unknown-length generated object",
                    )
                    .response_bytes(download_limits),
            ),
            &protected,
            download_unknown,
        )
        .websocket_binary_with_policy(
            Endpoint::new(
                HttpMethod::Get,
                "/v1/bytes/echo",
                Access::Permission("bytes:exchange".into()),
                101,
            )
            .contract(
                Contract::default()
                    .operation("binary_echo", "Echo complete opaque binary messages"),
            ),
            &protected,
            connection.clone(),
            |_, mut connection| async move {
                while let Some(bytes) = connection.recv().await? {
                    connection.context().authorize(
                        &AuthorizationPolicy::authenticated().same_tenant(),
                        &resource(),
                    )?;
                    connection.send(bytes).await?;
                }
                Ok(())
            },
        )
        .websocket_binary_with_policy(
            Endpoint::new(
                HttpMethod::Get,
                "/v1/bytes/feed",
                Access::Permission("bytes:read".into()),
                101,
            )
            .contract(
                Contract::default()
                    .operation("binary_feed", "Receive three bounded binary records"),
            ),
            &protected,
            connection,
            |_, mut connection| async move {
                for sequence in 0..3 {
                    connection.context().authorize(
                        &AuthorizationPolicy::authenticated().same_tenant(),
                        &resource(),
                    )?;
                    connection.send(feed_message(sequence)).await?;
                }
                // The finite producer remains owned until acknowledgement or
                // disconnect. Queue acceptance itself is not remote receipt.
                if let Some(acknowledgement) = connection.recv().await? {
                    connection.context().authorize(
                        &AuthorizationPolicy::authenticated().same_tenant(),
                        &resource(),
                    )?;
                    if acknowledgement.as_ref() != b"ack" {
                        return Err(ConnectionError::InvalidMessage);
                    }
                }
                Ok(())
            },
        )
}

fn authorize_object(principal: &PrincipalContext) -> ApiResult<()> {
    AuthorizationPolicy::authenticated()
        .same_tenant()
        .authorize(principal, Some(&resource()))?;
    Ok(())
}

async fn digest(
    Extension(principal): Extension<PrincipalContext>,
    mut upload: ByteUpload<MAX_UPLOAD_BYTES>,
) -> ApiResult<Json<Value>> {
    authorize_object(&principal)?;
    let declared_length = upload.declared_length();
    let mut digest = Sha256::new();
    let mut received = 0u64;
    while let Some(chunk) = upload.next_chunk().await? {
        received += chunk.len() as u64;
        digest.update(&chunk);
    }
    Ok(Json(
        json!({"bytes":received,"sha256":format!("{:x}", digest.finalize()),
            "persisted":false,"declared_length":declared_length}),
    ))
}

async fn download_known(
    Extension(principal): Extension<PrincipalContext>,
) -> ApiResult<ByteDownload> {
    authorize_object(&principal)?;
    ByteDownload::stream_with_length(
        Body::new(PatternBody::new(DOWNLOAD_BYTES, true)),
        DOWNLOAD_BYTES as u64,
        DOWNLOAD_BYTES as u64,
        CHUNK_BYTES,
    )
}

async fn download_unknown(
    Extension(principal): Extension<PrincipalContext>,
) -> ApiResult<ByteDownload> {
    authorize_object(&principal)?;
    ByteDownload::stream(
        Body::new(PatternBody::new(DOWNLOAD_BYTES, false)),
        DOWNLOAD_BYTES as u64,
        CHUNK_BYTES,
    )
}

pub fn pattern(offset: usize, length: usize) -> Bytes {
    (offset..offset + length)
        .map(|index| (index % 251) as u8)
        .collect::<Vec<_>>()
        .into()
}

pub fn feed_message(sequence: usize) -> Bytes {
    pattern(sequence * 32, 32)
}

/// One finite native producer frame per poll, with no background task or file buffer.
pub struct PatternBody {
    position: usize,
    length: usize,
    known_length: bool,
}

impl PatternBody {
    pub fn new(length: usize, known_length: bool) -> Self {
        Self {
            position: 0,
            length,
            known_length,
        }
    }
}

impl HttpBody for PatternBody {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let length = (self.length - self.position).min(CHUNK_BYTES);
        if length == 0 {
            return Poll::Ready(None);
        }
        let chunk = pattern(self.position, length);
        self.position += length;
        Poll::Ready(Some(Ok(Frame::data(chunk))))
    }
    fn size_hint(&self) -> SizeHint {
        if self.known_length {
            SizeHint::with_exact((self.length - self.position) as u64)
        } else {
            SizeHint::default()
        }
    }
    fn is_end_stream(&self) -> bool {
        self.position == self.length
    }
}

pub fn pattern_digest(length: usize) -> String {
    let mut digest = Sha256::new();
    for offset in (0..length).step_by(CHUNK_BYTES) {
        digest.update(pattern(offset, (length - offset).min(CHUNK_BYTES)));
    }
    format!("{:x}", digest.finalize())
}

fn request(method: &str, path: &str, credential: &str) -> RequestSpec {
    let mut request = RequestSpec::new(method, path);
    request.headers.insert(
        "x-api-key".into(),
        HeaderSource::Env {
            env: credential.into(),
        },
    );
    request
}

pub fn fixtures() -> TestSuite {
    let upload = ByteBody::new(vec![
        FIXTURE_BYTES[..3].to_vec(),
        FIXTURE_BYTES[3..].to_vec(),
    ]);
    let checks = ResponseChecks::new()
        .json("/bytes", json!(FIXTURE_BYTES.len()))
        .json(
            "/sha256",
            json!(format!("{:x}", Sha256::digest(FIXTURE_BYTES))),
        )
        .json("/persisted", json!(false));
    let download = ResponseChecks::new()
        .byte_length(DOWNLOAD_BYTES as u64)
        .sha256(pattern_digest(DOWNLOAD_BYTES));
    let mut forged = request("GET", "/v1/bytes/known", OTHER_KEY_ENV);
    forged.headers.insert(
        "x-tenant-id".into(),
        HeaderSource::Literal(tenant().as_str().into()),
    );
    TestSuite::new()
        .case(
            TestFixture::new(
                "bytes.upload-known",
                request("POST", "/v1/bytes/digest", PRIMARY_KEY_ENV).byte_body(upload.clone()),
                200,
            )
            .checks(
                checks
                    .clone()
                    .json("/declared_length", json!(FIXTURE_BYTES.len())),
            ),
        )
        .case(
            TestFixture::new(
                "bytes.upload-chunked",
                request("POST", "/v1/bytes/digest", PRIMARY_KEY_ENV)
                    .byte_body(upload.unknown_length().delay_ms(2)),
                200,
            )
            .checks(checks.json("/declared_length", json!(null))),
        )
        .case(
            TestFixture::new(
                "bytes.download-known",
                request("GET", "/v1/bytes/known", PRIMARY_KEY_ENV),
                200,
            )
            .checks(
                download
                    .clone()
                    .header("content-length", DOWNLOAD_BYTES.to_string()),
            ),
        )
        .case(
            TestFixture::new(
                "bytes.download-unknown",
                request("GET", "/v1/bytes/unknown", PRIMARY_KEY_ENV),
                200,
            )
            .checks(download),
        )
        .case(TestFixture::new(
            "bytes.unauthenticated",
            RequestSpec::new("GET", "/v1/bytes/known"),
            401,
        ))
        .case(TestFixture::new("bytes.cross-tenant", forged, 403))
        .case(TestFixture::new(
            "bytes.binary-echo",
            request("GET", "/v1/bytes/echo", PRIMARY_KEY_ENV),
            101,
        ))
        .case(TestFixture::new(
            "bytes.binary-feed",
            request("GET", "/v1/bytes/feed", PRIMARY_KEY_ENV),
            101,
        ))
}

pub fn services() -> RunnerServices {
    RunnerServices::new()
        .with_realtime_exchange(
            "bytes.binary-echo",
            RealtimeExchange::WebSocketBinary {
                send: vec![FIXTURE_BYTES.to_vec()],
                receive: vec![FIXTURE_BYTES.to_vec()],
            },
        )
        .expect("bounded binary fixture")
        .with_realtime_exchange(
            "bytes.binary-feed",
            RealtimeExchange::WebSocketBinary {
                send: vec![],
                receive: (0..3)
                    .map(|sequence| feed_message(sequence).to_vec())
                    .collect(),
            },
        )
        .expect("bounded binary feed fixture")
}
