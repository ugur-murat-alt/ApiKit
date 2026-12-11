use crate::resources::{select_schema, Services};
use apikit::{
    integrations::{
        sql::{self, SqlError, TransactionError},
        OperationBudget,
    },
    prelude::*,
};
use orders_domain::DomainError;
use std::{future::Future, pin::Pin};

pub type DomainFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, DomainError>> + Send + 'a>>;

/// Application schema and server limits around APIKit's typed transaction.
/// Business errors escape only after confirmed rollback; uncertain outcomes
/// retain their conservative classification without an application result slot.
pub async fn transaction<T, F>(
    services: &Services,
    budget: &OperationBudget,
    action: F,
) -> ApiResult<T>
where
    T: Send,
    F: for<'a> FnOnce(&'a mut sqlx::PgConnection) -> DomainFuture<'a, T> + Send + 'static,
{
    let schema = services.settings.schema.clone();
    let result = sql::transaction_postgres_typed(services.pool.as_ref(), budget, move |connection| Box::pin(async move {
        select_schema(connection, &schema).await.map_err(|_| DomainError::Database)?;
        // Explicit server-side bounds supplement the shared client deadline.
        // They prevent a lost connection from keeping a lock-holding query alive.
        sqlx::query("SELECT set_config('statement_timeout', '4500ms', true), set_config('lock_timeout', '2000ms', true)")
            .execute(&mut *connection).await.map_err(|_| DomainError::Database)?;
        action(connection).await
    })).await;
    match result {
        Ok(value) => Ok(value),
        Err(TransactionError::Body(error)) => Err(domain_error(error)),
        Err(TransactionError::Sql(SqlError::CommitOutcomeUnknown | SqlError::RollbackUnconfirmed)) => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE, "transaction_outcome_unknown",
            "The transaction outcome needs authoritative reconciliation; do not repeat the mutation with a new key.",
        )),
        Err(TransactionError::Sql(SqlError::Budget(_))) => Err(ApiError::new(StatusCode::GATEWAY_TIMEOUT, "database_deadline", "Database operation exceeded its request budget.")),
        Err(_) => Err(unavailable()),
    }
}

pub fn domain_error(error: DomainError) -> ApiError {
    match error {
        DomainError::Invalid(message) => ApiError::invalid(message),
        DomainError::NotFound => {
            ApiError::new(StatusCode::NOT_FOUND, "not_found", "Resource not found.")
        }
        DomainError::InsufficientStock => ApiError::new(
            StatusCode::CONFLICT,
            "insufficient_stock",
            "Insufficient available stock.",
        ),
        DomainError::IdempotencyConflict => ApiError::new(
            StatusCode::CONFLICT,
            "idempotency_conflict",
            "This business request key already identifies different order items.",
        ),
        DomainError::Database => unavailable(),
    }
}

pub fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "dependency_unavailable",
        "A required dependency is unavailable.",
    )
}
