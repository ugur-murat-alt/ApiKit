//! Direct mature-library implementation of the bounded fixture HTTP profile.
use axum::{
    body::{to_bytes, Body},
    extract::{DefaultBodyLimit, Path, Query, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use productivity_domain::{self as domain, limits, Failure, Input, Item, Page};
use serde_json::json;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    ConnectOptions, SqlitePool,
};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;
use tower_http::limit::RequestBodyLimitLayer;

pub struct Fixture {
    router: Router,
    pool: SqlitePool,
}

impl Fixture {
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    pub async fn shutdown(self) -> Result<(), &'static str> {
        drop(self.router);
        tokio::time::timeout(Duration::from_secs(30), self.pool.close())
            .await
            .map_err(|_| "database shutdown timed out")?;
        if !self.pool.is_closed() {
            return Err("database is still open");
        }
        Ok(())
    }
}

pub async fn build() -> Result<Fixture, sqlx::Error> {
    let pool = tokio::time::timeout(
        Duration::from_secs(30),
        SqlitePoolOptions::new()
            .max_connections(1)
            .min_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .acquire_timeout(Duration::from_secs(3))
            .after_connect(|connection, _| {
                Box::pin(async move {
                    sqlx::query(domain::SCHEMA).execute(connection).await?;
                    Ok(())
                })
            })
            .connect_with(
                SqliteConnectOptions::new()
                    .in_memory(true)
                    .disable_statement_logging(),
            ),
    )
    .await
    .map_err(|_| sqlx::Error::PoolTimedOut)??;
    let admission = Arc::new(Semaphore::new(limits::CONCURRENCY));
    let router = Router::new()
        .route("/v1/items", get(list).post(create))
        .route("/v1/items/{id}", get(read).put(update).delete(delete))
        .layer(DefaultBodyLimit::max(limits::REQUEST_BYTES))
        .layer(RequestBodyLimitLayer::new(limits::REQUEST_BYTES))
        .layer(middleware::from_fn_with_state(admission, bounded))
        .with_state(pool.clone());
    Ok(Fixture { router, pool })
}

fn problem(status: StatusCode) -> Response {
    let mut response = (
        status,
        Json(json!({
            "type": "about:blank",
            "title": status.canonical_reason().unwrap_or("Error"),
            "status": status.as_u16(),
            "detail": "Request could not be completed."
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "application/problem+json".parse().unwrap(),
    );
    response
}

async fn bounded(
    State(admission): State<Arc<Semaphore>>,
    request: Request,
    next: Next,
) -> Response {
    let Ok(_permit) = admission.try_acquire_owned() else {
        return problem(StatusCode::SERVICE_UNAVAILABLE);
    };
    // The permit/deadline cover both handler and complete bounded JSON body.
    // Cancellation of this future is not proof that SQL effects rolled back.
    let response = tokio::time::timeout(Duration::from_millis(limits::TIMEOUT_MS), async {
        let response = next.run(request).await;
        if response.status().is_client_error() || response.status().is_server_error() {
            return problem(response.status());
        }
        let (parts, body) = response.into_parts();
        match to_bytes(body, limits::RESPONSE_BYTES).await {
            Ok(bytes) => Response::from_parts(parts, Body::from(bytes)),
            Err(_) => problem(StatusCode::INTERNAL_SERVER_ERROR),
        }
    })
    .await;
    response.unwrap_or_else(|_| problem(StatusCode::SERVICE_UNAVAILABLE))
}

fn failure(error: Failure) -> StatusCode {
    match error {
        Failure::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
        Failure::Missing => StatusCode::NOT_FOUND,
        Failure::Conflict => StatusCode::CONFLICT,
        Failure::Storage => StatusCode::SERVICE_UNAVAILABLE,
    }
}

async fn create(
    State(pool): State<SqlitePool>,
    Json(input): Json<Input>,
) -> Result<(StatusCode, Json<Item>), StatusCode> {
    domain::create(&pool, input)
        .await
        .map(|value| (StatusCode::CREATED, Json(value)))
        .map_err(failure)
}

async fn read(
    State(pool): State<SqlitePool>,
    Path(id): Path<i64>,
) -> Result<Json<Item>, StatusCode> {
    domain::read(&pool, id).await.map(Json).map_err(failure)
}

async fn list(
    State(pool): State<SqlitePool>,
    Query(page): Query<Page>,
) -> Result<Json<Vec<Item>>, StatusCode> {
    domain::list(&pool, page).await.map(Json).map_err(failure)
}

async fn update(
    State(pool): State<SqlitePool>,
    Path(id): Path<i64>,
    Json(input): Json<Input>,
) -> Result<Json<Item>, StatusCode> {
    domain::update(&pool, id, input)
        .await
        .map(Json)
        .map_err(failure)
}

async fn delete(
    State(pool): State<SqlitePool>,
    Path(id): Path<i64>,
) -> Result<StatusCode, StatusCode> {
    domain::delete(&pool, id)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(failure)
}
