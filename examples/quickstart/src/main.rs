use apikit::prelude::*;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, process::ExitCode, sync::Arc};
use tokio::sync::RwLock;

#[derive(Clone, Serialize)]
struct Product {
    id: u64,
    name: String,
}

type Products = RwLock<BTreeMap<u64, Product>>;
struct ProductResource;

#[async_trait]
impl Resource for ProductResource {
    type Handle = Products;
    async fn start(&self, _: &Registry) -> Result<Products, ResourceError> {
        Ok(RwLock::new(BTreeMap::from([(
            1,
            Product {
                id: 1,
                name: "Demo product".into(),
            },
        )])))
    }
    async fn stop(&self, handle: Arc<Products>) -> Result<(), ResourceError> {
        handle.write().await.clear();
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewProduct {
    id: u64,
    name: String,
}
impl Validate for NewProduct {
    fn validate(&self) -> ApiResult<()> {
        if self.id == 0 || self.name.trim().is_empty() || self.name.chars().count() > 100 {
            return Err(ApiError::invalid(
                "id must be positive; name must have 1-100 characters",
            ));
        }
        Ok(())
    }
}

async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<Product>>> {
    let store = state
        .resources()
        .get::<Products>("products")
        .ok_or_else(ApiError::internal)?;
    let products = store.read().await.values().cloned().collect();
    Ok(Json(products))
}

async fn get(State(state): State<AppState>, Path(id): Path<u64>) -> ApiResult<Json<Product>> {
    let store = state
        .resources()
        .get::<Products>("products")
        .ok_or_else(ApiError::internal)?;
    let product = store.read().await.get(&id).cloned().ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            "product_not_found",
            "Product not found.",
        )
    })?;
    Ok(Json(product))
}

async fn create(
    State(state): State<AppState>,
    ValidatedJson(input): ValidatedJson<NewProduct>,
) -> ApiResult<(StatusCode, Json<Product>)> {
    let store = state
        .resources()
        .get::<Products>("products")
        .ok_or_else(ApiError::internal)?;
    let mut products = store.write().await;
    if products.contains_key(&input.id) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "duplicate_product",
            "Product already exists.",
        ));
    }
    let product = Product {
        id: input.id,
        name: input.name,
    };
    products.insert(product.id, product.clone());
    Ok((StatusCode::CREATED, Json(product)))
}

#[tokio::main]
async fn main() -> ExitCode {
    // This demo has no external connections or persistent state. Never apply this
    // attestation to an application with production dependencies.
    let api = Api::new("Product demo")
        .version("1.0.0")
        .policy("read", PolicyProfile::new(Access::Public, std::time::Duration::from_secs(2), 32))
        .isolated_test_environment(true)
        .resource(ResourceSpec::new("products", ProductResource))
        .route(Endpoint::new(HttpMethod::Get, "/v1/products", Access::Public, 200).policy("read"), list)
        .route(Endpoint::new(HttpMethod::Get, "/v1/products/{id}", Access::Public, 200).policy("read").smoke(Smoke::new("/v1/products/1"))
            .contract(Contract::default().operation("getProduct", "Read product").path_parameter("id", json!({"type":"integer", "minimum":1})).response_json(json!({"type":"object", "properties":{"id":{"type":"integer"},"name":{"type":"string"}}, "required":["id","name"]}))), get)
        .route(Endpoint::new(HttpMethod::Post, "/v1/products", Access::Public, 201).smoke(Smoke::new("/v1/products").json(json!({"id": 2, "name": "Second product"}))), create);
    ExitCode::from(apikit_cli::run(api).await)
}
