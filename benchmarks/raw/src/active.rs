//! Native counterparts for the active fixture; this binary never imports APIKit.
use crate::common;
use axum::{
    body::{to_bytes, Body, Bytes},
    extract::{Extension, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use moka::future::Cache;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{future::Future, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct Operation {
    pub deadline: Instant,
    pub cancellation: CancellationToken,
}

impl Operation {
    fn check(&self) -> Result<(), Failure> {
        if self.cancellation.is_cancelled() || Instant::now() >= self.deadline {
            return Err(Failure::unavailable());
        }
        Ok(())
    }

    async fn run<T>(&self, future: impl Future<Output = T>) -> Result<T, Failure> {
        self.check()?;
        let value = tokio::select! {
            biased;
            _ = self.cancellation.cancelled() => return Err(Failure::unavailable()),
            result = tokio::time::timeout_at(self.deadline, future) => {
                result.map_err(|_| Failure::unavailable())?
            }
        };
        self.check()?;
        Ok(value)
    }
}

#[derive(Clone)]
pub struct Failure {
    status: StatusCode,
    code: &'static str,
    detail: &'static str,
}

impl Failure {
    fn new(status: StatusCode, code: &'static str, detail: &'static str) -> Self {
        Self {
            status,
            code,
            detail,
        }
    }

    fn unavailable() -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "dependency_unavailable",
            "Benchmark dependency operation did not complete.",
        )
    }

    fn contract() -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "response_contract_violation",
            "Response did not match the registered API contract.",
        )
    }

    pub fn response(&self, id: &str) -> Response {
        let mut response = crate::problem(self.status, self.code, self.detail, id);
        if self.status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("ApiKey"));
        }
        if self.status == StatusCode::INTERNAL_SERVER_ERROR {
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        }
        response
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        // The existing outer request owner supplies its generated correlation ID.
        let mut response = self.status.into_response();
        response.extensions_mut().insert(self);
        response
    }
}

pub struct Fixture {
    cache: Cache<String, Arc<[u8]>>,
    sql: sqlx::SqlitePool,
    schema: jsonschema::Validator,
}

impl Fixture {
    pub async fn new() -> Result<Arc<Self>, Box<dyn std::error::Error>> {
        let schema = jsonschema::options()
            .with_draft(jsonschema::Draft::Draft202012)
            .offline()
            .should_validate_formats(true)
            .should_ignore_unknown_formats(false)
            .with_pattern_options(
                jsonschema::PatternOptions::fancy_regex()
                    .backtrack_limit(10_000)
                    .size_limit(1024 * 1024),
            )
            .build(&common::payload_schema())?;
        let cache = Cache::<String, Arc<[u8]>>::builder()
            .max_capacity(16 * 1024 * 1024)
            .time_to_live(Duration::from_secs(60))
            .weigher(|key, value| {
                u32::try_from(key.len().saturating_add(value.len())).unwrap_or(u32::MAX)
            })
            .build();
        cache
            .insert("payload".into(), Arc::from(common::PAYLOAD_BYTES))
            .await;
        let sql = tokio::time::timeout(
            Duration::from_secs(10),
            sqlx::sqlite::SqlitePoolOptions::new()
                .max_connections(1)
                .min_connections(1)
                .acquire_timeout(Duration::from_secs(3))
                .idle_timeout(None)
                .max_lifetime(None)
                .connect_with(
                    sqlx::sqlite::SqliteConnectOptions::new()
                        .filename(":memory:")
                        .in_memory(true),
                ),
        )
        .await??;
        Ok(Arc::new(Self { cache, sql, schema }))
    }

    pub fn router(self: &Arc<Self>) -> Router {
        let schemas = Router::new()
            .route("/schema", post(common::echo))
            .route(
                "/schema-invalid",
                post(|| async { Json(serde_json::json!({"invalid": true})) }),
            )
            .route_layer(middleware::from_fn_with_state(self.clone(), validate));
        Router::new()
            .route("/auth", get(authenticated))
            .route("/cache", get(cache_hit))
            .route("/cache-miss", get(cache_miss))
            .route("/sql", get(sql))
            .merge(schemas)
            .with_state(self.clone())
    }

    pub async fn close(&self) {
        self.cache.invalidate_all();
        self.cache.run_pending_tasks().await;
        self.sql.close().await;
    }
}

async fn authenticated(
    Extension(operation): Extension<Operation>,
    headers: HeaderMap,
) -> Result<Json<common::Payload>, Failure> {
    operation.check()?;
    let rejected = || {
        Failure::new(
            StatusCode::UNAUTHORIZED,
            "authentication_required",
            "Valid authentication credentials are required.",
        )
    };
    let mut values = headers.get_all("x-api-key").iter();
    let candidate = values.next().ok_or_else(rejected)?;
    if values.next().is_some() {
        return Err(rejected());
    }
    let candidate = candidate.to_str().map_err(|_| rejected())?;
    if !(32..=4096).contains(&candidate.len())
        || !candidate
            .bytes()
            .all(|byte| (0x21..=0x7e).contains(&byte) && byte != b',')
    {
        return Err(rejected());
    }
    let candidate = Sha256::digest(candidate.as_bytes());
    let expected = Sha256::digest(common::API_KEY.as_bytes());
    if !bool::from(candidate[..].ct_eq(&expected[..])) {
        return Err(rejected());
    }
    // This one server-owned fixture identity has bench:read. No incoming header
    // supplies identity or permission.
    operation.check()?;
    Ok(common::json().await)
}

async fn cached(
    fixture: Arc<Fixture>,
    operation: Operation,
    key: &'static str,
) -> Result<Response, Failure> {
    match operation.run(fixture.cache.get(key)).await? {
        Some(value) => Ok((
            [(header::CONTENT_TYPE, "application/json")],
            Bytes::from_owner(value),
        )
            .into_response()),
        None => Err(Failure::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "No matching cache record.",
        )),
    }
}

async fn cache_hit(
    State(fixture): State<Arc<Fixture>>,
    Extension(operation): Extension<Operation>,
) -> Result<Response, Failure> {
    cached(fixture, operation, "payload").await
}

async fn cache_miss(
    State(fixture): State<Arc<Fixture>>,
    Extension(operation): Extension<Operation>,
) -> Result<Response, Failure> {
    cached(fixture, operation, "missing").await
}

async fn sql(
    State(fixture): State<Arc<Fixture>>,
    Extension(operation): Extension<Operation>,
) -> Result<Json<Value>, Failure> {
    let mut connection = operation
        .run(fixture.sql.acquire())
        .await?
        .map_err(|_| Failure::unavailable())?;
    let value = operation
        .run(sqlx::query_scalar::<_, i64>("SELECT 42").fetch_one(&mut *connection))
        .await?
        .map_err(|_| Failure::unavailable())?;
    Ok(Json(serde_json::json!({"value": value})))
}

fn json_media(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let Some(first) = values.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let media = first
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    media == "application/json"
        || media
            .strip_prefix("application/")
            .is_some_and(|subtype| subtype.len() > 5 && subtype.ends_with("+json"))
}

fn within_bounds(value: &Value) -> bool {
    let mut pending = vec![(value, 0usize)];
    let mut nodes = 0;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if nodes > 16_384 || depth > 64 {
            return false;
        }
        match value {
            Value::Object(object) => {
                if object.len() > 16_384 {
                    return false;
                }
                pending.extend(object.values().map(|value| (value, depth + 1)));
            }
            Value::Array(array) => {
                if array.len() > 16_384 {
                    return false;
                }
                pending.extend(array.iter().map(|value| (value, depth + 1)));
            }
            _ => {}
        }
    }
    true
}

async fn validate(State(fixture): State<Arc<Fixture>>, request: Request, next: Next) -> Response {
    let result = async {
        if !json_media(request.headers()) {
            return Err(Failure::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "Request content type must be JSON.",
            ));
        }
        if request.headers().contains_key(header::CONTENT_ENCODING) {
            return Err(Failure::new(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_content_encoding",
                "Encoded request bodies are unsupported by schema validation.",
            ));
        }
        let (parts, body) = request.into_parts();
        let bytes = to_bytes(body, common::BODY_LIMIT).await.map_err(|_| {
            Failure::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "payload_too_large",
                "Request body exceeds the configured limit.",
            )
        })?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
            Failure::new(
                StatusCode::BAD_REQUEST,
                "invalid_json",
                "Request body must contain valid JSON.",
            )
        })?;
        if !within_bounds(&value) || !fixture.schema.is_valid(&value) {
            return Err(Failure::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation_failed",
                "Request body does not match the registered schema.",
            ));
        }
        let response = next
            .run(Request::from_parts(parts, Body::from(bytes)))
            .await;
        if response.status() != StatusCode::OK {
            return Ok(response);
        }
        if !json_media(response.headers())
            || response.headers().contains_key(header::CONTENT_ENCODING)
        {
            return Err(Failure::contract());
        }
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, common::BODY_LIMIT)
            .await
            .map_err(|_| Failure::contract())?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::contract())?;
        if !within_bounds(&value) || !fixture.schema.is_valid(&value) {
            return Err(Failure::contract());
        }
        Ok(Response::from_parts(parts, Body::from(bytes)))
    }
    .await;
    result.unwrap_or_else(Failure::into_response)
}
