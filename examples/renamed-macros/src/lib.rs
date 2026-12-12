//! Compile and run macros when the facade is available only as `api`.
#![forbid(unsafe_code)]

use api::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, ApiModel, JsonSchema)]
#[schemars(crate = "api::schemars")]
#[api_model(validate = validate)]
struct Item {
    name: String,
}

fn validate(value: &Item) -> ApiResult<()> {
    if value.name.trim().is_empty() {
        Err(ApiError::invalid("name is required"))
    } else {
        Ok(())
    }
}

#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "api::schemars")]
struct NamedPath {
    id: u32,
}

mod nested {
    use super::*;

    // A local module cannot shadow the generated absolute dependency path.
    mod api {}

    #[::api::endpoint(method = POST, path = "/v1/items/{id}", access = public, status = 201, version = 1,
        operation_id = "createItem", summary = "Create item", errors(422))]
    pub async fn create(
        Path(path): Path<NamedPath>,
        ValidatedJson(item): ValidatedJson<Item>,
    ) -> ApiResult<(StatusCode, Json<Item>)> {
        assert_eq!(path.id, 7);
        Ok((StatusCode::CREATED, Json(item)))
    }
}

pub fn application() -> Api {
    api::routes_with_policy!(
        Api::new("renamed dependency").path_versioning(),
        &RoutePolicy::new().limits(RequestLimits::new().max_body_bytes(128)),
        nested::create
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use serde_json::{json, Value};
    use tower::ServiceExt;

    #[tokio::test]
    async fn renamed_facade_drives_schema_validation_and_real_routing() {
        let app = application();
        let openapi = app.openapi().unwrap();
        assert_eq!(
            openapi["paths"]["/v1/items/{id}"]["post"]["operationId"],
            "createItem"
        );
        assert_eq!(
            openapi["paths"]["/v1/items/{id}"]["post"]["parameters"][0]["name"],
            "id"
        );
        let running = app.build().await.unwrap();
        for (name, expected) in [
            ("valid", StatusCode::CREATED),
            ("", StatusCode::UNPROCESSABLE_ENTITY),
        ] {
            let response = running
                .router()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/items/7")
                        .header("content-type", "application/json")
                        .body(Body::from(json!({"name":name}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            let data: Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap())
                    .unwrap();
            if expected == StatusCode::CREATED {
                assert_eq!(data, json!({"name":name}));
            } else {
                assert_eq!(data["code"], "validation_failed");
            }
        }
        running.shutdown().await.unwrap();
    }
}
