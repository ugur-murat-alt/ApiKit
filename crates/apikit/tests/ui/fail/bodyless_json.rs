#[apikit::endpoint(method = GET, path = "/", access = public, status = 204, operation_id = "x", summary = "X")]
async fn invalid() -> apikit::axum::Json<String> { apikit::axum::Json(String::new()) }
fn main() {}
