//! Optional confidential OIDC authorization-code client: RS256 and S256.
//!
//! Use under the caller's existing startup/request operation budget. Every I/O
//! future is owned by its caller, has bounded admission and transport timeouts,
//! and is cancelled by dropping that same future. No task, session store,
//! refresh retry, local-user authority or second resource owner is installed.
//! Discovery pins one issuer/origin and an immutable signing-key snapshot;
//! applications must explicitly recreate the resource to adopt rotated keys.
//!
//! Huskarl owns OAuth/OIDC, PKCE, state/nonce generation and JWT validation.
//! Its native verifier owns RSA PKCS#1 SHA-256 verification (2048..8192-bit
//! public keys). Only its grant/validator APIs are used: no token cache,
//! automatic JWKS refresh, background owner or unbounded HTTP helper.
use axum::{body::Bytes, http};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use futures_util::StreamExt;
use huskarl::{
    core::{
        client_auth::ClientSecret,
        crypto::verifier::{
            JwsVerifier, JwsVerifierFactory, JwsVerifierPlatform, MultiKeyVerifier,
        },
        http::{HttpClient, HttpResponse, Idempotency},
        jwk::{KeyOperation, KeyUse, PublicJwk, PublicKey},
        jwt::parse_compact_jws,
        platform::MaybeSendBoxFuture,
        secrets::{ProvidedSecret, SecretString},
        server_metadata::AuthorizationServerMetadata,
        EndpointUrl, Error as ProviderError, OAuthErrorCode, RetryAdvice,
    },
    grant::{
        authorization_code::{AuthorizationCodeGrant, CompleteInput, StartInput},
        core::{OAuth2ExchangeGrant, TokenResponse},
        refresh::{RefreshGrant, RefreshGrantParameters},
    },
    token::{
        id_token::{IdToken, IdTokenClaims, IdTokenValidator},
        RefreshToken,
    },
};
use huskarl_crypto_native::NativeVerifierPlatform;
use reqwest::Url;
use reqwest013 as reqwest;
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;
use zeroize::Zeroizing;

/// Exact operator-selected OIDC endpoints; construction performs no I/O.
#[derive(Clone, Debug)]
pub struct Config {
    issuer: Url,
    client_id: String,
    redirect_uri: Url,
    root_certificate_pem: Option<Vec<u8>>,
}

impl Config {
    pub fn new(
        issuer: impl AsRef<str>,
        client_id: impl Into<String>,
        redirect_uri: impl AsRef<str>,
    ) -> Result<Self, Error> {
        let issuer = https_url(issuer.as_ref())?;
        let redirect_uri = https_url(redirect_uri.as_ref())?;
        let client_id = client_id.into();
        if client_id.is_empty() || client_id.len() > 128 || client_id.chars().any(char::is_control)
        {
            return Err(Error::InvalidConfiguration);
        }
        Ok(Self {
            issuer,
            client_id,
            redirect_uri,
            root_certificate_pem: None,
        })
    }

    pub fn with_root_certificate_pem(mut self, pem: Vec<u8>) -> Result<Self, Error> {
        if pem.is_empty() || pem.len() > 64 * 1024 {
            return Err(Error::InvalidConfiguration);
        }
        reqwest::Certificate::from_pem(&pem).map_err(|_| Error::InvalidConfiguration)?;
        self.root_certificate_pem = Some(pem);
        Ok(self)
    }
}

fn https_url(value: &str) -> Result<Url, Error> {
    if value.len() > 2048 {
        return Err(Error::InvalidConfiguration);
    }
    let url = Url::parse(value).map_err(|_| Error::InvalidConfiguration)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(Error::InvalidConfiguration);
    }
    Ok(url)
}

/// Categorical failures never contain provider responses or credentials.
#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    #[error("identity configuration is invalid")]
    InvalidConfiguration,
    #[error("valid authentication is required")]
    Unauthenticated,
    #[error("identity service is unavailable")]
    Unavailable,
}

/// Reusable provider adapter. Local session persistence, one-time challenge
/// consumption, tenant membership and refresh fencing remain explicit callers' work.
#[derive(Clone)]
pub struct OidcClient {
    config: Config,
    client: Client,
    http: Http,
}

impl OidcClient {
    /// Explicit bounded network discovery; call inside the managed resource's
    /// `OperationContext::run`. Redirects and automatic credential retries are disabled.
    pub async fn discover(config: Config, secret: String) -> Result<Self, Error> {
        let http = Http::new(&config)?;
        let client = discover(&config, secret, &http).await?;
        Ok(Self {
            config,
            client,
            http,
        })
    }

    /// Read-only discovery/key health check; does not mutate the verifier snapshot.
    pub async fn check(&self) -> Result<(), Error> {
        check(&self.config, &self.http).await
    }

    pub async fn login(&self) -> Result<Login, Error> {
        self.client.login(&self.http).await
    }

    pub async fn exchange_code(
        &self,
        code: &str,
        state: &str,
        issuer: Option<&str>,
        pending: &PendingState,
    ) -> Result<Tokens, Error> {
        self.client
            .exchange_code(&self.http, code, state, issuer, pending)
            .await
    }

    /// The caller must durably fence the session before polling. `Unknown`
    /// never proves rollback or authorizes retry with the same rotating credential.
    pub async fn exchange_refresh(
        &self,
        refresh: String,
        nonce: &str,
    ) -> Result<Tokens, RefreshFailure> {
        self.client
            .exchange_refresh(&self.http, refresh, nonce)
            .await
    }
}

fn now() -> Result<i64, Error> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Unavailable)?
            .as_secs(),
    )
    .map_err(|_| Error::Unavailable)
}

/// Native, serializable PKCE/state/nonce capability; store only server-side,
/// encrypted and browser-bound, with one-time expiry enforced by the caller.
pub use huskarl::grant::authorization_code::PendingState;

#[derive(Clone)]
struct Client {
    client_id: String,
    client_auth: ClientSecret,
    issuer: String,
    redirect_uri: String,
    authorization_endpoint: EndpointUrl,
    token_endpoint: EndpointUrl,
    response_issuer_required: bool,
    verifier: Arc<dyn JwsVerifier>,
    key_ids: HashSet<String>,
}

pub struct Login {
    pub location: String,
    pub state: String,
    pub pending: PendingState,
}

pub struct VerifiedIdentity {
    pub issuer: String,
    pub subject: String,
    pub auth_time: Option<i64>,
}

pub struct Tokens {
    pub refresh_token: String,
    pub identity: Option<VerifiedIdentity>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshFailure {
    Rejected,
    Unknown,
}

fn classify_refresh_failure(error: ProviderError) -> RefreshFailure {
    if error
        .verdict()
        .is_some_and(|verdict| verdict.code() == &OAuthErrorCode::InvalidGrant)
    {
        RefreshFailure::Rejected
    } else {
        // A transport failure, malformed response or transient/provider error
        // does not prove whether a rotating refresh token has been consumed.
        RefreshFailure::Unknown
    }
}

// Grant construction reuses the immutable, already validated snapshot. The
// factory deliberately has no HTTP or automatic refresh capability.
struct Snapshot(Arc<dyn JwsVerifier>);

impl JwsVerifierFactory for Snapshot {
    fn build(
        &self,
        _jwks_uri: Option<&EndpointUrl>,
        _platform: Arc<dyn JwsVerifierPlatform>,
    ) -> MaybeSendBoxFuture<'static, Result<Arc<dyn JwsVerifier>, ProviderError>> {
        let verifier = self.0.clone();
        Box::pin(async move { Ok(verifier) })
    }
}

impl Client {
    async fn code_grant(
        &self,
        http: impl HttpClient + 'static,
    ) -> Result<AuthorizationCodeGrant, Error> {
        AuthorizationCodeGrant::builder()
            .client_id(self.client_id.clone())
            .client_auth(self.client_auth.clone())
            .http_client(http)
            .issuer(self.issuer.clone())
            .authorization_endpoint(self.authorization_endpoint.clone())
            .token_endpoint(self.token_endpoint.clone())
            .redirect_uri(self.redirect_uri.clone())
            .token_endpoint_auth_methods_supported(vec!["client_secret_basic".into()])
            .code_challenge_methods_supported(vec!["S256".into()])
            .authorization_response_iss_parameter_supported(self.response_issuer_required)
            .oidc(true)
            .send_oidc_nonce(true)
            .prefer_pushed_authorization_requests(false)
            .allowed_id_token_signed_response_algs(HashSet::from(["RS256".into()]))
            .jws_verifier_platform(Arc::new(NativeVerifierPlatform))
            .jws_verifier_factory(Snapshot(self.verifier.clone()))
            .build()
            .await
            .map_err(|_| Error::InvalidConfiguration)
    }

    pub async fn login(&self, http: &Http) -> Result<Login, Error> {
        let started = self
            .code_grant(http.clone())
            .await?
            .start(StartInput::builder().scope(vec!["openid".into()]).build())
            .await
            .map_err(|_| Error::Unavailable)?;
        if started.pending_state.nonce.is_none() || started.pending_state.pkce_verifier.is_none() {
            return Err(Error::Unavailable);
        }
        Ok(Login {
            location: started.authorization_url.to_string(),
            state: started.pending_state.state.clone(),
            pending: started.pending_state,
        })
    }

    pub async fn exchange_code(
        &self,
        http: &Http,
        code: &str,
        state: &str,
        issuer: Option<&str>,
        pending: &PendingState,
    ) -> Result<Tokens, Error> {
        let nonce = pending.nonce.as_deref().ok_or(Error::Unauthenticated)?;
        if pending.redirect_uri != self.redirect_uri || pending.pkce_verifier.is_none() {
            return Err(Error::Unauthenticated);
        }
        let completed = self
            .code_grant(ExchangeHttp::new(http.clone()))
            .await?
            .complete(
                pending,
                CompleteInput::builder()
                    .code(code)
                    .state(state)
                    .maybe_iss(issuer.map(str::to_owned))
                    .build(),
            )
            .await
            .map_err(|_| Error::Unauthenticated)?;
        // Completion performs OIDC validation. The same mature validator also
        // enforces this client's stricter zero-leeway and header policy.
        self.validate_tokens(completed.token_response, nonce, false)
            .await
    }

    pub async fn exchange_refresh(
        &self,
        http: &Http,
        refresh: String,
        nonce: &str,
    ) -> Result<Tokens, RefreshFailure> {
        let refresh = Zeroizing::new(refresh);
        let grant = RefreshGrant::builder()
            .client_id(self.client_id.clone())
            .client_auth(self.client_auth.clone())
            .issuer(self.issuer.clone())
            .token_endpoint(self.token_endpoint.clone())
            .token_endpoint_auth_methods_supported(vec!["client_secret_basic".into()])
            .http_client(ExchangeHttp::new(http.clone()))
            .build();
        let tokens = grant
            .exchange(RefreshGrantParameters::refresh_token(RefreshToken::new(
                SecretString::new(refresh.as_str()),
                None,
            )))
            .await
            .map_err(classify_refresh_failure)?;
        self.validate_tokens(tokens, nonce, true)
            .await
            .map_err(|_| RefreshFailure::Unknown)
    }

    async fn validate_tokens(
        &self,
        token: TokenResponse,
        nonce: &str,
        refresh: bool,
    ) -> Result<Tokens, Error> {
        let access = token.access_token();
        if access.token_type() != "Bearer" || access.token().expose_secret().is_empty() {
            return Err(Error::Unauthenticated);
        }
        let refresh_token = token
            .refresh_token()
            .map(|token| token.token().expose_secret())
            .filter(|value| !value.is_empty())
            .ok_or(Error::Unauthenticated)?
            .to_owned();
        let identity = match token.id_token() {
            Some(id_token) => Some(
                self.verify_identity(id_token, access.token().expose_secret(), nonce, refresh)
                    .await?,
            ),
            None if refresh => None,
            None => return Err(Error::Unauthenticated),
        };
        Ok(Tokens {
            refresh_token,
            identity,
        })
    }

    async fn verify_identity(
        &self,
        token: &IdToken,
        access_token: &str,
        nonce: &str,
        refresh: bool,
    ) -> Result<VerifiedIdentity, Error> {
        let parsed = parse_compact_jws::<ExtraHeaders, IdTokenClaims>(token.token())
            .map_err(|_| Error::Unauthenticated)?;
        let header = &parsed.header;
        let kid = header.kid.as_deref().ok_or(Error::Unauthenticated)?;
        if header.alg != "RS256"
            || !header.crit.is_empty()
            || header.jwk.is_some()
            || header
                .extra_headers
                .as_ref()
                .is_some_and(|extra| extra.jku.is_some() || extra.x5u.is_some())
            || !self.key_ids.contains(kid)
        {
            return Err(Error::Unauthenticated);
        }
        // Only nonce presence is inspected before verification. No parsed claim
        // establishes identity. Core 12.2 permits omission on refresh only.
        let expected_nonce = if refresh && parsed.claims.claims.nonce.is_none() {
            None
        } else {
            Some(nonce)
        };
        let verified = IdTokenValidator::builder()
            .verifier(self.verifier.clone())
            .issuer(self.issuer.clone())
            .audience(self.client_id.clone())
            .allowed_algorithms(HashSet::from(["RS256".into()]))
            .clock_leeway(Duration::ZERO)
            .build()
            .validate(token, expected_nonce)
            .await
            .map_err(|_| Error::Unauthenticated)?;
        let current = now()?;
        let subject = verified.sub.ok_or(Error::Unauthenticated)?;
        let issued = unix_seconds(verified.iat.ok_or(Error::Unauthenticated)?)?;
        let expires = unix_seconds(verified.exp.ok_or(Error::Unauthenticated)?)?;
        let auth_time = verified
            .claims
            .auth_time
            .map(i64::try_from)
            .transpose()
            .map_err(|_| Error::Unauthenticated)?;
        if verified.iss.as_deref() != Some(self.issuer.as_str())
            || subject.is_empty()
            || subject.len() > 255
            || !subject.is_ascii()
            || issued > current + 30
            || issued >= expires
            || expires <= current
            || auth_time.is_some_and(|time| time > current + 30)
            || verified
                .claims
                .azp
                .as_ref()
                .is_some_and(|party| party != &self.client_id)
        {
            return Err(Error::Unauthenticated);
        }
        if let Some(hash) = verified.claims.extra.get("at_hash") {
            // OIDC Core 3.1.3.8, pinned RS256 profile. The claim has already
            // passed the mature library's signature and ID-token validation.
            let expected = URL_SAFE_NO_PAD
                .decode(hash.as_str().ok_or(Error::Unauthenticated)?)
                .map_err(|_| Error::Unauthenticated)?;
            let digest = Sha256::digest(access_token.as_bytes());
            if !bool::from(expected.as_slice().ct_eq(&digest[..16])) {
                return Err(Error::Unauthenticated);
            }
        }
        Ok(VerifiedIdentity {
            issuer: self.issuer.clone(),
            subject,
            auth_time,
        })
    }
}

fn unix_seconds(time: SystemTime) -> Result<i64, Error> {
    i64::try_from(
        time.duration_since(UNIX_EPOCH)
            .map_err(|_| Error::Unauthenticated)?
            .as_secs(),
    )
    .map_err(|_| Error::Unauthenticated)
}

#[derive(Clone, Deserialize)]
struct ExtraHeaders {
    jku: Option<serde_json::Value>,
    x5u: Option<serde_json::Value>,
}

/// An exchange has at most one actual network send. Huskarl's optional DPoP
/// nonce retry cannot resend a rotating credential in this no-DPoP profile.
struct ExchangeHttp<T> {
    inner: T,
    sent: AtomicBool,
}

impl<T> ExchangeHttp<T> {
    fn new(inner: T) -> Self {
        Self {
            inner,
            sent: AtomicBool::new(false),
        }
    }
}

impl<T: HttpClient> HttpClient for ExchangeHttp<T> {
    fn execute(
        &self,
        request: http::Request<Bytes>,
        idempotency: Idempotency,
    ) -> MaybeSendBoxFuture<'_, Result<HttpResponse, ProviderError>> {
        if self.sent.swap(true, Ordering::AcqRel) {
            return Box::pin(async { Err(ProviderError::new(RetryAdvice::No, HttpFailure)) });
        }
        self.inner.execute(request, idempotency)
    }
}

#[derive(Clone)]
struct Http {
    client: reqwest::Client,
    origin: String,
    permits: Arc<Semaphore>,
}

#[derive(Debug, thiserror::Error)]
#[error("identity provider request failed")]
struct HttpFailure;

impl HttpClient for Http {
    fn execute(
        &self,
        request: http::Request<Bytes>,
        _idempotency: Idempotency,
    ) -> MaybeSendBoxFuture<'_, Result<HttpResponse, ProviderError>> {
        Box::pin(async move {
            self.request(request)
                .await
                .map_err(|error| ProviderError::new(RetryAdvice::No, error))
        })
    }
}

impl Http {
    pub fn new(config: &Config) -> Result<Self, Error> {
        let mut roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        if let Some(pem) = &config.root_certificate_pem {
            for certificate in CertificateDer::pem_slice_iter(pem) {
                roots
                    .add(certificate.map_err(|_| Error::InvalidConfiguration)?)
                    .map_err(|_| Error::InvalidConfiguration)?;
            }
        }
        // Select ring on this client; no process-global provider installation.
        // Rustls deprecates ring for its lack of post-quantum algorithms. This
        // explicit profile follows the repository's existing ring-backed TLS.
        #[allow(deprecated)]
        let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::InvalidConfiguration)?
        .with_root_certificates(roots)
        .with_no_client_auth();
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .pool_max_idle_per_host(4)
            .build()
            .map_err(|_| Error::InvalidConfiguration)?;
        Ok(Self {
            client,
            origin: config.issuer.origin().ascii_serialization(),
            permits: Arc::new(Semaphore::new(16)),
        })
    }

    async fn request(&self, request: http::Request<Bytes>) -> Result<HttpResponse, HttpFailure> {
        let _permit = self.permits.try_acquire().map_err(|_| HttpFailure)?;
        let url = Url::parse(&request.uri().to_string()).map_err(|_| HttpFailure)?;
        if !allowed_endpoint(&url, &self.origin) || request.body().len() > 64 * 1024 {
            return Err(HttpFailure);
        }
        let response = self
            .client
            .request(request.method().clone(), url)
            .headers(request.headers().clone())
            .body(request.body().clone())
            .send()
            .await
            .map_err(|_| HttpFailure)?;
        if response
            .content_length()
            .is_some_and(|length| length > 64 * 1024)
        {
            return Err(HttpFailure);
        }
        let status = response.status();
        let headers = response.headers().clone();
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| HttpFailure)?;
            if chunk.len() > 64 * 1024 - body.len() {
                return Err(HttpFailure);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse {
            status,
            headers,
            body: body.into(),
        })
    }

    async fn json(&self, url: &Url) -> Result<serde_json::Value, Error> {
        let request = http::Request::builder()
            .uri(url.as_str())
            .header("accept", "application/json")
            .body(Bytes::new())
            .map_err(|_| Error::InvalidConfiguration)?;
        let response = self
            .request(request)
            .await
            .map_err(|_| Error::Unavailable)?;
        if !response.status.is_success() {
            return Err(Error::Unavailable);
        }
        serde_json::from_slice(&response.body).map_err(|_| Error::Unavailable)
    }
}

fn allowed_endpoint(url: &Url, origin: &str) -> bool {
    url.scheme() == "https"
        && url.origin().ascii_serialization() == origin
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

struct Discovery {
    metadata: AuthorizationServerMetadata,
    verifier: Arc<dyn JwsVerifier>,
    key_ids: HashSet<String>,
}

async fn metadata(config: &Config, http: &Http) -> Result<Discovery, Error> {
    let mut discovery = config.issuer.clone();
    discovery
        .path_segments_mut()
        .map_err(|_| Error::InvalidConfiguration)?
        .pop_if_empty()
        .extend([".well-known", "openid-configuration"]);
    let value = http.json(&discovery).await?;
    if value.get("issuer").and_then(serde_json::Value::as_str) != Some(config.issuer.as_str()) {
        return Err(Error::InvalidConfiguration);
    }
    let metadata: AuthorizationServerMetadata =
        serde_json::from_value(value).map_err(|_| Error::InvalidConfiguration)?;
    if !metadata
        .response_types_supported
        .iter()
        .any(|value| value == "code")
        || !metadata
            .id_token_signing_alg_values_supported
            .as_ref()
            .is_some_and(|algs| algs.iter().any(|alg| alg == "RS256"))
        || !metadata
            .code_challenge_methods_supported
            .iter()
            .any(|method| method == "S256")
        || !metadata
            .token_endpoint_auth_methods_supported
            .iter()
            .any(|method| method == "client_secret_basic")
        || metadata.require_pushed_authorization_requests
    {
        return Err(Error::InvalidConfiguration);
    }
    let authorization = metadata
        .authorization_endpoint
        .as_ref()
        .ok_or(Error::InvalidConfiguration)?;
    let jwks_uri = metadata
        .jwks_uri
        .as_ref()
        .ok_or(Error::InvalidConfiguration)?;
    for endpoint in [authorization, &metadata.token_endpoint, jwks_uri] {
        let url = Url::parse(&endpoint.to_string()).map_err(|_| Error::InvalidConfiguration)?;
        if !allowed_endpoint(&url, &http.origin) {
            return Err(Error::InvalidConfiguration);
        }
    }
    let jwks = http
        .json(&Url::parse(&jwks_uri.to_string()).map_err(|_| Error::InvalidConfiguration)?)
        .await?;
    let keys = jwks
        .get("keys")
        .and_then(serde_json::Value::as_array)
        .ok_or(Error::InvalidConfiguration)?;
    if keys.len() > 32 {
        return Err(Error::InvalidConfiguration);
    }
    let mut key_ids = HashSet::new();
    let mut verifiers = Vec::new();
    for value in keys {
        // Inspect the original key object so ignored private parameters cannot
        // disappear during conversion to the library's public-key type.
        if ["d", "p", "q", "dp", "dq", "qi", "oth"]
            .iter()
            .any(|field| value.get(field).is_some())
        {
            continue;
        }
        let key: PublicJwk =
            serde_json::from_value(value.clone()).map_err(|_| Error::InvalidConfiguration)?;
        if key.key_use != Some(KeyUse::Sign)
            || key.algorithm.as_deref() != Some("RS256")
            || key
                .key_operations
                .as_ref()
                .is_some_and(|ops| ops != &[KeyOperation::Verify])
            || key.has_private_parameters
            || !matches!(&key.key, PublicKey::Rsa(_))
        {
            continue;
        }
        let kid = key
            .kid
            .as_ref()
            .filter(|kid| !kid.is_empty() && kid.len() <= 128)
            .ok_or(Error::InvalidConfiguration)?;
        if !key_ids.insert(kid.clone()) {
            return Err(Error::InvalidConfiguration);
        }
        // The native verifier checks RSA key validity and the 2048..8192-bit
        // bound. Invalid selected signing keys are configuration failures.
        verifiers.push(
            NativeVerifierPlatform
                .create_verifier_from_jwk(key)
                .await
                .map_err(|_| Error::InvalidConfiguration)?,
        );
    }
    if verifiers.is_empty() {
        return Err(Error::InvalidConfiguration);
    }
    Ok(Discovery {
        metadata,
        verifier: Arc::new(MultiKeyVerifier::new(verifiers)),
        key_ids,
    })
}

async fn check(config: &Config, http: &Http) -> Result<(), Error> {
    metadata(config, http).await?;
    Ok(())
}

async fn discover(config: &Config, secret: String, http: &Http) -> Result<Client, Error> {
    let secret = Zeroizing::new(secret);
    if secret.is_empty() || secret.len() > 4096 {
        return Err(Error::InvalidConfiguration);
    }
    let discovery = metadata(config, http).await?;
    Ok(Client {
        client_id: config.client_id.clone(),
        client_auth: ClientSecret::builder()
            .client_secret(ProvidedSecret::new(SecretString::new(secret.as_str())))
            .prefer_basic_auth(true)
            .build(),
        issuer: config.issuer.as_str().into(),
        redirect_uri: config.redirect_uri.as_str().into(),
        authorization_endpoint: discovery
            .metadata
            .authorization_endpoint
            .ok_or(Error::InvalidConfiguration)?,
        token_endpoint: discovery.metadata.token_endpoint,
        response_issuer_required: discovery
            .metadata
            .authorization_response_iss_parameter_supported,
        verifier: discovery.verifier,
        key_ids: discovery.key_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use huskarl::core::jwt::Jwt;
    use huskarl::core::{crypto::signer::JwsSignerSelector, http::FailedResponse, OAuthError};
    use huskarl_crypto_native::asymmetric::signer::{GenerateAlgorithm, PrivateKey};
    use serde_json::{json, Value};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn refresh_only_invalid_grant_confirms_rejection() {
        let response = |status, code: &str| {
            classify_refresh_failure(
                FailedResponse::new(status, &http::HeaderMap::new())
                    .unwrap()
                    .into_error(Some(OAuthError::new(code)), HttpFailure),
            )
        };
        assert!(matches!(
            response(http::StatusCode::BAD_REQUEST, "invalid_grant"),
            RefreshFailure::Rejected
        ));
        for code in [
            "invalid_client",
            "invalid_request",
            "invalid_scope",
            "unauthorized_client",
            "unsupported_grant_type",
            "temporarily_unavailable",
            "server_error",
            "use_dpop_nonce",
        ] {
            assert!(matches!(
                response(http::StatusCode::BAD_REQUEST, code),
                RefreshFailure::Unknown
            ));
        }
        for status in [
            http::StatusCode::TOO_MANY_REQUESTS,
            http::StatusCode::INTERNAL_SERVER_ERROR,
            http::StatusCode::SERVICE_UNAVAILABLE,
        ] {
            assert!(matches!(
                response(status, "invalid_grant"),
                RefreshFailure::Unknown
            ));
        }
        assert!(matches!(
            classify_refresh_failure(ProviderError::new(RetryAdvice::No, HttpFailure)),
            RefreshFailure::Unknown
        ));
    }

    struct NonceResponse(AtomicUsize);

    impl HttpClient for NonceResponse {
        fn execute(
            &self,
            _request: http::Request<Bytes>,
            _idempotency: Idempotency,
        ) -> MaybeSendBoxFuture<'_, Result<HttpResponse, ProviderError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(HttpResponse {
                    status: http::StatusCode::BAD_REQUEST,
                    headers: http::HeaderMap::from_iter([(
                        http::header::CONTENT_TYPE,
                        http::HeaderValue::from_static("application/json"),
                    )]),
                    body: Bytes::from_static(br#"{"error":"use_dpop_nonce"}"#),
                })
            })
        }
    }

    #[tokio::test]
    async fn refresh_library_nonce_retry_never_resends_credential() {
        let upstream = Arc::new(NonceResponse(AtomicUsize::new(0)));
        let grant = RefreshGrant::builder()
            .token_endpoint("https://issuer.example/token".parse().unwrap())
            .http_client(ExchangeHttp::new(upstream.clone()))
            .build();
        let result = grant
            .exchange(RefreshGrantParameters::refresh_token(RefreshToken::new(
                SecretString::new("isolated-test-credential"),
                None,
            )))
            .await;
        assert!(matches!(
            result.map_err(classify_refresh_failure),
            Err(RefreshFailure::Unknown)
        ));
        assert_eq!(upstream.0.load(Ordering::SeqCst), 1);
    }

    async fn signed_fixture(key: &PrivateKey, jwt: &Jwt<'_, Value, Value>) -> IdToken {
        let signer = key.select_signer().await;
        IdToken::from(
            jwt.to_jws_compact(signer.as_ref())
                .await
                .unwrap()
                .expose_secret(),
        )
    }

    #[tokio::test]
    async fn signed_id_tokens_keep_the_pinned_identity_policy() {
        // Ephemeral test key and tokens, produced by the same mature native
        // library's signer. No production fixture key or provider is involved.
        let key = PrivateKey::generate(
            GenerateAlgorithm::Rs256 {
                modulus_length: 2048,
            },
            Some("fixture-key".into()),
        )
        .unwrap();
        let verifier = NativeVerifierPlatform
            .create_verifier_from_jwk(key.as_private_jwk().public_jwk())
            .await
            .unwrap();
        let client = Client {
            client_id: "fixture-client".into(),
            client_auth: ClientSecret::new(ProvidedSecret::new(SecretString::new(
                "fixture-secret",
            ))),
            issuer: "https://issuer.example".into(),
            redirect_uri: "https://app.example/auth/callback".into(),
            authorization_endpoint: "https://issuer.example/auth".parse().unwrap(),
            token_endpoint: "https://issuer.example/token".parse().unwrap(),
            response_issuer_required: true,
            verifier,
            key_ids: HashSet::from(["fixture-key".into()]),
        };
        let current = SystemTime::now();
        let jwt = Jwt::builder()
            .iss("https://issuer.example")
            .sub("fixture-subject")
            .audience("fixture-client")
            .iat(current - Duration::from_secs(1))
            .exp(current + Duration::from_secs(60))
            .extra_headers(json!({}))
            .claims(json!({"nonce":"fixture-nonce", "azp":"fixture-client"}))
            .build();
        let token = signed_fixture(&key, &jwt).await;
        let identity = client
            .verify_identity(&token, "fixture-access", "fixture-nonce", false)
            .await
            .unwrap();
        assert_eq!(identity.subject, "fixture-subject");
        assert_eq!(identity.issuer, "https://issuer.example");

        let mut invalid = Vec::new();
        let mut different = jwt.clone();
        different.iss = Some("https://issuer.example/".into());
        invalid.push(different);
        let mut different = jwt.clone();
        different.aud = vec!["other-client".into()];
        invalid.push(different);
        let mut different = jwt.clone();
        different.aud.push("untrusted-client".into());
        invalid.push(different);
        let mut different = jwt.clone();
        different.exp = Some(current - Duration::from_secs(1));
        invalid.push(different);
        let mut different = jwt.clone();
        different.nbf = Some(current + Duration::from_secs(30));
        invalid.push(different);
        let mut different = jwt.clone();
        different.iat = Some(current + Duration::from_secs(90));
        invalid.push(different);
        let mut different = jwt.clone();
        different.sub = Some("s".repeat(256).into());
        invalid.push(different);
        let mut different = jwt.clone();
        different.typ = "at+jwt".into();
        invalid.push(different);
        for (claim, value) in [
            ("nonce", json!("different-nonce")),
            ("azp", json!("other-client")),
            ("auth_time", json!(unix_seconds(current).unwrap() + 90)),
            ("at_hash", json!(URL_SAFE_NO_PAD.encode([0u8; 16]))),
        ] {
            let mut different = jwt.clone();
            different.claims[claim] = value;
            invalid.push(different);
        }
        let mut different = jwt.clone();
        different.extra_headers = Some(json!({"jku":"https://other.invalid/jwks"}));
        invalid.push(different);
        let mut different = jwt.clone();
        different.extra_headers = Some(json!({"crit":["unknown-extension"]}));
        invalid.push(different);
        let mut different = jwt.clone();
        different.jwk = Some(key.as_private_jwk().public_jwk());
        invalid.push(different);
        for (index, invalid) in invalid.iter().enumerate() {
            let token = signed_fixture(&key, invalid).await;
            assert!(
                client
                    .verify_identity(&token, "fixture-access", "fixture-nonce", false)
                    .await
                    .is_err(),
                "negative case {index}"
            );
        }

        let mut no_nonce = jwt.clone();
        no_nonce.claims.as_object_mut().unwrap().remove("nonce");
        let token = signed_fixture(&key, &no_nonce).await;
        assert!(client
            .verify_identity(&token, "fixture-access", "fixture-nonce", false)
            .await
            .is_err());
        assert!(client
            .verify_identity(&token, "fixture-access", "fixture-nonce", true)
            .await
            .is_ok());
        let token = signed_fixture(&key, &jwt).await;
        assert!(client
            .verify_identity(&token, "fixture-access", "wrong-nonce", true)
            .await
            .is_err());
        let mut missing_key = client.clone();
        missing_key.key_ids.clear();
        assert!(missing_key
            .verify_identity(&token, "fixture-access", "fixture-nonce", false)
            .await
            .is_err());
        let other_algorithm =
            PrivateKey::generate(GenerateAlgorithm::EdDsa, Some("fixture-key".into())).unwrap();
        let token = signed_fixture(&other_algorithm, &jwt).await;
        assert!(client
            .verify_identity(&token, "fixture-access", "fixture-nonce", false)
            .await
            .is_err());
    }

    #[test]
    fn configuration_is_offline_exact_https_and_accepts_application_callback_paths() {
        assert!(Config::new(
            "https://issuer.example/realm",
            "client",
            "https://app.example/login/callback"
        )
        .is_ok());
        for value in [
            "http://issuer.example",
            "https://user:secret@issuer.example",
            "https://issuer.example/#fragment",
            "https://issuer.example/?query",
        ] {
            assert!(Config::new(value, "client", "https://app.example/callback").is_err());
            assert!(Config::new("https://issuer.example", "client", value).is_err());
        }
        for id in [String::new(), "x".repeat(129), "client\n".into()] {
            assert!(
                Config::new("https://issuer.example", id, "https://app.example/callback").is_err()
            );
        }
        assert!(Config::new(
            "https://issuer.example",
            "client",
            "https://app.example/callback"
        )
        .unwrap()
        .with_root_certificate_pem(Vec::new())
        .is_err());
    }

    #[test]
    fn provider_destinations_cannot_escape_pinned_origin() {
        let origin = "https://issuer.example";
        assert!(allowed_endpoint(
            &Url::parse("https://issuer.example/realms/e1").unwrap(),
            origin
        ));
        for url in [
            "http://issuer.example/",
            "https://other.example/",
            "https://user@issuer.example/",
            "https://issuer.example/#fragment",
        ] {
            assert!(!allowed_endpoint(&Url::parse(url).unwrap(), origin));
        }
    }
}
