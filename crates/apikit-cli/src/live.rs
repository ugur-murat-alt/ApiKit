//! Explicit, read-only HTTP targets. Live tests reuse the fixture runner and
//! assertions; they never start local application resources or run setup steps.
use crate::{inputs, transport::ResponseData, RunnerError};
use apikit::axum::{
    body::{to_bytes, Body},
    http::Request,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    net::IpAddr,
    path::Path,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetFile {
    target_version: u32,
    targets: BTreeMap<String, TargetDefinition>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetDefinition {
    base_url: String,
    authorized: bool,
    environment: Environment,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Environment {
    Development,
    Test,
    Production,
}

/// Validated named target. Construction requires an explicit authorization
/// assertion in a versioned file. URLs and environment details are not logged.
#[derive(Clone)]
pub struct LiveTarget {
    name: String,
    base: reqwest::Url,
}

impl std::fmt::Debug for LiveTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LiveTarget([REDACTED])")
    }
}

impl LiveTarget {
    pub fn from_file(path: &Path, name: &str) -> Result<Self, RunnerError> {
        let bytes = inputs::read_bounded(path).map_err(RunnerError::usage)?;
        Self::from_slice(&bytes, name)
    }

    pub fn from_slice(bytes: &[u8], name: &str) -> Result<Self, RunnerError> {
        if bytes.len() > inputs::MAX_INPUT || !valid_name(name) {
            return Err(RunnerError::usage("invalid live target configuration"));
        }
        let mut config: TargetFile = serde_json::from_slice(bytes)
            .map_err(|_| RunnerError::usage("invalid live target configuration"))?;
        if config.target_version != 1
            || config.targets.len() > 64
            || config.targets.keys().any(|name| !valid_name(name))
        {
            return Err(RunnerError::usage(
                "invalid live target version or target inventory",
            ));
        }
        let definition = config
            .targets
            .remove(name)
            .ok_or_else(|| RunnerError::usage("live target is not configured"))?;
        if !definition.authorized {
            return Err(RunnerError::usage(
                "live target requires explicit authorized: true",
            ));
        }
        // A production declaration requires TLS even for loopback. The cleartext
        // loopback exception is only for explicitly selected development/tests.
        // No environment grants mutation permission.
        let allow_plain_loopback = !matches!(definition.environment, Environment::Production);
        let mut base = reqwest::Url::parse(&definition.base_url)
            .map_err(|_| RunnerError::usage("invalid live target URL"))?;
        let loopback = base
            .host_str()
            .and_then(|host| {
                host.trim_start_matches('[')
                    .trim_end_matches(']')
                    .parse::<IpAddr>()
                    .ok()
            })
            .is_some_and(|address| address.is_loopback());
        if definition.base_url.len() > 4096
            || base.host_str().is_none()
            || !base.username().is_empty()
            || base.password().is_some()
            || base.query().is_some()
            || base.fragment().is_some()
            || !(base.scheme() == "https"
                || (base.scheme() == "http" && loopback && allow_plain_loopback))
            || !safe_path(base.path())
        {
            return Err(RunnerError::usage("live targets require HTTPS (HTTP only for development/test literal loopback), no credentials/query/fragment, and a canonical path"));
        }
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        Ok(Self {
            name: name.into(),
            base,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn url(&self, path: &str) -> Result<reqwest::Url, String> {
        let uri = apikit::origin_uri(path).ok_or("live requests require an origin-form path")?;
        if !safe_path(uri.path()) {
            return Err("live request path must not contain traversal, encoded separators or ambiguous escapes".into());
        }
        let url = self
            .base
            .join(path.trim_start_matches('/'))
            .map_err(|_| "invalid live request path")?;
        if url.origin() != self.base.origin() || !url.path().starts_with(self.base.path()) {
            return Err("live request escapes the configured target".into());
        }
        Ok(url)
    }

    pub(crate) async fn dispatch(
        &self,
        request: Request<Body>,
        deadline: Duration,
    ) -> Result<ResponseData, String> {
        if !matches!(request.method().as_str(), "GET" | "HEAD" | "OPTIONS") {
            return Err("live tests are read-only; mutating methods are blocked".into());
        }
        let url = self.url(&request.uri().to_string())?;
        let started = Instant::now();
        tokio::time::timeout(deadline, async {
            let (parts, body) = request.into_parts();
            let body = to_bytes(body, inputs::MAX_INPUT)
                .await
                .map_err(|_| "live request body exceeds CLI limit")?;
            let client = reqwest::Client::builder()
                .no_proxy()
                .no_gzip()
                .no_brotli()
                .no_deflate()
                .no_zstd()
                .referer(false)
                .http1_only()
                .pool_max_idle_per_host(0)
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .timeout(deadline)
                .build()
                .map_err(|_| "could not initialize live HTTP client")?;
            let mut response = client
                .request(parts.method, url)
                .headers(parts.headers)
                .body(body)
                .send()
                .await
                .map_err(|_| "live HTTP request failed or exceeded deadline")?;
            let status = response.status().as_u16();
            let headers = response.headers().clone();
            if headers.len() > 128
                || headers
                    .iter()
                    .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
                    .sum::<usize>()
                    > 64 * 1024
            {
                return Err("live response headers exceed CLI limit".into());
            }
            let mut body = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| "live response body failed or exceeded deadline")?
            {
                if chunk.len() > (1024 * 1024usize).saturating_sub(body.len()) {
                    return Err("live response exceeds CLI limit".into());
                }
                body.extend_from_slice(&chunk);
            }
            Ok(ResponseData {
                status,
                ms: started.elapsed().as_secs_f64() * 1000.0,
                headers,
                body,
                trace: Vec::new(),
                #[cfg(any(feature = "websocket", feature = "sse"))]
                exchange_failures: Vec::new(),
            })
        })
        .await
        .map_err(|_| "live request and response body deadline exceeded".to_string())?
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn safe_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    !path.contains('\\')
        && !path.contains("//")
        && !path.split('/').any(|part| matches!(part, "." | ".."))
        && !["%2e", "%2f", "%5c", "%25"]
            .iter()
            .any(|escape| lower.contains(escape))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn target(url: &str, authorized: bool) -> Result<LiveTarget, RunnerError> {
        LiveTarget::from_slice(&serde_json::to_vec(&json!({"target_version":1,"targets":{"dev":{"base_url":url,"authorized":authorized,"environment":"development"}}})).unwrap(), "dev")
    }
    #[test]
    fn target_requires_explicit_authorization_tls_and_credential_free_url() {
        assert!(target("https://api.example.test/base/", true).is_ok());
        assert!(target("http://127.0.0.1:4567/", true).is_ok());
        assert!(target("http://[::1]:4567/", true).is_ok());
        for url in [
            "http://example.test",
            "https://u:p@example.test",
            "https://example.test/?token=secret",
            "https://example.test/#fragment",
            "https://example.test/a/%2f/b",
        ] {
            assert!(target(url, true).is_err());
        }
        assert!(target("https://example.test", false).is_err());
    }

    #[test]
    fn production_targets_require_tls_before_any_dispatch() {
        for environment in ["development", "test", "production"] {
            for url in [
                "http://127.0.0.1:4567/",
                "http://[::1]:4567/",
                "https://api.example.test/base/",
            ] {
                let bytes = serde_json::to_vec(&json!({
                    "target_version": 1,
                    "targets": {
                        "owned": {
                            "base_url": url,
                            "authorized": true,
                            "environment": environment
                        }
                    }
                }))
                .unwrap();
                let expected = environment != "production" || url.starts_with("https://");
                assert_eq!(LiveTarget::from_slice(&bytes, "owned").is_ok(), expected);
            }
        }
    }
    #[test]
    fn base_prefix_cannot_be_escaped_or_replaced() {
        let target = target("https://example.test/api/", true).unwrap();
        assert_eq!(
            target.url("/items?limit=2").unwrap().as_str(),
            "https://example.test/api/items?limit=2"
        );
        for path in [
            "//another.test",
            "/../admin",
            "/a/%2E%2e/admin",
            "/%252e%252e/admin",
            "/a%2fb",
            "/a\\b",
            "https://another.test/a",
        ] {
            assert!(target.url(path).is_err(), "rejected relative path");
        }
    }
}
