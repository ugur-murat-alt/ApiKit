#[apikit_rs::endpoint(method = GET, path = "/", access = public, status = 200, operation_id = "x")]
async fn missing() {}
fn main() {}
