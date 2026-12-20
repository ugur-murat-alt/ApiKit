#[apikit_rs::endpoint(method = GET, path = "/v0/items", access = public, status = 200,
    version = 0, operation_id = "x", summary = "X")]
async fn invalid() {}
fn main() {}
