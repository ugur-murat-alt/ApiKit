use apikit::{
    axum::extract::Extension,
    integrations::{
        sql::{self, sqlx},
        OperationBudget,
    },
    prelude::*,
};

pub const DATABASE: ResourceKey<sqlx::SqlitePool> = ResourceKey::new("database");

pub fn register(api: Api) -> Api {
    api.route(
        Endpoint::new(HttpMethod::Get, "/v1/database", Access::Public, 200),
        read,
    )
}

async fn read(
    State(state): State<AppState>,
    Extension(context): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<Json<serde_json::Value>> {
    let pool = DATABASE
        .get(state.resources())
        .ok_or_else(ApiError::internal)?;
    let budget = OperationBudget::from_request(&context, &cancellation);
    let mut connection = sql::acquire_sqlite(pool.as_ref(), &budget)
        .await
        .map_err(|_| ApiError::internal())?;
    let value: i64 = budget
        .run(sqlx::query_scalar("SELECT 1").fetch_one(&mut *connection))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|_| ApiError::internal())?;
    Ok(Json(serde_json::json!({"value": value})))
}
