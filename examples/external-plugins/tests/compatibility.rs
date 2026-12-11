use apikit::{
    axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        Router,
    },
    core::{ProbeStatus, SpawnError},
    plugins::{Plugin, PluginDependency, PluginError, PluginManifest, PluginRegistrar},
    prelude::*,
};
use apikit_external_plugins::{Catalog, CatalogClosed, CatalogPlugin, CATALOG};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tower::ServiceExt;

async fn response(router: Router, path: &str, status: StatusCode) -> Value {
    let response = router
        .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), status);
    assert!(response.headers().contains_key("x-request-id"));
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

// A normal downstream resource captures a declared dependency. This does not
// need private access to Api/RunningApi or a second registry implementation.
struct Capture<T> {
    key: ResourceKey<T>,
    captured: Arc<Mutex<Option<Arc<T>>>>,
}

#[async_trait]
impl<T: Send + Sync + 'static> Resource for Capture<T> {
    type Handle = ();

    async fn start(&self, resources: &Registry) -> Result<(), ResourceError> {
        *self.captured.lock().unwrap() = Some(self.key.require(resources)?);
        Ok(())
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

fn capture_spec<T: Send + Sync + 'static>(
    name: &str,
    key: &ResourceKey<T>,
    captured: &Arc<Mutex<Option<Arc<T>>>>,
) -> ResourceSpec {
    ResourceSpec::new(
        name,
        Capture {
            key: key.clone(),
            captured: captured.clone(),
        },
    )
    .depends_on_key(key)
}

#[tokio::test]
async fn external_catalog_plugin_serves_domain_data_and_reports_real_health() {
    let api = Api::new("downstream").plugin(CatalogPlugin);
    let inventory = api.inventory().unwrap();
    assert_eq!(inventory["executed"], false);
    assert_eq!(inventory["resources"].as_array().unwrap().len(), 1);
    assert_eq!(inventory["resources"][0]["name"], CATALOG.name());
    assert_eq!(inventory["resource_start_order"], json!([CATALOG.name()]));
    let running = api.build().await.unwrap();
    let health = running.probe_resources().await.unwrap();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].status, ProbeStatus::Healthy);
    assert_eq!(
        response(running.router(), "/v1/catalog/1", StatusCode::OK).await,
        json!({"id": 1, "name": "Notebook"})
    );
    let missing = response(
        running.router(),
        "/v1/catalog/999",
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(missing["code"], "catalog_not_found");
    assert_eq!(missing["status"], 404);
    assert!(missing["request_id"].is_string());
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn external_resource_uses_existing_task_shutdown_and_closes_retained_handles() {
    let captured = Arc::new(Mutex::new(None::<Arc<Catalog>>));
    let running = Api::new("downstream shutdown")
        .plugin(CatalogPlugin)
        .resource(capture_spec("capture", &CATALOG, &captured))
        .build()
        .await
        .unwrap();
    let catalog = captured.lock().unwrap().clone().unwrap();
    let tasks = running.tasks().clone();
    let worker_catalog = catalog.clone();
    let joined = Arc::new(AtomicBool::new(false));
    let worker_joined = joined.clone();
    tasks
        .spawn_named("plugin-consumer", move |cancellation| async move {
            cancellation.cancelled().await;
            assert!(worker_catalog.find(1).unwrap().is_some());
            worker_joined.store(true, Ordering::SeqCst);
            Ok(())
        })
        .unwrap();
    let escaped_router = running.router();
    running.shutdown().await.unwrap();
    assert!(joined.load(Ordering::SeqCst));
    assert_eq!(catalog.find(1), Err(CatalogClosed));
    assert_eq!(tasks.report().completed, 1);
    assert!(matches!(
        tasks.spawn_named("late", |_| async { Ok(()) }),
        Err(SpawnError::Closed)
    ));
    response(
        escaped_router,
        "/v1/catalog/1",
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
}

struct FailAfterCatalog;

#[async_trait]
impl Resource for FailAfterCatalog {
    type Handle = ();

    async fn start(&self, resources: &Registry) -> Result<(), ResourceError> {
        assert!(CATALOG.require(resources)?.find(1).unwrap().is_some());
        Err(ResourceError)
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        panic!("failed startup must not fabricate a successful handle")
    }
}

#[tokio::test]
async fn external_resource_rolls_back_after_a_later_required_failure() {
    let captured = Arc::new(Mutex::new(None::<Arc<Catalog>>));
    let api = Api::new("downstream rollback")
        .plugin(CatalogPlugin)
        .resource(capture_spec("capture", &CATALOG, &captured))
        .resource(
            ResourceSpec::new("later-failure", FailAfterCatalog)
                .depends_on_key(&CATALOG)
                .depends_on("capture"),
        );
    assert!(api.build().await.is_err());
    let catalog = captured.lock().unwrap().clone().unwrap();
    assert_eq!(catalog.find(1), Err(CatalogClosed));
}

struct Incompatible {
    apikit_requirement: &'static str,
    dependency_requirement: &'static str,
    registered: Arc<AtomicBool>,
}

impl Plugin for Incompatible {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("example.incompatible", "1.0.0", self.apikit_requirement)
            .dependency(PluginDependency::new(
                "example.catalog",
                self.dependency_requirement,
            ))
    }

    fn register(self, _: &mut PluginRegistrar) -> Result<(), PluginError> {
        self.registered.store(true, Ordering::SeqCst);
        Ok(())
    }
}

#[test]
fn downstream_requirements_are_checked_before_registration_callbacks() {
    for (apikit_requirement, dependency_requirement) in
        [("^9.0.0", "^1.0.0"), ("^0.3.0", "^2.0.0")]
    {
        let registered = Arc::new(AtomicBool::new(false));
        let api = Api::new("incompatible consumer")
            .plugin(CatalogPlugin)
            .plugin(Incompatible {
                apikit_requirement,
                dependency_requirement,
                registered: registered.clone(),
            });
        assert!(api.check().is_err());
        assert!(api.inventory().is_err());
        assert!(!registered.load(Ordering::SeqCst));
    }
}

#[cfg(not(feature = "cache"))]
#[test]
fn cache_plugin_and_resources_are_absent_when_the_example_feature_is_disabled() {
    let inventory = apikit_external_plugins::application().inventory().unwrap();
    assert_eq!(inventory["resources"].as_array().unwrap().len(), 1);
    assert!(inventory["endpoints"]
        .as_array()
        .unwrap()
        .iter()
        .all(|endpoint| endpoint["path"] != "/v1/catalog-cached/{id}"));
}

#[cfg(feature = "cache")]
mod cache {
    use super::*;
    use apikit::{
        integrations::{
            cache::{CacheAside, CacheError, CacheStore, ScopedKey},
            memory::MemoryCache,
            OperationBudget,
        },
        secrets::EnvironmentSecretProvider,
    };
    use apikit_external_plugins::{
        CachedCatalogPlugin, CATALOG_CACHE, CATALOG_CACHE_STORE,
    };
    use std::time::Duration;

    #[tokio::test]
    async fn native_cache_plugin_reuses_results_preserves_errors_and_closes_native_handles() {
        let catalog = Arc::new(Mutex::new(None::<Arc<Catalog>>));
        let store = Arc::new(Mutex::new(None::<Arc<MemoryCache>>));
        let cache = Arc::new(Mutex::new(None::<Arc<CacheAside>>));
        let api = apikit_external_plugins::application()
            .resource(capture_spec("capture-catalog", &CATALOG, &catalog))
            .resource(capture_spec("capture-store", &CATALOG_CACHE_STORE, &store))
            .resource(capture_spec("capture-cache", &CATALOG_CACHE, &cache));
        let inventory = api.inventory().unwrap();
        let cache_resource = inventory["resources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|resource| resource["name"] == CATALOG_CACHE.name())
            .unwrap();
        assert_eq!(
            cache_resource["dependencies"],
            json!([CATALOG_CACHE_STORE.name()])
        );
        let running = api.build().await.unwrap();
        let catalog = catalog.lock().unwrap().clone().unwrap();
        for _ in 0..2 {
            assert_eq!(
                response(running.router(), "/v1/catalog-cached/1", StatusCode::OK).await,
                json!({"id": 1, "name": "Notebook"})
            );
        }
        assert_eq!(catalog.lookup_count(), 1, "second response uses native cache");
        for _ in 0..2 {
            let missing = response(
                running.router(),
                "/v1/catalog-cached/999",
                StatusCode::NOT_FOUND,
            )
            .await;
            assert_eq!(missing["code"], "catalog_not_found");
        }
        assert_eq!(catalog.lookup_count(), 3, "loader errors are not cached");
        let store = store.lock().unwrap().clone().unwrap();
        let cache = cache.lock().unwrap().clone().unwrap();
        running.shutdown().await.unwrap();
        let key = ScopedKey::public("example-catalog", "1").unwrap();
        assert!(matches!(
            CacheStore::get(store.as_ref(), &key).await,
            Err(CacheError::Closed)
        ));
        let budget = OperationBudget::standalone(Duration::from_secs(1)).unwrap();
        assert!(matches!(
            cache
                .get_or_load(&key, &budget, async { panic!("closed cache must reject") })
                .await,
            Err(CacheError::Closed)
        ));
        assert_eq!(catalog.find(1), Err(CatalogClosed));
    }

    #[test]
    fn native_cache_plugin_requires_its_catalogue_to_be_registered_first() {
        let api = Api::new("wrong order")
            .plugin(CachedCatalogPlugin::new(Infrastructure::new(Arc::new(
                EnvironmentSecretProvider,
            ))))
            .plugin(CatalogPlugin);
        assert!(api.check().is_err());
        assert!(api.inventory().is_err());
    }
}
