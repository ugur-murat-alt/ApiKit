#![allow(unused_imports)]
use apikit_rs::axum::extract::Query;
#[apikit_rs::endpoint(method = GET, path = "/", access = public, status = 200, operation_id = "x", summary = "X")]
async fn invalid(_: Option<Query<String>>) {}
fn main() {}
