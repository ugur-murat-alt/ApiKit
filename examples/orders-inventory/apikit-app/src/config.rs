use apikit::integrations::fixtures::DisposableScope;
use std::{env, time::Duration};

#[derive(Clone)]
pub struct Settings {
    pub schema: String,
    pub namespace: String,
    pub isolated: bool,
    pub(crate) fixture_scope: Option<DisposableScope>,
    pub allow_test: bool,
    pub rate_limit: u64,
    pub rate_window: Duration,
}

impl Settings {
    pub fn from_env() -> Result<Self, &'static str> {
        let schema = env::var("ORDER_SCHEMA").unwrap_or_else(|_| "orders_reference".into());
        if !valid_schema(&schema) {
            return Err("ORDER_SCHEMA must contain 1-48 lowercase letters, digits or underscores, starting with a letter");
        }
        let namespace =
            env::var("ORDER_CACHE_NAMESPACE").unwrap_or_else(|_| "orders-reference-v1".into());
        if namespace.is_empty()
            || namespace.len() > 56
            || !namespace
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("ORDER_CACHE_NAMESPACE must be a bounded deployment-owned identifier");
        }
        let isolated = flag("ORDER_TEST_ISOLATION")?;
        let allow_test = flag("ORDER_ALLOW_TEST_DATABASE")?;
        if isolated && !allow_test {
            return Err("ORDER_TEST_ISOLATION requires ORDER_ALLOW_TEST_DATABASE=1 and disposable loopback services");
        }
        Ok(Self {
            schema,
            namespace,
            isolated,
            fixture_scope: None,
            allow_test,
            rate_limit: number("ORDER_RATE_LIMIT", 120, 1, 10_000)?,
            rate_window: Duration::from_secs(number("ORDER_RATE_WINDOW_SECONDS", 60, 1, 3600)?),
        })
    }

    pub fn for_factory(&self) -> Self {
        let mut settings = self.clone();
        if settings.isolated {
            let scope = DisposableScope::new();
            settings.schema = scope.name().to_owned();
            settings.namespace = scope.name().to_owned();
            settings.fixture_scope = Some(scope);
        }
        settings
    }
}

pub fn valid_schema(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value.as_bytes()[0].is_ascii_lowercase()
        && value
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn flag(name: &str) -> Result<bool, &'static str> {
    match env::var(name).as_deref() {
        Ok("1") => Ok(true),
        Ok("0") | Err(_) => Ok(false),
        _ => Err("test switches accept only 0 or 1"),
    }
}

fn number(name: &str, default: u64, min: u64, max: u64) -> Result<u64, &'static str> {
    let value = env::var(name).map_or(Ok(default), |v| {
        v.parse().map_err(|_| "invalid numeric configuration")
    })?;
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err("numeric configuration outside supported bounds")
    }
}

/// This guard is deliberately run at resource startup, keeping contract export offline.
pub fn require_loopback(name: &str) -> Result<(), apikit::core::ResourceError> {
    let raw = env::var(name).map_err(|_| apikit::core::ResourceError)?;
    let url = url::Url::parse(&raw).map_err(|_| apikit::core::ResourceError)?;
    if loopback_url(&url) {
        Ok(())
    } else {
        Err(apikit::core::ResourceError)
    }
}

fn loopback_url(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        // postgres/redis are non-special URL schemes, so their IPv4 literals
        // are opaque Domain values. Parse the literal without resolving DNS.
        Some(url::Host::Domain(host)) => {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{loopback_url, valid_schema};

    #[test]
    fn dynamic_schema_sql_accepts_only_bounded_plain_identifiers() {
        for (value, expected) in [
            ("orders_reference", true),
            ("orders_2", true),
            ("x", true),
            ("", false),
            ("Orders", false),
            ("1orders", false),
            ("orders.name", false),
            ("orders-name", false),
            ("orders name", false),
        ] {
            assert_eq!(valid_schema(value), expected);
        }
        assert!(valid_schema(&"a".repeat(48)));
        assert!(!valid_schema(&"a".repeat(49)));
    }

    #[test]
    fn database_and_cache_urls_require_literal_loopback_or_localhost() {
        for (raw, expected) in [
            ("postgres://127.0.0.1/orders", true),
            ("redis://127.0.0.1/0", true),
            ("postgres://[::1]/orders", true),
            ("redis://[::1]/0", true),
            ("postgres://LOCALHOST/orders", true),
            ("redis://203.0.113.8/0", false),
            ("postgres://example.invalid/orders", false),
            ("redis://localhost.example.invalid/0", false),
        ] {
            assert_eq!(loopback_url(&url::Url::parse(raw).unwrap()), expected);
        }
    }
}
