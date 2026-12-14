use crate::{
    resources::{SessionVerifier, OUTBOX, SESSIONS},
    session_error, ProfileEvent,
};
use apikit::{
    core::OperationContext,
    events::EventEnvelope,
    integrations::OperationBudget,
    outbox::{OutboxRecord, OutboxRetry},
    prelude::*,
};
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
    Extension, Json,
};
use identity_domain::{PatchProfile, Preferences};
use identity_session::{
    clear_session_cookie, BrowserResponse, CallbackQuery, Identity, CSRF_HEADER,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LoginQuery {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DirectoryQuery {
    #[serde(default = "default_limit")]
    #[schemars(range(min = 1, max = 50))]
    pub limit: u32,
    #[serde(default)]
    #[schemars(range(max = 10000))]
    pub offset: u32,
}
fn default_limit() -> u32 {
    20
}

fn browser(value: BrowserResponse) -> ApiResult<Response> {
    let mut response = Redirect::to(&value.location).into_response();
    for cookie in value.set_cookie {
        response.headers_mut().append(
            header::SET_COOKIE,
            HeaderValue::from_str(&cookie).map_err(|_| ApiError::internal())?,
        );
    }
    Ok(response)
}

fn cleared() -> ApiResult<Response> {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_session_cookie()).map_err(|_| ApiError::internal())?,
    );
    response
        .headers_mut()
        .insert("x-provider-sso", HeaderValue::from_static("unchanged"));
    Ok(response)
}

fn current(
    state: &AppState,
    request: &AuthenticatedRequest,
    identity: Arc<Identity>,
) -> ApiResult<(Arc<SessionVerifier>, Arc<Identity>)> {
    let service = state.require(&SESSIONS)?;
    // The sealed attachment comes from the same successful authenticator call;
    // it is not reconstructed from headers or kept in long-lived principals.
    if request.principal.issuer().as_str() != identity.issuer
        || request.principal.subject().as_str() != identity.subject
        || request.principal.tenant().map(|tenant| tenant.as_str())
            != Some(identity.tenant_id.as_str())
    {
        return Err(ApiError::internal());
    }
    Ok((service, identity))
}

pub async fn login(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    headers: HeaderMap,
    Query(_): Query<LoginQuery>,
) -> ApiResult<Response> {
    let service = state.require(&SESSIONS)?;
    browser(
        operation
            .run(service.service.login(&headers))
            .await?
            .map_err(session_error)?,
    )
}

pub async fn callback(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> ApiResult<Response> {
    let service = state.require(&SESSIONS)?;
    browser(
        operation
            .run(service.service.callback(&query, &headers))
            .await?
            .map_err(session_error)?,
    )
}

pub async fn refresh(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    let service = state.require(&SESSIONS)?;
    request
        .operation
        .run(service.service.refresh(&headers))
        .await?
        .map_err(session_error)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn logout(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let service = state.require(&SESSIONS)?;
    request
        .operation
        .run(service.service.logout(&headers))
        .await?
        .map_err(session_error)?;
    cleared()
}

pub async fn me(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
) -> ApiResult<Response> {
    let (service, identity) = current(&state, &request, identity)?;
    let profile = request
        .operation
        .run(service.service.profile(&identity))
        .await?
        .map_err(session_error)?;
    let mut response = Json(profile).into_response();
    response.headers_mut().insert(
        CSRF_HEADER,
        HeaderValue::from_str(identity.csrf_token()).map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

pub async fn patch_profile(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
    Json(update): Json<PatchProfile>,
) -> ApiResult<Json<identity_domain::Profile>> {
    let (service, identity) = current(&state, &request, identity)?;
    let store = state.require(&OUTBOX)?;
    let schema = service.service.config().schema().to_owned();
    let scope = identity.scope();
    let trace = request.trace;
    let value = store
        .transaction(
            &OperationBudget::from_context(&request.operation),
            move |mut transaction| {
                Box::pin(async move {
                    identity_domain::select_schema(transaction.connection(), &schema).await?;
                    service
                        .service
                        .authorize_connection(transaction.connection(), &identity)
                        .await?;
                    let (profile, payload) =
                        identity_domain::update_profile(transaction.connection(), &scope, &update)
                            .await?;
                    let event = EventEnvelope::new("identity-reference", ProfileEvent(payload))
                        .map_err(|_| identity_session::Error::Unavailable)?
                        .with_trace_context(&trace);
                    let record = OutboxRecord::new(
                        "profile-receiver",
                        &event,
                        OutboxRetry::at_least_once(3, Duration::from_millis(50))
                            .map_err(|_| identity_session::Error::Unavailable)?,
                    )
                    .map_err(|_| identity_session::Error::Unavailable)?;
                    transaction
                        .stage(&record)
                        .await
                        .map_err(|_| identity_session::Error::Unavailable)?;
                    Ok::<_, identity_session::Error>(profile)
                })
            },
        )
        .await
        .map_err(|error| error.into_api_error(session_error))?;
    Ok(Json(value))
}

pub async fn preferences(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
) -> ApiResult<Json<Preferences>> {
    let (service, identity) = current(&state, &request, identity)?;
    Ok(Json(
        request
            .operation
            .run(service.service.preferences(&identity))
            .await?
            .map_err(session_error)?,
    ))
}

pub async fn put_preferences(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
    Json(input): Json<Preferences>,
) -> ApiResult<Json<Preferences>> {
    let (service, identity) = current(&state, &request, identity)?;
    Ok(Json(
        request
            .operation
            .run(service.service.put_preferences(&identity, &input))
            .await?
            .map_err(session_error)?,
    ))
}

pub async fn sessions(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
) -> ApiResult<Json<Vec<identity_session::SessionInfo>>> {
    let (service, identity) = current(&state, &request, identity)?;
    Ok(Json(
        request
            .operation
            .run(service.service.list_sessions(&identity))
            .await?
            .map_err(session_error)?,
    ))
}

pub async fn revoke_session(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let (service, identity) = current(&state, &request, identity)?;
    if request
        .operation
        .run(service.service.revoke_session(&identity, &id))
        .await?
        .map_err(session_error)?
    {
        cleared()
    } else {
        Ok(StatusCode::NO_CONTENT.into_response())
    }
}

pub async fn revoke_all(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
) -> ApiResult<Response> {
    let (service, identity) = current(&state, &request, identity)?;
    request
        .operation
        .run(service.service.revoke_all(&identity))
        .await?
        .map_err(session_error)?;
    cleared()
}

pub async fn users(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
    Query(query): Query<DirectoryQuery>,
) -> ApiResult<Json<identity_domain::UserPage>> {
    let (service, identity) = current(&state, &request, identity)?;
    Ok(Json(
        request
            .operation
            .run(service.service.users(&identity, query.limit, query.offset))
            .await?
            .map_err(session_error)?,
    ))
}

pub async fn user(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
    Path(id): Path<String>,
) -> ApiResult<Json<identity_domain::User>> {
    let (service, identity) = current(&state, &request, identity)?;
    Ok(Json(
        request
            .operation
            .run(service.service.user(&identity, &id))
            .await?
            .map_err(session_error)?,
    ))
}

pub async fn permissions(
    State(state): State<AppState>,
    request: AuthenticatedRequest,
    AuthenticatedContext(identity): AuthenticatedContext<Identity>,
) -> ApiResult<Json<Vec<String>>> {
    let (service, identity) = current(&state, &request, identity)?;
    Ok(Json(
        request
            .operation
            .run(service.service.permissions(&identity))
            .await?
            .map_err(session_error)?,
    ))
}
