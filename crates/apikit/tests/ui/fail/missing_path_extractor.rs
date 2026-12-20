#[apikit_rs::endpoint(method = GET, path = "/items/{id}", access = public, status = 200, operation_id = "x", summary = "X")]
async fn invalid() {}
fn main() {}
