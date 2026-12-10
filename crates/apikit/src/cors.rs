//! Explicit bounded origin policy over Tower's CORS implementation.
use crate::AppError;
use axum::http::{HeaderName, HeaderValue, Method, Uri};
use std::{collections::BTreeSet, time::Duration};
use tower_http::cors::{AllowOrigin, CorsLayer};

/// No CORS is installed until `Api::cors` is called. This policy accepts only
/// exact HTTPS origins (or explicit HTTP loopback origins for development).
/// Wildcard/reflected origins, methods and headers are intentionally unsupported.
/// CORS is a browser response-sharing policy, not authentication or CSRF protection.
#[derive(Clone, Debug)]
pub struct CorsPolicy {
    origins: Vec<String>,
    methods: Vec<Method>,
    headers: Vec<HeaderName>,
    expose: Vec<HeaderName>,
    credentials: bool,
    max_age: Duration,
}

impl CorsPolicy {
    pub fn new<I, S>(origins: I) -> Result<Self, AppError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let policy = Self {
            origins: origins.into_iter().take(129).map(Into::into).collect(),
            methods: vec![Method::GET, Method::HEAD],
            headers: Vec::new(),
            expose: Vec::new(),
            credentials: false,
            max_age: Duration::ZERO,
        };
        policy.check()?;
        Ok(policy)
    }

    /// Explicit supported methods; validation happens during `Api::check`.
    pub fn allow_methods(mut self, methods: impl IntoIterator<Item = Method>) -> Self {
        self.methods = methods.into_iter().take(17).collect();
        self
    }

    /// No request headers are added implicitly, including Authorization.
    pub fn allow_headers(mut self, headers: impl IntoIterator<Item = HeaderName>) -> Self {
        self.headers = headers.into_iter().take(65).collect();
        self
    }

    pub fn expose_headers(mut self, headers: impl IntoIterator<Item = HeaderName>) -> Self {
        self.expose = headers.into_iter().take(65).collect();
        self
    }

    /// Credentials remain disabled unless deliberately enabled. The exact origin
    /// allowlist is still mandatory; this never enables wildcard reflection.
    pub fn allow_credentials(mut self, enabled: bool) -> Self {
        self.credentials = enabled;
        self
    }

    /// Browser preflight lifetime, capped at one hour. Defaults to zero.
    pub fn max_age(mut self, duration: Duration) -> Self {
        self.max_age = duration;
        self
    }

    pub(crate) fn check(&self) -> Result<(), AppError> {
        let invalid = || AppError::Invalid("invalid explicit CORS policy".into());
        if self.origins.is_empty()
            || self.origins.len() > 128
            || self.methods.is_empty()
            || self.methods.len() > 16
            || self.headers.len() > 64
            || self.expose.len() > 64
            || self.max_age > Duration::from_secs(3600)
        {
            return Err(invalid());
        }
        let mut origins = BTreeSet::new();
        for origin in &self.origins {
            if !valid_origin(origin) || !origins.insert(origin) {
                return Err(invalid());
            }
        }
        let mut methods = BTreeSet::new();
        for method in &self.methods {
            if !matches!(
                method.as_str(),
                "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
            ) || !methods.insert(method.as_str())
            {
                return Err(invalid());
            }
        }
        for headers in [&self.headers, &self.expose] {
            let mut names = BTreeSet::new();
            for header in headers {
                if header.as_str() == "*" || !names.insert(header.as_str()) {
                    return Err(invalid());
                }
            }
        }
        if self.expose.iter().any(|name| {
            matches!(
                name.as_str(),
                "authorization" | "proxy-authorization" | "cookie" | "set-cookie"
            )
        }) {
            return Err(invalid());
        }
        Ok(())
    }

    pub(crate) fn layer(&self) -> Result<CorsLayer, AppError> {
        self.check()?;
        let origins = self
            .origins
            .iter()
            .map(|value| {
                HeaderValue::from_str(value)
                    .map_err(|_| AppError::Invalid("invalid explicit CORS policy".into()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(CorsLayer::new()
            .allow_origin(AllowOrigin::list(origins))
            .allow_methods(self.methods.clone())
            .allow_headers(self.headers.clone())
            .expose_headers(self.expose.clone())
            .allow_credentials(self.credentials)
            .max_age(self.max_age))
    }
}

fn valid_origin(origin: &str) -> bool {
    if origin.len() > 2048 || origin.contains('*') || HeaderValue::from_str(origin).is_err() {
        return false;
    }
    let Ok(uri) = origin.parse::<Uri>() else {
        return false;
    };
    let (Some(scheme), Some(authority)) = (uri.scheme_str(), uri.authority()) else {
        return false;
    };
    if authority.as_str().contains('@')
        || origin != format!("{scheme}://{authority}")
        || uri.host().is_none_or(str::is_empty)
    {
        return false;
    }
    // Authority::port() can hide an out-of-range port as None. Validate an
    // explicitly present suffix rather than accepting that as an absent port.
    let raw = authority.as_str();
    let port = if raw.starts_with('[') {
        let Some((_, suffix)) = raw.split_once(']') else {
            return false;
        };
        if suffix.is_empty() {
            None
        } else {
            let Some(port) = suffix.strip_prefix(':') else {
                return false;
            };
            Some(port)
        }
    } else {
        raw.split_once(':').map(|(_, port)| port)
    };
    if port.is_some_and(|value| {
        value.is_empty()
            || !value.bytes().all(|byte| byte.is_ascii_digit())
            || value.parse::<u16>().map_or(true, |port| port == 0)
    }) {
        return false;
    }
    scheme == "https"
        || (scheme == "http" && matches!(uri.host(), Some("localhost" | "127.0.0.1" | "[::1]")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_are_explicit_and_canonical() {
        for invalid in [
            "*",
            "null",
            "https://*.example.com",
            "https://example.com/",
            "https://user@example.com",
            "https://example.com?q=1",
            "http://example.com",
            "https://example.com:0",
            "https://example.com:99999",
        ] {
            assert!(CorsPolicy::new([invalid]).is_err(), "{invalid}");
        }
        assert!(CorsPolicy::new(Vec::<String>::new()).is_err());
        assert!(CorsPolicy::new(["https://example.com", "https://example.com"]).is_err());
        assert!(CorsPolicy::new(["https://example.com", "http://localhost:3000"]).is_ok());
    }

    #[test]
    fn wildcard_credentials_and_headers_are_never_permitted() {
        assert!(CorsPolicy::new(["*"]).is_err());
        let exact = CorsPolicy::new(["https://example.com"])
            .unwrap()
            .allow_credentials(true);
        assert!(exact.layer().is_ok());
        assert!(exact
            .clone()
            .allow_headers([HeaderName::from_static("*")])
            .check()
            .is_err());
        assert!(exact
            .clone()
            .expose_headers([HeaderName::from_static("set-cookie")])
            .check()
            .is_err());
        assert!(exact
            .clone()
            .allow_methods([Method::TRACE])
            .check()
            .is_err());
        assert!(exact.max_age(Duration::from_secs(3601)).check().is_err());
    }
}
