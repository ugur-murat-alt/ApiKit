//! Exercised adapters with disposable resources and the real request budget.
use crate::common;
#[cfg(managed_request_scope)]
use apikit::FromScope;
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, IssuerId, Permission, PrincipalContext, PrincipalId, SubjectId,
    },
    core::{OperationContext, Registry, Resource, ResourceError, ResourceSpec},
    integrations::{
        memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
        sql::{acquire_sqlite, sqlx, Sqlite},
        OperationBudget,
    },
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Access, Api, ApiError, AppState, Contract, Endpoint, HttpMethod, SchemaValidation,
};
use async_trait::async_trait;
#[cfg(not(managed_request_scope))]
use axum::Extension as FromScope;
use axum::{
    body::Bytes,
    extract::{Extension, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use std::sync::Arc;

// This public deterministic credential belongs only to this loopback fixture.
// Options::parse refuses externally reachable listener addresses.
struct FixtureSecret;
#[async_trait]
impl SecretProvider for FixtureSecret {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.key() != "KEY" {
            return Err(SecretError::Missing);
        }
        SecretValue::new(common::API_KEY.to_owned())
    }
}

struct WarmCacheResource(MemoryCacheResource);
#[async_trait]
impl Resource for WarmCacheResource {
    type Handle = MemoryCache;

    async fn start(&self, dependencies: &Registry) -> Result<Self::Handle, ResourceError> {
        let cache = self.0.start(dependencies).await?;
        cache
            .insert("payload".into(), Arc::from(common::PAYLOAD_BYTES))
            .await
            .map_err(|_| ResourceError)?;
        Ok(cache)
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        self.0.stop(handle).await
    }
}

pub fn configure(api: Api) -> Result<Api, Box<dyn std::error::Error>> {
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("benchmark-key-registry")?,
            SubjectId::new("benchmark-reader")?,
        ),
        None,
        [],
        [Permission::new("bench:read")?],
        AuthenticationMethod::ApiKey,
        None,
    )?;
    let auth = ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(FixtureSecret),
        vec![ApiKeyCredential::new(
            SecretRef::parse("fixture:KEY")?,
            principal,
        )],
    )?;
    let schema_contract = || {
        Contract::default()
            .request_json(common::payload_schema())
            .response_json(common::payload_schema())
    };
    Ok(api
        .authenticator(auth)
        .schema_validation(SchemaValidation::new(common::BODY_LIMIT))
        .resource(ResourceSpec::new(
            "active-cache",
            WarmCacheResource(MemoryCacheResource(MemoryCacheConfig::default())),
        ))
        .resource(ResourceSpec::new("active-sql", Sqlite::in_memory()))
        .route(
            Endpoint::new(
                HttpMethod::Get,
                "/auth",
                Access::Permission("bench:read".into()),
                200,
            ),
            authenticated,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/cache", Access::Public, 200),
            cache_hit,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/cache-miss", Access::Public, 200),
            cache_miss,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/sql", Access::Public, 200),
            sql,
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/schema", Access::Public, 200)
                .contract(schema_contract()),
            common::echo,
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/schema-invalid", Access::Public, 200)
                .contract(schema_contract()),
            || async { Json(serde_json::json!({"invalid": true})) },
        ))
}

async fn authenticated(
    Extension(_principal): Extension<PrincipalContext>,
) -> Json<common::Payload> {
    common::json().await
}

fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "dependency_unavailable",
        "Benchmark dependency operation did not complete.",
    )
}

async fn cached(
    state: AppState,
    context: OperationContext,
    key: &'static str,
) -> Result<Response, ApiError> {
    let cache = state
        .resources()
        .get::<MemoryCache>("active-cache")
        .ok_or_else(ApiError::internal)?;
    let value = context
        .run(cache.get(key))
        .await
        .map_err(|_| unavailable())?;
    match value {
        Some(value) => Ok((
            [(header::CONTENT_TYPE, "application/json")],
            Bytes::from_owner(value),
        )
            .into_response()),
        None => Err(ApiError::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "No matching cache record.",
        )),
    }
}

async fn cache_hit(
    State(state): State<AppState>,
    FromScope(context): FromScope<OperationContext>,
) -> Result<Response, ApiError> {
    cached(state, context, "payload").await
}

async fn cache_miss(
    State(state): State<AppState>,
    FromScope(context): FromScope<OperationContext>,
) -> Result<Response, ApiError> {
    cached(state, context, "missing").await
}

async fn sql(
    State(state): State<AppState>,
    FromScope(context): FromScope<OperationContext>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let pool = state
        .resources()
        .get::<sqlx::SqlitePool>("active-sql")
        .ok_or_else(ApiError::internal)?;
    let budget = OperationBudget::from_context(&context);
    let mut connection = acquire_sqlite(&pool, &budget)
        .await
        .map_err(|_| unavailable())?;
    let value = budget
        .run(sqlx::query_scalar::<_, i64>("SELECT 42").fetch_one(&mut *connection))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| ApiError::internal())?;
    Ok(Json(serde_json::json!({"value": value})))
}
