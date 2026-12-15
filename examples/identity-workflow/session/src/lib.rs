#![forbid(unsafe_code)]
//! Shared, explicitly counted reference infrastructure. This is an adapter for
//! native OIDC/session/SQL libraries, not an identity server or lifecycle owner.
//! Callers retain their original operation deadline and cancellation, provide
//! the existing native pool, and supervise bounded cleanup themselves.

mod config;
mod provider;
pub mod provider_contract;
mod service;
mod vault;

pub use config::Config;
pub use service::Services;

use http::{header, HeaderMap};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{fmt, time::SystemTime};
use tower_sessions::cookie::{Cookie, SameSite};

pub const COOKIE_NAME: &str = "__Host-apikit-session";
pub const CSRF_HEADER: &str = "x-csrf-token";
pub const MIGRATION_SQL: &str = include_str!("../migrations/0001_sessions.sql");

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("invalid request")]
    Invalid,
    #[error("valid authentication is required")]
    Unauthenticated,
    #[error("access is denied")]
    Forbidden,
    #[error("resource not found")]
    NotFound,
    #[error("session operation is already in progress")]
    Conflict,
    #[error("identity service is unavailable")]
    Unavailable,
    #[error("identity configuration is invalid")]
    InvalidConfiguration,
    #[error("session outcome is uncertain; sign in again")]
    OutcomeUnknown,
}

impl Error {
    pub fn status_code(self) -> u16 {
        match self {
            Self::Invalid => 400,
            Self::Unauthenticated => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Conflict => 409,
            Self::InvalidConfiguration => 500,
            Self::Unavailable | Self::OutcomeUnknown => 503,
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        Self::Unavailable
    }
}

impl From<identity_domain::Error> for Error {
    fn from(error: identity_domain::Error) -> Self {
        match error {
            identity_domain::Error::Invalid => Self::Invalid,
            identity_domain::Error::Forbidden => Self::Forbidden,
            identity_domain::Error::NotFound => Self::NotFound,
            identity_domain::Error::Database => Self::Unavailable,
        }
    }
}

/// No Serialize or blanket Debug: the synchronizer token is emitted only by an
/// explicitly documented, no-store response header. Cookie IDs never appear.
#[derive(Clone)]
pub struct Identity {
    pub user_id: String,
    pub tenant_id: String,
    pub issuer: String,
    pub subject: String,
    pub session_id: String,
    pub permissions: Vec<String>,
    pub expires_at: i64,
    csrf: String,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity").finish_non_exhaustive()
    }
}

impl Identity {
    pub fn csrf_token(&self) -> &str {
        &self.csrf
    }

    pub fn scope(&self) -> identity_domain::Scope {
        identity_domain::Scope {
            user_id: self.user_id.clone(),
            tenant_id: self.tenant_id.clone(),
        }
    }
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CallbackQuery {
    #[schemars(length(max = 4096))]
    pub code: Option<String>,
    #[schemars(length(max = 256))]
    pub state: Option<String>,
    #[schemars(length(max = 128))]
    pub error: Option<String>,
    #[schemars(length(max = 2048))]
    pub iss: Option<String>,
    #[schemars(length(max = 256))]
    pub session_state: Option<String>,
    #[schemars(length(max = 1024))]
    pub error_description: Option<String>,
}

/// Both fields can contain protocol capabilities. Never log or serialize this
/// into discovery/examples. The HTTP handler emits only the real response.
pub struct BrowserResponse {
    pub location: String,
    pub set_cookie: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct SessionInfo {
    pub id: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub current: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub struct CleanupCounts {
    pub challenges: u64,
    pub sessions: u64,
    pub browser_sessions: u64,
}

pub fn clear_session_cookie() -> String {
    Cookie::build((COOKIE_NAME, ""))
        .secure(true)
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .max_age(time::Duration::ZERO)
        .expires(time::OffsetDateTime::UNIX_EPOCH)
        .build()
        .to_string()
}

fn session_cookie(id: tower_sessions::session::Id, ttl: i64) -> String {
    Cookie::build((COOKIE_NAME, id.to_string()))
        .secure(true)
        .http_only(true)
        .same_site(SameSite::Lax)
        .path("/")
        .max_age(time::Duration::seconds(ttl))
        .build()
        .to_string()
}

fn cookie_id(headers: &HeaderMap) -> Result<tower_sessions::session::Id, Error> {
    let mut bytes = 0_usize;
    let mut found = None;
    for value in headers.get_all(header::COOKIE) {
        bytes = bytes
            .checked_add(value.as_bytes().len())
            .ok_or(Error::Unauthenticated)?;
        if bytes > 8192 {
            return Err(Error::Unauthenticated);
        }
        let value = value.to_str().map_err(|_| Error::Unauthenticated)?;
        for cookie in Cookie::split_parse(value) {
            let cookie = cookie.map_err(|_| Error::Unauthenticated)?;
            if cookie.name() == COOKIE_NAME {
                if found.is_some() || cookie.value().len() > 64 {
                    return Err(Error::Unauthenticated);
                }
                found = Some(cookie.value().parse().map_err(|_| Error::Unauthenticated)?);
            }
        }
    }
    found.ok_or(Error::Unauthenticated)
}

fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, Error> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().ok_or(Error::Forbidden)?;
    if values.next().is_some() || value.as_bytes().len() > 2048 {
        return Err(Error::Forbidden);
    }
    value.to_str().map_err(|_| Error::Forbidden)
}

fn now() -> Result<i64, Error> {
    let seconds = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| Error::Unavailable)?
        .as_secs();
    i64::try_from(seconds).map_err(|_| Error::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_cookie_is_host_only_secure_and_rejects_ambiguous_credentials() {
        let id = tower_sessions::session::Id::default();
        let set_cookie = session_cookie(id, 300);
        assert!(set_cookie.contains("Secure"));
        assert!(set_cookie.contains("HttpOnly"));
        assert!(set_cookie.contains("SameSite=Lax"));
        assert!(set_cookie.contains("Path=/"));
        assert!(!set_cookie.contains("Domain="));
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("{COOKIE_NAME}={id}").parse().unwrap(),
        );
        assert_eq!(cookie_id(&headers).unwrap(), id);
        headers.append(
            header::COOKIE,
            format!("{COOKIE_NAME}={id}").parse().unwrap(),
        );
        assert_eq!(cookie_id(&headers), Err(Error::Unauthenticated));
        assert!(clear_session_cookie().contains("Max-Age=0"));
    }
}
