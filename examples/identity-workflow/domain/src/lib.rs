#![forbid(unsafe_code)]
//! Shared business models and authoritative SQL only. HTTP, provider, cookie,
//! resource and transaction ownership are deliberately outside this crate.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Row};

pub const MIGRATION_SQL: &str = include_str!("../migrations/0001_identity.sql");

#[derive(Clone, Debug)]
pub struct Scope {
    pub user_id: String,
    pub tenant_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: String,
    pub tenant_id: String,
    pub display_name: String,
    pub email: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchProfile {
    #[schemars(length(min = 1, max = 64))]
    pub display_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Preferences {
    #[schemars(length(min = 1, max = 6))]
    pub theme: String,
    #[schemars(length(min = 2, max = 2))]
    pub locale: String,
    pub email_notifications: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            locale: "en".into(),
            email_notifications: false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct User {
    pub id: String,
    pub display_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct UserPage {
    pub items: Vec<User>,
    pub next_offset: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ProfileChanged {
    pub user_id: String,
    pub tenant_id: String,
    pub display_name: String,
}

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid request")]
    Invalid,
    #[error("access is denied")]
    Forbidden,
    #[error("resource not found")]
    NotFound,
    #[error("database is unavailable")]
    Database,
}

impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        Self::Database
    }
}

pub fn valid_schema(schema: &str) -> bool {
    !schema.is_empty()
        && schema.len() <= 63
        && schema.as_bytes()[0].is_ascii_lowercase()
        && schema
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Transaction-local schema selection from validated operator configuration.
pub async fn select_schema(connection: &mut PgConnection, schema: &str) -> Result<(), Error> {
    if !valid_schema(schema) {
        return Err(Error::Invalid);
    }
    sqlx::query("SELECT set_config('search_path', $1, true), set_config('statement_timeout', '4500ms', true), set_config('lock_timeout', '1500ms', true)")
        .bind(schema)
        .execute(connection)
        .await?;
    Ok(())
}

pub async fn permissions(
    connection: &mut PgConnection,
    scope: &Scope,
) -> Result<Vec<String>, Error> {
    sqlx::query_scalar(
        "SELECT permissions FROM identity_memberships WHERE user_id=$1 AND tenant_id=$2 AND active FOR SHARE",
    )
    .bind(&scope.user_id)
    .bind(&scope.tenant_id)
    .fetch_optional(connection)
    .await?
    .ok_or(Error::Forbidden)
}

pub async fn profile(connection: &mut PgConnection, scope: &Scope) -> Result<Profile, Error> {
    let row = sqlx::query("SELECT u.id,u.display_name,u.email FROM identity_users u JOIN identity_memberships m ON m.user_id=u.id WHERE u.id=$1 AND m.tenant_id=$2 AND m.active")
        .bind(&scope.user_id).bind(&scope.tenant_id)
        .fetch_optional(connection).await?.ok_or(Error::Forbidden)?;
    Ok(Profile {
        id: row.try_get("id")?,
        tenant_id: scope.tenant_id.clone(),
        display_name: row.try_get("display_name")?,
        email: row.try_get("email")?,
    })
}

impl PatchProfile {
    pub fn validate(&self) -> Result<(), Error> {
        if self.display_name.is_empty()
            || self.display_name.chars().count() > 64
            || self.display_name.trim() != self.display_name
            || self.display_name.chars().any(char::is_control)
        {
            Err(Error::Invalid)
        } else {
            Ok(())
        }
    }
}

/// Caller owns the transaction and stages its outbox event on THIS connection.
/// This function never commits, opens a pool, or submits a detached event.
pub async fn update_profile(
    connection: &mut PgConnection,
    scope: &Scope,
    update: &PatchProfile,
) -> Result<(Profile, ProfileChanged), Error> {
    update.validate()?;
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT active FROM identity_memberships WHERE user_id=$1 AND tenant_id=$2 FOR SHARE",
    )
    .bind(&scope.user_id)
    .bind(&scope.tenant_id)
    .fetch_optional(&mut *connection)
    .await?;
    if active != Some(true) {
        return Err(Error::Forbidden);
    }
    let row = sqlx::query("UPDATE identity_users u SET display_name=$3 FROM identity_memberships m WHERE m.user_id=u.id AND u.id=$1 AND m.tenant_id=$2 AND m.active RETURNING u.id,u.display_name,u.email")
        .bind(&scope.user_id).bind(&scope.tenant_id).bind(&update.display_name)
        .fetch_optional(connection).await?.ok_or(Error::Forbidden)?;
    let profile = Profile {
        id: row.try_get("id")?,
        tenant_id: scope.tenant_id.clone(),
        display_name: row.try_get("display_name")?,
        email: row.try_get("email")?,
    };
    let event = ProfileChanged {
        user_id: scope.user_id.clone(),
        tenant_id: scope.tenant_id.clone(),
        display_name: profile.display_name.clone(),
    };
    Ok((profile, event))
}

pub async fn preferences(
    connection: &mut PgConnection,
    scope: &Scope,
) -> Result<Preferences, Error> {
    permissions(connection, scope).await?;
    let row = sqlx::query("SELECT theme,locale,email_notifications FROM identity_preferences WHERE user_id=$1 AND tenant_id=$2")
        .bind(&scope.user_id).bind(&scope.tenant_id)
        .fetch_optional(connection).await?;
    match row {
        Some(row) => Ok(Preferences {
            theme: row.try_get("theme")?,
            locale: row.try_get("locale")?,
            email_notifications: row.try_get("email_notifications")?,
        }),
        None => Ok(Preferences::default()),
    }
}

impl Preferences {
    pub fn validate(&self) -> Result<(), Error> {
        if !matches!(self.theme.as_str(), "system" | "light" | "dark")
            || !matches!(self.locale.as_str(), "en" | "tr")
        {
            Err(Error::Invalid)
        } else {
            Ok(())
        }
    }
}

pub async fn put_preferences(
    connection: &mut PgConnection,
    scope: &Scope,
    preferences: &Preferences,
) -> Result<Preferences, Error> {
    preferences.validate()?;
    // Lock the authoritative membership until the caller commits the mutation.
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT active FROM identity_memberships WHERE user_id=$1 AND tenant_id=$2 FOR SHARE",
    )
    .bind(&scope.user_id)
    .bind(&scope.tenant_id)
    .fetch_optional(&mut *connection)
    .await?;
    if active != Some(true) {
        return Err(Error::Forbidden);
    }
    sqlx::query("INSERT INTO identity_preferences (user_id,tenant_id,theme,locale,email_notifications) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (user_id,tenant_id) DO UPDATE SET theme=EXCLUDED.theme,locale=EXCLUDED.locale,email_notifications=EXCLUDED.email_notifications")
        .bind(&scope.user_id).bind(&scope.tenant_id).bind(&preferences.theme)
        .bind(&preferences.locale).bind(preferences.email_notifications)
        .execute(connection).await?;
    Ok(preferences.clone())
}

async fn directory_permission(connection: &mut PgConnection, scope: &Scope) -> Result<(), Error> {
    if !permissions(connection, scope)
        .await?
        .iter()
        .any(|p| p == "directory:read")
    {
        return Err(Error::Forbidden);
    }
    Ok(())
}

pub async fn users(
    connection: &mut PgConnection,
    scope: &Scope,
    limit: u32,
    offset: u32,
) -> Result<UserPage, Error> {
    if !(1..=50).contains(&limit) || offset > 10_000 {
        return Err(Error::Invalid);
    }
    directory_permission(connection, scope).await?;
    let rows = sqlx::query("SELECT u.id,u.display_name FROM identity_users u JOIN identity_memberships m ON m.user_id=u.id WHERE m.tenant_id=$1 AND m.active ORDER BY u.id LIMIT $2 OFFSET $3")
        .bind(&scope.tenant_id).bind(i64::from(limit + 1)).bind(i64::from(offset))
        .fetch_all(connection).await?;
    let more = rows.len() > limit as usize;
    let items = rows
        .into_iter()
        .take(limit as usize)
        .map(|row| {
            Ok(User {
                id: row.try_get("id")?,
                display_name: row.try_get("display_name")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(UserPage {
        items,
        next_offset: (more && offset + limit <= 10_000).then_some(offset + limit),
    })
}

pub async fn user(
    connection: &mut PgConnection,
    scope: &Scope,
    user_id: &str,
) -> Result<User, Error> {
    directory_permission(connection, scope).await?;
    if user_id.len() != 36 {
        return Err(Error::NotFound);
    }
    let row = sqlx::query("SELECT u.id,u.display_name FROM identity_users u JOIN identity_memberships m ON m.user_id=u.id WHERE u.id=$1 AND m.tenant_id=$2 AND m.active")
        .bind(user_id).bind(&scope.tenant_id)
        .fetch_optional(connection).await?.ok_or(Error::NotFound)?;
    Ok(User {
        id: row.try_get("id")?,
        display_name: row.try_get("display_name")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_and_preferences_are_closed_bounded_inputs() {
        for name in ["", " x", "x ", "a\nb"] {
            assert_eq!(
                PatchProfile {
                    display_name: name.into()
                }
                .validate(),
                Err(Error::Invalid)
            );
        }
        assert!(PatchProfile {
            display_name: "Uğur".into()
        }
        .validate()
        .is_ok());
        assert!(serde_json::from_str::<PatchProfile>(
            r#"{"display_name":"x","tenant_id":"other"}"#
        )
        .is_err());
        assert!(Preferences::default().validate().is_ok());
        assert!(Preferences {
            theme: "unknown".into(),
            ..Preferences::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn schema_is_operator_owned_and_bounded() {
        assert!(valid_schema("identity_e1"));
        for invalid in ["", "Public", "a,b", "a\"", "a b"] {
            assert!(!valid_schema(invalid));
        }
    }
}
