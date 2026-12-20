#![cfg(all(feature = "byte-streams", feature = "auth-api-key"))]

//! The real API-key verifier resolves isolated test credentials. Principals are
//! server-assigned identity records, never an injected request extension.
use apikit_rs::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationError, AuthenticationMethod, Authenticator, IssuerId, Permission,
        PrincipalContext, PrincipalId, SubjectId, TenantId,
    },
    axum::{
        body::{to_bytes, Body, Bytes, HttpBody},
        http::{HeaderMap, Request, StatusCode},
    },
    byte_streams::{ByteCapacityPolicy, ByteDownload, ByteUpload},
    core::OperationContext,
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Access, Api, ApiResult, ByteStreamContract, Config, Contract, Endpoint, HttpMethod,
    SecurityScheme,
};
use async_trait::async_trait;
use http_body::Frame;
use std::{
    collections::BTreeMap,
    future::poll_fn,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, OnceLock,
    },
    task::{Context, Poll},
    time::{Duration, SystemTime},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

struct Provider(BTreeMap<String, String>);
#[async_trait]
impl SecretProvider for Provider {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        self.0
            .get(reference.key())
            .cloned()
            .ok_or(SecretError::Missing)
            .and_then(SecretValue::new)
    }
}

fn verifier(scopes: &[(&str, &str, Option<SystemTime>)]) -> (ApiKeyAuthenticator, Vec<String>) {
    let mut secrets = BTreeMap::new();
    let mut records = Vec::new();
    let mut keys = Vec::new();
    for (index, (issuer, tenant, expiry)) in scopes.iter().enumerate() {
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let name = format!("key-{index}");
        secrets.insert(name.clone(), key.clone());
        records.push(ApiKeyCredential::new(
            SecretRef::parse(&format!("fixture:{name}")).unwrap(),
            PrincipalContext::from_verified(
                PrincipalId::new(
                    IssuerId::new(*issuer).unwrap(),
                    SubjectId::new(format!("service-{index}")).unwrap(),
                ),
                Some(TenantId::new(*tenant).unwrap()),
                [],
                [Permission::new("bytes:transfer").unwrap()],
                AuthenticationMethod::ApiKey,
                *expiry,
            )
            .unwrap(),
        ));
        keys.push(key);
    }
    (
        ApiKeyAuthenticator::new("x-api-key", Arc::new(Provider(secrets)), records).unwrap(),
        keys,
    )
}

// Arm the real verifier after build so schema preparation cannot consume the TTL.
#[derive(Clone, Default)]
struct ArmedVerifier(Arc<OnceLock<ApiKeyAuthenticator>>);

#[async_trait]
impl Authenticator for ArmedVerifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        self.0
            .get()
            .ok_or(AuthenticationError::InvalidConfiguration)?
            .authenticate(headers, context)
            .await
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::ApiKeyHeader {
            name: "x-api-key".into(),
        }
    }
}

fn policy() -> ByteCapacityPolicy {
    ByteCapacityPolicy {
        max_transfers: 4,
        max_transfers_per_tenant: 4,
        max_buffered_bytes: 16,
        max_buffered_bytes_per_tenant: 8,
        max_tenants: 4,
    }
}

fn endpoint(method: HttpMethod, path: &str) -> Endpoint {
    let contract = if method == HttpMethod::Get {
        Contract::default().response_bytes(ByteStreamContract::new(64, 4, 8))
    } else {
        Contract::default().request_bytes(ByteStreamContract::new(64, 4, 4))
    };
    Endpoint::new(
        method,
        path,
        Access::Permission("bytes:transfer".into()),
        if method == HttpMethod::Get { 200 } else { 204 },
    )
    .contract(contract)
}

fn request(method: &str, path: &str, key: Option<&str>, body: Body) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(key) = key {
        builder = builder.header("x-api-key", key);
    }
    if method == "POST" {
        builder = builder.header("content-type", "application/octet-stream");
    }
    builder.body(body).unwrap()
}

fn app(verifier: impl Authenticator, capacity: ByteCapacityPolicy) -> Api {
    Api::new("byte identity")
        .authenticator(verifier)
        .byte_capacity(capacity)
        .config(Config {
            request_timeout: Duration::from_secs(5),
            ..Config::default()
        })
}

#[tokio::test]
async fn native_http_rejects_missing_or_wrong_credentials_before_domain_work() {
    let (verifier, keys) = verifier(&[("registry-a", "tenant-a", None)]);
    let calls = Arc::new(AtomicUsize::new(0));
    let called = calls.clone();
    let running = app(verifier, policy())
        .route(endpoint(HttpMethod::Get, "/bytes"), move || {
            let calls = called.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                ByteDownload::bytes(Bytes::from_static(b"abcd"), 4)
            }
        })
        .build()
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = tokio_util::sync::CancellationToken::new();
    let stopped = stop.clone();
    let router = running.router();
    let server = tokio::spawn(async move {
        apikit_rs::axum::serve(listener, router)
            .with_graceful_shutdown(stopped.cancelled_owned())
            .await
    });
    for (key, expected) in [
        (None, "401"),
        (Some("invalid-key"), "401"),
        (Some(keys[0].as_str()), "200"),
    ] {
        let response = tokio::time::timeout(Duration::from_secs(2), async {
            let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
            let credential = key.map(|key| format!("X-API-Key: {key}\r\n")).unwrap_or_default();
            socket.write_all(format!("GET /bytes HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{credential}\r\n").as_bytes()).await.unwrap();
            let mut response = Vec::new();
            socket.take(64 * 1024).read_to_end(&mut response).await.unwrap();
            response
        }).await.unwrap();
        assert!(response.starts_with(format!("HTTP/1.1 {expected}").as_bytes()));
        assert!(!response
            .windows(keys[0].len())
            .any(|window| window == keys[0].as_bytes()));
        if expected == "401" {
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    stop.cancel();
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn transfer_capacity_is_global_cross_route_and_issuer_qualified_per_tenant() {
    let (verifier, keys) = verifier(&[
        ("registry-a", "shared", None),
        ("registry-a", "tenant-b", None),
        ("registry-b", "shared", None),
    ]);
    let running = app(
        verifier,
        ByteCapacityPolicy {
            max_transfers: 2,
            max_transfers_per_tenant: 1,
            max_buffered_bytes: 64,
            max_buffered_bytes_per_tenant: 64,
            ..policy()
        },
    )
    .route(endpoint(HttpMethod::Get, "/one"), || async {
        ByteDownload::stream(Body::from("abcd"), 4, 4)
    })
    .route(endpoint(HttpMethod::Get, "/two"), || async {
        ByteDownload::stream(Body::from("efgh"), 4, 4)
    })
    .build()
    .await
    .unwrap();
    let router = running.router();
    let one = router
        .clone()
        .oneshot(request("GET", "/one", Some(&keys[0]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(one.status(), StatusCode::OK);
    let same_tenant = router
        .clone()
        .oneshot(request("GET", "/two", Some(&keys[0]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(same_tenant.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(same_tenant);
    let two = router
        .clone()
        .oneshot(request("GET", "/two", Some(&keys[1]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(two.status(), StatusCode::OK);
    let global = router
        .clone()
        .oneshot(request("GET", "/one", Some(&keys[2]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(global.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(global);
    drop(two);
    let other_issuer = router
        .clone()
        .oneshot(request("GET", "/two", Some(&keys[2]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(
        other_issuer.status(),
        StatusCode::OK,
        "same tenant name in another issuer has a distinct scope"
    );
    drop(other_issuer);
    drop(one);
    let recovered = router
        .clone()
        .oneshot(request("GET", "/two", Some(&keys[0]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(
        to_bytes(recovered.into_body(), 8).await.unwrap().as_ref(),
        b"efgh"
    );
    drop(router);
    running.shutdown().await.unwrap();
}

struct Parked {
    polled: Arc<tokio::sync::Notify>,
    dropped: Arc<AtomicBool>,
}
impl HttpBody for Parked {
    type Data = Bytes;
    type Error = std::io::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        self.polled.notify_one();
        Poll::Pending
    }
}
impl Drop for Parked {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

async fn consume(mut upload: ByteUpload<64>) -> ApiResult<StatusCode> {
    while let Some(_chunk) = upload.next_chunk().await? {}
    Ok(StatusCode::NO_CONTENT)
}

#[tokio::test]
async fn credential_expiry_wakes_pending_upload_and_download_before_request_deadline() {
    for (download, borrowed) in [(false, false), (true, false), (false, true)] {
        let metrics = apikit_rs::metrics::Metrics::new(32).unwrap();
        let armed = ArmedVerifier::default();
        let polled = Arc::new(tokio::sync::Notify::new());
        let dropped = Arc::new(AtomicBool::new(false));
        let api = app(armed.clone(), policy()).metrics(metrics.clone());
        let upload = endpoint(HttpMethod::Post, "/upload");
        let api = if borrowed {
            api.route_upload(
                upload,
                &apikit_rs::RoutePolicy::new(),
                |_, _, input| async move {
                    input.for_each_chunk(|_| Ok(())).await?;
                    Ok::<_, apikit_rs::ApiError>(StatusCode::NO_CONTENT)
                },
            )
        } else {
            api.route(upload, consume)
        };
        let running=api
            .route(endpoint(HttpMethod::Get, "/download"), {
                let polled = polled.clone(); let dropped = dropped.clone();
                move || { let polled=polled.clone(); let dropped=dropped.clone(); async move {
                    ByteDownload::stream(Body::new(Parked { polled, dropped }), 64, 4)
                }}
            }).build().await.unwrap();
        assert!(armed.0.get().is_none());
        let expiry = SystemTime::now() + Duration::from_millis(500);
        let (verifier, keys) = verifier(&[("registry-a", "tenant-a", Some(expiry))]);
        armed.0.set(verifier).expect("arm the test verifier once");
        if download {
            let response = running
                .router()
                .oneshot(request("GET", "/download", Some(&keys[0]), Body::empty()))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let read = tokio::spawn(to_bytes(response.into_body(), 64));
            tokio::time::timeout(Duration::from_secs(1), polled.notified())
                .await
                .unwrap();
            assert!(tokio::time::timeout(Duration::from_secs(2), read)
                .await
                .unwrap()
                .unwrap()
                .is_err());
        } else {
            let body = Body::new(Parked {
                polled: polled.clone(),
                dropped: dropped.clone(),
            });
            let upload = tokio::spawn(running.router().oneshot(request(
                "POST",
                "/upload",
                Some(&keys[0]),
                body,
            )));
            tokio::time::timeout(Duration::from_secs(1), polled.notified())
                .await
                .unwrap();
            let response = tokio::time::timeout(Duration::from_secs(2), upload)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            to_bytes(response.into_body(), 4096).await.unwrap();
        }
        assert!(dropped.load(Ordering::SeqCst));
        let snapshot = metrics.snapshot();
        let name = if download {
            "GET /download"
        } else {
            "POST /upload"
        };
        let operation = snapshot
            .operations
            .iter()
            .find(|operation| operation.name == name)
            .unwrap();
        assert_eq!(operation.completed, 1);
        assert_eq!(
            operation.outcome_count(apikit_rs::metrics::OperationOutcome::Success),
            0
        );
        assert_eq!(
            operation.outcome_count(apikit_rs::metrics::OperationOutcome::ClientError),
            1
        );
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn local_buffer_wait_wakes_at_credential_expiry_without_polling_next_frame() {
    let armed = ArmedVerifier::default();
    let polled = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(AtomicBool::new(false));
    let running = app(armed.clone(), policy())
        .route(
            endpoint(HttpMethod::Post, "/upload"),
            |mut upload: ByteUpload<64>| async move {
                let held = upload.next_chunk().await?.expect("first chunk");
                assert_eq!(held.as_ref(), b"abcd");
                let next = upload.next_chunk().await;
                drop(held);
                next?;
                Ok::<_, apikit_rs::ApiError>(StatusCode::NO_CONTENT)
            },
        )
        .build()
        .await
        .unwrap();
    struct Counted {
        polled: Arc<AtomicUsize>,
        dropped: Arc<AtomicBool>,
    }
    impl HttpBody for Counted {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            self: Pin<&mut Self>,
            _: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
            self.polled.fetch_add(1, Ordering::SeqCst);
            Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"abcd")))))
        }
    }
    impl Drop for Counted {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::SeqCst);
        }
    }
    let body = Body::new(Counted {
        polled: polled.clone(),
        dropped: dropped.clone(),
    });
    assert!(armed.0.get().is_none());
    let (verifier, keys) = verifier(&[(
        "registry-a",
        "tenant-a",
        Some(SystemTime::now() + Duration::from_millis(500)),
    )]);
    armed.0.set(verifier).expect("arm the test verifier once");
    let response = tokio::time::timeout(
        Duration::from_secs(2),
        running
            .router()
            .oneshot(request("POST", "/upload", Some(&keys[0]), body)),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(
        polled.load(Ordering::SeqCst),
        1,
        "reserve the local buffer before polling the next producer frame"
    );
    assert!(dropped.load(Ordering::SeqCst));
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn retained_window_denies_its_tenant_until_all_slices_drop_without_blocking_other_tenants() {
    let (verifier, keys) = verifier(&[
        ("registry-a", "tenant-a", None),
        ("registry-a", "tenant-b", None),
    ]);
    let running = app(verifier, policy())
        .route(endpoint(HttpMethod::Get, "/bytes"), || async {
            ByteDownload::bytes(Bytes::from_static(b"abcd"), 4)
        })
        .route(endpoint(HttpMethod::Get, "/other"), || async {
            ByteDownload::bytes(Bytes::from_static(b"efgh"), 4)
        })
        .build()
        .await
        .unwrap();
    let mut first = running
        .router()
        .oneshot(request("GET", "/bytes", Some(&keys[0]), Body::empty()))
        .await
        .unwrap()
        .into_body();
    let bytes = poll_fn(|cx| Pin::new(&mut first).poll_frame(cx))
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    let retained = bytes.slice(..1);
    drop(bytes);
    drop(first);
    let blocked = running
        .router()
        .oneshot(request("GET", "/other", Some(&keys[0]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(blocked);
    let other = running
        .router()
        .oneshot(request("GET", "/other", Some(&keys[1]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(
        to_bytes(other.into_body(), 4).await.unwrap().as_ref(),
        b"efgh"
    );
    drop(retained);
    let recovered = running
        .router()
        .oneshot(request("GET", "/other", Some(&keys[0]), Body::empty()))
        .await
        .unwrap();
    assert_eq!(
        to_bytes(recovered.into_body(), 4).await.unwrap().as_ref(),
        b"efgh"
    );
    running.shutdown().await.unwrap();
}
