#![cfg(feature = "macros")]

use apikit_rs::{endpoint, routes, Api};

#[endpoint(method = GET, path = "/direct", access = public, status = 200, operation_id = "direct", summary = "Direct")]
async fn direct() -> &'static str {
    "ok"
}

#[test]
fn direct_package_name_resolves_macro_facade() {
    let api = routes!(Api::new("direct"), direct);
    assert!(api.openapi().unwrap()["paths"]["/direct"]["get"].is_object());
}
