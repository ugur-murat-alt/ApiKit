use apikit_rs::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
#[api_model(validate = validate)]
struct Item {
    name: String,
}

fn validate(item: &Item) -> ApiResult<()> {
    if item.name.is_empty() {
        return Err(ApiError::invalid("name is required"));
    }
    Ok(())
}

mod nested {
    use super::*;

    #[endpoint(method = POST, path = "/items", access = public, status = 201,
        operation_id = "create", summary = "Create item", errors(422))]
    pub async fn create(ValidatedJson(item): ValidatedJson<Item>) -> ApiResult<(StatusCode, Json<Item>)> {
        Ok((StatusCode::CREATED, Json(item)))
    }
}

#[endpoint(method = GET, path = "/items/{a}/{b}", access = public, status = 200,
    operation_id = "get", summary = "Get item")]
async fn get(Path((a, b)): Path<(u64, String)>) -> Json<Item> {
    Json(Item { name: format!("{a}-{b}") })
}

fn main() {
    let api = routes!(Api::new("test"), get, nested::create);
    assert!(api.check().is_ok());
}
