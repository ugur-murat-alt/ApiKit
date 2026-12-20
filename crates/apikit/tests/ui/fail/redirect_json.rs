use apikit_rs::prelude::*;

#[endpoint(method = GET, path = "/", access = public, status = 303, operation_id = "redirect", summary = "Redirect")]
async fn redirect() -> Json<u64> { Json(1) }

fn main() {}
