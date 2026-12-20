use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        Json,
    },
    Access, Api, ApiVersion, Contract, Deprecation, Endpoint, HttpMethod,
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn versioned(path: &str, major: u16) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
        .contract(Contract::default().version(ApiVersion::new(major).unwrap()))
}

#[test]
fn path_versions_are_explicit_and_document_release_version_is_independent() {
    assert!(ApiVersion::new(0).is_err());
    let api = Api::new("versions")
        .version("2.4.1")
        .path_versioning()
        .route(versioned("/v1/items", 1), || async { "v1" })
        .route(versioned("/v2/items", 2), || async { "v2" });
    let spec = api.openapi().unwrap();
    assert_eq!(spec["info"]["version"], "2.4.1");
    assert_eq!(
        spec["paths"]["/v1/items"]["get"]["x-apikit-api-major-version"],
        1
    );
    for path in ["/v10/items", "/v01/items", "/items", "/v2/items"] {
        assert!(Api::new("invalid")
            .route(versioned(path, 1), || async {})
            .check()
            .is_err());
    }
    assert!(Api::new("missing")
        .path_versioning()
        .route(
            Endpoint::new(HttpMethod::Get, "/v1/items", Access::Public, 200),
            || async {}
        )
        .check()
        .is_err());
    assert!(Api::new("legacy")
        .route(
            Endpoint::new(HttpMethod::Get, "/items", Access::Public, 200),
            || async {}
        )
        .check()
        .is_ok());
}

fn deprecated(policy: Deprecation) -> Api {
    Api::new("deprecation").route(
        versioned("/v1/items", 1).contract(Contract::default()
            .version(ApiVersion::new(1).unwrap())
            .response_json(json!({"type":"object", "required":["value"], "properties":{"value":{"type":"integer"}}}))
            .deprecation(policy)),
        || async { Json(json!({"value": 7})) },
    )
}

#[tokio::test]
async fn deprecation_metadata_and_headers_agree_without_disabling_route() {
    let api = deprecated(
        Deprecation::new(1_688_169_599)
            .sunset(1_719_791_999)
            .link("https://example.com/migration"),
    );
    let spec = api.openapi().unwrap();
    let operation = &spec["paths"]["/v1/items"]["get"];
    assert_eq!(operation["deprecated"], true);
    assert_eq!(
        operation["x-apikit-deprecation"]["since"],
        1_688_169_599_u64
    );
    assert_eq!(
        operation["responses"]["200"]["headers"]["Deprecation"]["example"],
        "@1688169599"
    );
    let running = api.build().await.unwrap();
    for method in ["GET", "HEAD"] {
        let response = running
            .router()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri("/v1/items")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["deprecation"], "@1688169599");
        assert_eq!(
            response.headers()["sunset"],
            "Sun, 30 Jun 2024 23:59:59 GMT"
        );
        assert_eq!(
            response.headers()["link"],
            "<https://example.com/migration>; rel=\"deprecation\""
        );
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        if method == "HEAD" {
            assert!(bytes.is_empty());
        } else {
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"value":7})
            );
        }
    }
    running.shutdown().await.unwrap();
}

#[test]
fn invalid_deprecation_and_optional_body_metadata_fail_before_io() {
    for policy in [
        Deprecation::new(100).sunset(99),
        Deprecation::new(u64::MAX),
        Deprecation::new(1).link("http://example.com/migration"),
        Deprecation::new(1).link("https://user@example.com/migration"),
        Deprecation::new(1).link("https://example.com/\r\ninvalid"),
        Deprecation::new(1).link("https://example.com:99999/migration"),
    ] {
        assert!(deprecated(policy).check().is_err());
    }
    let contract = Contract {
        request_body_optional: true,
        ..Default::default()
    };
    assert!(Api::new("invalid")
        .route(
            Endpoint::new(HttpMethod::Post, "/items", Access::Public, 200).contract(contract),
            || async {}
        )
        .check()
        .is_err());
}

#[test]
fn adding_an_unrelated_route_does_not_rename_query_schema_components() {
    let endpoint = || {
        Endpoint::new(HttpMethod::Get, "/z/items", Access::Public, 200).contract(
            Contract::default()
                .query(json!({"type":"object", "properties":{"limit":{"type":"integer"}}})),
        )
    };
    let first = Api::new("stable")
        .route(endpoint(), || async {})
        .openapi()
        .unwrap();
    let second = Api::new("stable")
        .route(endpoint(), || async {})
        .route(
            Endpoint::new(HttpMethod::Get, "/a/items", Access::Public, 200),
            || async {},
        )
        .openapi()
        .unwrap();
    assert_eq!(
        first["components"]["schemas"],
        second["components"]["schemas"]
    );
    assert_eq!(first["paths"]["/z/items"], second["paths"]["/z/items"]);
}

#[test]
fn path_models_reject_name_conflicts_and_non_scalar_fields() {
    for schema in [
        json!({"type":"object", "properties":{"wrong":{"type":"string"}}}),
        json!({"type":"object", "properties":{"id":{"type":"object"}}}),
        json!({"type":"array", "items":{"type":"integer"}}),
    ] {
        let endpoint = Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200)
            .contract(Contract::default().path_model(schema));
        assert!(Api::new("invalid")
            .route(endpoint, || async {})
            .check()
            .is_err());
    }
    let model = json!({"type":"object", "properties":{"id":{"$ref":"#/$defs/Id"}}, "$defs":{"Id":{"type":"integer"}}});
    let contract = Contract::default().path_model(model);
    let resolved = contract.resolved_path_parameters("/items/{id}").unwrap();
    assert_eq!(resolved["id"]["$defs"]["Id"]["type"], "integer");
    assert!(contract
        .path_parameter("id", json!({"type":"integer"}))
        .resolved_path_parameters("/items/{id}")
        .is_err());
}

#[test]
fn registered_schemas_reject_excessive_depth_before_recursive_traversal() {
    let mut schema = json!({"type":"string"});
    for _ in 0..70 {
        schema = json!({"allOf":[schema]});
    }
    let endpoint = Endpoint::new(HttpMethod::Get, "/items", Access::Public, 200)
        .contract(Contract::default().response_json(schema));
    assert!(Api::new("bounded")
        .route(endpoint, || async {})
        .check()
        .is_err());
}
