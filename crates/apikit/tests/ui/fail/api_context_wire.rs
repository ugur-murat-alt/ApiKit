use apikit_rs::prelude::*;

#[endpoint(method = POST, path = "/", access = authenticated, security = bearer, status = 200, operation_id = "wire", summary = "Wire")]
async fn wire(#[api_context] _: Json<String>) {}

fn main() {}
