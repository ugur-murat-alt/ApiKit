use apikit_rs::prelude::*;

#[endpoint(method = POST, path = "/", access = authenticated, security = bearer, csrf = "x-csrf-token", status = 200, operation_id = "csrf", summary = "CSRF")]
async fn csrf(_: AuthenticatedRequest) {}

fn main() {}
