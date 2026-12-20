#[apikit_rs::endpoint(method = GET, path = "/v1/items", access = public, status = 200,
    version = 2, operation_id = "x", summary = "X")]
async fn invalid() {}
fn main() {}
