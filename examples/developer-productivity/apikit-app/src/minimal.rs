use apikit::{prelude::*, AppError, RunningApi};
use serde_json::json;

pub async fn build() -> Result<RunningApi, AppError> {
    Api::new("minimal-productivity")
        .route(
            Endpoint::new(HttpMethod::Get, "/v1/status", Access::Public, 200),
            || async { Json(json!({"status": "ready"})) },
        )
        .build()
        .await
}
