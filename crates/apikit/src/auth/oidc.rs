//! Resource-server verification of JWT access tokens from a pinned OIDC issuer.
//!
//! This is not a login flow, ID-token verifier, token issuer or introspection
//! server. Discovery and JWKS refresh are explicit/request-owned, HTTPS-only,
//! bounded and fail closed. No incoming credential is forwarded to the issuer.

use super::{
    bearer_token,
    jwt::{JwtConfig, VerificationKeys, MAX_JWKS_BYTES},
    AuthenticationError, AuthenticationMethod, Authenticator, PrincipalContext,
};
use crate::{
    core::{OperationContext, Registry},
    integrations::http::{
        Destination, ManagedHttpClient, OutboundClient, OutboundError, OutboundPolicy,
        OutboundRequest,
    },
    AppError, SecurityScheme,
};
use async_trait::async_trait;
use axum::http::HeaderMap;
use reqwest::{header, Method, Url};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};

/// Administrator-owned issuer and refresh policy. The issuer string remains
/// exact for token/discovery comparison; URLs cannot carry credentials or queries.
#[derive(Clone)]
pub struct OidcConfig {
    jwt: JwtConfig,
    discovery_url: Url,
    jwks_origins: BTreeSet<String>,
    key_ttl: Duration,
    refresh_interval: Duration,
}

impl OidcConfig {
    pub fn new(jwt: JwtConfig) -> Result<Self, AuthenticationError> {
        let issuer = https_url(jwt.issuer())?;
        let discovery_url = https_url(&format!(
            "{}/.well-known/openid-configuration",
            jwt.issuer().trim_end_matches('/')
        ))?;
        let mut jwks_origins = BTreeSet::new();
        jwks_origins.insert(issuer.origin().ascii_serialization());
        Ok(Self {
            jwt,
            discovery_url,
            jwks_origins,
            key_ttl: Duration::from_secs(300),
            refresh_interval: Duration::from_secs(30),
        })
    }

    /// Allow an additional exact HTTPS origin for the discovered JWKS URL.
    /// By default only the pinned issuer's origin is trusted. This value is
    /// administrator configuration, never taken from a token or request header.
    pub fn allow_jwks_origin(mut self, origin: &str) -> Result<Self, AuthenticationError> {
        let origin = https_url(origin)?;
        if origin.path() != "/" || self.jwks_origins.len() >= 8 {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        self.jwks_origins
            .insert(origin.origin().ascii_serialization());
        Ok(self)
    }

    /// Bound the key snapshot lifetime and all refresh attempts. The interval
    /// applies after success, failure and cancellation, preventing unknown-kid
    /// requests from causing an unbounded discovery/JWKS request stream.
    pub fn refresh_policy(
        mut self,
        key_ttl: Duration,
        minimum_refresh_interval: Duration,
    ) -> Result<Self, AuthenticationError> {
        if key_ttl < Duration::from_secs(1)
            || key_ttl > Duration::from_secs(3600)
            || minimum_refresh_interval < Duration::from_secs(1)
            || minimum_refresh_interval > key_ttl
        {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        self.key_ttl = key_ttl;
        self.refresh_interval = minimum_refresh_interval;
        Ok(self)
    }

    pub fn discovery_url(&self) -> &str {
        self.discovery_url.as_str()
    }
}

impl fmt::Debug for OidcConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OidcConfig([REDACTED])")
    }
}

fn https_url(value: &str) -> Result<Url, AuthenticationError> {
    if value.is_empty() || value.len() > 2048 || !value.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(AuthenticationError::InvalidConfiguration);
    }
    let url = Url::parse(value).map_err(|_| AuthenticationError::InvalidConfiguration)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AuthenticationError::InvalidConfiguration);
    }
    Ok(url)
}

/// Trusted document transport for custom TLS deployments and deterministic
/// offline tests. Implementors must enforce the supplied deadline, bound reads
/// to `max_bytes`, reject redirects, and never add caller credentials. APIKit
/// validates configured URL origins and bounds/validates returned JSON again.
/// The default implementation uses APIKit's managed HTTP client: finite exact
/// public-HTTPS destinations, validated DNS, bounded exchange/body/header
/// capacity, disabled redirects/proxies/retries and the original caller budget.
/// Private enterprise transports remain an explicit custom-source decision.
#[async_trait]
pub trait OidcDocumentSource: Send + Sync + 'static {
    async fn fetch(
        &self,
        url: &Url,
        max_bytes: usize,
        context: &OperationContext,
    ) -> Result<Vec<u8>, AuthenticationError>;
}

struct HttpsDocumentSource {
    client: OutboundClient,
    destinations: BTreeMap<String, String>,
}

impl HttpsDocumentSource {
    fn new(config: &OidcConfig) -> Result<Self, AuthenticationError> {
        let mut destinations = BTreeMap::new();
        let mut policies = Vec::new();
        for (index, origin) in config.jwks_origins.iter().enumerate() {
            let name = format!("oidc.{index}");
            policies.push(
                Destination::https(name.clone(), origin, 1)
                    .map_err(|_| AuthenticationError::InvalidConfiguration)?,
            );
            destinations.insert(origin.clone(), name);
        }
        let policy = OutboundPolicy {
            max_in_flight: 1,
            max_connections: 1,
            connect_timeout: Duration::from_secs(3),
            timeout: Duration::from_secs(5),
            max_request_bytes: 1,
            max_response_bytes: MAX_JWKS_BYTES,
            max_redirects: 0,
        };
        let client = ManagedHttpClient::new(policy, policies)
            .build(&Registry::default())
            .map_err(|_| AuthenticationError::InvalidConfiguration)?;
        Ok(Self {
            client,
            destinations,
        })
    }
}

#[async_trait]
impl OidcDocumentSource for HttpsDocumentSource {
    async fn fetch(
        &self,
        url: &Url,
        max_bytes: usize,
        context: &OperationContext,
    ) -> Result<Vec<u8>, AuthenticationError> {
        context.check()?;
        let destination = self
            .destinations
            .get(&url.origin().ascii_serialization())
            .ok_or(AuthenticationError::Unavailable)?;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json, application/jwk-set+json"),
        );
        // Only a GET to a previously checked document URL is constructed here.
        // No incoming credentials or headers reach the outbound client.
        let request = OutboundRequest::new(destination, Method::GET, url.path()).headers(headers);
        let response =
            self.client
                .execute(request, context)
                .await
                .map_err(|error| match error {
                    OutboundError::Operation(error) => AuthenticationError::Operation(error),
                    _ => AuthenticationError::Unavailable,
                })?;
        if !response.status().is_success() || response.body().len() > max_bytes {
            return Err(AuthenticationError::Unavailable);
        }
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim);
        if !content_type.is_some_and(|value| {
            value.eq_ignore_ascii_case("application/json")
                || value.eq_ignore_ascii_case("application/jwk-set+json")
        }) {
            return Err(AuthenticationError::Unavailable);
        }
        context.check()?;
        Ok(response.into_body())
    }
}

struct KeySnapshot {
    keys: VerificationKeys,
    expires_at: Instant,
}

#[derive(Default)]
struct RefreshState {
    last_attempt: Option<Instant>,
}

/// Bounded lazy discovery/JWKS verifier. At most one refresh is in flight;
/// concurrent refresh contenders fail with Unavailable rather than queueing.
/// Known keys from an unexpired snapshot remain usable during a refresh.
pub struct OidcAuthenticator {
    config: OidcConfig,
    source: Arc<dyn OidcDocumentSource>,
    snapshot: RwLock<Option<Arc<KeySnapshot>>>,
    refresh: Mutex<RefreshState>,
}

impl OidcAuthenticator {
    /// Builds a client but performs no discovery or other network I/O.
    pub fn new(config: OidcConfig) -> Result<Self, AuthenticationError> {
        let source = Arc::new(HttpsDocumentSource::new(&config)?);
        Self::with_source(config, source)
    }

    pub fn with_source(
        config: OidcConfig,
        source: Arc<dyn OidcDocumentSource>,
    ) -> Result<Self, AuthenticationError> {
        config.jwt.check()?;
        Ok(Self {
            config,
            source,
            snapshot: RwLock::new(None),
            refresh: Mutex::new(RefreshState::default()),
        })
    }

    /// Optional explicit startup I/O, within a caller-owned operation budget.
    /// This method does not start background refresh or renew a request deadline.
    pub async fn warm_up(&self, context: &OperationContext) -> Result<(), AuthenticationError> {
        let snapshot = self.keys_for(None, context).await?;
        context.check()?;
        if Instant::now() >= snapshot.expires_at {
            return Err(AuthenticationError::Unavailable);
        }
        Ok(())
    }

    fn current(&self, kid: Option<&str>) -> Result<Option<Arc<KeySnapshot>>, AuthenticationError> {
        let snapshot = self
            .snapshot
            .read()
            .map_err(|_| AuthenticationError::Unavailable)?;
        Ok(snapshot
            .as_ref()
            .filter(|snapshot| {
                Instant::now() < snapshot.expires_at
                    && kid.is_none_or(|kid| snapshot.keys.contains(kid))
            })
            .cloned())
    }

    async fn keys_for(
        &self,
        kid: Option<&str>,
        context: &OperationContext,
    ) -> Result<Arc<KeySnapshot>, AuthenticationError> {
        context.check()?;
        if let Some(snapshot) = self.current(kid)? {
            return Ok(snapshot);
        }
        let mut refresh = self
            .refresh
            .try_lock()
            .map_err(|_| AuthenticationError::Unavailable)?;
        if let Some(snapshot) = self.current(kid)? {
            return Ok(snapshot);
        }
        let now = Instant::now();
        if refresh
            .last_attempt
            .is_some_and(|last| now.duration_since(last) < self.config.refresh_interval)
        {
            return Err(if self.current(None)?.is_some() {
                AuthenticationError::InvalidCredentials
            } else {
                AuthenticationError::Unavailable
            });
        }
        // Set before polling I/O: cancellation must not erase the cooldown.
        refresh.last_attempt = Some(now);
        let keys = context.run(self.fetch_keys(context)).await??;
        context.check()?;
        let snapshot = Arc::new(KeySnapshot {
            keys,
            expires_at: Instant::now() + self.config.key_ttl,
        });
        *self
            .snapshot
            .write()
            .map_err(|_| AuthenticationError::Unavailable)? = Some(snapshot.clone());
        if kid.is_some_and(|kid| !snapshot.keys.contains(kid)) {
            return Err(AuthenticationError::InvalidCredentials);
        }
        Ok(snapshot)
    }

    async fn fetch_keys(
        &self,
        context: &OperationContext,
    ) -> Result<VerificationKeys, AuthenticationError> {
        let discovery = self
            .source
            .fetch(&self.config.discovery_url, MAX_JWKS_BYTES, context)
            .await?;
        if discovery.len() > MAX_JWKS_BYTES {
            return Err(AuthenticationError::Unavailable);
        }
        let metadata: Discovery =
            serde_json::from_slice(&discovery).map_err(|_| AuthenticationError::Unavailable)?;
        if metadata.issuer != self.config.jwt.issuer() {
            return Err(AuthenticationError::Unavailable);
        }
        let jwks_url =
            https_url(&metadata.jwks_uri).map_err(|_| AuthenticationError::Unavailable)?;
        if !self
            .config
            .jwks_origins
            .contains(&jwks_url.origin().ascii_serialization())
        {
            return Err(AuthenticationError::Unavailable);
        }
        context.check()?;
        let jwks = self
            .source
            .fetch(&jwks_url, MAX_JWKS_BYTES, context)
            .await?;
        VerificationKeys::parse(&jwks, &self.config.jwt)
            .map_err(|_| AuthenticationError::Unavailable)
    }
}

impl fmt::Debug for OidcAuthenticator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("OidcAuthenticator([REDACTED])")
    }
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
}

#[async_trait]
impl Authenticator for OidcAuthenticator {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        context.check()?;
        let token = bearer_token(headers)?;
        // Reject wrong type/algorithm or malformed tokens before any remote I/O.
        let header = self.config.jwt.header(token)?;
        let snapshot = self.keys_for(Some(&header.kid), context).await?;
        let principal =
            self.config
                .jwt
                .verify(token, &header, &snapshot.keys, AuthenticationMethod::Oidc)?;
        context.check()?;
        // A refresh snapshot has a separate hard lifetime from token expiration.
        if Instant::now() >= snapshot.expires_at {
            return Err(AuthenticationError::Unavailable);
        }
        Ok(principal)
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::OpenIdConnect {
            discovery_url: self.config.discovery_url().to_owned(),
        }
    }

    fn check(&self) -> Result<(), AppError> {
        self.config
            .jwt
            .check()
            .map_err(|_| AppError::Invalid("invalid OIDC configuration".into()))
    }
}
