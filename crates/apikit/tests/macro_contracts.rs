#![cfg(feature = "macros")]

use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        extract::Query,
        http::{HeaderMap, Method, Request, Uri},
        response::Html,
        Extension,
    },
    prelude::*,
    Authorizer,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tower::ServiceExt;

#[derive(ApiModel, JsonSchema, Serialize, Deserialize)]
#[schemars(crate = "apikit_rs::schemars")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Child {
    display_name: String,
}

#[derive(ApiModel, JsonSchema, Deserialize)]
#[schemars(crate = "apikit_rs::schemars")]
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
#[schemars(crate = "apikit_rs::schemars")]
struct Output {
    id: u64,
    child: Child,
}

#[derive(ApiModel, JsonSchema, Deserialize)]
#[schemars(crate = "apikit_rs::schemars")]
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

#[derive(Deserialize, Serialize, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
#[serde(rename_all = "lowercase")]
enum Region {
    Emea,
    Apac,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
struct RecordPath {
    region: Region,
    #[serde(rename = "record_id")]
    id: u64,
}

#[endpoint(method = GET, path = "/regions/{region}/records/{record_id}", access = public,
    status = 200, operation_id = "recordDetails", summary = "Record details")]
async fn named_path(
    Path(record): Path<RecordPath>,
    _: State<AppState>,
    extension: Option<Extension<String>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> (HeaderMap, Json<RecordPath>) {
    assert!(extension.is_none());
    assert_eq!(method, Method::GET);
    assert_eq!(uri.path(), "/regions/emea/records/7");
    assert_eq!(headers["x-example"], "fixture");
    let mut response = HeaderMap::new();
    response.insert("x-record", "yes".parse().unwrap());
    (response, Json(record))
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
#[serde(deny_unknown_fields)]
struct OptionalInput {
    value: String,
}

#[endpoint(method = POST, path = "/optional", access = public, status = 200,
    operation_id = "optionalBody", summary = "Optional JSON", errors(400, 415, 422))]
async fn optional_json(input: Option<Json<OptionalInput>>) -> Json<Option<OptionalInput>> {
    Json(input.map(|Json(value)| value))
}

#[endpoint(method = GET, path = "/help", access = public, status = 200,
    operation_id = "helpHtml", summary = "HTML help")]
async fn html_response() -> Html<&'static str> {
    Html("<p>help</p>")
}

#[endpoint(method = GET, path = "/text", access = public, status = 202,
    operation_id = "statusText", summary = "Status with text")]
async fn status_headers_text() -> ApiResult<(StatusCode, HeaderMap, &'static str)> {
    let mut headers = HeaderMap::new();
    headers.insert("x-status", "accepted".parse().unwrap());
    Ok((StatusCode::ACCEPTED, headers, "queued"))
}

#[tokio::test]
async fn optional_extractors_named_paths_and_response_parts_match_the_wire() {
    let api = routes!(
        Api::new("broader contracts"),
        named_path,
        optional_json,
        html_response,
        status_headers_text
    );
    let spec = api.openapi().unwrap();
    let named = &spec["paths"]["/regions/{region}/records/{record_id}"]["get"];
    let parameters = named["parameters"].as_array().unwrap();
    assert_eq!(parameters.len(), 2);
    assert!(parameters
        .iter()
        .any(|p| p["name"] == "region" && p["required"] == true));
    assert!(parameters
        .iter()
        .any(|p| p["name"] == "record_id" && p["required"] == true));
    assert_eq!(
        spec["paths"]["/optional"]["post"]["requestBody"]["required"],
        false
    );
    assert!(spec["paths"]["/help"]["get"]["responses"]["200"]["content"]
        .get("text/html")
        .is_some());
    assert!(spec["paths"]["/text"]["get"]["responses"]["202"]["content"]
        .get("text/plain")
        .is_some());

    let running = api.build().await.unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/regions/emea/records/7")
                .header("x-example", "fixture")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-record"], "yes");
    let data: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(data, json!({"region":"emea", "record_id":7}));

    for (content_type, body, status, expected) in [
        (None, "", StatusCode::OK, Some(Value::Null)),
        (
            Some("application/json"),
            "{\"value\":\"hello\"}",
            StatusCode::OK,
            Some(json!({"value":"hello"})),
        ),
        (
            Some("text/plain"),
            "hello",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            None,
        ),
        (Some("application/json"), "{", StatusCode::BAD_REQUEST, None),
        (Some("application/json"), "", StatusCode::BAD_REQUEST, None),
        (
            Some("application/json"),
            "{\"value\":1}",
            StatusCode::UNPROCESSABLE_ENTITY,
            None,
        ),
    ] {
        let mut request = Request::builder().method("POST").uri("/optional");
        if let Some(content_type) = content_type {
            request = request.header("content-type", content_type);
        }
        let response = running
            .router()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            status,
            "content-type={content_type:?}, body={body:?}"
        );
        if let Some(expected) = expected {
            let actual: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap())
                    .unwrap();
            assert_eq!(actual, expected);
        }
    }

    for (path, status, media, expected) in [
        (
            "/help",
            StatusCode::OK,
            "text/html; charset=utf-8",
            "<p>help</p>",
        ),
        (
            "/text",
            StatusCode::ACCEPTED,
            "text/plain; charset=utf-8",
            "queued",
        ),
    ] {
        let response = running
            .router()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()["content-type"], media);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        assert_eq!(&bytes[..], expected.as_bytes());
    }
    running.shutdown().await.unwrap();
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
struct MismatchedPath {
    wrong_name: u64,
}

#[endpoint(method = GET, path = "/mismatch/{id}", access = public, status = 200,
    operation_id = "mismatchedPath", summary = "Invalid path schema")]
async fn mismatched_path(Path(value): Path<MismatchedPath>) -> Json<u64> {
    Json(value.wrong_name)
}

#[test]
fn path_model_mismatch_fails_without_starting_resources() {
    assert!(routes!(Api::new("invalid"), mismatched_path)
        .check()
        .is_err());
}

#[endpoint(method = GET, path = "/v2/status", access = public, status = 200, version = 2,
    deprecated, operation_id = "versionedStatus", summary = "Versioned status")]
async fn versioned_status() -> &'static str {
    "available"
}

#[test]
fn macro_version_metadata_obeys_the_same_registry_policy() {
    let api = routes!(
        Api::new("version policy").path_versioning(),
        versioned_status
    );
    api.check().unwrap();
    let spec = api.openapi().unwrap();
    assert_eq!(
        spec["paths"]["/v2/status"]["get"]["x-apikit-api-major-version"],
        2
    );
    assert_eq!(spec["paths"]["/v2/status"]["get"]["deprecated"], true);
    assert!(routes!(
        Api::new("version required").path_versioning(),
        html_response
    )
    .check()
    .is_err());
}
