use apikit_rs::prelude::*;

#[endpoint(method = GET, path = "/", access = public, status = 200, operation_id = "public", summary = "Public")]
async fn public(_: AuthenticatedContext<String>) {}

fn main() {}
