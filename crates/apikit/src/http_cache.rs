//! Explicit origin response caching over the existing [`CacheStore`].
//!
//! This is a conservative RFC 9111 subset: complete 200 GET responses, fresh
//! reuse, configured Vary dimensions and conditional GET/HEAD. It is not a proxy
//! cache, a revalidation client, or an authorization mechanism. The caller must
//! authorize first and derive the [`ScopedKey`] from trusted identity and the
//! [`HttpCache::variant`] digest. Only requests with an empty body are eligible.
use crate::integrations::{
    cache::{CacheAside, CacheError, CacheStore, CacheValue, FailurePolicy, ScopedKey},
    OperationBudget,
};
use async_trait::async_trait;
use axum::{
    body::{to_bytes, Body, HttpBody},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri},
    response::Response,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    future::Future,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Internal cache scope. Private scopes always retain downstream privacy.
/// Tenant sharing additionally requires application authorization to establish
/// that the representation is identical for every authorized tenant member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpCacheScope {
    Public,
    Tenant,
    Principal,
}

/// Every route opts in to its own validated representation policy.
#[derive(Clone, Debug)]
pub struct HttpCachePolicy {
    pub scope: HttpCacheScope,
    pub max_age: Duration,
    /// Complete set of request headers on which the representation varies.
    /// A response naming another Vary field is returned without being stored.
    pub vary: Vec<HeaderName>,
    pub max_body_bytes: usize,
    pub max_header_bytes: usize,
    pub max_target_bytes: usize,
    pub stripes: usize,
    pub max_inflight: usize,
    pub failure_policy: FailurePolicy,
}

impl HttpCachePolicy {
    pub fn new(scope: HttpCacheScope, max_age: Duration) -> Self {
        Self {
            scope,
            max_age,
            vary: vec![
                header::ACCEPT,
                header::ACCEPT_ENCODING,
                header::ACCEPT_LANGUAGE,
            ],
            max_body_bytes: 32 * 1024,
            max_header_bytes: 16 * 1024,
            max_target_bytes: 8 * 1024,
            stripes: 64,
            max_inflight: 128,
            failure_policy: FailurePolicy::Strict,
        }
    }

    /// Validate before route/resource startup; construction also checks the
    /// actual store TTL. Neither validation nor construction performs I/O.
    pub fn validate(&self, store_ttl: Duration) -> Result<(), CacheError> {
        if self.max_age.as_secs() == 0
            || self.max_age > store_ttl
            || self.max_age > Duration::from_secs(365 * 24 * 3600)
            || !(1..=8 * 1024 * 1024).contains(&self.max_body_bytes)
            || !(1..=64 * 1024).contains(&self.max_header_bytes)
            || !(1..=64 * 1024).contains(&self.max_target_bytes)
            || self.vary.len() > 16
            || !(1..=1024).contains(&self.stripes)
            || !(1..=65536).contains(&self.max_inflight)
        {
            return Err(CacheError::InvalidConfig);
        }
        for (index, name) in self.vary.iter().enumerate() {
            if forbidden_vary(name) || self.vary[..index].contains(name) {
                return Err(CacheError::InvalidConfig);
            }
        }
        Ok(())
    }

    fn encoded_limit(&self) -> usize {
        // JSON byte arrays can take at most four bytes per source byte; use
        // six to include escaped header values and bounded record metadata.
        self.max_body_bytes
            .saturating_add(self.max_header_bytes)
            .saturating_mul(6)
            .saturating_add(8192)
    }
}

/// One shared instance owns singleflight and exact-key invalidation ordering.
/// Independent instances/processes retain the underlying cache's consistency
/// limits. Changing representation semantics requires a new namespace/version.
pub struct HttpCache {
    policy: HttpCachePolicy,
    aside: CacheAside,
}

impl HttpCache {
    pub fn new(
        store: Arc<dyn CacheStore>,
        mut policy: HttpCachePolicy,
    ) -> Result<Self, CacheError> {
        policy.validate(store.ttl())?;
        policy.vary.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        let fresh = Arc::new(FreshStore {
            store,
            policy: policy.clone(),
        });
        let aside = CacheAside::new(
            fresh,
            policy.failure_policy,
            policy.stripes,
            policy.max_inflight,
        )?;
        Ok(Self { policy, aside })
    }

    pub fn policy(&self) -> &HttpCachePolicy {
        &self.policy
    }

    /// Observe the existing shared cache-aside instance, including hits,
    /// singleflight loads and explicit invalidation, without a second cache.
    pub fn with_metrics(
        mut self,
        metrics: apikit_core::metrics::OperationMetrics,
    ) -> Result<Self, apikit_core::metrics::MetricsError> {
        self.aside = self.aside.with_metrics(metrics)?;
        Ok(self)
    }

    /// Hash the target and every configured representation dimension. GET and
    /// HEAD share a variant. Include this digest in an independently trusted
    /// public/tenant/principal ScopedKey; it is never an identity assertion.
    pub fn variant(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
    ) -> Result<String, CacheError> {
        let target = uri.to_string();
        if target.len() > self.policy.max_target_bytes
            || header_size(headers) > self.policy.max_header_bytes
        {
            return Err(CacheError::Oversized);
        }
        let mut digest = Sha256::new();
        hash_part(&mut digest, b"apikit:http-cache:v1");
        hash_part(
            &mut digest,
            if method == Method::HEAD {
                b"GET"
            } else {
                method.as_str().as_bytes()
            },
        );
        hash_part(&mut digest, target.as_bytes());
        hash_part(
            &mut digest,
            match self.policy.scope {
                HttpCacheScope::Public => b"public",
                HttpCacheScope::Tenant => b"tenant",
                HttpCacheScope::Principal => b"principal",
            },
        );
        hash_part(&mut digest, &self.policy.max_age.as_secs().to_be_bytes());
        // Host is representation input only, not a tenant selector or proxy
        // assertion. Including it prevents reuse across virtual hosts.
        hash_header(&mut digest, &header::HOST, headers);
        for name in &self.policy.vary {
            hash_header(&mut digest, name, headers);
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    /// Execute an already-authorized GET/HEAD once, or reuse a fresh variant.
    /// An origin future is never replayed after any error. Unknown-length bodies
    /// and unsupported HTTP controls pass through without being buffered.
    pub async fn respond<F>(
        &self,
        key: &ScopedKey,
        method: &Method,
        request_headers: &HeaderMap,
        budget: &OperationBudget,
        origin: F,
    ) -> Result<Response, CacheError>
    where
        F: Future<Output = Response>,
    {
        self.respond_checked(
            key,
            method,
            request_headers,
            budget,
            origin,
            std::future::ready,
        )
        .await
    }

    /// Inspect the complete stored representation before conditional/HEAD
    /// handling discards its body. The origin retains its separate check before
    /// persistence; this hook never retries a handler or modifies a stored entry.
    pub(crate) async fn respond_checked<F, V, Checked>(
        &self,
        key: &ScopedKey,
        method: &Method,
        request_headers: &HeaderMap,
        budget: &OperationBudget,
        origin: F,
        validate_cached: V,
    ) -> Result<Response, CacheError>
    where
        F: Future<Output = Response>,
        V: FnOnce(Response) -> Checked,
        Checked: Future<Output = Response>,
    {
        budget.check()?;
        if header_size(request_headers) > self.policy.max_header_bytes {
            return Err(CacheError::Oversized);
        }
        let only_cached = request_has_directive(request_headers, "only-if-cached");
        if !self.request_eligible(method, request_headers) {
            return if only_cached {
                Ok(cache_miss_response())
            } else {
                Ok(self.bypass_privacy(budget.run(origin).await?, request_headers))
            };
        }
        let head = method == Method::HEAD;
        let mut origin = Some(origin);
        let mut original = None;
        let stored = self
            .aside
            .get_or_load_optional(key, budget, async {
                if only_cached || head {
                    return Ok(None);
                }
                let sent = SystemTime::now();
                let response = origin.take().expect("origin consumed at most once").await;
                match self.prepare(response, sent).await? {
                    Prepared::Stored { record, response } => {
                        let serialized =
                            serde_json::to_vec(&record).map_err(|_| CacheError::Load)?;
                        original = Some(response);
                        Ok(Some(Arc::<[u8]>::from(serialized)))
                    }
                    Prepared::Bypass(response) => {
                        original = Some(response);
                        Ok(None)
                    }
                }
            })
            .await;
        match stored {
            Ok(Some(value)) => {
                if let Some(response) = original {
                    return Ok(conditional(response, request_headers, head));
                }
                let record = decode(&value, &self.policy)?;
                if !record.fresh(SystemTime::now()) {
                    // Freshness can expire while completing a read. Never serve
                    // stale or rerun a possibly consumed origin future here.
                    return Err(CacheError::Load);
                }
                let response = record.response(SystemTime::now())?;
                let response = if head || request_headers.contains_key(header::IF_NONE_MATCH) {
                    budget.run(validate_cached(response)).await?
                } else {
                    // The outer coordinator validates ordinary cache-hit GET
                    // bodies. Inspect here only before they may be discarded.
                    response
                };
                // A failed schema check is a fresh non-cacheable error, never
                // evidence that the client's stored representation is current.
                if response.status() != StatusCode::OK {
                    return Ok(response);
                }
                Ok(conditional(response, request_headers, head))
            }
            Ok(None) if only_cached => Ok(cache_miss_response()),
            Ok(None) if head => Ok(self.bypass_privacy(
                budget
                    .run(origin.take().expect("HEAD miss has not run origin"))
                    .await?,
                request_headers,
            )),
            Ok(None) => original
                .map(|response| self.bypass_privacy(response, request_headers))
                .ok_or(CacheError::Load),
            Err(error) => Err(error),
        }
    }

    /// Explicit mutation hook. Use the same instance/key after the origin write.
    /// Failure is visible; it never authorizes retrying that completed write.
    pub async fn invalidate(
        &self,
        key: &ScopedKey,
        budget: &OperationBudget,
    ) -> Result<(), CacheError> {
        self.aside.invalidate(key, budget).await
    }

    /// Runtime bypass for a trusted identity on a public cache route, or a
    /// body-bearing request. Cache-only requests still never run the origin.
    pub(crate) async fn respond_uncacheable<F>(
        &self,
        request_headers: &HeaderMap,
        budget: &OperationBudget,
        origin: F,
    ) -> Result<Response, CacheError>
    where
        F: Future<Output = Response>,
    {
        budget.check()?;
        if header_size(request_headers) > self.policy.max_header_bytes {
            return Err(CacheError::Oversized);
        }
        if request_has_directive(request_headers, "only-if-cached") {
            return Ok(cache_miss_response());
        }
        Ok(private_response(budget.run(origin).await?))
    }

    fn bypass_privacy(&self, response: Response, request: &HeaderMap) -> Response {
        if self.policy.scope != HttpCacheScope::Public
            || request.contains_key(header::AUTHORIZATION)
            || request.contains_key(header::COOKIE)
            || response.headers().contains_key(header::SET_COOKIE)
        {
            private_response(response)
        } else {
            response
        }
    }

    fn request_eligible(&self, method: &Method, headers: &HeaderMap) -> bool {
        if method != Method::GET && method != Method::HEAD {
            return false;
        }
        if headers.contains_key(header::COOKIE)
            || (self.policy.scope == HttpCacheScope::Public
                && headers.contains_key(header::AUTHORIZATION))
            || headers.contains_key(header::RANGE)
            || headers.contains_key(header::IF_RANGE)
            || headers.contains_key(header::IF_MATCH)
            || headers.contains_key(header::IF_UNMODIFIED_SINCE)
            || (headers.contains_key(header::IF_MODIFIED_SINCE)
                && !headers.contains_key(header::IF_NONE_MATCH))
            || headers.contains_key(header::TRANSFER_ENCODING)
            || headers
                .get(header::CONTENT_LENGTH)
                .is_some_and(|value| value.as_bytes() != b"0")
            || headers.contains_key(header::PRAGMA)
        {
            return false;
        }
        // Recompute rather than guessing about request freshness constraints.
        // max-stale is deliberately not permission to serve a stale response.
        for value in headers.get_all(header::CACHE_CONTROL).iter() {
            let Ok(value) = value.to_str() else {
                return false;
            };
            if value.split(',').any(|directive| {
                let name = directive.trim().split('=').next().unwrap_or("").trim();
                !matches_ignore_case(name, &["only-if-cached", "no-transform", "max-stale"])
            }) {
                return false;
            }
        }
        if headers.contains_key(header::IF_NONE_MATCH) && parse_conditions(headers).is_none() {
            return false;
        }
        true
    }

    async fn prepare(
        &self,
        mut response: Response,
        sent: SystemTime,
    ) -> Result<Prepared, CacheError> {
        if response.status() != StatusCode::OK
            || header_size(response.headers()) > self.policy.max_header_bytes
            || response.headers().keys().any(|name| !stored_header(name))
            || response.headers().keys().any(|name| {
                name != &header::CACHE_CONTROL
                    && name != &header::VARY
                    && response.headers().get_all(name).iter().count() > 1
            })
            || !self.vary_allowed(response.headers())
        {
            return Ok(Prepared::Bypass(response));
        }
        let Some(exact) = response.body().size_hint().exact() else {
            return Ok(Prepared::Bypass(response));
        };
        if exact > self.policy.max_body_bytes as u64 {
            return Ok(Prepared::Bypass(response));
        }
        let Some((max_age, initial_age_ms, received, no_transform)) =
            self.freshness(response.headers(), sent)
        else {
            return Ok(Prepared::Bypass(response));
        };
        if let Some(etag) = response.headers().get(header::ETAG) {
            if entity_tag(etag.as_bytes()).is_none()
                || response.headers().get_all(header::ETAG).iter().count() != 1
            {
                return Ok(Prepared::Bypass(response));
            }
        }
        let body = std::mem::replace(response.body_mut(), Body::empty());
        let bytes = to_bytes(body, self.policy.max_body_bytes)
            .await
            .map_err(|_| CacheError::Load)?;
        let completed = SystemTime::now();
        let Some(initial_age_ms) = millis(completed)
            .zip(millis(received))
            .and_then(|(end, begin)| end.checked_sub(begin))
            .and_then(|delay| initial_age_ms.checked_add(delay))
            .filter(|age| *age < max_age.saturating_mul(1000))
        else {
            *response.body_mut() = Body::from(bytes);
            return Ok(Prepared::Bypass(response));
        };
        let headers = response.headers_mut();
        if !headers.contains_key(header::ETAG) {
            headers.insert(
                header::ETAG,
                HeaderValue::from_str(&format!("\"{:x}\"", Sha256::digest(&bytes)))
                    .map_err(|_| CacheError::Load)?,
            );
        }
        if !headers.contains_key(header::DATE) {
            headers.insert(
                header::DATE,
                HeaderValue::from_str(&httpdate::fmt_http_date(received))
                    .map_err(|_| CacheError::Load)?,
            );
        }
        let privacy = if self.policy.scope == HttpCacheScope::Public {
            "public"
        } else {
            "private"
        };
        let control = format!(
            "{privacy}, max-age={max_age}, must-revalidate{}",
            if no_transform { ", no-transform" } else { "" }
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_str(&control).map_err(|_| CacheError::Load)?,
        );
        headers.insert(header::AGE, header_integer(initial_age_ms / 1000)?);
        headers.remove(header::EXPIRES);
        if !self.policy.vary.is_empty() {
            let vary = self
                .policy
                .vary
                .iter()
                .map(HeaderName::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            headers.insert(
                header::VARY,
                HeaderValue::from_str(&vary).map_err(|_| CacheError::Load)?,
            );
        } else {
            headers.remove(header::VARY);
        }
        headers.insert(header::CONTENT_LENGTH, header_integer(bytes.len() as u64)?);
        let record = StoredResponse {
            version: 1,
            received_ms: millis(completed).ok_or(CacheError::Load)?,
            initial_age_ms,
            max_age_secs: max_age,
            headers: headers
                .iter()
                .map(|(name, value)| (name.as_str().to_owned(), value.as_bytes().to_vec()))
                .collect(),
            body: bytes.to_vec(),
        };
        *response.body_mut() = Body::from(bytes);
        if header_size(response.headers()) > self.policy.max_header_bytes {
            return Ok(Prepared::Bypass(response));
        }
        Ok(Prepared::Stored { record, response })
    }

    fn vary_allowed(&self, headers: &HeaderMap) -> bool {
        for field in headers.get_all(header::VARY).iter() {
            let Ok(field) = field.to_str() else {
                return false;
            };
            for name in field.split(',') {
                if name.trim() == "*" {
                    return false;
                }
                let Ok(name) = HeaderName::from_bytes(name.trim().as_bytes()) else {
                    return false;
                };
                if !self.policy.vary.contains(&name) {
                    return false;
                }
            }
        }
        true
    }

    fn freshness(
        &self,
        headers: &HeaderMap,
        sent: SystemTime,
    ) -> Option<(u64, u64, SystemTime, bool)> {
        let mut max_age = self.policy.max_age.as_secs();
        let mut seen_max_age = false;
        let mut seen_shared_age = false;
        let mut no_transform = false;
        for value in headers.get_all(header::CACHE_CONTROL).iter() {
            for directive in value.to_str().ok()?.split(',') {
                let (name, argument) = directive
                    .trim()
                    .split_once('=')
                    .map_or((directive.trim(), None), |(name, argument)| {
                        (name.trim(), Some(argument.trim()))
                    });
                if matches_ignore_case(name, &["no-store", "no-cache"])
                    || (name.eq_ignore_ascii_case("private")
                        && self.policy.scope == HttpCacheScope::Public)
                {
                    return None;
                }
                if name.eq_ignore_ascii_case("max-age") || name.eq_ignore_ascii_case("s-maxage") {
                    let seen = if name.eq_ignore_ascii_case("max-age") {
                        &mut seen_max_age
                    } else {
                        &mut seen_shared_age
                    };
                    if *seen {
                        return None;
                    }
                    *seen = true;
                    let argument = argument?;
                    let argument = if argument.starts_with('"')
                        && argument.ends_with('"')
                        && argument.len() >= 2
                    {
                        &argument[1..argument.len() - 1]
                    } else {
                        argument
                    };
                    if argument.is_empty() || !argument.bytes().all(|value| value.is_ascii_digit())
                    {
                        return None;
                    }
                    max_age = max_age.min(argument.parse().ok()?);
                }
                no_transform |= name.eq_ignore_ascii_case("no-transform");
            }
        }
        let received = SystemTime::now();
        let date = match single_header(headers, &header::DATE)? {
            Some(value) => httpdate::parse_http_date(value.to_str().ok()?).ok()?,
            None => received,
        };
        let received_ms = millis(received)?;
        let sent_ms = millis(sent)?;
        let date_ms = millis(date)?;
        if received_ms < sent_ms || date_ms > received_ms {
            return None;
        }
        let age = match single_header(headers, &header::AGE)? {
            Some(value) => {
                let value = value.to_str().ok()?;
                if value.is_empty() || !value.bytes().all(|v| v.is_ascii_digit()) {
                    return None;
                }
                value.parse::<u64>().ok()?.checked_mul(1000)?
            }
            None => 0,
        };
        if let Some(expires) = single_header(headers, &header::EXPIRES)? {
            // Explicit max-age controls override Expires per RFC 9111. Without
            // them, an older Expires must not be relaxed by the route policy.
            if !seen_max_age && !seen_shared_age {
                let expiry = httpdate::parse_http_date(expires.to_str().ok()?).ok()?;
                max_age = max_age.min(expiry.duration_since(date).ok()?.as_secs());
            }
        }
        let initial_age = received_ms
            .saturating_sub(date_ms)
            .max(age.checked_add(received_ms.checked_sub(sent_ms)?)?);
        if max_age == 0 || initial_age >= max_age.checked_mul(1000)? {
            return None;
        }
        Some((max_age, initial_age, received, no_transform))
    }
}

enum Prepared {
    Stored {
        record: StoredResponse,
        response: Response,
    },
    Bypass(Response),
}

/// A policy-specific view over the same CacheStore, not a second cache engine.
/// Expired records are misses even if the backend's fixed TTL lasts longer.
struct FreshStore {
    store: Arc<dyn CacheStore>,
    policy: HttpCachePolicy,
}

#[async_trait]
impl CacheStore for FreshStore {
    fn ttl(&self) -> Duration {
        self.store.ttl()
    }
    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        match self.store.get(key).await? {
            Some(value) => {
                let record = decode(&value, &self.policy)?;
                Ok(record.fresh(SystemTime::now()).then_some(value))
            }
            None => Ok(None),
        }
    }
    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        self.store.put(key, value).await
    }
    async fn invalidate(&self, key: &ScopedKey) -> Result<(), CacheError> {
        self.store.invalidate(key).await
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredResponse {
    version: u8,
    received_ms: u64,
    initial_age_ms: u64,
    max_age_secs: u64,
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
}

impl StoredResponse {
    fn age_ms(&self, now: SystemTime) -> Option<u64> {
        // A backward wall-clock jump fails freshness closed across processes.
        self.initial_age_ms
            .checked_add(millis(now)?.checked_sub(self.received_ms)?)
    }
    fn fresh(&self, now: SystemTime) -> bool {
        self.age_ms(now)
            .zip(self.max_age_secs.checked_mul(1000))
            .is_some_and(|(age, lifetime)| age < lifetime)
    }
    fn response(self, now: SystemTime) -> Result<Response, CacheError> {
        let age = self.age_ms(now).ok_or(CacheError::Load)? / 1000;
        let mut response = Response::new(Body::from(self.body));
        for (name, value) in self.headers {
            response.headers_mut().append(
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| CacheError::Load)?,
                HeaderValue::from_bytes(&value).map_err(|_| CacheError::Load)?,
            );
        }
        response
            .headers_mut()
            .insert(header::AGE, header_integer(age)?);
        Ok(response)
    }
}

fn decode(value: &[u8], policy: &HttpCachePolicy) -> Result<StoredResponse, CacheError> {
    if value.len() > policy.encoded_limit() {
        return Err(CacheError::Oversized);
    }
    let record: StoredResponse = serde_json::from_slice(value).map_err(|_| CacheError::Load)?;
    if record.version != 1
        || record.body.len() > policy.max_body_bytes
        || record.max_age_secs == 0
        || record.max_age_secs > policy.max_age.as_secs()
        || record
            .headers
            .iter()
            .map(|(name, value)| name.len().saturating_add(value.len()))
            .sum::<usize>()
            > policy.max_header_bytes
    {
        return Err(CacheError::Load);
    }
    let mut names = Vec::with_capacity(record.headers.len());
    for (name, value) in &record.headers {
        let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| CacheError::Load)?;
        if !stored_header(&name) || HeaderValue::from_bytes(value).is_err() || names.contains(&name)
        {
            return Err(CacheError::Load);
        }
        names.push(name);
    }
    if ![
        header::ETAG,
        header::DATE,
        header::AGE,
        header::CACHE_CONTROL,
        header::CONTENT_LENGTH,
    ]
    .iter()
    .all(|name| names.contains(name))
    {
        return Err(CacheError::Load);
    }
    let field = |expected: &str| {
        record
            .headers
            .iter()
            .find(|(name, _)| name == expected)
            .map(|(_, value)| value.as_slice())
    };
    if entity_tag(field("etag").ok_or(CacheError::Load)?).is_none()
        || field("content-length") != Some(record.body.len().to_string().as_bytes())
        || field("age") != Some((record.initial_age_ms / 1000).to_string().as_bytes())
        || std::str::from_utf8(field("date").ok_or(CacheError::Load)?)
            .ok()
            .and_then(|date| httpdate::parse_http_date(date).ok())
            .is_none()
    {
        return Err(CacheError::Load);
    }
    let privacy = if policy.scope == HttpCacheScope::Public {
        "public"
    } else {
        "private"
    };
    let control = format!(
        "{privacy}, max-age={}, must-revalidate",
        record.max_age_secs
    );
    if field("cache-control") != Some(control.as_bytes())
        && field("cache-control") != Some(format!("{control}, no-transform").as_bytes())
    {
        return Err(CacheError::Load);
    }
    let expected_vary = policy
        .vary
        .iter()
        .map(HeaderName::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if (expected_vary.is_empty() && field("vary").is_some())
        || (!expected_vary.is_empty() && field("vary") != Some(expected_vary.as_bytes()))
    {
        return Err(CacheError::Load);
    }
    Ok(record)
}

fn conditional(mut response: Response, headers: &HeaderMap, head: bool) -> Response {
    let matches = response.headers().get(header::ETAG).is_some_and(|etag| {
        parse_conditions(headers).is_some_and(|condition| match condition {
            Conditions::Any => true,
            Conditions::Tags(tags) => {
                entity_tag(etag.as_bytes()).is_some_and(|tag| tags.contains(&tag))
            }
        })
    });
    if matches {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        let mut metadata = HeaderMap::new();
        for name in [
            header::CACHE_CONTROL,
            header::CONTENT_LOCATION,
            header::DATE,
            header::ETAG,
            header::EXPIRES,
            header::VARY,
            header::AGE,
            header::LAST_MODIFIED,
        ] {
            for value in response.headers().get_all(&name).iter() {
                metadata.append(name.clone(), value.clone());
            }
        }
        *response.headers_mut() = metadata;
        *response.body_mut() = Body::empty();
    } else if head {
        *response.body_mut() = Body::empty();
    }
    response
}

enum Conditions<'a> {
    Any,
    Tags(Vec<&'a [u8]>),
}

fn parse_conditions(headers: &HeaderMap) -> Option<Conditions<'_>> {
    let mut tags = Vec::new();
    let mut any = false;
    let mut found = false;
    for value in headers.get_all(header::IF_NONE_MATCH).iter() {
        if any {
            return None;
        }
        found = true;
        let mut input = value.as_bytes();
        while !input.is_empty() {
            input = trim_ascii(input);
            if input == b"*" {
                any = true;
                break;
            }
            if any {
                return None;
            }
            let start = input;
            if input.starts_with(b"W/") {
                input = &input[2..];
            }
            if input.first() != Some(&b'"') {
                return None;
            }
            let end = input[1..].iter().position(|byte| *byte == b'"')? + 1;
            let tag_len = end + 1;
            let consumed = start.len() - input.len() + tag_len;
            let tag = entity_tag(&start[..consumed])?;
            tags.push(tag);
            input = trim_ascii(&input[tag_len..]);
            if input.is_empty() {
                break;
            }
            if input.first() != Some(&b',') {
                return None;
            }
            input = &input[1..];
            if trim_ascii(input).is_empty() {
                return None;
            }
        }
    }
    if !found || (any && !tags.is_empty()) {
        None
    } else if any {
        Some(Conditions::Any)
    } else if tags.is_empty() {
        None
    } else {
        Some(Conditions::Tags(tags))
    }
}

fn entity_tag(mut input: &[u8]) -> Option<&[u8]> {
    if input.starts_with(b"W/") {
        input = &input[2..];
    }
    if input.len() < 2 || input.first() != Some(&b'"') || input.last() != Some(&b'"') {
        return None;
    }
    input[1..input.len() - 1]
        .iter()
        .all(|byte| *byte == 0x21 || (0x23..=0x7e).contains(byte) || *byte >= 0x80)
        .then_some(input)
}

fn trim_ascii(mut input: &[u8]) -> &[u8] {
    while input
        .first()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        input = &input[1..];
    }
    while input
        .last()
        .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        input = &input[..input.len() - 1];
    }
    input
}

fn cache_miss_response() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::GATEWAY_TIMEOUT;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn private_response(mut response: Response) -> Response {
    let control = if request_has_directive(response.headers(), "no-transform") {
        "private, no-store, no-transform"
    } else {
        "private, no-store"
    };
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(control));
    response
}

fn request_has_directive(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|directive| {
            directive
                .trim()
                .split('=')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case(expected)
        })
}

fn matches_ignore_case(value: &str, choices: &[&str]) -> bool {
    choices
        .iter()
        .any(|choice| value.eq_ignore_ascii_case(choice))
}

fn single_header<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<Option<&'a HeaderValue>> {
    let mut values = headers.get_all(name).iter();
    let first = values.next();
    if values.next().is_some() {
        None
    } else {
        Some(first)
    }
}

fn stored_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "cache-control"
            | "date"
            | "age"
            | "etag"
            | "vary"
            | "expires"
            | "content-type"
            | "content-encoding"
            | "content-language"
            | "content-location"
            | "last-modified"
            | "content-length"
    )
}

fn forbidden_vary(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "*" | "authorization"
            | "cookie"
            | "proxy-authorization"
            | "connection"
            | "keep-alive"
            | "transfer-encoding"
            | "upgrade"
            | "te"
            | "trailer"
            | "if-none-match"
            | "if-match"
            | "if-modified-since"
            | "if-unmodified-since"
            | "if-range"
            | "range"
            | "cache-control"
            | "pragma"
    )
}

fn header_size(headers: &HeaderMap) -> usize {
    headers.iter().fold(0usize, |size, (name, value)| {
        size.saturating_add(name.as_str().len())
            .saturating_add(value.as_bytes().len())
    })
}

fn millis(time: SystemTime) -> Option<u64> {
    u64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

fn header_integer(value: u64) -> Result<HeaderValue, CacheError> {
    HeaderValue::from_str(&value.to_string()).map_err(|_| CacheError::Load)
}

fn hash_part(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_be_bytes());
    hash.update(value);
}

fn hash_header(hash: &mut Sha256, name: &HeaderName, headers: &HeaderMap) {
    hash_part(hash, name.as_str().as_bytes());
    let values = headers.get_all(name);
    let count = values.iter().count() as u64;
    hash.update(count.to_be_bytes());
    for value in values.iter() {
        hash_part(hash, value.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_entity_tag_lists_and_wildcards_are_parsed_without_comma_splitting() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::IF_NONE_MATCH,
            HeaderValue::from_static("W/\"a,b\", \"next\""),
        );
        let Some(Conditions::Tags(tags)) = parse_conditions(&headers) else {
            panic!("valid tags");
        };
        assert_eq!(tags, vec![&b"\"a,b\""[..], &b"\"next\""[..]]);
        for invalid in [
            "* , \"x\"",
            "\"x\",",
            "\"x\"garbage",
            "w/\"x\"",
            "\"white space\"",
        ] {
            headers.insert(
                header::IF_NONE_MATCH,
                HeaderValue::from_str(invalid).unwrap(),
            );
            assert!(parse_conditions(&headers).is_none());
        }
        headers.insert(header::IF_NONE_MATCH, HeaderValue::from_static("*"));
        assert!(matches!(parse_conditions(&headers), Some(Conditions::Any)));
    }

    #[test]
    fn freshness_counts_age_resident_time_and_clock_rollback() {
        let record = StoredResponse {
            version: 1,
            received_ms: 20_000,
            initial_age_ms: 2000,
            max_age_secs: 10,
            headers: Vec::new(),
            body: Vec::new(),
        };
        assert!(record.fresh(UNIX_EPOCH + Duration::from_secs(27)));
        assert!(!record.fresh(UNIX_EPOCH + Duration::from_secs(28)));
        assert!(!record.fresh(UNIX_EPOCH + Duration::from_secs(19)));
    }
}
