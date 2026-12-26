//! Explicit traffic policies and the trusted identity integration boundary.
//!
//! Identity verification belongs to the authentication provider. This module
//! never derives a tenant or principal from a header, cookie, IP or request body.
#[cfg(any(feature = "rate-limit", feature = "idempotency"))]
use crate::core::metrics::OperationOutcome;
#[cfg(any(
    feature = "rate-limit",
    feature = "idempotency",
    feature = "http-cache"
))]
use crate::core::metrics::{OperationKind, OperationMetrics};
use crate::{
    core::{metrics::Metrics, Registry},
    integrations::{
        cache::{CacheError, CacheStore, ScopedKey},
        coordination::CoordinationStore,
        OperationBudget,
    },
    ApiError, AppError, Endpoint,
};
use axum::{
    extract::Request,
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use sha2::{Digest, Sha256};
use std::{fmt, future::Future, sync::Arc, time::Duration};

/// A traffic key projection of verified identity, not a second authenticator.
///
/// Managed authentication derives this with `from_principal` after verification
/// and authorization; supplied extensions cannot override a verified principal.
/// Legacy applications without an Authenticator may still assert an explicitly
/// verified scope with the existing constructors. No header conversion exists.
#[derive(Clone, PartialEq, Eq)]
pub struct TrustedScope {
    tenant: String,
    principal: Option<String>,
}

#[derive(Debug, Clone, Copy, thiserror::Error)]
#[error("invalid trusted identity scope")]
pub struct InvalidScope;

impl TrustedScope {
    /// Project a current verified principal without changing identity or tenant.
    /// Tenant-scoped traffic requires an actual tenant; no default is invented.
    /// Principals without a tenant remain valid for ordinary authenticated work.
    pub fn from_principal(principal: &crate::auth::PrincipalContext) -> Result<Self, InvalidScope> {
        principal.check_validity().map_err(|_| InvalidScope)?;
        let tenant = principal.tenant().ok_or(InvalidScope)?;
        Self::from_verified_identity(tenant.as_str(), principal.identity().opaque_key())
    }

    pub fn from_verified_identity(
        tenant: impl Into<String>,
        principal: impl Into<String>,
    ) -> Result<Self, InvalidScope> {
        let scope = Self {
            tenant: tenant.into(),
            principal: Some(principal.into()),
        };
        scope.validate()?;
        Ok(scope)
    }

    /// Use only for operations explicitly authorized for every actor in a tenant.
    pub fn from_verified_tenant(tenant: impl Into<String>) -> Result<Self, InvalidScope> {
        let scope = Self {
            tenant: tenant.into(),
            principal: None,
        };
        scope.validate()?;
        Ok(scope)
    }

    fn validate(&self) -> Result<(), InvalidScope> {
        let valid = |value: &str| {
            !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
        };
        if !valid(&self.tenant) || self.principal.as_deref().is_some_and(|p| !valid(p)) {
            return Err(InvalidScope);
        }
        Ok(())
    }

    pub fn tenant(&self) -> &str {
        &self.tenant
    }
    pub fn principal(&self) -> Option<&str> {
        self.principal.as_deref()
    }
}

impl fmt::Debug for TrustedScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrustedScope")
            .field("tenant", &"[redacted]")
            .field("principal", &self.principal.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// Resolve a typed, lifecycle-owned store after the resource graph starts.
#[derive(Clone)]
pub struct CoordinationBackend {
    name: String,
    resolve: fn(&Registry, &str) -> Option<Arc<dyn CoordinationStore>>,
}

impl CoordinationBackend {
    pub fn from_key<S: CoordinationStore + 'static>(key: &crate::core::ResourceKey<S>) -> Self {
        Self::resource::<S>(key.name())
    }

    pub fn resource<S: CoordinationStore + 'static>(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            resolve: |registry, name| {
                registry
                    .get::<S>(name)
                    .map(|s| s as Arc<dyn CoordinationStore>)
            },
        }
    }

    fn get(&self, registry: &Registry) -> Result<Arc<dyn CoordinationStore>, AppError> {
        (self.resolve)(registry, &self.name)
            .ok_or_else(|| invalid("traffic coordination resource missing or wrong type"))
    }

    fn check(&self, resources: &[String]) -> Result<(), AppError> {
        check_resource(&self.name, resources)
    }
}

/// A typed reference to the existing CacheStore contract, including Moka/Redis.
#[derive(Clone)]
pub struct CacheBackend {
    name: String,
    resolve: fn(&Registry, &str) -> Option<Arc<dyn CacheStore>>,
}

/// Shared engines exposed to app-owned invalidation and reconciliation paths.
/// These handles perform no authorization; the application must authorize the
/// mutation or administrative reconciliation before using them.
#[derive(Clone, Default)]
pub struct TrafficHandles {
    #[cfg(feature = "http-cache")]
    caches: std::collections::BTreeMap<String, HttpCacheHandle>,
    #[cfg(feature = "idempotency")]
    idempotency: std::collections::BTreeMap<String, IdempotencyHandle>,
}

impl TrafficHandles {
    #[cfg(feature = "http-cache")]
    pub fn http_cache(&self, route_pattern: &str) -> Option<HttpCacheHandle> {
        self.caches.get(route_pattern).cloned()
    }

    #[cfg(feature = "idempotency")]
    pub fn idempotency(
        &self,
        method: crate::HttpMethod,
        route_pattern: &str,
    ) -> Option<IdempotencyHandle> {
        self.idempotency
            .get(&format!("{} {route_pattern}", method.as_str()))
            .cloned()
    }
}

#[cfg(feature = "http-cache")]
#[derive(Clone)]
pub struct HttpCacheHandle {
    engine: Arc<crate::http_cache::HttpCache>,
    namespace: String,
}

#[cfg(feature = "http-cache")]
impl HttpCacheHandle {
    /// The same cache-aside instance as request dispatch; invalidation serializes
    /// with its in-flight loads. Other processes retain CacheStore's guarantees.
    pub fn engine(&self) -> &crate::http_cache::HttpCache {
        &self.engine
    }

    pub fn key(
        &self,
        method: &axum::http::Method,
        target: &axum::http::Uri,
        headers: &axum::http::HeaderMap,
        identity: Option<&TrustedScope>,
    ) -> Result<ScopedKey, ApiError> {
        use crate::http_cache::HttpCacheScope;
        let variant = self
            .engine
            .variant(method, target, headers)
            .map_err(cache_error)?;
        let scope = match self.engine.policy().scope {
            HttpCacheScope::Public => KeyScope::Shared,
            HttpCacheScope::Tenant => KeyScope::Tenant,
            HttpCacheScope::Principal => KeyScope::Principal,
        };
        scoped_key(&self.namespace, &variant, scope, identity)
    }
}

#[cfg(feature = "idempotency")]
#[derive(Clone)]
pub struct IdempotencyHandle {
    engine: Arc<crate::idempotency::Idempotency>,
    namespace: String,
    scope: IdempotencyScope,
}

#[cfg(feature = "idempotency")]
impl IdempotencyHandle {
    /// Protect inspection/reconciliation separately; request admission never
    /// calls reconciliation or infers a no-effect result from a timeout.
    pub fn engine(&self) -> &crate::idempotency::Idempotency {
        &self.engine
    }

    pub fn key(
        &self,
        identity: &TrustedScope,
        idempotency_key: &str,
    ) -> Result<ScopedKey, ApiError> {
        let key = self
            .engine
            .key_digest(idempotency_key)
            .map_err(ApiError::from)?;
        let scope = match self.scope {
            IdempotencyScope::Tenant => KeyScope::Tenant,
            IdempotencyScope::Principal => KeyScope::Principal,
        };
        scoped_key(&self.namespace, &key, scope, Some(identity))
    }
}

impl CacheBackend {
    pub fn resource<S: CacheStore + 'static>(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            resolve: |registry, name| registry.get::<S>(name).map(|s| s as Arc<dyn CacheStore>),
        }
    }

    fn get(&self, registry: &Registry) -> Result<Arc<dyn CacheStore>, AppError> {
        (self.resolve)(registry, &self.name)
            .ok_or_else(|| invalid("HTTP cache resource missing or wrong type"))
    }

    fn check(&self, resources: &[String]) -> Result<(), AppError> {
        check_resource(&self.name, resources)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyScope {
    /// One bucket shared by the configured application, profile or endpoint.
    Shared,
    Tenant,
    Principal,
}

#[cfg(feature = "rate-limit")]
#[derive(Clone)]
pub struct RateRule {
    backend: CoordinationBackend,
    policy: crate::rate_limit::RatePolicy,
    scope: KeyScope,
    max_inflight: usize,
}

#[cfg(feature = "rate-limit")]
impl RateRule {
    fn inventory(&self) -> serde_json::Value {
        serde_json::json!({
            "resource": self.backend.name,
            "scope": match self.scope {
                KeyScope::Shared => "shared",
                KeyScope::Tenant => "tenant",
                KeyScope::Principal => "principal",
            },
            "limit": self.policy.limit(),
            "window_ms": self.policy.window().as_millis(),
            "max_inflight": self.max_inflight,
        })
    }

    pub fn new(
        backend: CoordinationBackend,
        policy: crate::rate_limit::RatePolicy,
        scope: KeyScope,
    ) -> Self {
        Self {
            backend,
            policy,
            scope,
            max_inflight: 64,
        }
    }

    pub fn max_inflight(mut self, limit: usize) -> Self {
        self.max_inflight = limit;
        self
    }

    fn check(&self, resources: &[String]) -> Result<(), AppError> {
        self.backend.check(resources)?;
        if !(1..=65_536).contains(&self.max_inflight) {
            return Err(invalid("invalid rate admission capacity"));
        }
        Ok(())
    }

    fn build(
        &self,
        registry: &Registry,
        metrics: Option<&Metrics>,
        name: &str,
    ) -> Result<BoundRate, AppError> {
        Ok(BoundRate {
            limiter: Arc::new(
                crate::rate_limit::RateLimiter::new(
                    self.backend.get(registry)?,
                    self.policy,
                    self.max_inflight,
                )
                .map_err(|_| invalid("invalid rate policy"))?,
            ),
            scope: self.scope,
            metrics: traffic_metric(metrics, OperationKind::RateLimit, name)?,
        })
    }
}

/// The idempotency scope is always authenticated; there is no public key scope.
#[cfg(feature = "idempotency")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdempotencyScope {
    Tenant,
    Principal,
}

#[cfg(feature = "idempotency")]
#[derive(Clone)]
pub struct IdempotencyRule {
    backend: CoordinationBackend,
    policy: crate::idempotency::IdempotencyPolicy,
    scope: IdempotencyScope,
}

#[cfg(feature = "idempotency")]
impl IdempotencyRule {
    pub fn new(
        backend: CoordinationBackend,
        policy: crate::idempotency::IdempotencyPolicy,
        scope: IdempotencyScope,
    ) -> Self {
        Self {
            backend,
            policy,
            scope,
        }
    }
}

#[cfg(feature = "http-cache")]
#[derive(Clone)]
pub struct HttpCacheRule {
    backend: CacheBackend,
    policy: crate::http_cache::HttpCachePolicy,
}

#[cfg(feature = "http-cache")]
impl HttpCacheRule {
    pub fn new(backend: CacheBackend, policy: crate::http_cache::HttpCachePolicy) -> Self {
        Self { backend, policy }
    }
}

/// Endpoint additions. Empty policy performs no caching, claiming or quota work.
#[derive(Clone, Default)]
pub struct TrafficPolicy {
    #[cfg(feature = "rate-limit")]
    rate: Option<RateRule>,
    #[cfg(feature = "idempotency")]
    idempotency: Option<IdempotencyRule>,
    #[cfg(feature = "http-cache")]
    cache: Option<HttpCacheRule>,
}

impl TrafficPolicy {
    pub(crate) fn inventory(&self) -> serde_json::Value {
        // No keys, credentials, identity assertions or persistence namespace.
        // Values describe only the explicitly installed policy and its bounds.
        #[allow(unused_mut)]
        let mut result = serde_json::json!({
            "rate_limit": null, "idempotency": null, "http_cache": null,
        });
        #[cfg(feature = "rate-limit")]
        if let Some(rule) = &self.rate {
            result["rate_limit"] = rule.inventory();
        }
        #[cfg(feature = "idempotency")]
        if let Some(rule) = &self.idempotency {
            result["idempotency"] = serde_json::json!({
                "resource": rule.backend.name,
                "scope": match rule.scope {
                    IdempotencyScope::Tenant => "tenant",
                    IdempotencyScope::Principal => "principal",
                },
                "replay_ttl_ms": rule.policy.replay_ttl.as_millis(),
                "processing_timeout_ms": rule.policy.processing_timeout.as_millis(),
                "max_key_bytes": rule.policy.max_key_bytes,
                "max_request_body_bytes": rule.policy.max_request_body_bytes,
                "max_response_body_bytes": rule.policy.max_response_body_bytes,
                "fingerprint_headers": rule.policy.fingerprint_headers.iter().map(|h| h.as_str()).collect::<Vec<_>>(),
                "replay_headers": rule.policy.replay_headers.iter().map(|h| h.as_str()).collect::<Vec<_>>(),
                "unknown_outcomes": "retained",
            });
        }
        #[cfg(feature = "http-cache")]
        if let Some(rule) = &self.cache {
            result["http_cache"] = serde_json::json!({
                "resource": rule.backend.name,
                "scope": match rule.policy.scope {
                    crate::http_cache::HttpCacheScope::Public => "public",
                    crate::http_cache::HttpCacheScope::Tenant => "tenant",
                    crate::http_cache::HttpCacheScope::Principal => "principal",
                },
                "max_age_ms": rule.policy.max_age.as_millis(),
                "max_body_bytes": rule.policy.max_body_bytes,
                "max_header_bytes": rule.policy.max_header_bytes,
                "max_inflight": rule.policy.max_inflight,
                "vary": rule.policy.vary.iter().map(|h| h.as_str()).collect::<Vec<_>>(),
            });
        }
        result
    }

    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(feature = "rate-limit")]
    pub fn rate_limit(mut self, rule: RateRule) -> Self {
        self.rate = Some(rule);
        self
    }

    #[cfg(feature = "idempotency")]
    pub fn idempotency(mut self, rule: IdempotencyRule) -> Self {
        self.idempotency = Some(rule);
        self
    }

    #[cfg(feature = "http-cache")]
    pub fn http_cache(mut self, rule: HttpCacheRule) -> Self {
        self.cache = Some(rule);
        self
    }

    pub(crate) fn enabled(&self) -> bool {
        #[cfg(feature = "rate-limit")]
        if self.rate.is_some() {
            return true;
        }
        #[cfg(feature = "idempotency")]
        if self.idempotency.is_some() {
            return true;
        }
        #[cfg(feature = "http-cache")]
        if self.cache.is_some() {
            return true;
        }
        false
    }

    pub(crate) fn check(&self, endpoint: &Endpoint, resources: &[String]) -> Result<(), AppError> {
        let _ = (endpoint, resources);
        if endpoint.contract.has_byte_streams() {
            #[cfg(feature = "idempotency")]
            if self.idempotency.is_some() {
                return Err(AppError::Invalid("byte streams cannot use buffering HTTP idempotency; commit and reconcile application effects explicitly".into()));
            }
            #[cfg(feature = "http-cache")]
            if self.cache.is_some() {
                return Err(AppError::Invalid(
                    "byte streams cannot use buffering HTTP response cache".into(),
                ));
            }
        }
        if endpoint.contract.response_file {
            #[cfg(feature = "idempotency")]
            if self.idempotency.is_some() {
                return Err(AppError::Invalid(
                    "files cannot use buffering HTTP idempotency".into(),
                ));
            }
            #[cfg(feature = "http-cache")]
            if self.cache.is_some() {
                return Err(AppError::Invalid(
                    "files cannot use the buffering HTTP response cache; browsers and proxies cache them by their ETag".into(),
                ));
            }
        }
        #[cfg(feature = "rate-limit")]
        if let Some(rule) = &self.rate {
            rule.check(resources)?;
        }
        #[cfg(feature = "idempotency")]
        if let Some(rule) = &self.idempotency {
            rule.backend.check(resources)?;
            if endpoint.contract.protocol_transition || endpoint.contract.private_no_store {
                return Err(invalid(
                    "protocol transitions and private no-store operations cannot use idempotency replay",
                ));
            }
            rule.policy
                .validate()
                .map_err(|_| invalid("invalid idempotency policy"))?;
            if endpoint.method.read_only() {
                return Err(invalid(
                    "idempotency requires an explicitly mutating endpoint",
                ));
            }
        }
        #[cfg(feature = "http-cache")]
        if let Some(rule) = &self.cache {
            rule.backend.check(resources)?;
            if endpoint.contract.private_no_store {
                return Err(invalid("private no-store operations cannot use HTTP cache"));
            }
            rule.policy
                .validate(Duration::from_secs(365 * 24 * 3600))
                .map_err(|_| invalid("invalid HTTP cache policy"))?;
            if !endpoint.read_only() {
                return Err(invalid("HTTP cache requires GET (HEAD shares GET)"));
            }
            if rule.policy.scope == crate::http_cache::HttpCacheScope::Public
                && endpoint.access != crate::Access::Public
            {
                return Err(invalid("protected endpoint cannot use public HTTP cache"));
            }
        }
        Ok(())
    }
}

/// Global and named policy quotas; endpoint policies add to these, never replace them.
#[derive(Clone)]
pub struct TrafficConfig {
    namespace: String,
    #[cfg(feature = "rate-limit")]
    global: Option<RateRule>,
    #[cfg(feature = "rate-limit")]
    principal: Option<RateRule>,
    #[cfg(feature = "rate-limit")]
    profiles: Vec<(String, RateRule)>,
    resilience: Option<(String, String)>,
}

impl TrafficConfig {
    pub(crate) fn inventory(&self) -> serde_json::Value {
        #[allow(unused_mut)]
        let mut result = serde_json::json!({
            "configured": true, "namespace_disclosed": false,
            "global_rate_limit": null, "principal_rate_limit": null,
            "policy_rate_limits": [], "resilience": self.resilience.is_some(),
        });
        #[cfg(feature = "rate-limit")]
        {
            result["global_rate_limit"] = self
                .global
                .as_ref()
                .map(RateRule::inventory)
                .unwrap_or(serde_json::Value::Null);
            result["principal_rate_limit"] = self
                .principal
                .as_ref()
                .map(RateRule::inventory)
                .unwrap_or(serde_json::Value::Null);
            let mut profiles = self
                .profiles
                .iter()
                .map(|(name, rule)| {
                    serde_json::json!({
                        "name": name, "rate_limit": rule.inventory(),
                    })
                })
                .collect::<Vec<_>>();
            profiles.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            result["policy_rate_limits"] = serde_json::json!(profiles);
        }
        result
    }

    /// A stable, versioned, application-specific namespace. Do not share it with unrelated APIs.
    pub fn new(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            #[cfg(feature = "rate-limit")]
            global: None,
            #[cfg(feature = "rate-limit")]
            principal: None,
            #[cfg(feature = "rate-limit")]
            profiles: Vec::new(),
            resilience: None,
        }
    }

    #[cfg(feature = "rate-limit")]
    pub fn global_rate_limit(mut self, rule: RateRule) -> Self {
        self.global = Some(rule);
        self
    }

    /// Principal quota shared across all registered endpoints (not health/fallbacks).
    #[cfg(feature = "rate-limit")]
    pub fn principal_rate_limit(mut self, mut rule: RateRule) -> Self {
        rule.scope = KeyScope::Principal;
        self.principal = Some(rule);
        self
    }

    #[cfg(feature = "rate-limit")]
    pub fn policy_rate_limit(mut self, name: impl Into<String>, rule: RateRule) -> Self {
        self.profiles.push((name.into(), rule));
        self
    }

    /// Optional dependency bulkhead/circuit around coordination operations only.
    /// OperationMode::Once is mandatory, even if that dependency enables retries.
    pub fn resilience(
        mut self,
        resource: impl Into<String>,
        dependency: impl Into<String>,
    ) -> Self {
        self.resilience = Some((resource.into(), dependency.into()));
        self
    }

    pub(crate) fn check(&self, resources: &[String], profiles: &[String]) -> Result<(), AppError> {
        let _ = profiles;
        if self.namespace.is_empty()
            || self.namespace.len() > 128
            || !self
                .namespace
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(invalid("invalid traffic namespace"));
        }
        if let Some((resource, dependency)) = &self.resilience {
            check_resource(resource, resources)?;
            if dependency.is_empty() || dependency.len() > 128 {
                return Err(invalid("invalid traffic resilience dependency"));
            }
        }
        #[cfg(feature = "rate-limit")]
        {
            if let Some(rule) = &self.global {
                rule.check(resources)?;
                if rule.scope != KeyScope::Shared {
                    return Err(invalid("global rate scope must be shared"));
                }
            }
            if let Some(rule) = &self.principal {
                rule.check(resources)?;
            }
            let mut names = std::collections::BTreeSet::new();
            for (name, rule) in &self.profiles {
                if !profiles.contains(name) || !names.insert(name) {
                    return Err(invalid("unknown or duplicate traffic policy"));
                }
                rule.check(resources)?;
            }
        }
        Ok(())
    }

    /// Bind every metric name from configuration before resource I/O. Runtime
    /// lookups retrieve these same finite handles, never request-derived labels.
    pub(crate) fn register_metrics<'a>(
        &self,
        metrics: Option<&Metrics>,
        routes: impl IntoIterator<Item = (&'a Endpoint, &'a TrafficPolicy)>,
    ) -> Result<(), AppError> {
        let Some(metrics) = metrics else {
            return Ok(());
        };
        #[cfg(feature = "rate-limit")]
        {
            if self.global.is_some() {
                traffic_metric(Some(metrics), OperationKind::RateLimit, "global")?;
            }
            if self.principal.is_some() {
                traffic_metric(Some(metrics), OperationKind::RateLimit, "principal")?;
            }
            for (name, _) in &self.profiles {
                traffic_metric(
                    Some(metrics),
                    OperationKind::RateLimit,
                    &format!("policy:{name}"),
                )?;
            }
        }
        for (endpoint, policy) in routes {
            let name = format!("{} {}", endpoint.method.as_str(), endpoint.path);
            let _ = (metrics, policy, &name);
            #[cfg(feature = "rate-limit")]
            if policy.rate.is_some() {
                traffic_metric(Some(metrics), OperationKind::RateLimit, &name)?;
            }
            #[cfg(feature = "idempotency")]
            if policy.idempotency.is_some() {
                traffic_metric(Some(metrics), OperationKind::Idempotency, &name)?;
            }
            #[cfg(feature = "http-cache")]
            if policy.cache.is_some() {
                traffic_metric(Some(metrics), OperationKind::Cache, &name)?;
            }
        }
        Ok(())
    }

    pub(crate) fn build(
        &self,
        registry: &Registry,
        metrics: Option<&Metrics>,
    ) -> Result<TrafficRuntime, AppError> {
        let resilience = self
            .resilience
            .as_ref()
            .map(|(resource, dependency)| {
                let manager = registry
                    .get::<crate::resilience::ResilienceManager>(resource)
                    .ok_or_else(|| invalid("traffic resilience resource missing or wrong type"))?;
                manager
                    .snapshot(dependency)
                    .map_err(|_| invalid("unknown traffic resilience dependency"))?;
                Ok::<_, AppError>(DependencyGuard {
                    manager,
                    dependency: dependency.clone(),
                })
            })
            .transpose()?;
        Ok(TrafficRuntime {
            namespace: self.namespace.clone(),
            metrics: metrics.cloned(),
            #[cfg(feature = "rate-limit")]
            global: self
                .global
                .as_ref()
                .map(|r| r.build(registry, metrics, "global"))
                .transpose()?,
            #[cfg(feature = "rate-limit")]
            principal: self
                .principal
                .as_ref()
                .map(|r| r.build(registry, metrics, "principal"))
                .transpose()?,
            #[cfg(feature = "rate-limit")]
            profiles: self
                .profiles
                .iter()
                .map(|(n, r)| {
                    Ok((
                        n.clone(),
                        r.build(registry, metrics, &format!("policy:{n}"))?,
                    ))
                })
                .collect::<Result<_, AppError>>()?,
            resilience,
        })
    }
}

#[derive(Clone)]
struct DependencyGuard {
    manager: Arc<crate::resilience::ResilienceManager>,
    dependency: String,
}

enum GuardError<E> {
    Operation(E),
    Resilience(crate::resilience::ResilienceError),
}

async fn guarded<T, E, F>(
    guard: Option<&DependencyGuard>,
    budget: &OperationBudget,
    operation: F,
    classify: fn(&E) -> crate::resilience::AttemptError,
) -> Result<T, GuardError<E>>
where
    F: Future<Output = Result<T, E>>,
    E: Send,
{
    let Some(guard) = guard else {
        return operation.await.map_err(GuardError::Operation);
    };
    let mut operation = Some(operation);
    let captured = std::sync::Mutex::new(None);
    let result = guard
        .manager
        .execute(
            &guard.dependency,
            budget.operation_context(),
            crate::resilience::OperationMode::Once,
            || {
                let operation = operation.take();
                let captured = &captured;
                async move {
                    let Some(operation) = operation else {
                        return Err(crate::resilience::AttemptError::Permanent);
                    };
                    match operation.await {
                        Ok(value) => Ok(value),
                        Err(error) => {
                            let kind = classify(&error);
                            *captured.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
                            Err(kind)
                        }
                    }
                }
            },
        )
        .await;
    match result {
        Ok(value) => Ok(value),
        Err(error) => match captured.into_inner().unwrap_or_else(|e| e.into_inner()) {
            Some(error) => Err(GuardError::Operation(error)),
            None => Err(GuardError::Resilience(error)),
        },
    }
}

#[cfg(feature = "rate-limit")]
#[derive(Clone)]
struct BoundRate {
    limiter: Arc<crate::rate_limit::RateLimiter>,
    scope: KeyScope,
    metrics: Option<OperationMetrics>,
}

pub(crate) struct TrafficRuntime {
    namespace: String,
    metrics: Option<Metrics>,
    #[cfg(feature = "rate-limit")]
    global: Option<BoundRate>,
    #[cfg(feature = "rate-limit")]
    principal: Option<BoundRate>,
    #[cfg(feature = "rate-limit")]
    profiles: std::collections::BTreeMap<String, BoundRate>,
    resilience: Option<DependencyGuard>,
}

impl TrafficRuntime {
    pub(crate) fn fallback(&self) -> RouteTraffic {
        RouteTraffic {
            namespace: self.namespace.clone(),
            operation: "fallback".into(),
            #[cfg(feature = "rate-limit")]
            rates: self
                .global
                .clone()
                .map(|r| ("global".into(), r))
                .into_iter()
                .collect(),
            #[cfg(feature = "idempotency")]
            idempotency: None,
            #[cfg(feature = "idempotency")]
            idempotency_metrics: None,
            #[cfg(feature = "http-cache")]
            cache: None,
            resilience: self.resilience.clone(),
        }
    }

    pub(crate) fn route(
        &self,
        endpoint: &Endpoint,
        policy: &TrafficPolicy,
        registry: &Registry,
    ) -> Result<RouteTraffic, AppError> {
        let name = format!("{} {}", endpoint.method.as_str(), endpoint.path);
        let _ = (policy, registry, &name, &self.metrics);
        let operation = digest(&[
            endpoint.method.as_str().as_bytes(),
            endpoint.path.as_bytes(),
        ]);
        #[cfg(feature = "rate-limit")]
        let rates = {
            let mut rates = Vec::new();
            if let Some(rate) = &self.global {
                rates.push(("global".into(), rate.clone()));
            }
            if let Some(name) = &endpoint.policy {
                if let Some(rate) = self.profiles.get(name) {
                    rates.push((format!("policy:{name}"), rate.clone()));
                }
            }
            if let Some(rate) = &policy.rate {
                rates.push((
                    format!("endpoint:{operation}"),
                    rate.build(registry, self.metrics.as_ref(), &name)?,
                ));
            }
            if let Some(rate) = &self.principal {
                rates.push(("principal".into(), rate.clone()));
            }
            rates
        };
        Ok(RouteTraffic {
            namespace: self.namespace.clone(),
            operation,
            #[cfg(feature = "rate-limit")]
            rates,
            #[cfg(feature = "idempotency")]
            idempotency: policy
                .idempotency
                .as_ref()
                .map(|rule| {
                    Ok::<_, AppError>((
                        Arc::new(
                            crate::idempotency::Idempotency::new(
                                rule.backend.get(registry)?,
                                rule.policy.clone(),
                            )
                            .map_err(|_| invalid("invalid idempotency policy or backend"))?,
                        ),
                        rule.scope,
                    ))
                })
                .transpose()?,
            #[cfg(feature = "idempotency")]
            idempotency_metrics: if policy.idempotency.is_some() {
                traffic_metric(self.metrics.as_ref(), OperationKind::Idempotency, &name)?
            } else {
                None
            },
            #[cfg(feature = "http-cache")]
            cache: policy
                .cache
                .as_ref()
                .map(|rule| {
                    let cache = crate::http_cache::HttpCache::new(
                        rule.backend.get(registry)?,
                        rule.policy.clone(),
                    )
                    .map_err(|_| invalid("invalid HTTP cache policy or backend"))?;
                    let cache = if let Some(handle) =
                        traffic_metric(self.metrics.as_ref(), OperationKind::Cache, &name)?
                    {
                        cache
                            .with_metrics(handle)
                            .map_err(|_| invalid("invalid HTTP cache metric binding"))?
                    } else {
                        cache
                    };
                    Ok::<_, AppError>(Arc::new(cache))
                })
                .transpose()?,
            resilience: self.resilience.clone(),
        })
    }
}

#[derive(Clone)]
pub(crate) struct RouteTraffic {
    namespace: String,
    operation: String,
    #[cfg(feature = "rate-limit")]
    rates: Vec<(String, BoundRate)>,
    #[cfg(feature = "idempotency")]
    idempotency: Option<(Arc<crate::idempotency::Idempotency>, IdempotencyScope)>,
    #[cfg(feature = "idempotency")]
    idempotency_metrics: Option<OperationMetrics>,
    #[cfg(feature = "http-cache")]
    cache: Option<Arc<crate::http_cache::HttpCache>>,
    resilience: Option<DependencyGuard>,
}

impl RouteTraffic {
    #[cfg(feature = "schema-validation")]
    pub(crate) fn captures_responses(&self) -> bool {
        #[cfg(feature = "http-cache")]
        if self.cache.is_some() {
            return true;
        }
        #[cfg(feature = "idempotency")]
        if self.idempotency.is_some() {
            return true;
        }
        false
    }

    pub(crate) fn register_handles(&self, endpoint: &Endpoint, handles: &mut TrafficHandles) {
        let _ = (endpoint, &handles);
        #[cfg(feature = "http-cache")]
        if let Some(engine) = &self.cache {
            handles.caches.insert(
                endpoint.path.clone(),
                HttpCacheHandle {
                    engine: engine.clone(),
                    namespace: digest(&[
                        b"http",
                        self.namespace.as_bytes(),
                        self.operation.as_bytes(),
                    ]),
                },
            );
        }
        #[cfg(feature = "idempotency")]
        if let Some((engine, scope)) = &self.idempotency {
            handles.idempotency.insert(
                format!("{} {}", endpoint.method.as_str(), endpoint.path),
                IdempotencyHandle {
                    engine: engine.clone(),
                    namespace: digest(&[
                        b"idempotency",
                        self.namespace.as_bytes(),
                        self.operation.as_bytes(),
                    ]),
                    scope: *scope,
                },
            );
        }
    }
    /// The shared ingress quota also counts rejected credentials and fallbacks.
    pub(crate) async fn admit_global(&self, budget: &OperationBudget) -> Option<Response> {
        let _ = budget;
        #[cfg(feature = "rate-limit")]
        for (dimension, rate) in &self.rates {
            if dimension == "global" {
                if let Some(response) = self.charge(dimension, rate, None, budget).await {
                    return Some(response);
                }
            }
        }
        None
    }

    #[cfg(feature = "rate-limit")]
    async fn charge(
        &self,
        dimension: &str,
        rate: &BoundRate,
        identity: Option<&TrustedScope>,
        budget: &OperationBudget,
    ) -> Option<Response> {
        let observation = rate.metrics.as_ref().map(OperationMetrics::start);
        let response = async {
            let namespace = digest(&[b"rate", self.namespace.as_bytes(), dimension.as_bytes()]);
            let key = match scoped_key(&namespace, "bucket", rate.scope, identity) {
                Ok(k) => k,
                Err(e) => return Some(e.into_response()),
            };
            match guarded(
                self.resilience.as_ref(),
                budget,
                rate.limiter.check(&key, budget),
                classify_cache,
            )
            .await
            {
                Ok(crate::rate_limit::RateDecision::Allowed { .. }) => None,
                Ok(crate::rate_limit::RateDecision::Limited { retry_after }) => {
                    Some(retry_response(
                        StatusCode::TOO_MANY_REQUESTS,
                        "rate_limit_exceeded",
                        "Request quota exceeded.",
                        retry_after,
                    ))
                }
                Err(GuardError::Operation(error)) => Some(cache_error(error).into_response()),
                Err(GuardError::Resilience(error)) => Some(ApiError::from(error).into_response()),
            }
        }
        .await;
        if let Some(observation) = observation {
            let outcome = match &response {
                None => OperationOutcome::Success,
                Some(response) if response.status() == StatusCode::TOO_MANY_REQUESTS => {
                    OperationOutcome::Rejected
                }
                Some(response) => response_outcome(response, budget),
            };
            observation.finish(outcome);
        }
        response
    }

    /// Charge scoped quotas after authorization and before schema/body work.
    /// Kept separate from replay/cache dispatch so invalid bodies still consume
    /// their quota without creating idempotency claims.
    pub(crate) async fn admit_scoped(
        &self,
        identity: Option<&TrustedScope>,
        budget: &OperationBudget,
    ) -> Option<Response> {
        let _ = (identity, budget);
        #[cfg(feature = "rate-limit")]
        for (dimension, rate) in &self.rates {
            if dimension != "global" {
                if let Some(response) = self.charge(dimension, rate, identity, budget).await {
                    return Some(response);
                }
            }
        }
        None
    }

    pub(crate) async fn dispatch(
        &self,
        request: Request,
        next: impl crate::request::Dispatch,
        budget: &OperationBudget,
        max_body_bytes: usize,
        #[cfg(all(feature = "schema-validation", feature = "http-cache"))] validation: Option<
            &crate::schema_validation::PreparedValidation,
        >,
    ) -> Response {
        let _ = (budget, max_body_bytes);
        let identity = request.extensions().get::<TrustedScope>();
        let _ = identity;
        if let Err(error) = crate::auth::check_principal(request.extensions().get()) {
            return error.into_response();
        }
        #[cfg(feature = "idempotency")]
        if let Some((engine, scope)) = &self.idempotency {
            let observation = self
                .idempotency_metrics
                .as_ref()
                .map(OperationMetrics::start);
            let response = self
                .idempotent(engine, *scope, request, next, budget, max_body_bytes)
                .await;
            if let Some(observation) = observation {
                observation.finish(response_outcome(&response, budget));
            }
            return response;
        }
        #[cfg(feature = "http-cache")]
        if let Some(cache) = &self.cache {
            use crate::http_cache::HttpCacheScope;
            use axum::body::HttpBody;
            // Body-bearing and authenticated public representations bypass.
            if request.body().is_end_stream()
                && !(cache.policy().scope == HttpCacheScope::Public && identity.is_some())
            {
                let scope = match cache.policy().scope {
                    HttpCacheScope::Public => KeyScope::Shared,
                    HttpCacheScope::Tenant => KeyScope::Tenant,
                    HttpCacheScope::Principal => KeyScope::Principal,
                };
                let variant =
                    match cache.variant(request.method(), request.uri(), request.headers()) {
                        Ok(v) => v,
                        Err(e) => return cache_error(e).into_response(),
                    };
                let namespace = digest(&[
                    b"http",
                    self.namespace.as_bytes(),
                    self.operation.as_bytes(),
                ]);
                let key = match scoped_key(&namespace, &variant, scope, identity) {
                    Ok(k) => k,
                    Err(e) => return e.into_response(),
                };
                let method = request.method().clone();
                let headers = request.headers().clone();
                let request_id = crate::FromScope::<crate::RequestContext>::from_extensions(
                    request.extensions(),
                )
                .expect("managed context")
                .id;
                let origin = async move {
                    crate::error::normalize_response(
                        authorized_dispatch(request, next).await,
                        &request_id,
                    )
                };
                #[cfg(feature = "schema-validation")]
                let response = cache
                    .respond_checked(
                        &key,
                        &method,
                        &headers,
                        budget,
                        origin,
                        |response| async move {
                            if let Some(validation) = validation {
                                // A cached HEAD/304 still refers to a stored GET
                                // entity. Validate that entity before stripping it.
                                validation
                                    .response(&axum::http::Method::GET, response)
                                    .await
                            } else {
                                response
                            }
                        },
                    )
                    .await;
                #[cfg(not(feature = "schema-validation"))]
                let response = cache.respond(&key, &method, &headers, budget, origin).await;
                return match response {
                    Ok(response) => response,
                    Err(error) => cache_error(error).into_response(),
                };
            }
            let headers = request.headers().clone();
            return match cache
                .respond_uncacheable(&headers, budget, authorized_dispatch(request, next))
                .await
            {
                Ok(response) => response,
                Err(error) => cache_error(error).into_response(),
            };
        }
        authorized_dispatch(request, next).await
    }

    #[cfg(feature = "idempotency")]
    async fn idempotent(
        &self,
        engine: &crate::idempotency::Idempotency,
        scope: IdempotencyScope,
        request: Request,
        next: impl crate::request::Dispatch,
        budget: &OperationBudget,
        max_body_bytes: usize,
    ) -> Response {
        use crate::idempotency::{ClaimOutcome, IdempotencyError};
        use axum::body::{to_bytes, Body};
        let key_scope = match scope {
            IdempotencyScope::Tenant => KeyScope::Tenant,
            IdempotencyScope::Principal => KeyScope::Principal,
        };
        let mut keys = request.headers().get_all("idempotency-key").iter();
        let key = match (keys.next(), keys.next()) {
            (Some(value), None) => match value
                .to_str()
                .ok()
                .and_then(|value| engine.key_digest(value).ok())
            {
                Some(value) => value,
                None => return IdempotencyError::InvalidKey.into_response(),
            },
            _ => return IdempotencyError::InvalidKey.into_response(),
        };
        let namespace = digest(&[
            b"idempotency",
            self.namespace.as_bytes(),
            self.operation.as_bytes(),
        ]);
        let key = match scoped_key(
            &namespace,
            &key,
            key_scope,
            request.extensions().get::<TrustedScope>(),
        ) {
            Ok(key) => key,
            Err(error) => return error.into_response(),
        };
        let request_id =
            crate::FromScope::<crate::RequestContext>::from_extensions(request.extensions())
                .expect("managed context")
                .id;
        let (parts, body) = request.into_parts();
        // Read under the same deadline before claiming or executing the handler.
        let bytes = match budget
            .run(to_bytes(
                body,
                max_body_bytes.min(engine.policy().max_request_body_bytes),
            ))
            .await
        {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(_)) => return IdempotencyError::RequestTooLarge.into_response(),
            Err(error) => return IdempotencyError::Budget(error).into_response(),
        };
        let fingerprint =
            match engine.fingerprint(&parts.method, &parts.uri, &parts.headers, &bytes) {
                Ok(fingerprint) => fingerprint,
                Err(error) => return error.into_response(),
            };
        let claim = match guarded(
            self.resilience.as_ref(),
            budget,
            engine.begin(&key, fingerprint, budget),
            classify_idempotency,
        )
        .await
        {
            Ok(ClaimOutcome::Claimed(claim)) => claim,
            Ok(ClaimOutcome::Replay(response)) => return response.into_response(),
            Ok(ClaimOutcome::InProgress) => {
                return retry_response(
                    StatusCode::CONFLICT,
                    "idempotency_in_progress",
                    "The matching operation is still in progress.",
                    engine.policy().retry_after,
                )
            }
            Ok(ClaimOutcome::OutcomeUnknown) => {
                let mut response = ApiError::new(
                    StatusCode::CONFLICT,
                    "idempotency_outcome_unknown",
                    "The operation outcome requires application reconciliation.",
                )
                .into_response();
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
                return response;
            }
            Err(GuardError::Operation(error)) => return error.into_response(),
            Err(GuardError::Resilience(error)) => return ApiError::from(error).into_response(),
        };
        // Dropping any future after this point leaves the persistent claim. An
        // expired request or ambiguous completion can never release it implicitly.
        let request = Request::from_parts(parts, Body::from(bytes));
        let response =
            crate::error::normalize_response(authorized_dispatch(request, next).await, &request_id);
        if !response.status().is_success() {
            let _ = guarded(
                self.resilience.as_ref(),
                budget,
                engine.mark_unknown(claim, budget),
                classify_idempotency,
            )
            .await;
            let mut response = response;
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response.headers_mut().insert(
                "idempotency-status",
                HeaderValue::from_static("outcome-unknown"),
            );
            return response;
        }
        let (mut parts, body) = response.into_parts();
        let bytes = match budget
            .run(to_bytes(body, engine.policy().max_response_body_bytes))
            .await
        {
            Ok(Ok(bytes)) => bytes,
            error => {
                let _ = guarded(
                    self.resilience.as_ref(),
                    budget,
                    engine.mark_unknown(claim, budget),
                    classify_idempotency,
                )
                .await;
                return match error {
                    Err(error) => IdempotencyError::Budget(error).into_response(),
                    _ => IdempotencyError::ResponseTooLarge.into_response(),
                };
            }
        };
        let replay = match engine.capture_response(parts.status, &parts.headers, &bytes) {
            Ok(replay) => replay,
            Err(error) => {
                let _ = guarded(
                    self.resilience.as_ref(),
                    budget,
                    engine.mark_unknown(claim, budget),
                    classify_idempotency,
                )
                .await;
                return error.into_response();
            }
        };
        match guarded(
            self.resilience.as_ref(),
            budget,
            engine.complete(claim, replay, budget),
            classify_idempotency,
        )
        .await
        {
            Ok(()) => {}
            Err(GuardError::Operation(error)) => return error.into_response(),
            Err(GuardError::Resilience(error)) => return ApiError::from(error).into_response(),
        }
        parts
            .headers
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        parts
            .headers
            .insert("idempotency-status", HeaderValue::from_static("completed"));
        Response::from_parts(parts, Body::from(bytes))
    }
}

#[cfg(feature = "idempotency")]
fn classify_idempotency(
    error: &crate::idempotency::IdempotencyError,
) -> crate::resilience::AttemptError {
    match error {
        crate::idempotency::IdempotencyError::Cache(error) => classify_cache(error),
        _ => crate::resilience::AttemptError::Permanent,
    }
}

fn invalid(message: &str) -> AppError {
    AppError::Invalid(message.into())
}

fn check_resource(name: &str, resources: &[String]) -> Result<(), AppError> {
    if !resources.iter().any(|n| n == name) {
        return Err(invalid("unknown traffic resource"));
    }
    Ok(())
}

pub(crate) fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    format!("{:x}", hash.finalize())
}

/// Build a key only after the caller's authorization decision.
pub fn scoped_key(
    namespace: &str,
    key: &str,
    scope: KeyScope,
    identity: Option<&TrustedScope>,
) -> Result<ScopedKey, ApiError> {
    let required = || {
        ApiError::new(
            StatusCode::UNAUTHORIZED,
            "trusted_scope_required",
            "Verified identity scope is required.",
        )
    };
    let result = match scope {
        KeyScope::Shared => ScopedKey::public(namespace, key),
        KeyScope::Tenant => {
            ScopedKey::tenant(namespace, identity.ok_or_else(required)?.tenant(), key)
        }
        KeyScope::Principal => {
            let identity = identity.ok_or_else(required)?;
            ScopedKey::principal(
                namespace,
                identity.tenant(),
                identity.principal().ok_or_else(required)?,
                key,
            )
        }
    };
    result.map_err(|_| ApiError::internal())
}

fn classify_cache(error: &CacheError) -> crate::resilience::AttemptError {
    match error {
        CacheError::Unavailable => crate::resilience::AttemptError::Transient,
        _ => crate::resilience::AttemptError::Permanent,
    }
}

fn cache_error(error: CacheError) -> ApiError {
    use crate::integrations::OperationError;
    match error {
        CacheError::Budget(OperationError::Deadline) => ApiError::new(
            StatusCode::GATEWAY_TIMEOUT,
            "traffic_timeout",
            "Traffic storage deadline exceeded.",
        ),
        CacheError::Budget(OperationError::Cancelled) => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "traffic_cancelled",
            "Traffic operation cancelled.",
        ),
        CacheError::Capacity => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "traffic_capacity",
            "Traffic storage capacity exhausted.",
        ),
        CacheError::Unavailable | CacheError::Closed => ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "traffic_unavailable",
            "Traffic storage unavailable.",
        ),
        _ => ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "traffic_configuration",
            "Traffic storage configuration or data is invalid.",
        ),
    }
}

fn retry_response(
    status: StatusCode,
    code: &'static str,
    detail: &'static str,
    delay: Duration,
) -> Response {
    ApiError::new(status, code, detail)
        .with_retry_after(delay)
        .into_response()
}

#[cfg(any(
    feature = "rate-limit",
    feature = "idempotency",
    feature = "http-cache"
))]
fn traffic_metric(
    metrics: Option<&Metrics>,
    kind: OperationKind,
    name: &str,
) -> Result<Option<OperationMetrics>, AppError> {
    metrics
        .map(|metrics| {
            metrics
                .operation(kind, name)
                .map_err(|_| invalid("traffic metric catalog is invalid or full"))
        })
        .transpose()
}

#[cfg(any(feature = "rate-limit", feature = "idempotency"))]
fn response_outcome(response: &Response, budget: &OperationBudget) -> OperationOutcome {
    match budget.operation_context().check() {
        Err(crate::core::OperationError::Deadline) => OperationOutcome::Deadline,
        Err(crate::core::OperationError::Cancelled) => OperationOutcome::Cancelled,
        Ok(()) if response.status().is_server_error() => OperationOutcome::ServerError,
        Ok(()) if response.status().is_client_error() => OperationOutcome::ClientError,
        Ok(()) => OperationOutcome::Success,
    }
}

/// The callback can run after a quota/store/singleflight wait. Recheck the same
/// verified principal immediately before executing application code.
async fn authorized_dispatch(request: Request, next: impl crate::request::Dispatch) -> Response {
    if let Err(error) = crate::auth::check_principal(request.extensions().get()) {
        return error.into_response();
    }
    next.run(request).await
}
