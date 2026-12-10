#![cfg(feature = "macros")]

use apikit::{
    axum::{
        body::{to_bytes, Body},
        extract::Query,
        http::{HeaderMap, Request},
    },
    prelude::*,
    Authorizer,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower::ServiceExt;

#[derive(ApiModel, JsonSchema, Serialize, Deserialize)]
#[schemars(crate = "apikit::schemars")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Child {
    display_name: String,
}

#[derive(ApiModel, JsonSchema, Deserialize)]
#[schemars(crate = "apikit::schemars")]
#[api_model(validate = validate)]
struct Input {
    child: Child,
    id: u64,
}

fn validate(value: &Input) -> ApiResult<()> {
    if value.id == 0 {
        return Err(ApiError::invalid("id must be positive"));
    }
    Ok(())
}

#[derive(ApiModel, JsonSchema, Serialize)]
#[schemars(crate = "apikit::schemars")]
struct Output {
    id: u64,
    child: Child,
}

#[derive(ApiModel, JsonSchema, Deserialize)]
#[schemars(crate = "apikit::schemars")]
struct Filters {
    limit: Option<u16>,
}

#[endpoint(method = POST, path = "/widgets/{id}", access = public, status = 201,
    operation_id = "createWidget", summary = "Create widget", errors(422))]
async fn create(
    Path(id): Path<u64>,
    Query(filters): Query<Filters>,
    ValidatedJson(input): ValidatedJson<Input>,
) -> ApiResult<(StatusCode, Json<Output>)> {
    let _ = filters.limit;
    Ok((
        StatusCode::CREATED,
        Json(Output {
            id,
            child: input.child,
        }),
    ))
}

#[endpoint(method = GET, path = "/private", access = authenticated, security = bearer,
    status = 200, operation_id = "private", summary = "Private", errors(401))]
async fn private() -> Json<u64> {
    Json(42)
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
async fn macro_contract_registry_and_real_router_share_metadata() {
    let api = routes!(Api::new("test").authorizer(Deny), create, private);
    let endpoints = api.endpoints();
    assert_eq!(endpoints.len(), 2);
    let (media, raw) = endpoints[0].contract.response_schemas(201, 201)[0];
    assert_eq!(media, "application/json");
    assert_eq!(raw["properties"]["id"]["type"], "integer");
    assert!(raw["properties"]["id"].get("format").is_none());
    assert!(raw["properties"]["id"].get("maximum").is_some());

    let spec = api.openapi().unwrap();
    let op = &spec["paths"]["/widgets/{id}"]["post"];
    assert_eq!(op["parameters"][0]["name"], "id");
    assert_eq!(op["parameters"][1]["name"], "limit");
    assert_eq!(op["parameters"][1]["required"], false);
    assert_eq!(op["operationId"], "createWidget");
    let schema = &op["responses"]["201"]["content"]["application/json"]["schema"];
    let reference = schema["properties"]["child"]["$ref"].as_str().unwrap();
    let target = spec.pointer(reference.strip_prefix('#').unwrap()).unwrap();
    assert_eq!(target["properties"]["displayName"]["type"], "string");
    assert_eq!(
        op["responses"]["422"]["content"]["application/problem+json"]["schema"]["properties"]
            ["status"]["const"],
        422
    );
    assert_eq!(
        spec["components"]["securitySchemes"]["bearerAuth"]["scheme"],
        "bearer"
    );
    assert_eq!(
        spec["paths"]["/private"]["get"]["security"],
        json!([{"bearerAuth":[]}])
    );
    assert!(routes!(Api::new("no provider"), private).check().is_err());

    let running = api.build().await.unwrap();
    for (id, expected) in [
        (1, StatusCode::CREATED),
        (0, StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let req = Request::builder()
            .method("POST")
            .uri("/widgets/5?limit=2")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"id":id,"child":{"displayName":"demo"}}).to_string(),
            ))
            .unwrap();
        let response = running.router().oneshot(req).await.unwrap();
        assert_eq!(response.status(), expected);
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
        if id == 1 {
            assert_eq!(body["id"], 5);
            assert_eq!(body["child"]["displayName"], "demo");
        } else {
            assert_eq!(body["code"], "validation_failed");
        }
    }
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

#[test]
fn duplicate_contracts_and_invalid_security_fail_before_io() {
    let endpoint = || Endpoint::new(HttpMethod::Get, "/x", Access::Public, 200);
    let api = Api::new("test").route(
        endpoint().contract(Contract::default().response_json(json!({})).response(
            200,
            "application/json",
            json!({}),
        )),
        || async { Json(json!({})) },
    );
    assert!(api.check().is_err());

    let api = Api::new("test").route(
        endpoint().contract(Contract::default().security(SecurityScheme::Bearer)),
        || async { Json(json!({})) },
    );
    assert!(api.check().is_err());

    let api = Api::new("test").route(
        endpoint().contract(Contract::default().response(204, "application/json", json!({}))),
        || async { Json(json!({})) },
    );
    assert!(api.check().is_err());

    let api = Api::new("test").route(
        endpoint().contract(
            Contract::default().response_json(json!({"$ref":"https://example.invalid/schema"})),
        ),
        || async { Json(json!({})) },
    );
    assert!(api.check().is_err());
}
