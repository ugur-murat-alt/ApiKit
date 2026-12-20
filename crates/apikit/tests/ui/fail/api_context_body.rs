use apikit_rs::{prelude::*, axum::extract::{FromRequest, Request}};

struct BodyContext;
impl FromRequest<AppState> for BodyContext {
    type Rejection = ApiError;
    async fn from_request(_: Request, _: &AppState) -> ApiResult<Self> { Ok(Self) }
}

#[endpoint(method = POST, path = "/", access = authenticated, security = bearer,
    status = 200, operation_id = "body", summary = "Body cannot hide in context")]
async fn body(#[api_context] _: BodyContext) {}

fn main() {}
