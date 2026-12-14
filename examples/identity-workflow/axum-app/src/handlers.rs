use crate::{
    http::{input, AppState, Problem, RequestContext},
    outbox,
};
use axum::{
    extract::{
        rejection::{JsonRejection, QueryRejection},
        Path, Query, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Extension, Json,
};
use identity_domain::{PatchProfile, Preferences};
use identity_session::{clear_session_cookie, BrowserResponse, CallbackQuery, Error, CSRF_HEADER};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoginQuery {}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryQuery {
    #[serde(default = "default_limit")]
    limit: u32,
    #[serde(default)]
    offset: u32,
}
fn default_limit() -> u32 {
    20
}
fn query<T>(value: Result<Query<T>, QueryRejection>) -> Result<T, Problem> {
    value
        .map(|Query(value)| value)
        .map_err(|_| Problem::from(Error::Invalid))
}
fn browser(value: BrowserResponse) -> Result<Response, Problem> {
    let mut response = Redirect::to(&value.location).into_response();
    for cookie in value.set_cookie {
        response.headers_mut().append(
            header::SET_COOKIE,
            HeaderValue::from_str(&cookie)
                .map_err(|_| Problem::from(Error::InvalidConfiguration))?,
        );
    }
    Ok(response)
}
fn cleared() -> Result<Response, Problem> {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_session_cookie())
            .map_err(|_| Problem::from(Error::InvalidConfiguration))?,
    );
    response
        .headers_mut()
        .insert("x-provider-sso", HeaderValue::from_static("unchanged"));
    Ok(response)
}
pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    input: Result<Query<LoginQuery>, QueryRejection>,
) -> Result<Response, Problem> {
    query(input)?;
    browser(state.service.login(&headers).await?)
}
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    input: Result<Query<CallbackQuery>, QueryRejection>,
) -> Result<Response, Problem> {
    browser(state.service.callback(&query(input)?, &headers).await?)
}
pub async fn refresh(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<StatusCode, Problem> {
    state.service.refresh(&headers).await?;
    Ok(StatusCode::NO_CONTENT)
}
pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    state.service.logout(&headers).await?;
    cleared()
}
pub async fn me(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
) -> Result<Response, Problem> {
    let mut response = Json(state.service.profile(&context.identity).await?).into_response();
    response.headers_mut().insert(
        CSRF_HEADER,
        HeaderValue::from_str(context.identity.csrf_token())
            .map_err(|_| Problem::from(Error::InvalidConfiguration))?,
    );
    Ok(response)
}
pub async fn patch_profile(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
    value: Result<Json<PatchProfile>, JsonRejection>,
) -> Result<Json<identity_domain::Profile>, Problem> {
    Ok(Json(
        outbox::update_profile(&state.service, &context, &input(value)?).await?,
    ))
}
pub async fn preferences(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
) -> Result<Json<Preferences>, Problem> {
    Ok(Json(state.service.preferences(&context.identity).await?))
}
pub async fn put_preferences(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
    value: Result<Json<Preferences>, JsonRejection>,
) -> Result<Json<Preferences>, Problem> {
    Ok(Json(
        state
            .service
            .put_preferences(&context.identity, &input(value)?)
            .await?,
    ))
}
pub async fn sessions(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
) -> Result<Json<Vec<identity_session::SessionInfo>>, Problem> {
    Ok(Json(state.service.list_sessions(&context.identity).await?))
}
pub async fn revoke_session(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Result<Response, Problem> {
    if state.service.revoke_session(&context.identity, &id).await? {
        cleared()
    } else {
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}
pub async fn revoke_all(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
) -> Result<Response, Problem> {
    state.service.revoke_all(&context.identity).await?;
    cleared()
}
pub async fn users(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
    input: Result<Query<DirectoryQuery>, QueryRejection>,
) -> Result<Json<identity_domain::UserPage>, Problem> {
    let input = query(input)?;
    Ok(Json(
        state
            .service
            .users(&context.identity, input.limit, input.offset)
            .await?,
    ))
}
pub async fn user(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
    Path(id): Path<String>,
) -> Result<Json<identity_domain::User>, Problem> {
    Ok(Json(state.service.user(&context.identity, &id).await?))
}
pub async fn permissions(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
) -> Result<Json<Vec<String>>, Problem> {
    Ok(Json(state.service.permissions(&context.identity).await?))
}
pub async fn ready(State(state): State<AppState>) -> Result<Json<serde_json::Value>, Problem> {
    state.service.health().await?;
    outbox::check(state.service.pool()).await?;
    Ok(Json(serde_json::json!({"status":"ready"})))
}
