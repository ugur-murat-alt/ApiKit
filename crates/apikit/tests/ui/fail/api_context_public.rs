use apikit_rs::prelude::*;

struct Context;

#[endpoint(method = GET, path = "/", access = public, status = 200, operation_id = "public", summary = "Public")]
async fn public(#[api_context] _: Context) {}

fn main() {}
