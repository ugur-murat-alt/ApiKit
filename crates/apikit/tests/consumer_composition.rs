//! General composition still uses the canonical contract and resource validator.
use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::Request,
    },
    Access, Api, ApiVersion, Contract, Endpoint, HttpMethod,
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn item_endpoint() -> Endpoint {
    Endpoint::new(HttpMethod::Get, "/v1/items/{id}", Access::Public, 200).contract(
        Contract::default()
            .operation("readItem", "Read an item")
            .version(ApiVersion::new(1).unwrap())
            .path_parameter("id", json!({"type":"string"}))
            .response_json(json!({"type":"string"}))
            .problem(404),
    )
}

#[tokio::test]
async fn contract_extension_keeps_metadata_and_serves_the_registered_route() {
    let original = item_endpoint();
    let extended = original.clone().map_contract(|contract| {
        contract.query(json!({"type":"object", "properties":{"verbose":{"type":"boolean"}}}))
    });
    let mut expected = serde_json::to_value(&original).unwrap();
    expected["contract"]["query_schema"] =
        json!({"type":"object", "properties":{"verbose":{"type":"boolean"}}});
    assert_eq!(serde_json::to_value(&extended).unwrap(), expected);
    let running = Api::new("extended contract")
        .path_versioning()
        .route(extended, || async { apikit_rs::axum::Json("item") })
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/v1/items/7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), "item");
    running.shutdown().await.unwrap();
}

#[test]
fn contract_extension_does_not_bypass_security_or_shape_validation() {
    let mut protected = item_endpoint();
    protected.access = Access::Authenticated;
    assert!(Api::new("protected")
        .route(
            protected.map_contract(|contract| contract.problem(401)),
            || async { "no" }
        )
        .check()
        .is_err());
    assert!(Api::new("bad capture")
        .route(
            item_endpoint().map_contract(|contract| {
                contract.path_parameter("foreign", json!({"type":"string"}))
            }),
            || async { "no" },
        )
        .check()
        .is_err());
    assert!(Api::new("bad version")
        .path_versioning()
        .route(
            item_endpoint().map_contract(|contract| contract.version(ApiVersion::new(2).unwrap())),
            || async { "no" },
        )
        .check()
        .is_err());
}

#[cfg(all(feature = "cache-redis", feature = "traffic"))]
mod coordination {
    use apikit_rs::{
        core::{Registry, Resource, ResourceError, ResourceGraph, ResourceKey, ResourceSpec},
        integrations::{
            coordination::CoordinationConfig,
            redis::{RedisCache, RedisCacheConfig, RedisCacheResource},
            redis_coordination::{RedisCoordinationResource, RedisCoordinationStore},
        },
    };
    use async_trait::async_trait;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    const COORDINATION: ResourceKey<RedisCoordinationStore> = ResourceKey::new("claims");
    const REDIS: ResourceKey<RedisCache> = ResourceKey::new("redis");

    struct WrongRedis(Arc<AtomicUsize>);
    #[async_trait]
    impl Resource for WrongRedis {
        type Handle = u64;
        async fn start(&self, _: &Registry) -> Result<u64, ResourceError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(7)
        }
        async fn stop(&self, _: Arc<u64>) -> Result<(), ResourceError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn coordination_spec_rejects_absent_and_wrong_native_dependency_before_io() {
        for wrong_dependency in [false, true] {
            let starts = Arc::new(AtomicUsize::new(0));
            let mut graph = ResourceGraph::default();
            if wrong_dependency {
                graph.add(ResourceSpec::new(REDIS.name(), WrongRedis(starts.clone())));
            }
            graph.add(
                RedisCoordinationResource::new(
                    REDIS.name(),
                    "fixture",
                    CoordinationConfig::default(),
                )
                .acknowledge_noeviction()
                .into_spec(&COORDINATION),
            );
            assert!(graph.start().await.is_err());
            assert_eq!(starts.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn coordination_spec_keeps_the_original_dependency_order_offline() {
        let mut graph = ResourceGraph::default();
        graph.add(
            RedisCoordinationResource::new(REDIS.name(), "fixture", CoordinationConfig::default())
                .acknowledge_noeviction()
                .into_spec(&COORDINATION),
        );
        graph.add(REDIS.spec(RedisCacheResource::from_env(
            "APIKIT_UNUSED_REDIS_ENV",
            RedisCacheConfig::default(),
        )));
        // Missing credentials are deliberately never resolved by validation.
        assert_eq!(graph.order().unwrap(), [REDIS.name(), COORDINATION.name()]);
    }
}
