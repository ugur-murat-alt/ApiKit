#[apikit_rs::endpoint(method = GET, path = "/", access = public, status = 204, operation_id = "x", summary = "X")]
async fn invalid() -> apikit_rs::axum::Json<String> { apikit_rs::axum::Json(String::new()) }
fn main() {}
