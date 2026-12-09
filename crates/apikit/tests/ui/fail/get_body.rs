#[apikit::endpoint(method = GET, path = "/", access = public, status = 200, operation_id = "x", summary = "X")]
async fn invalid(_: apikit::axum::Json<String>) {}
fn main() {}
