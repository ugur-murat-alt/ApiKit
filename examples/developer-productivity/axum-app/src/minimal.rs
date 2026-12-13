use axum::{routing::get, Json, Router};
use serde_json::json;

pub fn build() -> Router {
    Router::new().route(
        "/v1/status",
        get(|| async { Json(json!({"status": "ready"})) }),
    )
}
