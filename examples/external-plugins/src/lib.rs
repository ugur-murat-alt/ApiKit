//! Downstream plugins: only public APIKit contracts are used here.
#![forbid(unsafe_code)]

#[cfg(feature = "cache")]
mod cached;

use apikit::{
    plugins::{Plugin, PluginCapability, PluginError, PluginManifest, PluginRegistrar},
    prelude::*,
};
use apikit_cli::{RequestSpec, TestFixture, TestSuite};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

#[cfg(feature = "cache")]
pub use cached::{CachedCatalogPlugin, CATALOG_CACHE, CATALOG_CACHE_STORE};

pub const CATALOG: ResourceKey<Catalog> = ResourceKey::new("example.catalog.data");

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct CatalogItem {
    pub id: u64,
    pub name: String,
}

/// A fixed, disposable public catalogue. No caller can grow its state.
/// Retained handles reject access after the resource owner stops it.
pub struct Catalog {
    entries: Mutex<Option<BTreeMap<u64, CatalogItem>>>,
    lookups: AtomicUsize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogClosed;

impl Catalog {
    pub fn find(&self, id: u64) -> Result<Option<CatalogItem>, CatalogClosed> {
        let guard = self.entries.lock().map_err(|_| CatalogClosed)?;
        let entries = guard.as_ref().ok_or(CatalogClosed)?;
        self.lookups.fetch_add(1, Ordering::Relaxed);
        Ok(entries.get(&id).cloned())
    }

    /// Sample-local observation, used to prove actual cache reuse.
    pub fn lookup_count(&self) -> usize {
        self.lookups.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Default)]
pub struct CatalogResource;

#[async_trait]
impl Resource for CatalogResource {
    type Handle = Catalog;

    async fn start(&self, _: &Registry) -> Result<Catalog, ResourceError> {
        let entries = [(1, "Notebook"), (2, "Pencil")]
            .into_iter()
            .map(|(id, name)| {
                (
                    id,
                    CatalogItem {
                        id,
                        name: name.into(),
                    },
                )
            })
            .collect();
        Ok(Catalog {
            entries: Mutex::new(Some(entries)),
            lookups: AtomicUsize::new(0),
        })
    }

    async fn stop(&self, catalog: Arc<Catalog>) -> Result<(), ResourceError> {
        *catalog.entries.lock().map_err(|_| ResourceError)? = None;
        Ok(())
    }

    async fn health(&self, catalog: Arc<Catalog>) -> Result<Option<()>, ResourceError> {
        if catalog
            .entries
            .lock()
            .map_err(|_| ResourceError)?
            .is_some()
        {
            Ok(Some(()))
        } else {
            Err(ResourceError)
        }
    }
}

/// One statically linked plugin, registered explicitly by the host.
#[derive(Clone, Copy, Default)]
pub struct CatalogPlugin;

impl Plugin for CatalogPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("example.catalog", "1.0.0", "^0.3.0")
            .capability(PluginCapability::Resource)
            .capability(PluginCapability::Transport)
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        registration.resource_key(&CATALOG, CatalogResource)?;
        registration.route(
            catalog_endpoint("/v1/catalog/{id}", "getCatalogItem", "/v1/catalog/1"),
            get_catalog_item,
        )
    }
}

fn catalog_endpoint(path: &str, operation: &str, smoke: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
        .contract(
            Contract::default()
                .operation(operation, "Read one public catalogue item")
                .path_parameter("id", json!({"type":"integer", "minimum":0}))
                .response_json(json!({
                    "type":"object",
                    "required":["id", "name"],
                    "additionalProperties":false,
                    "properties":{
                        "id":{"type":"integer", "minimum":1},
                        "name":{"type":"string", "minLength":1, "maxLength":64}
                    }
                }))
                .problem(404),
        )
        .smoke(Smoke::new(smoke))
}

fn find_item(catalog: &Catalog, id: u64) -> ApiResult<CatalogItem> {
    catalog
        .find(id)
        .map_err(|_| ApiError::internal())?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                "catalog_not_found",
                "Catalogue item not found.",
            )
        })
}

async fn get_catalog_item(
    State(state): State<AppState>,
    Path(id): Path<u64>,
) -> ApiResult<Json<CatalogItem>> {
    let catalog = CATALOG
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    Ok(Json(find_item(&catalog, id)?))
}

/// A fresh local resource owner per CLI fixture. Construction performs no I/O.
pub fn application() -> Api {
    let api = Api::new("External plugin example")
        .isolated_test_environment(true)
        .plugin(CatalogPlugin);
    #[cfg(feature = "cache")]
    let api = api.plugin(CachedCatalogPlugin::new(apikit::Infrastructure::new(
        Arc::new(apikit::secrets::EnvironmentSecretProvider),
    )));
    api
}

/// Real positive and negative domain assertions, reused by both CLI transports.
pub fn suite() -> TestSuite {
    let mut found = TestFixture::new(
        "catalog.found",
        RequestSpec::new("GET", "/v1/catalog/1"),
        200,
    );
    found.checks.json.insert("/id".into(), json!(1));
    found
        .checks
        .json
        .insert("/name".into(), json!("Notebook"));
    let mut missing = TestFixture::new(
        "catalog.missing",
        RequestSpec::new("GET", "/v1/catalog/999"),
        404,
    );
    missing
        .checks
        .json
        .insert("/code".into(), json!("catalog_not_found"));
    let suite = TestSuite::new().case(found).case(missing);
    #[cfg(feature = "cache")]
    let suite = cached::fixtures(suite);
    suite
}
