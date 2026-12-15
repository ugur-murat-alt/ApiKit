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
    extract::{FromRequestParts, Path, Query, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode},
    response::Redirect,
    Extension, Json,
};
use identity_domain::{PatchProfile, Preferences};
use identity_session::{
    clear_session_cookie, BrowserResponse, CallbackQuery, Identity, CSRF_HEADER,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::{future::Future, ops::Deref, sync::Arc, time::Duration};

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

fn browser(value: BrowserResponse) -> ApiResult<(HeaderMap, Redirect)> {
    let redirect = Redirect::to(&value.location);
    let mut headers = HeaderMap::new();
    for cookie in value.set_cookie {
        headers.append(
            header::SET_COOKIE,
            HeaderValue::from_str(&cookie).map_err(|_| ApiError::internal())?,
        );
    }
    Ok((headers, redirect))
}

fn cleared() -> ApiResult<(HeaderMap, StatusCode)> {
    let mut headers = HeaderMap::new();
    headers.append(
        header::SET_COOKIE,
        HeaderValue::from_str(&clear_session_cookie()).map_err(|_| ApiError::internal())?,
    );
    headers.insert("x-provider-sso", HeaderValue::from_static("unchanged"));
    Ok((headers, StatusCode::NO_CONTENT))
}

/// Application composition of APIKit's verified inputs; extraction does no I/O.
/// Every handler still uses the same request budget and the service rechecks
/// authoritative session/membership rows inside the business transaction.
pub struct SessionRequest {
    service: Arc<SessionVerifier>,
    identity: Arc<Identity>,
    request: AuthenticatedRequest,
}

impl FromRequestParts<AppState> for SessionRequest {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        let request = AuthenticatedRequest::from_request_parts(parts, state).await?;
        let AuthenticatedContext(identity) =
            AuthenticatedContext::<Identity>::from_request_parts(parts, state).await?;
        // Preserve the binding between the sealed attachment and the verified
        // principal. Neither headers nor the extractor select a tenant.
        if request.principal.issuer().as_str() != identity.issuer
            || request.principal.subject().as_str() != identity.subject
            || request.principal.tenant().map(|tenant| tenant.as_str())
                != Some(identity.tenant_id.as_str())
        {
            return Err(ApiError::internal());
        }
        Ok(Self {
            service: state.require(&SESSIONS)?,
            identity,
            request,
        })
    }
}

impl Deref for SessionRequest {
    type Target = identity_session::Services;

    fn deref(&self) -> &Self::Target {
        &self.service.service
    }
}

impl SessionRequest {
    async fn run<T>(
        &self,
        work: impl Future<Output = Result<T, identity_session::Error>>,
    ) -> ApiResult<T> {
        self.request
            .operation
            .run(work)
            .await?
            .map_err(session_error)
    }
}

#[endpoint(method = GET, path = "/auth/login", access = public, status = 303,
    operation_id = "login", summary = "Begin a one-time browser-bound OIDC login",
    protocol_transition, private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn login(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    headers: HeaderMap,
    Query(_): Query<LoginQuery>,
) -> ApiResult<(HeaderMap, Redirect)> {
    let service = state.require(&SESSIONS)?;
    browser(
        operation
            .run(service.service.login(&headers))
            .await?
            .map_err(session_error)?,
    )
}

#[endpoint(method = GET, path = "/auth/callback", access = public, status = 303,
    operation_id = "callback", summary = "Exchange and verify the provider authorization code",
    protocol_transition, private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn callback(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    headers: HeaderMap,
    Query(query): Query<CallbackQuery>,
) -> ApiResult<(HeaderMap, Redirect)> {
    let service = state.require(&SESSIONS)?;
    browser(
        operation
            .run(service.service.callback(&query, &headers))
            .await?
            .map_err(session_error)?,
    )
}

#[endpoint(method = POST, path = "/auth/refresh", access = authenticated, status = 204,
    operation_id = "refresh", summary = "Rotate provider credentials durably",
    cookie = "__Host-apikit-session", csrf = "x-csrf-token", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn refresh(
    #[api_context] session: SessionRequest,
    headers: HeaderMap,
) -> ApiResult<StatusCode> {
    session.run(session.refresh(&headers)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[endpoint(method = POST, path = "/auth/logout", access = authenticated, status = 204,
    operation_id = "logout", summary = "Revoke the local session; provider SSO is unchanged",
    cookie = "__Host-apikit-session", csrf = "x-csrf-token", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn logout(
    #[api_context] session: SessionRequest,
    headers: HeaderMap,
) -> ApiResult<(HeaderMap, StatusCode)> {
    session.run(session.logout(&headers)).await?;
    cleared()
}

#[endpoint(method = GET, path = "/me", access = authenticated, status = 200,
    operation_id = "me", summary = "Read the persisted current profile and synchronizer header",
    cookie = "__Host-apikit-session", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn me(
    #[api_context] session: SessionRequest,
) -> ApiResult<(HeaderMap, Json<identity_domain::Profile>)> {
    let profile = session.run(session.profile(&session.identity)).await?;
    let mut headers = HeaderMap::new();
    headers.insert(
        CSRF_HEADER,
        HeaderValue::from_str(session.identity.csrf_token()).map_err(|_| ApiError::internal())?,
    );
    Ok((headers, Json(profile)))
}

#[endpoint(method = PATCH, path = "/me", access = authenticated, status = 200,
    operation_id = "updateProfile", summary = "Update allowed fields and stage an outbox event atomically",
    cookie = "__Host-apikit-session", csrf = "x-csrf-token", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn patch_profile(
    State(state): State<AppState>,
    #[api_context] session: SessionRequest,
    Json(update): Json<PatchProfile>,
) -> ApiResult<Json<identity_domain::Profile>> {
    let SessionRequest {
        service,
        identity,
        request,
    } = session;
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

#[endpoint(method = GET, path = "/me/preferences", access = authenticated, status = 200,
    operation_id = "preferences", summary = "Read persisted preferences or documented defaults",
    cookie = "__Host-apikit-session", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn preferences(#[api_context] session: SessionRequest) -> ApiResult<Json<Preferences>> {
    session
        .run(session.preferences(&session.identity))
        .await
        .map(Json)
}

#[endpoint(method = PUT, path = "/me/preferences", access = authenticated, status = 200,
    operation_id = "replacePreferences", summary = "Validate and replace current preferences",
    cookie = "__Host-apikit-session", csrf = "x-csrf-token", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn put_preferences(
    #[api_context] session: SessionRequest,
    Json(input): Json<Preferences>,
) -> ApiResult<Json<Preferences>> {
    session
        .run(session.put_preferences(&session.identity, &input))
        .await
        .map(Json)
}

#[endpoint(method = GET, path = "/me/sessions", access = authenticated, status = 200,
    operation_id = "sessions", summary = "List up to fifty current-user sessions without credentials",
    cookie = "__Host-apikit-session", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn sessions(
    #[api_context] session: SessionRequest,
) -> ApiResult<Json<Vec<identity_session::SessionInfo>>> {
    session
        .run(session.list_sessions(&session.identity))
        .await
        .map(Json)
}

#[endpoint(method = DELETE, path = "/me/sessions/{session_id}", access = authenticated, status = 204,
    operation_id = "revokeSession", summary = "Revoke an owned local session",
    cookie = "__Host-apikit-session", csrf = "x-csrf-token", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn revoke_session(
    #[api_context] session: SessionRequest,
    Path(id): Path<String>,
) -> ApiResult<(HeaderMap, StatusCode)> {
    if session
        .run(session.revoke_session(&session.identity, &id))
        .await?
    {
        cleared()
    } else {
        Ok((HeaderMap::new(), StatusCode::NO_CONTENT))
    }
}

#[endpoint(method = DELETE, path = "/me/sessions", access = authenticated, status = 204,
    operation_id = "revokeSessions", summary = "Revoke all current-user sessions in the current tenant",
    cookie = "__Host-apikit-session", csrf = "x-csrf-token", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn revoke_all(
    #[api_context] session: SessionRequest,
) -> ApiResult<(HeaderMap, StatusCode)> {
    session.run(session.revoke_all(&session.identity)).await?;
    cleared()
}

#[endpoint(method = GET, path = "/users", access = authenticated, status = 200,
    operation_id = "users", summary = "Read the authorized tenant directory",
    cookie = "__Host-apikit-session", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn users(
    #[api_context] session: SessionRequest,
    Query(query): Query<DirectoryQuery>,
) -> ApiResult<Json<identity_domain::UserPage>> {
    session
        .run(session.users(&session.identity, query.limit, query.offset))
        .await
        .map(Json)
}

#[endpoint(method = GET, path = "/users/{user_id}", access = authenticated, status = 200,
    operation_id = "user", summary = "Read an authorized same-tenant public profile",
    cookie = "__Host-apikit-session", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn user(
    #[api_context] session: SessionRequest,
    Path(id): Path<String>,
) -> ApiResult<Json<identity_domain::User>> {
    session
        .run(session.user(&session.identity, &id))
        .await
        .map(Json)
}

#[endpoint(method = GET, path = "/me/permissions", access = authenticated, status = 200,
    operation_id = "permissions", summary = "Read current authoritative local grants",
    cookie = "__Host-apikit-session", private_no_store,
    errors(400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504))]
pub async fn permissions(#[api_context] session: SessionRequest) -> ApiResult<Json<Vec<String>>> {
    session
        .run(session.permissions(&session.identity))
        .await
        .map(Json)
}
