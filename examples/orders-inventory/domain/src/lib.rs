//! Shared business rules and parameterized PostgreSQL queries for both examples.
//!
//! There is deliberately no APIKit, Axum, authentication, retry, pool or cache
//! implementation here. Callers supply the verified tenant/principal, select the
//! reviewed schema, own the deadline, and MUST execute mutations in a transaction.
//! A returned error requires rollback, including an error after a stock update.

mod models;
mod repository;

pub use models::*;
pub use repository::*;
use sqlx::Executor;

/// Disposable historical data. The migration does not execute this seed.
pub const SEED_SQL: &str = include_str!("../fixtures/seed.sql");

pub async fn seed(connection: &mut sqlx::PgConnection) -> Result<(), DomainError> {
    // The native Executor keeps the static seed batch in the caller's owned
    // transaction and returns a boxed Send future for resource startup.
    connection
        .execute(SEED_SQL)
        .await
        .map_err(|_| DomainError::Database)?;
    Ok(())
}
