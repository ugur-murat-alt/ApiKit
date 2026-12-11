use apikit::prelude::*;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{collections::BTreeMap, process::ExitCode, sync::Arc};
use tokio::sync::RwLock;

#[derive(Clone, Serialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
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
    async fn health(&self, handle: Arc<Products>) -> Result<Option<()>, ResourceError> {
        // Probe actual read access to this disposable in-memory store.
        let _guard = handle.read().await;
        Ok(Some(()))
    }
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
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

#[endpoint(method = GET, path = "/v1/products", access = public, status = 200,
    operation_id = "listProducts", summary = "List products", policy = "read")]
async fn list(State(state): State<AppState>) -> ApiResult<Json<Vec<Product>>> {
    let store = state
        .resources()
        .get::<Products>("products")
        .ok_or_else(ApiError::internal)?;
    let products = store.read().await.values().cloned().collect();
    Ok(Json(products))
}

#[endpoint(method = GET, path = "/v1/products/{id}", access = public, status = 200,
    operation_id = "getProduct", summary = "Read product", policy = "read", errors(404),
    smoke = Smoke::new("/v1/products/1"))]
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

#[endpoint(method = POST, path = "/v1/products", access = public, status = 201,
    operation_id = "createProduct", summary = "Create product", errors(409, 422),
    smoke = Smoke::new("/v1/products").json(json!({"id": 2, "name": "Second product"})))]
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

#[derive(Clone)]
struct ClientLabel(String);
impl HeaderSpec for ClientLabel {
    const NAME: &'static str = "x-client-label";
    const MAX_BYTES: usize = 32;
    fn schema() -> serde_json::Value {
        json!({"type":"string", "minLength":1, "maxLength":32, "pattern":"^[A-Za-z0-9_-]+$"})
    }
    fn parse(value: &str) -> Result<Self, HeaderValueError> {
        if value.is_empty()
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        {
            return Err(HeaderValueError);
        }
        Ok(Self(value.to_owned()))
    }
}

#[derive(Clone)]
struct ViewMode(String);
impl HeaderSpec for ViewMode {
    const NAME: &'static str = "x-view-mode";
    const MAX_BYTES: usize = 7;
    fn schema() -> serde_json::Value {
        json!({"type":"string", "enum":["compact","full"]})
    }
    fn parse(value: &str) -> Result<Self, HeaderValueError> {
        match value {
            "compact" | "full" => Ok(Self(value.to_owned())),
            _ => Err(HeaderValueError),
        }
    }
}

// Keep referenced scalar/enum models here: the registry exporter is responsible
// for portable query shapes, not application-specific schema_with workarounds.
#[derive(Deserialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
#[serde(deny_unknown_fields)]
struct EchoQuery {
    cursor: Option<CursorToken>,
    sort: Option<SortDirection>,
}

#[derive(Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct ContractEcho {
    label: String,
    cursor_present: bool,
    sort: String,
    mode: String,
}

#[endpoint(method = GET, path = "/v1/contract-echo", access = public, status = 200,
    operation_id = "contractEcho", summary = "Exercise typed headers and referenced query parameters", errors(400))]
async fn contract_echo(
    RequestHeader(label): RequestHeader<ClientLabel>,
    OptionalRequestHeader(mode): OptionalRequestHeader<ViewMode>,
    apikit::axum::extract::Query(query): apikit::axum::extract::Query<EchoQuery>,
) -> Json<ContractEcho> {
    Json(ContractEcho {
        label: label.0,
        cursor_present: query.cursor.is_some(),
        sort: match query.sort.unwrap_or(SortDirection::Asc) {
            SortDirection::Asc => "asc".into(),
            SortDirection::Desc => "desc".into(),
        },
        mode: mode.map(|mode| mode.0).unwrap_or_else(|| "compact".into()),
    })
}

fn application() -> Api {
    // This demo has no external connections or persistent state. Never apply this
    // attestation to an application with production dependencies.
    routes!(
        Api::new("Product demo")
            .version("1.0.0")
            .policy(
                "read",
                PolicyProfile::new(Access::Public, std::time::Duration::from_secs(2), 32)
            )
            .isolated_test_environment(true)
            .resource(ResourceSpec::new("products", ProductResource)),
        list,
        get,
        create,
        contract_echo,
    )
}

#[tokio::main]
async fn main() -> ExitCode {
    use apikit_cli::{RequestSpec, TestFixture, TestSuite};
    let mut missing = TestFixture::new(
        "products.missing",
        RequestSpec::new("GET", "/v1/products/999"),
        404,
    );
    missing
        .checks
        .json
        .insert("/code".into(), json!("product_not_found"));
    let mut duplicate = RequestSpec::new("POST", "/v1/products");
    duplicate.body = Some(json!({"id": 1, "name": "Duplicate"}));
    let duplicate = TestFixture::new("products.duplicate", duplicate, 409);
    let mut echo = RequestSpec::new("GET", "/v1/contract-echo?cursor=abc_123&sort=desc");
    echo.headers.insert(
        "x-client-label".into(),
        apikit_cli::HeaderSource::Literal("fixture".into()),
    );
    let mut echo = TestFixture::new("contracts.echo", echo, 200);
    echo.checks.json.insert("/label".into(), json!("fixture"));
    echo.checks
        .json
        .insert("/cursor_present".into(), json!(true));
    echo.checks.json.insert("/sort".into(), json!("desc"));
    let absent = TestFixture::new(
        "contracts.missing-header",
        RequestSpec::new("GET", "/v1/contract-echo"),
        400,
    );
    let suite = TestSuite::new()
        .case(missing)
        .case(duplicate)
        .case(echo)
        .case(absent);
    ExitCode::from(apikit_cli::run_with_factory(application, suite).await)
}
