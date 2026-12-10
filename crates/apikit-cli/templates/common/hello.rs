use apikit::prelude::*;
use serde_json::json;

// apikit:endpoint-declarations

pub fn register(api: Api) -> Api {
    let api = api.route(
        Endpoint::new(HttpMethod::Get, "/v1/hello", Access::Public, 200),
        || async { Json(json!({"message": "Hello from APIKit"})) },
    );
    // apikit:endpoint-registration
    api
}
