#[apikit_rs::endpoint(method = GET, path = "/", access = authenticated, status = 200, operation_id = "x", summary = "X")]
async fn protected() {}
fn main() {}
