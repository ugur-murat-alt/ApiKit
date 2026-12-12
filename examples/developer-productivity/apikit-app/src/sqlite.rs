//! Public routes exist only inside the owned disposable acceptance fixture.
use apikit::{
    axum::{
        extract::{Extension, Query},
        http::StatusCode,
    },
    core::OperationContext,
    integrations::sql::{sqlx, Sqlite},
    prelude::*,
    AppError, Config, RunningApi,
};
use productivity_domain::{self as domain, limits, Failure, Input, Item, Page};
use std::time::Duration;

const DATABASE: ResourceKey<sqlx::SqlitePool> = ResourceKey::new("database");

pub async fn build() -> Result<RunningApi, AppError> {
    let database = Sqlite::in_memory().with_pool_options(|options| {
        options.after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query(domain::SCHEMA).execute(connection).await?;
                Ok(())
            })
        })
    });
    let policy =
        RoutePolicy::new().limits(RequestLimits::new().max_body_bytes(limits::REQUEST_BYTES));
    let api = Api::new("sqlite-productivity")
        .config(Config {
            request_timeout: Duration::from_millis(limits::TIMEOUT_MS),
            max_concurrent_requests: limits::CONCURRENCY,
            max_body_bytes: limits::REQUEST_BYTES,
        })
        .resource_key(&DATABASE, database);
    apikit::routes_with_policy!(api, &policy, create, read, list, update, delete)
        .build()
        .await
}

fn failure(error: Failure) -> ApiError {
    let status = match error {
        Failure::Invalid => StatusCode::UNPROCESSABLE_ENTITY,
        Failure::Missing => StatusCode::NOT_FOUND,
        Failure::Conflict => StatusCode::CONFLICT,
        Failure::Storage => StatusCode::SERVICE_UNAVAILABLE,
    };
    ApiError::new(
        status,
        "item_request_failed",
        "Request could not be completed.",
    )
}

fn operation_error(_: apikit::core::OperationError) -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "operation_unavailable",
        "Operation could not complete.",
    )
}

#[endpoint(method = POST, path = "/v1/items", access = public, status = 201,
    operation_id = "createItem", summary = "Create a fixture item")]
async fn create(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    Json(input): Json<Input>,
) -> ApiResult<(StatusCode, Json<Item>)> {
    let pool = state.require(&DATABASE)?;
    let result = operation
        .run(domain::create(&pool, input))
        .await
        .map_err(operation_error)?;
    Ok((StatusCode::CREATED, Json(result.map_err(failure)?)))
}

#[endpoint(method = GET, path = "/v1/items/{id}", access = public, status = 200,
    operation_id = "readItem", summary = "Read a fixture item")]
async fn read(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    Path(id): Path<i64>,
) -> ApiResult<Json<Item>> {
    let pool = state.require(&DATABASE)?;
    operation
        .run(domain::read(&pool, id))
        .await
        .map_err(operation_error)?
        .map(Json)
        .map_err(failure)
}

#[endpoint(method = GET, path = "/v1/items", access = public, status = 200,
    operation_id = "listItems", summary = "List a bounded fixture page")]
async fn list(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    Query(page): Query<Page>,
) -> ApiResult<Json<Vec<Item>>> {
    let pool = state.require(&DATABASE)?;
    operation
        .run(domain::list(&pool, page))
        .await
        .map_err(operation_error)?
        .map(Json)
        .map_err(failure)
}

#[endpoint(method = PUT, path = "/v1/items/{id}", access = public, status = 200,
    operation_id = "updateItem", summary = "Update a fixture item")]
async fn update(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    Path(id): Path<i64>,
    Json(input): Json<Input>,
) -> ApiResult<Json<Item>> {
    let pool = state.require(&DATABASE)?;
    operation
        .run(domain::update(&pool, id, input))
        .await
        .map_err(operation_error)?
        .map(Json)
        .map_err(failure)
}

#[endpoint(method = DELETE, path = "/v1/items/{id}", access = public, status = 204,
    operation_id = "deleteItem", summary = "Delete a fixture item")]
async fn delete(
    State(state): State<AppState>,
    Extension(operation): Extension<OperationContext>,
    Path(id): Path<i64>,
) -> ApiResult<StatusCode> {
    let pool = state.require(&DATABASE)?;
    operation
        .run(domain::delete(&pool, id))
        .await
        .map_err(operation_error)?
        .map_err(failure)?;
    Ok(StatusCode::NO_CONTENT)
}
