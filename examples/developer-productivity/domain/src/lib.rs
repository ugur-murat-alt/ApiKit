//! Identical domain/data rules for both consumer implementations.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

pub const SCHEMA: &str = "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE)";
pub mod limits;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    pub id: i64,
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Page {
    #[serde(default)]
    pub after: i64,
    #[serde(default = "default_limit")]
    pub limit: i64,
}

fn default_limit() -> i64 {
    10
}

#[derive(Debug)]
pub enum Failure {
    Invalid,
    Missing,
    Conflict,
    Storage,
}

fn storage(error: sqlx::Error) -> Failure {
    match error {
        sqlx::Error::Database(error) if error.is_unique_violation() => Failure::Conflict,
        _ => Failure::Storage,
    }
}

fn valid_id(id: i64) -> Result<(), Failure> {
    if id <= 0 {
        Err(Failure::Invalid)
    } else {
        Ok(())
    }
}

fn valid_input(input: &Input) -> Result<(), Failure> {
    if input.name.trim().is_empty() || input.name.len() > 64 {
        Err(Failure::Invalid)
    } else {
        Ok(())
    }
}

fn item((id, name): (i64, String)) -> Item {
    Item { id, name }
}

pub async fn create(pool: &SqlitePool, input: Input) -> Result<Item, Failure> {
    valid_input(&input)?;
    // This fixture's data is bounded as well as its page/request buffers.
    sqlx::query_as::<_, (i64, String)>(
        "INSERT INTO items(name) SELECT ? WHERE (SELECT COUNT(*) FROM items) < 128 RETURNING id, name",
    )
    .bind(input.name)
    .fetch_optional(pool)
    .await
    .map_err(storage)?
    .map(item)
    .ok_or(Failure::Conflict)
}

pub async fn read(pool: &SqlitePool, id: i64) -> Result<Item, Failure> {
    valid_id(id)?;
    sqlx::query_as::<_, (i64, String)>("SELECT id, name FROM items WHERE id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(storage)?
        .map(item)
        .ok_or(Failure::Missing)
}

pub async fn list(pool: &SqlitePool, page: Page) -> Result<Vec<Item>, Failure> {
    if page.after < 0 || !(1..=50).contains(&page.limit) {
        return Err(Failure::Invalid);
    }
    sqlx::query_as::<_, (i64, String)>(
        "SELECT id, name FROM items WHERE id > ? ORDER BY id LIMIT ?",
    )
    .bind(page.after)
    .bind(page.limit)
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().map(item).collect())
    .map_err(storage)
}

pub async fn update(pool: &SqlitePool, id: i64, input: Input) -> Result<Item, Failure> {
    valid_id(id)?;
    valid_input(&input)?;
    sqlx::query_as::<_, (i64, String)>("UPDATE items SET name = ? WHERE id = ? RETURNING id, name")
        .bind(input.name)
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(storage)?
        .map(item)
        .ok_or(Failure::Missing)
}

pub async fn delete(pool: &SqlitePool, id: i64) -> Result<(), Failure> {
    valid_id(id)?;
    let result = sqlx::query("DELETE FROM items WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(storage)?;
    if result.rows_affected() == 1 {
        Ok(())
    } else {
        Err(Failure::Missing)
    }
}
