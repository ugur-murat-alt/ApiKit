#![allow(unused_imports)]
use apikit::axum::{http::HeaderMap, Json};
#[apikit::endpoint(method = POST, path = "/", access = public, status = 200, operation_id = "x", summary = "X")]
async fn invalid(_: Option<Json<String>>, _: HeaderMap) {}
fn main() {}
