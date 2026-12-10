use crate::resources::{select_schema, Services};
use apikit::{
    integrations::{
        sql::{self, SqlError},
        OperationBudget,
    },
    prelude::*,
};
use orders_domain::DomainError;
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};

pub type DomainFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, DomainError>> + Send + 'a>>;

/// Adapter for the current SQL helper's fixed SqlError callback.
/// A domain error escapes only after the helper confirms rollback. Unknown
/// commit/rollback results always take precedence over the original business error.
pub async fn transaction<T, F>(
    services: &Services,
    budget: &OperationBudget,
    action: F,
) -> ApiResult<T>
where
    T: Send,
    F: for<'a> FnOnce(&'a mut sqlx::PgConnection) -> DomainFuture<'a, T> + Send + 'static,
{
    let domain_failure = Arc::new(Mutex::new(None));
    let failure_slot = domain_failure.clone();
    let schema = services.settings.schema.clone();
    let result = sql::transaction_postgres(services.pool.as_ref(), budget, move |connection| Box::pin(async move {
        select_schema(connection, &schema).await.map_err(|_| SqlError::Driver)?;
        // Explicit server-side bounds supplement the shared client deadline.
        // They prevent a lost connection from keeping a lock-holding query alive.
        sqlx::query("SELECT set_config('statement_timeout', '4500ms', true), set_config('lock_timeout', '2000ms', true)")
            .execute(&mut *connection).await.map_err(|_| SqlError::Driver)?;
        match action(connection).await {
            Ok(value) => Ok(value),
            Err(error) => {
                *failure_slot.lock().map_err(|_| SqlError::Driver)? = Some(error);
                Err(SqlError::Driver)
            }
        }
    })).await;
    match result {
        Ok(value) => Ok(value),
        Err(SqlError::Driver) => {
            let error = domain_failure.lock().map_err(|_| ApiError::internal())?.take();
            Err(error.map(domain_error).unwrap_or_else(unavailable))
        }
        Err(SqlError::CommitOutcomeUnknown | SqlError::RollbackUnconfirmed) => Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE, "transaction_outcome_unknown",
            "The transaction outcome needs authoritative reconciliation; do not repeat the mutation with a new key.",
        )),
        Err(SqlError::Budget(_)) => Err(ApiError::new(StatusCode::GATEWAY_TIMEOUT, "database_deadline", "Database operation exceeded its request budget.")),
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
