#![allow(unused_imports)]
use apikit::axum::extract::Query;
#[apikit::endpoint(method = GET, path = "/", access = public, status = 200, operation_id = "x", summary = "X")]
async fn invalid(_: Option<Query<String>>) {}
fn main() {}
