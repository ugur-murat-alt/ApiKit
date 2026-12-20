use apikit_rs::{axum::{http::HeaderMap, response::Redirect}, prelude::*};
use apikit_rs::axum::{extract::FromRequestParts, http::request::Parts};

struct SessionContext(AuthenticatedContext<String>);
impl FromRequestParts<AppState> for SessionContext {
    type Rejection = ApiError;
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        AuthenticatedContext::from_request_parts(parts, state).await.map(Self)
    }
}

#[endpoint(method = PUT, path = "/context", access = authenticated, status = 200,
    operation_id = "context", summary = "Use custom verified context", cookie = "__Host-session",
    csrf = "X-CSRF-Token", private_no_store)]
async fn custom_context(#[api_context] context: SessionContext, Json(input): Json<String>) -> Json<String> {
    Json(format!("{}:{input}", context.0.0))
}

#[endpoint(method = GET, path = "/login", access = public, status = 303,
    operation_id = "login", summary = "Login", protocol_transition, private_no_store)]
async fn login() -> ApiResult<(HeaderMap, Redirect)> {
    Ok((HeaderMap::new(), Redirect::to("/complete")))
}

#[endpoint(method = GET, path = "/found", access = public, status = 302,
    operation_id = "found", summary = "Found", protocol_transition)]
async fn found() -> (StatusCode, Redirect) {
    (StatusCode::FOUND, Redirect::to("/complete"))
}

#[endpoint(method = POST, path = "/logout", access = authenticated, status = 204,
    operation_id = "logout", summary = "Logout", cookie = "__Host-session",
    csrf = "X-CSRF-Token", private_no_store)]
async fn logout(_: AuthenticatedRequest, _: AuthenticatedContext<String>) -> StatusCode { StatusCode::NO_CONTENT }

fn main() {
    let context = custom_context::metadata();
    assert!(context.contract.requires_verified_principal);
    assert!(context.contract.requires_authenticated_context);
    assert!(context.contract.request_schema.is_some());
    assert!(custom_context::register(Api::new("context without verifier")).check().is_err());
    let redirect = login::metadata();
    assert!(redirect.contract.redirect);
    assert!(!redirect.read_only());
    assert!(redirect.contract.private_no_store);
    let protected = logout::metadata();
    assert!(protected.contract.requires_verified_principal);
    assert!(protected.contract.requires_authenticated_context);
    assert_eq!(protected.contract.csrf_header.as_deref(), Some("x-csrf-token"));
    assert_eq!(protected.contract.security, Some(SecurityScheme::Cookie { name: "__Host-session".into() }));
}
