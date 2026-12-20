#[apikit_rs::endpoint(method = GET, path = "/", access = public, status = 200, operation_id = "x", summary = "X")]
async fn invalid(_: apikit_rs::axum::Json<String>) {}
fn main() {}
