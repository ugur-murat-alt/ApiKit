#![allow(unused_imports)]
use apikit_rs::axum::{http::HeaderMap, Json};
#[apikit_rs::endpoint(method = POST, path = "/", access = public, status = 200, operation_id = "x", summary = "X")]
async fn invalid(_: Option<Json<String>>, _: HeaderMap) {}
fn main() {}
