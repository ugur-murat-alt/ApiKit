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

/// Disposable historical data. The migration does not execute this seed.
pub const SEED_SQL: &str = include_str!("../fixtures/seed.sql");

pub async fn seed(connection: &mut sqlx::PgConnection) -> Result<(), DomainError> {
    sqlx::raw_sql(SEED_SQL)
        .execute(connection)
        .await
        .map_err(|_| DomainError::Database)?;
    Ok(())
}
