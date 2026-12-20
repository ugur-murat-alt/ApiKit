use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        extract::{Path, Query},
        http::{header, Request, StatusCode},
        response::Response,
        Json,
    },
    prelude::*,
    Config,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;
use tower::ServiceExt;

const PRIVATE_INPUT: &str = "private-input-must-not-be-reflected";

fn endpoint(method: HttpMethod, path: &str) -> Endpoint {
    Endpoint::new(method, path, Access::Public, 200)
}

fn request(method: &str, uri: &str, body: &str, content_type: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder.body(Body::from(body.to_owned())).unwrap()
}

async fn problem(response: Response, status: StatusCode, code: &str) -> Value {
    assert_eq!(response.status(), status);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/problem+json"
    );
    let id = response.headers()["x-request-id"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(uuid::Uuid::parse_str(&id).is_ok());
    let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains(PRIVATE_INPUT));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["type"], "about:blank");
    assert_eq!(body["title"], status.canonical_reason().unwrap());
    assert_eq!(body["status"], status.as_u16());
    assert_eq!(body["code"], code);
    assert_eq!(body["request_id"], id);
    assert_eq!(body["instance"], format!("urn:uuid:{id}"));
    body
}

#[tokio::test]
async fn routing_errors_have_correlated_problems_and_retain_allow() {
    let running = Api::new("routing")
        .route(endpoint(HttpMethod::Get, "/items"), || async { "items" })
        .route(endpoint(HttpMethod::Post, "/items"), || async { "created" })
        .build()
        .await
        .unwrap();

    let missing = running
        .router()
        .oneshot(request(
            "GET",
            &format!("/missing?token={PRIVATE_INPUT}"),
            "",
            None,
        ))
        .await
        .unwrap();
    problem(missing, StatusCode::NOT_FOUND, "not_found").await;

    let wrong_method = running
        .router()
        .oneshot(request("DELETE", "/items", "", None))
        .await
        .unwrap();
    let allow = wrong_method.headers()[header::ALLOW].to_str().unwrap();
    for expected in ["GET", "HEAD", "POST"] {
        assert!(allow.split(',').any(|method| method.trim() == expected));
    }
    problem(
        wrong_method,
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
    )
    .await;
    running.shutdown().await.unwrap();
}

#[derive(Deserialize)]
struct Count {
    count: u32,
}

impl Validate for Count {
    fn validate(&self) -> ApiResult<()> {
        if self.count == 0 {
            Err(ApiError::invalid("count must be positive"))
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn standard_extractor_rejections_are_normalized_without_input_details() {
    let running = Api::new("extractors")
        .route(
            endpoint(HttpMethod::Post, "/json"),
            |Json(input): Json<Count>| async move { input.count.to_string() },
        )
        .route(
            endpoint(HttpMethod::Get, "/query"),
            |Query(input): Query<Count>| async move { input.count.to_string() },
        )
        .route(
            endpoint(HttpMethod::Get, "/path/{id}"),
            |Path(id): Path<u32>| async move { id.to_string() },
        )
        .build()
        .await
        .unwrap();

    let cases = [
        (
            "POST",
            "/json".into(),
            "{".into(),
            Some("application/json"),
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            "POST",
            "/json".into(),
            format!(r#"{{"count":"{PRIVATE_INPUT}"}}"#),
            Some("application/json"),
            StatusCode::UNPROCESSABLE_ENTITY,
            "unprocessable_entity",
        ),
        (
            "POST",
            "/json".into(),
            "{}".into(),
            None,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
        ),
        (
            "GET",
            format!("/query?count={PRIVATE_INPUT}"),
            String::new(),
            None,
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
        (
            "GET",
            format!("/path/{PRIVATE_INPUT}"),
            String::new(),
            None,
            StatusCode::BAD_REQUEST,
            "bad_request",
        ),
    ];
    for (method, path, body, content_type, status, code) in cases {
        let response = running
            .router()
            .oneshot(request(method, &path, &body, content_type))
            .await
            .unwrap();
        problem(response, status, code).await;
    }
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn declared_and_consumed_body_limits_use_the_same_problem_code() {
    let running = Api::new("body limit")
        .config(Config {
            max_body_bytes: 8,
            ..Config::default()
        })
        .route(
            endpoint(HttpMethod::Post, "/raw"),
            |Json(input): Json<Count>| async move { input.count.to_string() },
        )
        .route(
            endpoint(HttpMethod::Post, "/validated"),
            |ValidatedJson(input): ValidatedJson<Count>| async move { input.count.to_string() },
        )
        .build()
        .await
        .unwrap();

    for path in ["/raw", "/validated"] {
        for declared in [false, true] {
            let mut input = request("POST", path, r#"{"count":1234}"#, Some("application/json"));
            if declared {
                input
                    .headers_mut()
                    .insert(header::CONTENT_LENGTH, "14".parse().unwrap());
            }
            let response = running.router().oneshot(input).await.unwrap();
            problem(response, StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large").await;
        }
    }
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn rewritten_errors_retain_protocol_headers_and_discard_body_metadata() {
    let running = Api::new("headers")
        .route(endpoint(HttpMethod::Get, "/auth"), || async {
            Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header(header::WWW_AUTHENTICATE, "Bearer realm=\"api\"")
                .header(header::WWW_AUTHENTICATE, "Basic realm=\"api\"")
                .header(header::CONTENT_TYPE, "text/plain")
                .header(header::CONTENT_LENGTH, "9999")
                .header(header::CONTENT_ENCODING, "gzip")
                .header(header::CONTENT_RANGE, "bytes 0-1/2")
                .header(header::ETAG, "\"original-body\"")
                .header("content-digest", "original-body-digest")
                .header(header::TRAILER, "original-trailer")
                .body(Body::from(PRIVATE_INPUT))
                .unwrap()
        })
        .route(endpoint(HttpMethod::Get, "/busy"), || async {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::RETRY_AFTER, "3")],
                PRIVATE_INPUT,
            )
        })
        .build()
        .await
        .unwrap();

    let response = running
        .router()
        .oneshot(request("GET", "/auth", "", None))
        .await
        .unwrap();
    assert_eq!(
        response
            .headers()
            .get_all(header::WWW_AUTHENTICATE)
            .iter()
            .count(),
        2
    );
    for name in [
        "content-encoding",
        "content-range",
        "etag",
        "content-digest",
        "trailer",
    ] {
        assert!(!response.headers().contains_key(name));
    }
    assert_ne!(
        response
            .headers()
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok()),
        Some("9999")
    );
    problem(response, StatusCode::UNAUTHORIZED, "unauthorized").await;

    let response = running
        .router()
        .oneshot(request("GET", "/busy", "", None))
        .await
        .unwrap();
    assert_eq!(response.headers()[header::RETRY_AFTER], "3");
    problem(
        response,
        StatusCode::SERVICE_UNAVAILABLE,
        "service_unavailable",
    )
    .await;
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn managed_problem_preserves_detail_and_matches_the_final_http_status() {
    let running = Api::new("managed errors")
        .route(endpoint(HttpMethod::Get, "/denied"), || async {
            (
                StatusCode::FORBIDDEN,
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "credentials_required",
                    "A verified identity is required.",
                ),
            )
        })
        .route(endpoint(HttpMethod::Get, "/invalid-success"), || async {
            (StatusCode::OK, ApiError::invalid(PRIVATE_INPUT))
        })
        .route(endpoint(HttpMethod::Get, "/success"), || async {
            "accepted"
        })
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(request("GET", "/denied", "", None))
        .await
        .unwrap();
    let body = problem(response, StatusCode::FORBIDDEN, "credentials_required").await;
    assert_eq!(body["detail"], "A verified identity is required.");
    let response = running
        .router()
        .oneshot(request("GET", "/invalid-success", "", None))
        .await
        .unwrap();
    let body = problem(
        response,
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
    )
    .await;
    assert_eq!(body["detail"], "An internal error occurred.");
    let response = running
        .router()
        .oneshot(request("GET", "/success", "", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(response.into_body(), 4096).await.unwrap().as_ref(),
        b"accepted"
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicit_application_problem_documents_are_preserved() {
    const CUSTOM: &str = r#"{"type":"https://example.test/problems/domain","title":"Domain conflict","status":409,"domain_code":"name_taken"}"#;
    let running = Api::new("custom problems")
        .route(endpoint(HttpMethod::Get, "/domain"), || async {
            Response::builder()
                .status(StatusCode::CONFLICT)
                .header(
                    header::CONTENT_TYPE,
                    "Application/Problem+Json; charset=utf-8",
                )
                .body(Body::from(CUSTOM))
                .unwrap()
        })
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(request("GET", "/domain", "", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "Application/Problem+Json; charset=utf-8"
    );
    assert!(response.headers().contains_key("x-request-id"));
    assert_eq!(
        to_bytes(response.into_body(), 4096).await.unwrap().as_ref(),
        CUSTOM.as_bytes()
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn head_errors_preserve_status_and_headers_but_have_no_body() {
    let running = Api::new("head errors")
        .route(endpoint(HttpMethod::Get, "/denied"), || async {
            ApiError::new(StatusCode::FORBIDDEN, "forbidden", "Access is denied.")
        })
        .route(endpoint(HttpMethod::Post, "/post"), || async { "ok" })
        .build()
        .await
        .unwrap();
    for (path, status) in [
        ("/missing", StatusCode::NOT_FOUND),
        ("/post", StatusCode::METHOD_NOT_ALLOWED),
        ("/denied", StatusCode::FORBIDDEN),
    ] {
        let response = running
            .router()
            .oneshot(request("HEAD", path, "", None))
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert!(response.headers().contains_key("x-request-id"));
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        if status == StatusCode::METHOD_NOT_ALLOWED {
            assert_eq!(response.headers()[header::ALLOW], "POST");
        }
        assert!(to_bytes(response.into_body(), 8192)
            .await
            .unwrap()
            .is_empty());
    }
    running.shutdown().await.unwrap();
}

struct Unhealthy;

#[async_trait]
impl Resource for Unhealthy {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        Ok(())
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn health(&self, _: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        Err(ResourceError)
    }
}

#[tokio::test]
async fn unavailable_readiness_keeps_its_existing_health_document() {
    let running = Api::new("health")
        .resource(ResourceSpec::new("unhealthy", Unhealthy))
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(request("GET", "/health/ready", "", None))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    assert!(response.headers().contains_key("x-request-id"));
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["status"], "unavailable");
    assert_eq!(body["basis"], "on_demand");
    assert!(body.get("type").is_none());
    running.shutdown().await.unwrap();
}
