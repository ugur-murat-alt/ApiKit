#[apikit_rs::endpoint(method = GET, path = "/", status = 200, operation_id = "x", summary = "X")]
async fn missing() {}
fn main() {}
