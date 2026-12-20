#![cfg(feature = "schema-validation")]
use apikit_rs::{
    axum::{
        body::{to_bytes, Body, Bytes},
        http::{header, HeaderMap, Request, StatusCode},
        Json,
    },
    prelude::*,
    Authorizer, Config, SchemaValidation,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tower::ServiceExt;

#[tokio::test]
async fn runtime_body_budget_is_independent_of_schema_document_budget() {
    let value = "x".repeat(1024 * 1024 + 32);
    let running = Api::new("large instance")
        .schema_validation(SchemaValidation::new(3 * 1024 * 1024))
        .route(
            Endpoint::new(HttpMethod::Post, "/items", Access::Public, 200).contract(
                Contract::default()
                    .request_json(json!({"type":"string"}))
                    .response_json(json!({"type":"string"})),
            ),
            |Json(value): Json<String>| async move { Json(value) },
        )
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(request(&serde_json::to_string(&value).unwrap()))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 3 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(serde_json::from_slice::<String>(&body).unwrap(), value);
    running.shutdown().await.unwrap();
}

fn schema() -> Value {
    json!({"type":"object", "required":["value"], "additionalProperties":false, "properties":{"value":{"type":"integer", "minimum":1}}})
}
fn endpoint() -> Endpoint {
    Endpoint::new(HttpMethod::Post, "/items", Access::Public, 200).contract(
        Contract::default()
            .request_json(schema())
            .response_json(schema()),
    )
}
fn request(body: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/items")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

#[tokio::test]
async fn optional_mode_uses_registered_request_and_response_and_is_disabled_by_default() {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let running = Api::new("schemas")
        .schema_validation(SchemaValidation::default())
        .route(endpoint(), move |Json(body): Json<Value>| {
            let count = count.clone();
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                Json(body)
            }
        })
        .build()
        .await
        .unwrap();
    for (body, status) in [
        ("{\"value\":1}", 200),
        ("{\"value\":0}", 422),
        ("{\"value\":1,\"extra\":true}", 422),
        ("{", 400),
    ] {
        let response = running.router().oneshot(request(body)).await.unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert!(response.headers().contains_key("x-request-id"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    running.shutdown().await.unwrap();
    let disabled = Api::new("disabled")
        .route(endpoint(), || async { Json(json!({"untyped":true})) })
        .build()
        .await
        .unwrap();
    assert_eq!(
        disabled
            .router()
            .oneshot(request("{}"))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    disabled.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_or_undeclared_response_is_a_redacted_non_cacheable_problem() {
    for scenario in 0..4 {
        let running = Api::new("invalid response")
            .schema_validation(SchemaValidation::default())
            .route(endpoint(), move || async move {
                match scenario {
                    0 => {
                        (StatusCode::OK, Json(json!({"private":"do not disclose"}))).into_response()
                    }
                    1 => (StatusCode::CREATED, Json(json!({"value":1}))).into_response(),
                    2 => "do not disclose".into_response(),
                    _ => {
                        let mut response = Json(json!({"value":1})).into_response();
                        response
                            .headers_mut()
                            .append(header::CONTENT_TYPE, "text/plain".parse().unwrap());
                        response
                    }
                }
            })
            .build()
            .await
            .unwrap();
        let response = running
            .router()
            .oneshot(request("{\"value\":1}"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], "response_contract_violation");
        assert!(!String::from_utf8_lossy(&bytes).contains("do not disclose"));
        running.shutdown().await.unwrap();
    }
}

use apikit_rs::axum::response::IntoResponse;
struct Deny;
#[async_trait]
impl Authorizer for Deny {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> ApiResult<()> {
        Err(ApiError::new(StatusCode::UNAUTHORIZED, "denied", "Denied."))
    }
}

#[tokio::test]
async fn authorization_precedes_body_inspection() {
    let mut protected = endpoint();
    protected.access = Access::Authenticated;
    let running = Api::new("auth")
        .authorizer(Deny)
        .schema_validation(SchemaValidation::default())
        .route(protected, || async { ApiError::internal() })
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(request("malformed private request data"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(body["code"], "denied");
    assert_eq!(body["status"], 401);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn body_budgets_reject_requests_and_responses_under_existing_lifecycle() {
    let running = Api::new("bounded")
        .schema_validation(SchemaValidation::new(32))
        .route(endpoint(), || async {
            Json(json!({"value":1,"padding":"a".repeat(100)}))
        })
        .build()
        .await
        .unwrap();
    assert_eq!(
        running
            .router()
            .oneshot(request(&format!("{{\"value\":\"{}\"}}", "a".repeat(40))))
            .await
            .unwrap()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        running
            .router()
            .oneshot(request("{\"value\":1}"))
            .await
            .unwrap()
            .status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    running.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn request_and_response_reads_consume_the_existing_deadline() {
    for pending_response in [false, true] {
        let running = Api::new("deadline")
            .schema_validation(SchemaValidation::default())
            .config(Config {
                request_timeout: Duration::from_millis(20),
                ..Default::default()
            })
            .route(endpoint(), move || async move {
                if pending_response {
                    (
                        [(header::CONTENT_TYPE, "application/json")],
                        Body::from_stream(
                            futures_util::stream::pending::<Result<Bytes, Infallible>>(),
                        ),
                    )
                        .into_response()
                } else {
                    Json(json!({"value":1})).into_response()
                }
            })
            .build()
            .await
            .unwrap();
        let mut req = request("{\"value\":1}");
        if !pending_response {
            *req.body_mut() =
                Body::from_stream(futures_util::stream::pending::<Result<Bytes, Infallible>>());
        }
        let response = running.router().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        running.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn optional_json_presence_rules_and_head_preserve_native_semantics() {
    let optional = Endpoint::new(HttpMethod::Post, "/items", Access::Public, 200).contract(
        Contract::default()
            .optional_request_json(schema())
            .response_json(schema()),
    );
    let api = Api::new("optional")
        .schema_validation(SchemaValidation::default())
        .route(optional, |value: Option<Json<Value>>| async move {
            value.unwrap_or(Json(json!({"value":1})))
        })
        .route(
            Endpoint::new(HttpMethod::Get, "/items", Access::Public, 200)
                .contract(Contract::default().response_json(schema())),
            || async { Json(json!({"value":1})) },
        );
    assert_eq!(
        api.openapi().unwrap()["paths"]["/items"]["post"]["requestBody"]["required"],
        false
    );
    let running = api.build().await.unwrap();
    for (content_type, body, status) in [
        (None, "", 200),
        (Some("text/plain"), "", 415),
        (Some("application/json"), "", 400),
        (Some("application/json"), "{\"value\":1}", 200),
    ] {
        let mut req = Request::builder().method("POST").uri("/items");
        if let Some(content_type) = content_type {
            req = req.header(header::CONTENT_TYPE, content_type);
        }
        assert_eq!(
            running
                .router()
                .oneshot(req.body(Body::from(body)).unwrap())
                .await
                .unwrap()
                .status()
                .as_u16(),
            status
        );
    }
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri("/items")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(to_bytes(response.into_body(), 4096)
        .await
        .unwrap()
        .is_empty());
    running.shutdown().await.unwrap();
}

#[test]
fn unsupported_schemas_media_and_budgets_fail_before_startup() {
    for schema in [
        json!({"type":"invalid"}),
        json!({"$ref":"https://example.com/schema"}),
        json!({"type":"string", "format":"unknown"}),
    ] {
        assert!(Api::new("invalid")
            .schema_validation(SchemaValidation::default())
            .route(
                endpoint().contract(Contract::default().response_json(schema)),
                || async {}
            )
            .check()
            .is_err());
    }
    assert!(Api::new("binary")
        .schema_validation(SchemaValidation::default())
        .route(
            endpoint().contract(Contract::default().response(
                200,
                "application/octet-stream",
                json!({})
            )),
            || async {}
        )
        .check()
        .is_err());
    for limit in [0, 16 * 1024 * 1024 + 1] {
        assert!(Api::new("limit")
            .schema_validation(SchemaValidation::new(limit))
            .check()
            .is_err());
    }
}

struct StartupCount(Arc<AtomicUsize>);

#[async_trait]
impl apikit_rs::core::Resource for StartupCount {
    type Handle = ();

    async fn start(
        &self,
        _: &apikit_rs::core::Registry,
    ) -> Result<Self::Handle, apikit_rs::core::ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), apikit_rs::core::ResourceError> {
        Ok(())
    }
}

#[tokio::test]
async fn check_does_not_cache_later_contracts_or_start_resources() {
    let started = Arc::new(AtomicUsize::new(0));
    let api = Api::new("fresh validation")
        .schema_validation(SchemaValidation::default())
        .resource(apikit_rs::core::ResourceSpec::new(
            "startup-count",
            StartupCount(started.clone()),
        ))
        .route(endpoint(), || async { Json(json!({"value":1})) });
    api.check().unwrap();
    let api = api.route(
        Endpoint::new(HttpMethod::Get, "/later", Access::Public, 200)
            .contract(Contract::default().response_json(json!({"type":"invalid"}))),
        || async {},
    );
    assert!(api.check().is_err());
    assert!(api.build().await.is_err());
    assert_eq!(started.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn declared_text_and_framework_problem_responses_use_their_own_decoder() {
    let running = Api::new("media")
        .schema_validation(SchemaValidation::default())
        .route(
            Endpoint::new(HttpMethod::Get, "/text", Access::Public, 200).contract(
                Contract::default().response(200, "text/html", json!({"const":"<p>ok</p>"})),
            ),
            || async { apikit_rs::axum::response::Html("<p>ok</p>") },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/number", Access::Public, 200)
                .contract(Contract::default().response_json(json!({"const":7}))),
            || async { Json(7) },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/error", Access::Public, 200)
                .contract(Contract::default().problem(404)),
            || async { ApiError::new(StatusCode::NOT_FOUND, "missing", "Missing.") },
        )
        .build()
        .await
        .unwrap();
    for (path, status) in [
        ("/text", StatusCode::OK),
        ("/number", StatusCode::OK),
        ("/error", StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            running
                .router()
                .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
                .await
                .unwrap()
                .status(),
            status
        );
    }
    running.shutdown().await.unwrap();
}
