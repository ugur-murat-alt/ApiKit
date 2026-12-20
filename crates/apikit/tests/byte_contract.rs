use apikit_rs::{Access, Api, ByteStreamContract, Contract, Endpoint, HttpMethod};
use serde_json::json;

fn application(contract: Contract) -> Api {
    let api = Api::new("byte contract");
    #[cfg(feature = "byte-streams")]
    let api = api.byte_capacity(apikit_rs::byte_streams::ByteCapacityPolicy::default());
    api.route(
        Endpoint::new(HttpMethod::Post, "/bytes", Access::Public, 200).contract(contract),
        || async {},
    )
}

#[cfg(feature = "byte-streams")]
#[test]
fn discovery_and_openapi_export_the_same_opaque_contract() {
    let limits = ByteStreamContract::new(4096, 128, 256);
    let api = application(
        Contract::default()
            .operation("byte_echo", "Opaque echo")
            .request_bytes(limits)
            .response_bytes(limits),
    );
    let document = api.openapi().unwrap();
    let operation = &document["paths"]["/bytes"]["post"];
    let request = &operation["requestBody"]["content"]["application/octet-stream"];
    let response = &operation["responses"]["200"]["content"]["application/octet-stream"];
    assert_eq!(
        request["schema"],
        json!({"type":"string", "format":"binary"})
    );
    assert_eq!(response["schema"], request["schema"]);
    assert_eq!(request["x-apikit-byte-stream"]["version"], 1);
    assert_eq!(request["x-apikit-byte-stream"]["limits"]["max_bytes"], 4096);
    assert_eq!(
        operation["x-apikit-byte-stream"]["online_revocation"],
        false
    );
    assert_eq!(
        operation["x-apikit-byte-stream"]["generated_sdk_streaming"],
        false
    );
    let inventory = api.inventory().unwrap();
    assert_eq!(
        inventory["endpoints"][0]["contract"]["request_bytes"],
        json!(limits)
    );
    assert_eq!(inventory["openapi"], document);
    assert!(inventory["features"]
        .as_array()
        .unwrap()
        .iter()
        .any(|feature| feature["name"] == "byte-streams" && feature["compiled"] == true));
}

#[test]
fn invalid_byte_bounds_and_ambiguous_representations_fail_during_check() {
    for limits in [
        ByteStreamContract::new(0, 1, 1),
        ByteStreamContract::new(10, 0, 1),
        ByteStreamContract::new(10, 11, 11),
        ByteStreamContract::new(10, 5, 4),
        ByteStreamContract::new(10, 5, 64 * 1024 * 1024 + 1),
    ] {
        let error = application(Contract::default().request_bytes(limits))
            .check()
            .unwrap_err();
        assert_eq!(error.diagnostics()[0].code, "AK_BYTE_STREAM_CONTRACT");
    }
    let limits = ByteStreamContract::new(10, 5, 10);
    for contract in [
        Contract::default()
            .request_bytes(limits)
            .request_json(json!({"type":"object"})),
        Contract::default()
            .request_bytes(limits)
            .optional_request_json(json!({"type":"object"})),
        Contract::default()
            .response_bytes(limits)
            .response_json(json!({"type":"string"})),
        Contract::default().response_bytes(limits).response(
            200,
            "text/plain",
            json!({"type":"string"}),
        ),
    ] {
        assert!(application(contract).check().is_err());
    }
}

#[cfg(not(feature = "byte-streams"))]
#[test]
fn byte_contract_requires_the_runtime_feature() {
    let error = application(Contract::default().request_bytes(ByteStreamContract::new(10, 5, 10)))
        .check()
        .unwrap_err();
    assert!(error.to_string().contains("byte-streams feature"));
}

#[cfg(all(
    feature = "byte-streams",
    feature = "http-cache",
    feature = "idempotency",
    feature = "cache-memory"
))]
#[test]
fn buffered_cache_and_idempotency_are_rejected_at_configuration_for_either_direction() {
    use apikit_rs::{
        core::ResourceSpec,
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
    let limits = ByteStreamContract::new(128, 8, 16);
    for upload in [false, true] {
        for idempotency in [false, true] {
            let contract = if upload {
                Contract::default().request_bytes(limits)
            } else {
                Contract::default().response_bytes(limits)
            };
            let policy = if idempotency {
                TrafficPolicy::new().idempotency(IdempotencyRule::new(
                    CoordinationBackend::resource::<MemoryCoordinationStore>("coordination"),
                    IdempotencyPolicy::default(),
                    IdempotencyScope::Principal,
                ))
            } else {
                TrafficPolicy::new().http_cache(HttpCacheRule::new(
                    CacheBackend::resource::<MemoryCache>("responses"),
                    HttpCachePolicy::new(
                        HttpCacheScope::Public,
                        std::time::Duration::from_secs(10),
                    ),
                ))
            };
            let api = Api::new("invalid stream composition")
                .byte_capacity(apikit_rs::byte_streams::ByteCapacityPolicy::default())
                .resource(ResourceSpec::new(
                    "coordination",
                    MemoryCoordinationResource(CoordinationConfig::default()),
                ))
                .resource(ResourceSpec::new(
                    "responses",
                    MemoryCacheResource(MemoryCacheConfig::default()),
                ))
                .traffic(TrafficConfig::new("stream-composition-fixture"))
                .route_with_traffic(
                    Endpoint::new(
                        if idempotency {
                            HttpMethod::Post
                        } else {
                            HttpMethod::Get
                        },
                        "/bytes",
                        Access::Public,
                        200,
                    )
                    .contract(contract),
                    policy,
                    || async {},
                );
            let error = api.check().unwrap_err();
            assert!(error
                .to_string()
                .contains("byte streams cannot use buffering"));
            assert_eq!(error.diagnostics()[0].code, "AK_BYTE_STREAM_CONTRACT");
        }
    }
}

#[cfg(feature = "byte-streams")]
mod identity_composition {
    use super::*;
    use apikit_rs::{
        auth::{AuthenticationError, Authenticator, PrincipalContext},
        axum::http::HeaderMap,
        byte_streams::ByteCapacityPolicy,
        core::OperationContext,
        SecurityScheme,
    };
    use async_trait::async_trait;

    // Only offline contract export is exercised here. Real owned verifier and
    // cookie/CSRF byte dispatch are covered by the E1 runtime integration tests.
    struct OfflineVerifier;

    #[async_trait]
    impl Authenticator for OfflineVerifier {
        async fn authenticate(
            &self,
            _: &HeaderMap,
            _: &OperationContext,
        ) -> Result<PrincipalContext, AuthenticationError> {
            panic!("offline inventory must not verify credentials")
        }

        fn provides_request_context(&self) -> bool {
            true
        }

        fn supports_csrf(&self) -> bool {
            true
        }

        fn security_scheme(&self) -> SecurityScheme {
            SecurityScheme::Cookie {
                name: "__Host-contract-session".into(),
            }
        }
    }

    #[test]
    fn cookie_byte_metadata_has_one_canonical_inventory_and_openapi_contract() {
        let limits = ByteStreamContract::new(4096, 128, 256);
        let api = Api::new("cookie byte metadata")
            .byte_capacity(ByteCapacityPolicy::default())
            .authenticator(OfflineVerifier)
            .route(
                Endpoint::new(
                    HttpMethod::Post,
                    "/private-bytes",
                    Access::Authenticated,
                    200,
                )
                .contract(
                    Contract::default()
                        .operation("private_bytes", "Private bounded transfer")
                        .request_bytes(limits)
                        .response_bytes(limits)
                        .csrf("x-session-proof")
                        .requires_authenticated_context()
                        .protocol_transition()
                        .private_no_store()
                        .response_header(
                            200,
                            "x-transfer-receipt",
                            json!({"type":"string", "minLength":1, "maxLength":128}),
                        )
                        .problem(403),
                ),
                || async {},
            );
        let inventory = api.inventory().unwrap();
        let document = api.openapi().unwrap();
        assert_eq!(inventory["openapi"], document);
        let contract = &inventory["endpoints"][0]["contract"];
        assert_eq!(contract["request_bytes"], json!(limits));
        assert_eq!(contract["response_bytes"], json!(limits));
        assert_eq!(contract["csrf_header"], "x-session-proof");
        assert_eq!(contract["protocol_transition"], true);
        assert_eq!(contract["private_no_store"], true);
        assert_eq!(contract["requires_authenticated_context"], true);
        let operation = &document["paths"]["/private-bytes"]["post"];
        assert_eq!(operation["x-apikit-protocol-transition"], true);
        assert_eq!(operation["x-apikit-private-no-store"], true);
        assert_eq!(operation["x-apikit-requires-verified-principal"], true);
        assert_eq!(operation["x-apikit-requires-authenticated-context"], true);
        assert_eq!(
            operation["x-apikit-csrf"]["header"],
            contract["csrf_header"]
        );
        assert_eq!(
            operation["x-apikit-byte-stream"]["request"],
            contract["request_bytes"]
        );
        assert_eq!(
            operation["x-apikit-byte-stream"]["response"],
            contract["response_bytes"]
        );
        assert_eq!(
            operation["x-apikit-byte-stream"]["generated_sdk_streaming"],
            false
        );
        assert_eq!(
            operation["x-apikit-byte-stream"]["online_revocation"],
            false
        );
        assert_eq!(
            operation["responses"]["200"]["content"]["application/octet-stream"]["schema"],
            json!({"type":"string", "format":"binary"}),
        );
        assert_eq!(
            operation["responses"]["200"]["headers"]["x-transfer-receipt"]["required"],
            true
        );
        for status in ["200", "403", "default"] {
            assert_eq!(
                operation["responses"][status]["headers"]["Cache-Control"]["schema"]["const"],
                "private, no-store",
            );
        }
        assert!(operation["responses"]["403"]["content"]["application/problem+json"].is_object());
        assert_eq!(
            document["components"]["securitySchemes"]["cookie___Host-contract-session"]["in"],
            "cookie",
        );
    }

    #[test]
    fn redirect_may_receive_bytes_but_cannot_declare_a_byte_response() {
        let limits = ByteStreamContract::new(4096, 128, 256);
        for status in [302, 303] {
            let contract = Contract::default()
                .redirect()
                .protocol_transition()
                .private_no_store()
                .request_bytes(limits);
            let application = |contract| {
                Api::new("upload then redirect")
                    .byte_capacity(ByteCapacityPolicy::default())
                    .route(
                        Endpoint::new(HttpMethod::Post, "/redirect", Access::Public, status)
                            .contract(contract),
                        || async {},
                    )
            };
            assert!(application(contract.clone()).check().is_ok());
            let error = application(contract.response_bytes(limits))
                .check()
                .unwrap_err();
            assert!(error.to_string().contains("bodyless 302 or 303"));
        }
    }
}
