//! Boundary tests with deterministic test-only adapters. Provider/session
//! cryptography and database acceptance live in the identity application suite.
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, Authenticator, IssuerId, PrincipalId, SubjectId,
    },
    axum::{
        body::{to_bytes, Body},
        http::{header, HeaderMap, HeaderValue, Request},
        response::Redirect,
    },
    core::OperationContext,
    prelude::*,
    Deprecation,
};
use async_trait::async_trait;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tower::ServiceExt;

const COOKIE: &str = "__Host-fixture-session";
const CSRF: &str = "x-fixture-proof";
const KEY: ResourceKey<FixtureVerifier> = ResourceKey::new("verifier");

fn scheme() -> SecurityScheme {
    SecurityScheme::Cookie {
        name: COOKIE.into(),
    }
}
fn principal() -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("https://issuer.example.test").unwrap(),
            SubjectId::new("fixture").unwrap(),
        ),
        None,
        [],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap()
}

struct FixtureVerifier {
    scheme: SecurityScheme,
    csrf_enabled: bool,
    omit_csrf_check: bool,
    normal: AtomicUsize,
    csrf: AtomicUsize,
}
impl FixtureVerifier {
    fn cookie(csrf_enabled: bool) -> Self {
        Self {
            scheme: scheme(),
            csrf_enabled,
            omit_csrf_check: false,
            normal: AtomicUsize::new(0),
            csrf: AtomicUsize::new(0),
        }
    }
    fn verify(headers: &HeaderMap) -> Result<PrincipalContext, AuthenticationError> {
        if headers.get(header::COOKIE)
            != Some(&HeaderValue::from_static("fixture-session=accepted"))
        {
            return Err(AuthenticationError::MissingCredentials);
        }
        Ok(principal())
    }
}
#[async_trait]
impl Authenticator for FixtureVerifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        self.normal.fetch_add(1, Ordering::SeqCst);
        Self::verify(headers)
    }
    fn security_scheme(&self) -> SecurityScheme {
        self.scheme.clone()
    }
    fn supports_csrf(&self) -> bool {
        self.csrf_enabled
    }
    async fn authenticate_with_csrf(
        &self,
        headers: &HeaderMap,
        csrf_header: &str,
        _: &OperationContext,
    ) -> ApiResult<PrincipalContext> {
        self.csrf.fetch_add(1, Ordering::SeqCst);
        let principal = Self::verify(headers)?;
        if !self.omit_csrf_check
            && headers.get(csrf_header) != Some(&HeaderValue::from_static("fixture-synchronizer"))
        {
            return Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "Access is denied.",
            ));
        }
        Ok(principal)
    }
}

#[derive(Default)]
struct Lifecycle {
    starts: AtomicUsize,
    stops: AtomicUsize,
}
struct ManagedVerifier {
    life: Arc<Lifecycle>,
    actual: SecurityScheme,
    csrf: bool,
    fail: bool,
}
#[async_trait]
impl Resource for ManagedVerifier {
    type Handle = FixtureVerifier;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.life.starts.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(ResourceError);
        }
        Ok(FixtureVerifier {
            scheme: self.actual.clone(),
            ..FixtureVerifier::cookie(self.csrf)
        })
    }
    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        self.life.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
struct OtherResource(Arc<Lifecycle>);
#[async_trait]
impl Resource for OtherResource {
    type Handle = usize;
    async fn start(&self, _: &Registry) -> Result<usize, ResourceError> {
        self.0.starts.fetch_add(1, Ordering::SeqCst);
        Ok(7)
    }
    async fn stop(&self, _: Arc<usize>) -> Result<(), ResourceError> {
        self.0.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
fn protected(method: HttpMethod, contract: Contract) -> Endpoint {
    Endpoint::new(method, "/private", Access::Authenticated, 200).contract(contract)
}
fn input(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::COOKIE, "fixture-session=accepted")
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn resource_key_and_principal_policy_errors_are_detected_before_io() {
    for name in ["verifier", "unrelated"] {
        let life = Arc::new(Lifecycle::default());
        let api = Api::new("wrong binding")
            .resource(ResourceSpec::new(name, OtherResource(life.clone())))
            .authenticator_resource(&KEY, scheme())
            .route(protected(HttpMethod::Get, Contract::default()), || async {});
        assert!(api.check().is_err());
        assert!(api.build().await.is_err());
        assert_eq!(life.starts.load(Ordering::SeqCst), 0);
    }
    let life = Arc::new(Lifecycle::default());
    let api = Api::new("wrong policy")
        .resource(ResourceSpec::new("other", OtherResource(life.clone())))
        .authenticator(FixtureVerifier::cookie(false))
        .route(
            Endpoint::new(HttpMethod::Get, "/", Access::Public, 200)
                .contract(Contract::default().requires_verified_principal()),
            |_: AuthenticatedRequest| async {},
        );
    assert!(api.check().is_err());
    assert!(api.build().await.is_err());
    assert_eq!(life.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn resource_authenticator_uses_the_same_owned_handle_and_stops_once() {
    let life = Arc::new(Lifecycle::default());
    let running = Api::new("shared binding")
        .resource(KEY.spec(ManagedVerifier {
            life: life.clone(),
            actual: scheme(),
            csrf: true,
            fail: false,
        }))
        .authenticator_resource(&KEY, scheme())
        .route(
            protected(
                HttpMethod::Get,
                Contract::default().requires_verified_principal(),
            ),
            |_: AuthenticatedRequest, State(state): State<AppState>| async move {
                let verifier = KEY.require(state.resources()).unwrap();
                assert_eq!(verifier.normal.load(Ordering::SeqCst), 1);
                assert_eq!(verifier.csrf.load(Ordering::SeqCst), 0);
                StatusCode::OK
            },
        )
        .build()
        .await
        .unwrap();
    assert_eq!(
        running
            .router()
            .oneshot(input("GET", "/private"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    running.shutdown().await.unwrap();
    assert_eq!(life.starts.load(Ordering::SeqCst), 1);
    assert_eq!(life.stops.load(Ordering::SeqCst), 1);
}

#[cfg(all(feature = "byte-streams", feature = "schema-validation"))]
#[tokio::test]
async fn resource_cookie_bytes_keep_csrf_headers_schema_and_capacity_ownership() {
    use apikit_rs::{
        axum::{body::Bytes, response::IntoResponse},
        byte_streams::{ByteCapacityPolicy, ByteDownload, ByteUpload},
        ByteStreamContract, Config, SchemaValidation,
    };

    let life = Arc::new(Lifecycle::default());
    let handlers = Arc::new(AtomicUsize::new(0));
    let called = handlers.clone();
    let running = Api::new("integrated cookie byte ownership")
        .config(Config {
            max_concurrent_requests: 4,
            ..Config::default()
        })
        .resource(KEY.spec(ManagedVerifier {
            life: life.clone(),
            actual: scheme(),
            csrf: true,
            fail: false,
        }))
        .authenticator_resource(&KEY, scheme())
        .byte_capacity(ByteCapacityPolicy {
            max_transfers: 1,
            max_transfers_per_tenant: 1,
            max_buffered_bytes: 32,
            max_buffered_bytes_per_tenant: 32,
            max_tenants: 1,
        })
        .schema_validation(SchemaValidation::new(32))
        .route(
            protected(
                HttpMethod::Post,
                Contract::default()
                    .requires_verified_principal()
                    .csrf(CSRF)
                    .private_no_store()
                    .request_bytes(ByteStreamContract::new(16, 16, 16))
                    .response_bytes(ByteStreamContract::new(16, 16, 16))
                    .response_header(
                        200,
                        "x-transfer",
                        json!({"type":"string", "const":"verified"}),
                    ),
            ),
            move |_: AuthenticatedRequest, mut upload: ByteUpload<16>| {
                let called = called.clone();
                async move {
                    called.fetch_add(1, Ordering::SeqCst);
                    let mut payload = Vec::new();
                    while let Some(chunk) = upload.next_chunk().await? {
                        payload.extend_from_slice(&chunk);
                    }
                    let omit_header = payload == b"omit-header";
                    let mut response =
                        ByteDownload::bytes(Bytes::from(payload), 16)?.into_response();
                    if !omit_header {
                        response
                            .headers_mut()
                            .insert("x-transfer", HeaderValue::from_static("verified"));
                    }
                    Ok::<_, ApiError>(response)
                }
            },
        )
        .build()
        .await
        .unwrap();
    let request = |cookie: bool, csrf: bool, body: &'static str| {
        let mut request = Request::builder()
            .method("POST")
            .uri("/private")
            .header(header::CONTENT_TYPE, "application/octet-stream");
        if cookie {
            request = request.header(header::COOKIE, "fixture-session=accepted");
        }
        if csrf {
            request = request.header(CSRF, "fixture-synchronizer");
        }
        request.body(Body::from(body)).unwrap()
    };
    let retained = running
        .router()
        .oneshot(request(true, true, "bytes"))
        .await
        .unwrap();
    assert_eq!(retained.status(), StatusCode::OK);
    assert_eq!(
        retained.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(retained.headers()["x-transfer"], "verified");
    // A retained byte body fills byte capacity, while authentication and CSRF
    // still precede its admission and no rejected request reaches the handler.
    for (cookie, csrf, expected) in [
        (false, false, StatusCode::UNAUTHORIZED),
        (true, false, StatusCode::FORBIDDEN),
        (true, true, StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = running
            .router()
            .oneshot(request(cookie, csrf, "bytes"))
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let _ = to_bytes(response.into_body(), 4096).await.unwrap();
    }
    assert_eq!(handlers.load(Ordering::SeqCst), 1);
    let payload = to_bytes(retained.into_body(), 16).await.unwrap();
    assert_eq!(payload.as_ref(), b"bytes");
    drop(payload);
    let rejected = running
        .router()
        .oneshot(request(true, true, "omit-header"))
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let _ = to_bytes(rejected.into_body(), 4096).await.unwrap();
    let recovered = running
        .router()
        .oneshot(request(true, true, "again"))
        .await
        .unwrap();
    assert_eq!(recovered.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(recovered.into_body(), 16).await.unwrap().as_ref(),
        b"again"
    );
    running.shutdown().await.unwrap();
    assert_eq!(life.starts.load(Ordering::SeqCst), 1);
    assert_eq!(life.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_post_start_authenticator_bind_awaits_existing_resource_cleanup() {
    for (actual, csrf, fail, contract) in [
        (SecurityScheme::Bearer, true, false, Contract::default()),
        (scheme(), false, false, Contract::default().csrf(CSRF)),
        (scheme(), true, true, Contract::default()),
        (
            scheme(),
            true,
            false,
            Contract::default().requires_authenticated_context(),
        ),
    ] {
        let life = Arc::new(Lifecycle::default());
        let api = Api::new("failed binding")
            .resource(
                KEY.spec(ManagedVerifier {
                    life: life.clone(),
                    actual,
                    csrf,
                    fail,
                })
                .optional(),
            )
            .resource(ResourceSpec::new("other", OtherResource(life.clone())))
            .authenticator_resource(&KEY, scheme())
            .route(protected(HttpMethod::Get, contract), || async {});
        assert!(api.check().is_ok());
        assert!(api.build().await.is_err());
        assert_eq!(life.starts.load(Ordering::SeqCst), 2);
        assert_eq!(life.stops.load(Ordering::SeqCst), if fail { 1 } else { 2 });
    }
}

#[test]
fn cookie_csrf_and_verified_handler_contracts_fail_closed_during_check() {
    for contract in [
        Contract::default(),
        Contract::default().csrf("cookie"),
        Contract::default().csrf(""),
    ] {
        assert!(Api::new("unsafe cookie")
            .authenticator(FixtureVerifier::cookie(true))
            .route(protected(HttpMethod::Post, contract), || async {})
            .check()
            .is_err());
    }
    assert!(Api::new("stateful GET")
        .authenticator(FixtureVerifier::cookie(true))
        .route(
            protected(HttpMethod::Get, Contract::default().protocol_transition()),
            || async {}
        )
        .check()
        .is_err());
    assert!(Api::new("unsupported csrf")
        .authenticator(FixtureVerifier::cookie(false))
        .route(
            protected(HttpMethod::Post, Contract::default().csrf(CSRF)),
            || async {}
        )
        .check()
        .is_err());
    assert!(Api::new("wrong cookie case")
        .authenticator(FixtureVerifier::cookie(true))
        .route(
            protected(
                HttpMethod::Get,
                Contract::default().security(SecurityScheme::Cookie {
                    name: COOKIE.to_ascii_lowercase()
                })
            ),
            || async {}
        )
        .check()
        .is_err());
    assert!(Api::new("principal without verifier")
        .route(
            protected(
                HttpMethod::Get,
                Contract::default().requires_verified_principal()
            ),
            || async {}
        )
        .check()
        .is_err());
    let bearer = FixtureVerifier {
        scheme: SecurityScheme::Bearer,
        ..FixtureVerifier::cookie(true)
    };
    assert!(Api::new("wrong transport")
        .authenticator(bearer)
        .route(
            protected(HttpMethod::Post, Contract::default().csrf(CSRF)),
            || async {}
        )
        .check()
        .is_err());
}

#[test]
fn borrowed_contract_check_keeps_effective_security_and_original_schema_constraints() {
    for (actual, declared) in [
        (
            SecurityScheme::OpenIdConnect {
                discovery_url: "https://issuer.example.test/.well-known/openid-configuration"
                    .into(),
            },
            SecurityScheme::Bearer,
        ),
        (
            SecurityScheme::ApiKeyHeader {
                name: "x-api-key".into(),
            },
            SecurityScheme::ApiKeyHeader {
                name: "X-API-Key".into(),
            },
        ),
        (scheme(), scheme()),
    ] {
        let response = json!({"type":"object", "required":["value"],
            "properties":{"value":{"type":"integer", "minimum":7}},
            "additionalProperties":false});
        let api = Api::new("borrowed contracts")
            .authenticator(FixtureVerifier {
                scheme: actual.clone(),
                ..FixtureVerifier::cookie(true)
            })
            .route(
                protected(
                    HttpMethod::Get,
                    Contract::default()
                        .security(declared)
                        .response_json(response.clone())
                        .problem(403),
                ),
                || async {},
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/inherited", Access::Authenticated, 200),
                || async {},
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/public", Access::Public, 200),
                || async {},
            );
        assert!(api.check().is_ok());
        let before = api.openapi().unwrap();
        assert!(api.check().is_ok());
        assert_eq!(api.openapi().unwrap(), before);
        let endpoints = api.endpoints();
        assert_eq!(endpoints[0].contract.security.as_ref(), Some(&actual));
        assert_eq!(endpoints[1].contract.security.as_ref(), Some(&actual));
        assert!(endpoints[2].contract.security.is_none());
        assert_eq!(endpoints[0].contract.response_schema, Some(response));
        assert_eq!(
            endpoints[0].contract.responses[0].schema["properties"]["status"]["const"],
            403
        );
        assert_eq!(
            before["paths"]["/private"]["get"]["security"],
            before["paths"]["/inherited"]["get"]["security"]
        );
    }
}

#[tokio::test]
async fn borrowed_contract_failures_still_precede_resource_startup() {
    for contract in [
        Contract::default().security(SecurityScheme::Bearer),
        Contract::default().response_json(json!({"$ref":"#/$defs/missing"})),
        Contract::default().response(
            403,
            "application/problem+json",
            json!({"$ref":"https://schema.example.test/error"}),
        ),
    ] {
        let life = Arc::new(Lifecycle::default());
        let api = Api::new("invalid borrowed contract")
            .resource(KEY.spec(ManagedVerifier {
                life: life.clone(),
                actual: scheme(),
                csrf: true,
                fail: false,
            }))
            .authenticator_resource(&KEY, scheme())
            .route(protected(HttpMethod::Get, contract), || async {});
        assert!(api.check().is_err());
        assert!(api.build().await.is_err());
        assert_eq!(life.starts.load(Ordering::SeqCst), 0);
        assert_eq!(life.stops.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn csrf_uses_only_the_combined_hook_and_denied_responses_are_not_stored() {
    let life = Arc::new(Lifecycle::default());
    let handlers = Arc::new(AtomicUsize::new(0));
    let hits = handlers.clone();
    let running = Api::new("csrf")
        .resource(KEY.spec(ManagedVerifier {
            life: life.clone(),
            actual: scheme(),
            csrf: true,
            fail: false,
        }))
        .authenticator_resource(&KEY, scheme())
        .route(
            protected(
                HttpMethod::Post,
                Contract::default().csrf(CSRF).private_no_store(),
            ),
            move |_: AuthenticatedRequest, State(state): State<AppState>| {
                let hits = hits.clone();
                async move {
                    let verifier = KEY.require(state.resources()).unwrap();
                    assert_eq!(verifier.normal.load(Ordering::SeqCst), 0);
                    assert_eq!(verifier.csrf.load(Ordering::SeqCst), 4);
                    hits.fetch_add(1, Ordering::SeqCst);
                    StatusCode::OK
                }
            },
        )
        .build()
        .await
        .unwrap();
    for value in [
        None,
        Some(""),
        Some("not-the-token"),
        Some("fixture-synchronizer"),
    ] {
        let mut request = input("POST", "/private");
        if let Some(value) = value {
            request
                .headers_mut()
                .insert(CSRF, HeaderValue::from_str(value).unwrap());
        }
        let response = running.router().oneshot(request).await.unwrap();
        assert_eq!(
            response.status(),
            if value == Some("fixture-synchronizer") {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            }
        );
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        assert!(
            !String::from_utf8_lossy(&to_bytes(response.into_body(), 4096).await.unwrap())
                .contains("fixture-synchronizer")
        );
    }
    let mut repeated = input("POST", "/private");
    repeated
        .headers_mut()
        .append(CSRF, HeaderValue::from_static("fixture-synchronizer"));
    repeated
        .headers_mut()
        .append(CSRF, HeaderValue::from_static("fixture-synchronizer"));
    assert_eq!(
        running.router().oneshot(repeated).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(handlers.load(Ordering::SeqCst), 1);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn authentication_precedes_csrf_but_adapters_cannot_skip_the_declared_shape() {
    async fn denied_request() -> StatusCode {
        panic!("denied request reached handler")
    }

    let running = Api::new("authentication before csrf")
        .authenticator(FixtureVerifier {
            omit_csrf_check: true,
            ..FixtureVerifier::cookie(true)
        })
        .route(
            protected(
                HttpMethod::Post,
                Contract::default().csrf(CSRF).private_no_store(),
            ),
            denied_request,
        )
        .build()
        .await
        .unwrap();
    let anonymous = Request::builder()
        .method("POST")
        .uri("/private")
        .body(Body::empty())
        .unwrap();
    let response = running.router().oneshot(anonymous).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Session");
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    drop(response);
    for shape in ["missing", "empty", "repeated", "oversized"] {
        let mut request = input("POST", "/private");
        match shape {
            "empty" => {
                request
                    .headers_mut()
                    .insert(CSRF, HeaderValue::from_static(""));
            }
            "repeated" => {
                request
                    .headers_mut()
                    .append(CSRF, HeaderValue::from_static("fixture-synchronizer"));
                request
                    .headers_mut()
                    .append(CSRF, HeaderValue::from_static("fixture-synchronizer"));
            }
            "oversized" => {
                request
                    .headers_mut()
                    .insert(CSRF, HeaderValue::from_str(&"x".repeat(8193)).unwrap());
            }
            _ => {}
        }
        let response = running.router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert!(!response.headers().contains_key(header::WWW_AUTHENTICATE));
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        drop(response);
    }
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn redirect_and_response_header_contracts_share_runtime_and_openapi() {
    let hits = Arc::new(AtomicUsize::new(0));
    let dispatched = hits.clone();
    let api = Api::new("protocol")
        .route(
            Endpoint::new(HttpMethod::Get, "/login", Access::Public, 303).contract(
                Contract::default()
                    .redirect()
                    .protocol_transition()
                    .private_no_store()
                    .deprecation(Deprecation::new(1_688_169_599)),
            ),
            move || {
                let dispatched = dispatched.clone();
                async move {
                    dispatched.fetch_add(1, Ordering::SeqCst);
                    Redirect::to("https://identity.example.test/authorize")
                }
            },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/me", Access::Public, 200).contract(
                Contract::default().response_header(
                    200,
                    "X-CSRF-Token",
                    json!({"type":"string", "minLength":1, "maxLength":256}),
                ),
            ),
            || async { [("x-csrf-token", "fixture-synchronizer")] },
        );
    let spec = api.openapi().unwrap();
    let login = &spec["paths"]["/login"]["get"];
    assert_eq!(login["x-apikit-protocol-transition"], true);
    assert_eq!(login["x-apikit-private-no-store"], true);
    assert!(login["responses"].get("default").is_none());
    assert!(login["responses"]["303"].get("content").is_none());
    assert!(login["responses"]["4XX"]["content"]["application/problem+json"].is_object());
    assert!(login["responses"]["5XX"]["content"]["application/problem+json"].is_object());
    assert!(spec["paths"]["/me"]["get"]["responses"]["default"].is_object());
    assert_eq!(
        login["responses"]["303"]["headers"]["Location"]["required"],
        true
    );
    assert!(login["responses"]["303"]["headers"]["Deprecation"].is_object());
    assert_eq!(
        spec["paths"]["/me"]["get"]["responses"]["200"]["headers"]["x-csrf-token"]["required"],
        true
    );
    assert!(!spec.to_string().contains("fixture-synchronizer"));
    let running = api.build().await.unwrap();
    for (method, expected) in [
        ("HEAD", StatusCode::METHOD_NOT_ALLOWED),
        ("GET", StatusCode::SEE_OTHER),
    ] {
        let response = running
            .router()
            .oneshot(input(method, "/login"))
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
    }
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        running
            .router()
            .oneshot(input("GET", "/me"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn malformed_declared_redirects_or_required_headers_fail_with_safe_errors() {
    for (location, body) in [(None, ""), (Some("/complete"), "unexpected body")] {
        let running = Api::new("invalid redirect")
            .route(
                Endpoint::new(HttpMethod::Get, "/", Access::Public, 302)
                    .contract(Contract::default().redirect()),
                move || async move {
                    let mut headers = HeaderMap::new();
                    if let Some(location) = location {
                        headers.insert(header::LOCATION, HeaderValue::from_static(location));
                    }
                    (StatusCode::FOUND, headers, body)
                },
            )
            .build()
            .await
            .unwrap();
        assert_eq!(
            running
                .router()
                .oneshot(input("GET", "/"))
                .await
                .unwrap()
                .status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        running.shutdown().await.unwrap();
    }
    let running = Api::new("missing header")
        .route(
            Endpoint::new(HttpMethod::Get, "/", Access::Public, 200).contract(
                Contract::default().response_header(200, "x-csrf-token", json!({"type":"string"})),
            ),
            || async {},
        )
        .build()
        .await
        .unwrap();
    assert_eq!(
        running
            .router()
            .oneshot(input("GET", "/"))
            .await
            .unwrap()
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    running.shutdown().await.unwrap();
}

#[test]
fn cookie_openapi_and_explicit_response_contracts_are_validated_offline() {
    let api = Api::new("cookie metadata")
        .authenticator(FixtureVerifier::cookie(true))
        .route(
            protected(HttpMethod::Post, Contract::default().csrf(CSRF)),
            || async {},
        );
    let spec = api.openapi().unwrap();
    let security = &spec["components"]["securitySchemes"][format!("cookie_{COOKIE}")];
    assert_eq!(security["in"], "cookie");
    assert_eq!(security["name"], COOKIE);
    assert_eq!(
        spec["paths"]["/private"]["post"]["parameters"][0]["name"],
        CSRF
    );
    assert_eq!(
        spec["paths"]["/private"]["post"]["parameters"][0]["required"],
        true
    );
    for (status, contract) in [
        (302, Contract::default()),
        (200, Contract::default().redirect()),
        (
            303,
            Contract::default()
                .redirect()
                .response_json(json!({"type":"string"})),
        ),
        (
            200,
            Contract::default().response_header(200, "content-length", json!({"type":"string"})),
        ),
        (
            200,
            Contract::default().response_header(200, "x-value", json!({"type":"integer"})),
        ),
    ] {
        assert!(Api::new("invalid response")
            .route(
                Endpoint::new(HttpMethod::Get, "/", Access::Public, status).contract(contract),
                || async {}
            )
            .check()
            .is_err());
    }
}

struct ContextVerifier {
    calls: Arc<AtomicUsize>,
    payload: bool,
}
#[async_trait]
impl Authenticator for ContextVerifier {
    async fn authenticate(
        &self,
        _: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        panic!("context path must not perform a second authentication")
    }
    fn security_scheme(&self) -> SecurityScheme {
        scheme()
    }
    fn supports_csrf(&self) -> bool {
        true
    }
    fn provides_request_context(&self) -> bool {
        true
    }
    async fn authenticate_request(
        &self,
        headers: &HeaderMap,
        csrf: Option<&str>,
        context: &OperationContext,
    ) -> ApiResult<VerifiedAuthentication> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let verified = FixtureVerifier::verify(headers)?;
        if let Some(csrf) = csrf {
            assert_eq!(csrf, CSRF);
            if headers.get(csrf) != Some(&HeaderValue::from_static("fixture-synchronizer")) {
                return Err(ApiError::new(
                    StatusCode::FORBIDDEN,
                    "forbidden",
                    "Access is denied.",
                ));
            }
        }
        let result = VerifiedAuthentication::new(verified);
        Ok(if self.payload {
            result.with_context(context.deadline())
        } else {
            result
        })
    }
}

#[tokio::test]
async fn sealed_context_avoids_second_authentication_and_keeps_managed_deadline() {
    let calls = Arc::new(AtomicUsize::new(0));
    let api = Api::new("context capability")
        .authenticator(FixtureVerifier::cookie(true))
        .route(
            protected(
                HttpMethod::Get,
                Contract::default().requires_authenticated_context(),
            ),
            || async {},
        );
    assert!(api.check().is_err());
    let running = Api::new("request-only context")
        .authenticator(ContextVerifier { calls: calls.clone(), payload: true })
        .route(protected(HttpMethod::Post, Contract::default().csrf(CSRF).requires_authenticated_context()),
            |request: AuthenticatedRequest, AuthenticatedContext(deadline): AuthenticatedContext<tokio::time::Instant>| async move {
                assert_eq!(*deadline, request.operation.deadline());
                assert_eq!(request.principal.subject().as_str(), "fixture");
                StatusCode::OK
            })
        .build().await.unwrap();
    let anonymous = Request::builder()
        .method("POST")
        .uri("/private")
        .body(Body::empty())
        .unwrap();
    let denied = running.router().oneshot(anonymous).await.unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(denied.headers()[header::WWW_AUTHENTICATE], "Session");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    drop(denied);
    let missing = running
        .router()
        .oneshot(input("POST", "/private"))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::FORBIDDEN);
    assert!(!missing.headers().contains_key(header::WWW_AUTHENTICATE));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    drop(missing);
    let mut request = input("POST", "/private");
    request
        .headers_mut()
        .insert(CSRF, HeaderValue::from_static("fixture-synchronizer"));
    request
        .extensions_mut()
        .insert(String::from("untrusted-context"));
    assert_eq!(
        running.router().oneshot(request).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn missing_wrong_or_public_authenticated_context_fails_safely() {
    async fn missing_context(_: AuthenticatedContext<String>) -> StatusCode {
        panic!("missing or wrong type reached handler")
    }

    async fn public_context(_: AuthenticatedContext<String>) -> StatusCode {
        panic!("public route fabricated trusted context")
    }

    for payload in [false, true] {
        let running = Api::new("wrong context type")
            .authenticator(ContextVerifier {
                calls: Arc::new(AtomicUsize::new(0)),
                payload,
            })
            .route(
                protected(
                    HttpMethod::Get,
                    Contract::default().requires_authenticated_context(),
                ),
                missing_context,
            )
            .build()
            .await
            .unwrap();
        let mut request = input("GET", "/private");
        request
            .extensions_mut()
            .insert(String::from("untrusted-context"));
        let response = running.router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(
            !String::from_utf8_lossy(&to_bytes(response.into_body(), 4096).await.unwrap())
                .contains("untrusted-context")
        );
        running.shutdown().await.unwrap();
    }
    // Preserve raw-builder runtime fail-closed behavior when no explicit marker
    // is present; arbitrary custom Axum extractor types are not reflected.
    let running = Api::new("raw public context")
        .route(
            Endpoint::new(HttpMethod::Get, "/", Access::Public, 200),
            public_context,
        )
        .build()
        .await
        .unwrap();
    let mut request = input("GET", "/");
    request
        .extensions_mut()
        .insert(String::from("untrusted-context"));
    assert_eq!(
        running.router().oneshot(request).await.unwrap().status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    running.shutdown().await.unwrap();
}

#[cfg(all(
    feature = "http-cache",
    feature = "idempotency",
    feature = "cache-memory"
))]
#[test]
fn no_store_and_protocol_contracts_reject_cache_and_replay_policies() {
    use apikit_rs::{
        http_cache::{HttpCachePolicy, HttpCacheScope},
        idempotency::IdempotencyPolicy,
        integrations::{
            coordination::CoordinationConfig,
            memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
            memory_coordination::{MemoryCoordinationResource, MemoryCoordinationStore},
        },
        traffic::{
            CacheBackend, CoordinationBackend, HttpCacheRule, IdempotencyRule, IdempotencyScope,
            TrafficConfig, TrafficPolicy,
        },
    };
    for contract in [
        Contract::default().private_no_store(),
        Contract::default().protocol_transition(),
    ] {
        let api = Api::new("uncacheable protocol")
            .resource(ResourceSpec::new(
                "responses",
                MemoryCacheResource(MemoryCacheConfig::default()),
            ))
            .traffic(TrafficConfig::new("fixture"))
            .route_with_traffic(
                Endpoint::new(HttpMethod::Get, "/", Access::Public, 200).contract(contract.clone()),
                TrafficPolicy::new().http_cache(HttpCacheRule::new(
                    CacheBackend::resource::<MemoryCache>("responses"),
                    HttpCachePolicy::new(
                        HttpCacheScope::Public,
                        std::time::Duration::from_secs(30),
                    ),
                )),
                || async {},
            );
        assert!(api.check().unwrap_err().to_string().contains("HTTP cache"));
        let api = Api::new("unreplayable protocol")
            .resource(ResourceSpec::new(
                "coordination",
                MemoryCoordinationResource(CoordinationConfig::default()),
            ))
            .authenticator(FixtureVerifier {
                scheme: SecurityScheme::Bearer,
                ..FixtureVerifier::cookie(false)
            })
            .traffic(TrafficConfig::new("fixture"))
            .route_with_traffic(
                protected(HttpMethod::Post, contract),
                TrafficPolicy::new().idempotency(IdempotencyRule::new(
                    CoordinationBackend::resource::<MemoryCoordinationStore>("coordination"),
                    IdempotencyPolicy::default(),
                    IdempotencyScope::Principal,
                )),
                || async {},
            );
        assert!(api
            .check()
            .unwrap_err()
            .to_string()
            .contains("cannot use idempotency replay"));
    }
}
