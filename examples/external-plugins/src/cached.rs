use super::{catalog_endpoint, find_item, CatalogItem, CATALOG};
use apikit::{
    axum::extract::Extension,
    integrations::{
        cache::{CacheAside, CacheError, CacheLoadError, ScopedKey},
        memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
        OperationBudget, OperationError,
    },
    plugins::{
        Plugin, PluginCapability, PluginDependency, PluginError, PluginManifest, PluginRegistrar,
    },
    prelude::*,
    CacheAsideConfig,
};
use apikit_cli::{RequestSpec, TestFixture, TestSuite};
use serde_json::json;
use std::{sync::Arc, time::Duration};

pub const CATALOG_CACHE_STORE: ResourceKey<MemoryCache> =
    ResourceKey::new("example.catalog.cache.store");
pub const CATALOG_CACHE: ResourceKey<CacheAside> = ResourceKey::new("example.catalog.cache");

/// Compose the native Moka and CacheAside resources through the existing graph.
/// The supplied infrastructure is host-owned configuration, never serialized.
pub struct CachedCatalogPlugin {
    infrastructure: Infrastructure,
}

impl CachedCatalogPlugin {
    pub fn new(infrastructure: Infrastructure) -> Self {
        Self { infrastructure }
    }
}

impl Plugin for CachedCatalogPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("example.catalog-cache", "1.0.0", "^0.3.0")
            .capability(PluginCapability::Resource)
            .capability(PluginCapability::Transport)
            .capability(PluginCapability::Cache)
            .dependency(PluginDependency::new("example.catalog", "^1.0.0"))
            .requires_feature("cache-memory")
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        let store = MemoryCacheResource(MemoryCacheConfig {
            capacity_bytes: 64 * 1024,
            max_key_bytes: 256,
            max_value_bytes: 1024,
            ttl: Duration::from_secs(30),
            tti: None,
        });
        // Plugin dependencies are metadata; actual resource ownership and type
        // checks remain explicit in the one existing ResourceGraph.
        registration.resource(CATALOG_CACHE_STORE.spec(store).depends_on_key(&CATALOG))?;
        let cache = self
            .infrastructure
            .cache_aside(
                &CATALOG_CACHE,
                &CATALOG_CACHE_STORE,
                CacheAsideConfig {
                    lock_stripes: 4,
                    max_inflight: 8,
                    ..CacheAsideConfig::default()
                },
            )
            .map_err(|_| PluginError::Registration)?;
        registration.resource(cache)?;
        registration.route(
            catalog_endpoint(
                "/v1/catalog-cached/{id}",
                "getCachedCatalogItem",
                "/v1/catalog-cached/1",
            ),
            get_cached_item,
        )
    }
}

async fn get_cached_item(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
    Path(id): Path<u64>,
) -> ApiResult<Json<CatalogItem>> {
    let catalog = CATALOG
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    let cache = CATALOG_CACHE
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    // These two records are deliberately public. Protected data must use a key
    // derived from the verified tenant/principal after domain authorization.
    let key = ScopedKey::public("example-catalog", &id.to_string())
        .map_err(|_| ApiError::internal())?;
    let budget = OperationBudget::from_request(&context, &cancellation);
    let value = cache
        .get_or_try_load(&key, &budget, async {
            let item = find_item(&catalog, id)?;
            serde_json::to_vec(&item)
                .map(Arc::<[u8]>::from)
                .map_err(|_| ApiError::internal())
        })
        .await
        .map_err(|error| match error {
            CacheLoadError::Cache(error) => cache_error(error),
            CacheLoadError::Loader(error) => error,
        })?;
    let item = serde_json::from_slice(value.as_ref()).map_err(|_| ApiError::internal())?;
    Ok(Json(item))
}

fn cache_error(error: CacheError) -> ApiError {
    match error {
        CacheError::Budget(OperationError::Deadline) => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "catalog_cache_timeout",
            "Catalogue cache deadline exceeded.",
        ),
        CacheError::Budget(OperationError::Cancelled)
        | CacheError::Unavailable
        | CacheError::Closed
        | CacheError::Capacity => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "catalog_cache_unavailable",
            "Catalogue cache is unavailable.",
        ),
        _ => ApiError::internal(),
    }
}

pub(super) fn fixtures(suite: TestSuite) -> TestSuite {
    let mut found = TestFixture::new(
        "catalog.cached-found",
        RequestSpec::new("GET", "/v1/catalog-cached/1"),
        200,
    );
    found.checks.json.insert("/id".into(), json!(1));
    found
        .checks
        .json
        .insert("/name".into(), json!("Notebook"));
    let mut missing = TestFixture::new(
        "catalog.cached-missing",
        RequestSpec::new("GET", "/v1/catalog-cached/999"),
        404,
    );
    missing
        .checks
        .json
        .insert("/code".into(), json!("catalog_not_found"));
    suite.case(found).case(missing)
}
