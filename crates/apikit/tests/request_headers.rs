use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::{HeaderMap, Request, StatusCode},
    },
    Access, Api, ApiError, ApiResult, Authorizer, Endpoint, HeaderSpec, HeaderValueError,
    HttpMethod, OptionalRequestHeader, RequestHeader,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt;

#[derive(Clone)]
struct Label(String);
impl HeaderSpec for Label {
    const NAME: &'static str = "X-Label";
    const MAX_BYTES: usize = 12;
    fn schema() -> Value {
        json!({"type":"string", "minLength":1, "pattern":"^[a-z]+$"})
    }
    fn parse(value: &str) -> Result<Self, HeaderValueError> {
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_lowercase()) {
            return Err(HeaderValueError);
        }
        Ok(Self(value.into()))
    }
}

fn endpoint(path: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
}
fn request(path: &str, value: Option<&str>) -> Request<Body> {
    let mut request = Request::builder().uri(path);
    if let Some(value) = value {
        request = request.header("x-label", value);
    }
    request.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn required_optional_repeated_and_oversized_values_share_the_declared_contract() {
    let api = Api::new("headers")
        .route(
            endpoint("/required"),
            |RequestHeader(value): RequestHeader<Label>| async move { value.0 },
        )
        .request_header::<Label>(HttpMethod::Get, "/required")
        .route(
            endpoint("/optional"),
            |OptionalRequestHeader(value): OptionalRequestHeader<Label>| async move {
                value
                    .map(|value| value.0)
                    .unwrap_or_else(|| "absent".into())
            },
        )
        .optional_request_header::<Label>(HttpMethod::Get, "/optional");
    let document = api.openapi().unwrap();
    let parameter = &document["paths"]["/required"]["get"]["parameters"][0];
    assert_eq!(parameter["name"], "x-label");
    assert_eq!(parameter["required"], true);
    assert_eq!(parameter["schema"]["maxLength"], 12);
    assert_eq!(
        document["paths"]["/optional"]["get"]["parameters"][0]["required"],
        false
    );
    let running = api.build().await.unwrap();
    for (path, header, status) in [
        ("/required", Some("valid"), 200),
        ("/required", None, 400),
        ("/required", Some("confidential invalid"), 400),
        ("/required", Some("abcdefghijklmnop"), 400),
        ("/optional", None, 200),
        ("/optional", Some("valid"), 200),
        ("/optional", Some("INVALID"), 400),
    ] {
        let response = running
            .router()
            .oneshot(request(path, header))
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), status);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("confidential"));
    }
    let mut duplicate = request("/required", Some("first"));
    duplicate
        .headers_mut()
        .append("X-Label", "second".parse().unwrap());
    let response = running.router().oneshot(duplicate).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    drop(response);
    running.shutdown().await.unwrap();
}

#[test]
fn registration_rejects_unknown_routes_duplicate_names_and_transport_parameters() {
    assert!(Api::new("unknown")
        .request_header::<Label>(HttpMethod::Get, "/missing")
        .check()
        .is_err());
    assert!(Api::new("duplicate")
        .route(endpoint("/"), || async {})
        .request_header::<Label>(HttpMethod::Get, "/")
        .optional_request_header::<Label>(HttpMethod::Get, "/")
        .check()
        .is_err());
    #[derive(Clone)]
    struct Host;
    impl HeaderSpec for Host {
        const NAME: &'static str = "Host";
        fn schema() -> Value {
            json!({"type":"string"})
        }
        fn parse(_: &str) -> Result<Self, HeaderValueError> {
            Ok(Self)
        }
    }
    assert!(Api::new("transport")
        .route(endpoint("/"), || async {})
        .request_header::<Host>(HttpMethod::Get, "/")
        .check()
        .is_err());
}

struct Deny;
#[async_trait]
impl Authorizer for Deny {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "denied",
            "Authentication required.",
        ))
    }
}

#[tokio::test]
async fn authentication_precedes_header_validation_and_handlers_cannot_skip_it() {
    let running = Api::new("order")
        .authorizer(Deny)
        .route(
            Endpoint::new(HttpMethod::Get, "/protected", Access::Authenticated, 200),
            || async { StatusCode::IM_A_TEAPOT },
        )
        .request_header::<Label>(HttpMethod::Get, "/protected")
        .route(endpoint("/declared"), || async { "handler ignores header" })
        .request_header::<Label>(HttpMethod::Get, "/declared")
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(request("/protected", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    drop(response);
    let response = running
        .router()
        .oneshot(request("/declared", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    drop(response);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn registered_value_is_parsed_once_and_moved_into_the_extractor() {
    static PARSES: AtomicUsize = AtomicUsize::new(0);
    #[derive(Clone)]
    struct Counted;
    impl HeaderSpec for Counted {
        const NAME: &'static str = "x-label";
        fn schema() -> Value {
            json!({"type":"string"})
        }
        fn parse(_: &str) -> Result<Self, HeaderValueError> {
            PARSES.fetch_add(1, Ordering::SeqCst);
            Ok(Self)
        }
    }
    let running = Api::new("once")
        .route(endpoint("/"), |_: RequestHeader<Counted>| async { "ok" })
        .request_header::<Counted>(HttpMethod::Get, "/")
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(request("/", Some("once")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(PARSES.load(Ordering::SeqCst), 1);
    drop(response);
    running.shutdown().await.unwrap();
}

#[cfg(all(feature = "http-cache", feature = "cache-memory"))]
#[tokio::test]
async fn cached_responses_still_require_the_header_before_lookup() {
    use apikit_rs::{
        core::ResourceSpec,
        http_cache::{HttpCachePolicy, HttpCacheScope},
        integrations::memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
        traffic::{CacheBackend, HttpCacheRule, TrafficConfig, TrafficPolicy},
    };
    let running = Api::new("cached headers")
        .resource(ResourceSpec::new(
            "cache",
            MemoryCacheResource(MemoryCacheConfig::default()),
        ))
        .traffic(TrafficConfig::new("header-fixture"))
        .route_with_traffic(
            endpoint("/"),
            TrafficPolicy::new().http_cache(HttpCacheRule::new(
                CacheBackend::resource::<MemoryCache>("cache"),
                HttpCachePolicy::new(HttpCacheScope::Public, std::time::Duration::from_secs(30)),
            )),
            || async { "cached" },
        )
        .request_header::<Label>(HttpMethod::Get, "/")
        .build()
        .await
        .unwrap();
    for header in [Some("valid"), None, Some("INVALID"), Some("valid")] {
        let response = running
            .router()
            .oneshot(request("/", header))
            .await
            .unwrap();
        assert_eq!(
            response.status().as_u16(),
            if header == Some("valid") { 200 } else { 400 }
        );
        // Consume the real response body so successful origins can be cached.
        let _ = to_bytes(response.into_body(), 4096).await.unwrap();
    }
    running.shutdown().await.unwrap();
}

#[cfg(all(feature = "idempotency", feature = "cache-memory"))]
#[tokio::test]
async fn replay_does_not_bypass_header_validation_or_repeat_the_business_effect() {
    use apikit_rs::{
        core::ResourceSpec,
        idempotency::IdempotencyPolicy,
        integrations::{
            coordination::CoordinationConfig,
            memory_coordination::{MemoryCoordinationResource, MemoryCoordinationStore},
        },
        traffic::{
            CoordinationBackend, IdempotencyRule, IdempotencyScope, TrafficConfig, TrafficPolicy,
            TrustedScope,
        },
    };
    use std::sync::Arc;
    struct FixtureAuthorization;
    #[async_trait]
    impl Authorizer for FixtureAuthorization {
        async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
            Ok(())
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let handler_calls = calls.clone();
    let running = Api::new("replay headers")
        .authorizer(FixtureAuthorization)
        .resource(ResourceSpec::new(
            "coordination",
            MemoryCoordinationResource(CoordinationConfig::default()),
        ))
        .traffic(TrafficConfig::new("header-replay-fixture"))
        .route_with_traffic(
            Endpoint::new(HttpMethod::Post, "/", Access::Authenticated, 201),
            TrafficPolicy::new().idempotency(IdempotencyRule::new(
                CoordinationBackend::resource::<MemoryCoordinationStore>("coordination"),
                IdempotencyPolicy::default(),
                IdempotencyScope::Principal,
            )),
            move || {
                let calls = handler_calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    (StatusCode::CREATED, "created once")
                }
            },
        )
        .request_header::<Label>(HttpMethod::Post, "/")
        .build()
        .await
        .unwrap();
    for header in [Some("valid"), None, Some("INVALID"), Some("valid")] {
        let mut request = request("/", header);
        *request.method_mut() = apikit_rs::axum::http::Method::POST;
        request
            .headers_mut()
            .insert("idempotency-key", "one-operation".parse().unwrap());
        // Test-only trusted adapter assertion, never inferred from wire headers.
        request.extensions_mut().insert(
            TrustedScope::from_verified_identity("fixture-tenant", "fixture-principal").unwrap(),
        );
        let response = running.router().oneshot(request).await.unwrap();
        assert_eq!(
            response.status().as_u16(),
            if header == Some("valid") { 201 } else { 400 }
        );
        let _ = to_bytes(response.into_body(), 4096).await.unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    running.shutdown().await.unwrap();
}
