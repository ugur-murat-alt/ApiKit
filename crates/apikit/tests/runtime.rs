use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::{HeaderMap, Request, StatusCode},
        Json,
    },
    prelude::*,
    Authorizer, Config,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tower::ServiceExt;

#[derive(Deserialize)]
struct Input {
    name: String,
}
impl Validate for Input {
    fn validate(&self) -> ApiResult<()> {
        if self.name.is_empty() {
            Err(ApiError::invalid("name is required"))
        } else {
            Ok(())
        }
    }
}
async fn create(ValidatedJson(input): ValidatedJson<Input>) -> (StatusCode, Json<Value>) {
    (StatusCode::CREATED, Json(json!({"name": input.name})))
}
fn post(body: &'static str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/users")
        .header("content-type", "application/json")
        .body(Body::from(body))
        .unwrap()
}
#[tokio::test]
async fn validates_json_and_sets_request_id() {
    let running = Api::new("test")
        .route(
            Endpoint::new(HttpMethod::Post, "/users", Access::Public, 201),
            create,
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(post(r#"{"name":"Ada"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(response.headers().contains_key("x-request-id"));
    drop(response);
    let response = running
        .router()
        .oneshot(post(r#"{"name":""}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    let data = to_bytes(response.into_body(), 4096).await.unwrap();
    let problem: Value = serde_json::from_slice(&data).unwrap();
    assert_eq!(problem["code"], "validation_failed");
    running.shutdown().await.unwrap();
}
#[test]
fn protected_endpoint_requires_authorizer() {
    let api = Api::new("test").route(
        Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
        || async { "private" },
    );
    assert!(api.check().is_err());
}
struct Deny;
#[async_trait]
impl Authorizer for Deny {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication required.",
        ))
    }
}
#[tokio::test]
async fn protected_endpoint_is_not_executed_on_denial() {
    let running = Api::new("test")
        .authorizer(Deny)
        .route(
            Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
            || async { (StatusCode::IM_A_TEAPOT, "handler must not execute") },
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/private")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    drop(response);
    running.shutdown().await.unwrap();
}
#[tokio::test]
async fn request_deadline_is_enforced() {
    let config = Config {
        request_timeout: Duration::from_millis(5),
        ..Config::default()
    };
    let running = Api::new("test")
        .config(config)
        .route(
            Endpoint::new(HttpMethod::Get, "/slow", Access::Public, 200),
            || async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                "slow"
            },
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(response);
    running.shutdown().await.unwrap();
}
#[test]
fn duplicate_and_ambiguous_routes_are_rejected() {
    let api = Api::new("test")
        .route(
            Endpoint::new(HttpMethod::Get, "/users/{id}", Access::Public, 200),
            || async { "a" },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/users/{name}", Access::Public, 200),
            || async { "b" },
        );
    assert!(api.check().is_err());
}

#[test]
fn smoke_fixture_must_not_resolve_to_a_more_specific_route() {
    let api = Api::new("test")
        .route(
            Endpoint::new(HttpMethod::Get, "/users/{id}", Access::Public, 200)
                .smoke(Smoke::new("/users/me")),
            || async { "id" },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/users/me", Access::Public, 200),
            || async { "me" },
        );
    assert!(api.check().is_err());
}

#[tokio::test]
async fn access_policy_is_per_method_not_per_path() {
    let running = Api::new("test")
        .authorizer(Deny)
        .route(
            Endpoint::new(HttpMethod::Get, "/users", Access::Public, 200),
            || async { "list" },
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/users", Access::Authenticated, 201),
            || async { StatusCode::CREATED },
        )
        .build()
        .await
        .unwrap();
    let read = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/users")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read.status(), StatusCode::OK);
    drop(read);
    let write = running
        .router()
        .oneshot(post(r#"{"name":"Ada"}"#))
        .await
        .unwrap();
    assert_eq!(write.status(), StatusCode::UNAUTHORIZED);
    drop(write);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn body_size_limit_rejects_oversized_request() {
    let config = Config {
        max_body_bytes: 8,
        ..Config::default()
    };
    let running = Api::new("test")
        .config(config)
        .route(
            Endpoint::new(HttpMethod::Post, "/users", Access::Public, 201),
            create,
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(post(r#"{"name":"Too long"}"#))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    drop(response);
    running.shutdown().await.unwrap();
}

#[test]
fn policy_and_contract_are_checked_without_io() {
    use apikit_rs::{Contract, PolicyProfile};
    let api = Api::new("test")
        .version("1.2.3")
        .policy(
            "read",
            PolicyProfile::new(Access::Public, Duration::from_secs(1), 2),
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/users/{id}", Access::Public, 200)
                .policy("read")
                .contract(
                    Contract::default()
                        .operation("getUser", "Get a user")
                        .path_parameter("id", json!({"type":"integer"}))
                        .response_json(json!({"type":"object"})),
                ),
            || async { Json(json!({})) },
        );
    let spec = api.openapi().unwrap();
    assert_eq!(spec["info"]["version"], "1.2.3");
    assert_eq!(
        spec["paths"]["/users/{id}"]["get"]["parameters"][0]["schema"]["type"],
        "integer"
    );
    let invalid = Api::new("test").route(
        Endpoint::new(HttpMethod::Get, "/x", Access::Public, 200).policy("missing"),
        || async { "x" },
    );
    assert!(invalid.check().is_err());
}

#[tokio::test]
async fn policy_deadline_tightens_global_budget() {
    use apikit_rs::PolicyProfile;
    let running = Api::new("test")
        .policy(
            "fast",
            PolicyProfile::new(Access::Public, Duration::from_millis(5), 1),
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/slow", Access::Public, 200).policy("fast"),
            || async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                "slow"
            },
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(Request::builder().uri("/slow").body(Body::empty()).unwrap())
        .await
        .unwrap();
    let problem: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(problem["code"], "policy_deadline_exceeded");
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn pagination_validates_query_and_overfetch() {
    use apikit_rs::{Page, PageQuery, ValidatedQuery};
    async fn page(ValidatedQuery(q): ValidatedQuery<PageQuery>) -> ApiResult<Json<Page<u32>>> {
        Ok(Json(Page::from_overfetch(vec![1, 2, 3], q)?))
    }
    let running = Api::new("test")
        .route(
            Endpoint::new(HttpMethod::Get, "/items", Access::Public, 200),
            page,
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/items?limit=2")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["next_offset"], 2);
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/items?limit=0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    drop(response);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn trace_records_validation_rejection_without_body() {
    let running = Api::new("test")
        .route(
            Endpoint::new(HttpMethod::Post, "/users", Access::Public, 201),
            create,
        )
        .build()
        .await
        .unwrap();
    let trace = apikit_rs::TraceCapture::default();
    let mut request = post(r#"{"name":""}"#);
    request.extensions_mut().insert(trace.clone());
    let response = running.router().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(trace
        .events()
        .iter()
        .any(|event| event.stage == "validation_json" && event.outcome == "rejected"));
    drop(response);
    running.shutdown().await.unwrap();
}
