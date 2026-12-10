use crate::database::domain_error;
use apikit::schemars::{Schema, SchemaGenerator};
use apikit::{prelude::*, CursorToken};
use orders_domain::{Product, ProductKey};
use serde::{Deserialize, Serialize};

fn page_size() -> u32 {
    50
}
fn record_page_size() -> u32 {
    20
}
fn ascending() -> SortDirection {
    SortDirection::Asc
}

// Query parameters use the existing typed schemas directly. The pinned Rust
// generator cannot resolve referenced scalar/enum query types correctly.
fn cursor_query_schema(generator: &mut SchemaGenerator) -> Schema {
    CursorToken::json_schema(generator)
}

fn sort_query_schema(generator: &mut SchemaGenerator) -> Schema {
    SortDirection::json_schema(generator)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProductQuery {
    #[serde(default = "page_size")]
    #[schemars(range(min = 1, max = 200))]
    pub limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "cursor_query_schema")]
    pub cursor: Option<CursorToken>,
    #[schemars(range(min = 0, max = 1_000_000))]
    pub min_price: Option<i32>,
    #[serde(default = "ascending")]
    #[schemars(schema_with = "sort_query_schema")]
    pub sort: SortDirection,
}

impl Validate for ProductQuery {
    fn validate(&self) -> ApiResult<()> {
        CursorQuery {
            limit: self.limit,
            after: self.cursor.clone(),
        }
        .validate()?;
        let filters = self.min_price.map(MinimumPrice).into_iter().collect();
        FilterSet::new(filters).map(|_: FilterSet<MinimumPrice>| ())
    }
}

#[derive(Deserialize, Serialize)]
pub struct MinimumPrice(i32);
impl Validate for MinimumPrice {
    fn validate(&self) -> ApiResult<()> {
        if (0..=orders_domain::MAX_PRICE_MINOR).contains(&self.0) {
            Ok(())
        } else {
            Err(ApiError::invalid(
                "minimum price must be between 0 and 1000000",
            ))
        }
    }
}
impl TypedFilter for MinimumPrice {
    type Key = &'static str;
    fn key(&self) -> Self::Key {
        "minimum-price"
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProductSort {
    Price,
    Id,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProductCursor(pub ProductKey);
impl Validate for ProductCursor {
    fn validate(&self) -> ApiResult<()> {
        self.0.validate().map_err(domain_error)
    }
}

pub fn product_codec(tenant: &str, query: &ProductQuery) -> ApiResult<CursorCodec<ProductCursor>> {
    let sort = StableSort::new(
        vec![SortTerm::new(ProductSort::Price, query.sort)],
        SortTerm::new(ProductSort::Id, query.sort),
    )?;
    CursorCodec::new(
        &serde_json::json!({"route":"products-v1", "tenant":tenant, "min_price":query.min_price}),
        &sort,
    )
}

pub fn product_key(value: &Product) -> ProductCursor {
    ProductCursor(ProductKey {
        price_minor: value.price_minor,
        id: value.id.clone(),
    })
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageParams {
    #[serde(default = "record_page_size")]
    #[schemars(range(min = 1, max = 20))]
    pub limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(schema_with = "cursor_query_schema")]
    pub cursor: Option<CursorToken>,
}
impl Validate for PageParams {
    fn validate(&self) -> ApiResult<()> {
        if self.limit > 20 {
            return Err(ApiError::invalid(
                "order and audit pages are limited to 20 records",
            ));
        }
        CursorQuery {
            limit: self.limit,
            after: self.cursor.clone(),
        }
        .validate()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct IdCursor(pub String);
impl Validate for IdCursor {
    fn validate(&self) -> ApiResult<()> {
        orders_domain::validate_id(&self.0).map_err(domain_error)
    }
}

pub fn id_codec(tenant: &str, route: &str) -> ApiResult<CursorCodec<IdCursor>> {
    CursorCodec::new(
        &serde_json::json!({"route":route,"tenant":tenant}),
        &StableSort::new(
            Vec::<SortTerm<ProductSort>>::new(),
            SortTerm::new(ProductSort::Id, SortDirection::Asc),
        )?,
    )
}
