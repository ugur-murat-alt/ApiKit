//! Keycloak's confidential-client, authorization-code, RS256/S256 profile.
//!
//! OAuth2 owns code/refresh request encoding, secret types and random PKCE/state.
//! OpenID owns signed claims verification through biscuit/ring's RSA verifier
//! (RSA PKCS#1 SHA-256, 2048..8192-bit keys). No JWT signature implementation or
//! provider-selected algorithm fallback lives here. Its unbounded HTTP helpers
//! are deliberately unused: every request uses the bounded transport below.
use crate::{now, Config, Error};
use futures_util::StreamExt;
use oauth2::{
    basic::{
        BasicErrorResponse, BasicErrorResponseType, BasicRevocationErrorResponse,
        BasicTokenIntrospectionResponse, BasicTokenType,
    },
    AsyncHttpClient, AuthUrl, AuthorizationCode, ClientId, ClientSecret, CsrfToken, EndpointNotSet,
    EndpointSet, ExtraTokenFields, HttpRequest, HttpResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, RefreshToken, RequestTokenError, Scope, StandardRevocableToken,
    StandardTokenResponse, TokenResponse, TokenUrl,
};
use openid::{
    biscuit::{
        jwa::{Algorithm, SignatureAlgorithm},
        jwk::{AlgorithmParameters, JWKSet, KeyOperations, PublicKeyUse},
    },
    Claims, Empty, IdToken, StandardClaims,
};
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{fmt, future::Future, pin::Pin, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;
use url::Url;

type OAuthClient<A = EndpointNotSet, T = EndpointNotSet> = oauth2::Client<
    BasicErrorResponse,
    StandardTokenResponse<IdTokenFields, BasicTokenType>,
    BasicTokenIntrospectionResponse,
    StandardRevocableToken,
    BasicRevocationErrorResponse,
    A,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    T,
>;
type Token = StandardTokenResponse<IdTokenFields, BasicTokenType>;

#[derive(Clone, Deserialize, Serialize)]
struct IdTokenFields {
    id_token: Option<String>,
}

impl fmt::Debug for IdTokenFields {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IdTokenFields").finish_non_exhaustive()
    }
}
impl ExtraTokenFields for IdTokenFields {}

#[derive(Deserialize, Serialize)]
struct ExactClaims {
    iss: String,
    nbf: Option<i64>,
}
impl openid::CompactJson for ExactClaims {}

#[derive(Clone)]
pub(crate) struct Client {
    oauth: OAuthClient<EndpointSet, EndpointSet>,
    verifier: openid::DiscoveredClient,
    issuer: String,
}

pub(crate) struct Login {
    pub location: String,
    pub state: String,
    pub nonce: String,
    pub verifier: String,
}

pub(crate) struct VerifiedIdentity {
    pub issuer: String,
    pub subject: String,
    pub auth_time: Option<i64>,
}

pub(crate) struct Tokens {
    pub refresh_token: String,
    pub identity: Option<VerifiedIdentity>,
}

pub(crate) enum RefreshFailure {
    Rejected,
    Unknown,
}

fn classify_refresh_failure(
    error: RequestTokenError<HttpFailure, BasicErrorResponse>,
) -> RefreshFailure {
    match error {
        RequestTokenError::ServerResponse(response)
            if response.error() == &BasicErrorResponseType::InvalidGrant =>
        {
            RefreshFailure::Rejected
        }
        // A transient/provider configuration error does not prove that the
        // refresh grant was revoked or reused, nor that rotation did not occur.
        _ => RefreshFailure::Unknown,
    }
}

impl Client {
    pub fn login(&self) -> Login {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let nonce = CsrfToken::new_random();
        let (url, state) = self
            .oauth
            .authorize_url(CsrfToken::new_random)
            .add_scope(Scope::new("openid".into()))
            .add_extra_param("nonce", nonce.secret().clone())
            .set_pkce_challenge(challenge)
            .url();
        Login {
            location: url.into(),
            state: state.secret().clone(),
            nonce: nonce.secret().clone(),
            verifier: verifier.secret().clone(),
        }
    }

    pub async fn exchange_code(
        &self,
        http: &Http,
        code: &str,
        verifier: String,
        nonce: &str,
    ) -> Result<Tokens, Error> {
        let token = self
            .oauth
            .exchange_code(AuthorizationCode::new(code.into()))
            .set_pkce_verifier(PkceCodeVerifier::new(verifier))
            .request_async(http)
            .await
            .map_err(|_| Error::Unauthenticated)?;
        self.validate_tokens(token, nonce, false)
    }

    pub async fn exchange_refresh(
        &self,
        http: &Http,
        refresh: String,
        nonce: &str,
    ) -> Result<Tokens, RefreshFailure> {
        let token = self
            .oauth
            .exchange_refresh_token(&RefreshToken::new(refresh))
            .request_async(http)
            .await
            .map_err(classify_refresh_failure)?;
        self.validate_tokens(token, nonce, true)
            .map_err(|_| RefreshFailure::Unknown)
    }

    fn validate_tokens(&self, token: Token, nonce: &str, refresh: bool) -> Result<Tokens, Error> {
        if token.token_type() != &BasicTokenType::Bearer || token.access_token().secret().is_empty()
        {
            return Err(Error::Unauthenticated);
        }
        let refresh_token = token
            .refresh_token()
            .filter(|value| !value.secret().is_empty())
            .ok_or(Error::Unauthenticated)?
            .secret()
            .clone();
        let identity = match token.extra_fields().id_token.as_deref() {
            Some(raw) => {
                Some(self.verify_identity(raw, token.access_token().secret(), nonce, refresh)?)
            }
            None if refresh => None,
            None => return Err(Error::Unauthenticated),
        };
        Ok(Tokens {
            refresh_token,
            identity,
        })
    }

    fn verify_identity(
        &self,
        raw: &str,
        access_token: &str,
        nonce: &str,
        refresh: bool,
    ) -> Result<VerifiedIdentity, Error> {
        let mut token: IdToken<StandardClaims> = IdToken::new_encoded(raw);
        let header = token
            .unverified_header()
            .map_err(|_| Error::Unauthenticated)?;
        let kid = header
            .registered
            .key_id
            .as_deref()
            .ok_or(Error::Unauthenticated)?;
        if header.registered.algorithm != SignatureAlgorithm::RS256
            || header.registered.critical.is_some()
            || header.registered.web_key_url.is_some()
            || header.registered.web_key.is_some()
            || header.registered.x509_url.is_some()
            || !self
                .verifier
                .jwks
                .as_ref()
                .is_some_and(|keys| keys.find(kid).is_some())
        {
            return Err(Error::Unauthenticated);
        }
        self.verifier
            .decode_token(&mut token)
            .map_err(|_| Error::Unauthenticated)?;
        let claims = token.payload().map_err(|_| Error::Unauthenticated)?;
        // Core 12.2 permits omitted nonce on refresh only. A supplied value
        // still goes through the library's normal nonce verification.
        let nonce = if refresh && claims.nonce().is_none() {
            None
        } else {
            Some(nonce)
        };
        self.verifier
            .validate_token(&token, nonce, None)
            .map_err(|_| Error::Unauthenticated)?;
        // The library stores iss as Url. Check the exact signed string as well,
        // so URL normalization cannot make a different issuer string match.
        let raw_claims: ExactClaims = IdToken::new_encoded(raw)
            .unverified_payload()
            .map_err(|_| Error::Unauthenticated)?;
        let current = now()?;
        if raw_claims.iss != self.issuer
            || claims.sub().is_empty()
            || claims.sub().len() > 255
            || !claims.sub().is_ascii()
            || claims.iat() > current + 30
            || claims.iat() >= claims.exp()
            || claims.auth_time().is_some_and(|time| time > current + 30)
            || raw_claims.nbf.is_some_and(|time| time > current)
        {
            return Err(Error::Unauthenticated);
        }
        if claims.at_hash().is_some() {
            // OIDC Core 3.1.3.8 for the pinned RS256 profile. Parsing comes from
            // OpenID; SHA-256 comes from RustCrypto, with a constant-time compare.
            let expected = claims.at_hash_to_vec().ok_or(Error::Unauthenticated)?;
            let digest = Sha256::digest(access_token.as_bytes());
            if !bool::from(expected.as_slice().ct_eq(&digest[..16])) {
                return Err(Error::Unauthenticated);
            }
        }
        Ok(VerifiedIdentity {
            issuer: self.issuer.clone(),
            subject: claims.sub().into(),
            auth_time: claims.auth_time(),
        })
    }
}

#[derive(Clone)]
pub(crate) struct Http {
    client: reqwest::Client,
    origin: String,
    permits: Arc<Semaphore>,
}

#[derive(Debug, thiserror::Error)]
#[error("identity provider request failed")]
pub(crate) struct HttpFailure;

impl<'c> AsyncHttpClient<'c> for Http {
    type Error = HttpFailure;
    type Future = Pin<Box<dyn Future<Output = Result<HttpResponse, HttpFailure>> + Send + 'c>>;

    fn call(&'c self, request: HttpRequest) -> Self::Future {
        Box::pin(self.request(request))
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
        // Preconfigured TLS retains our ALPN list. This adapter enables HTTP/1.1
        // only; advertise it explicitly to the trusted provider/proxy.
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

    async fn request(&self, request: HttpRequest) -> Result<HttpResponse, HttpFailure> {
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
        let mut result = HttpResponse::new(body);
        *result.status_mut() = status;
        *result.headers_mut() = headers;
        Ok(result)
    }

    async fn json(&self, url: &Url) -> Result<serde_json::Value, Error> {
        let request = http::Request::builder()
            .uri(url.as_str())
            .header("accept", "application/json")
            .body(Vec::new())
            .map_err(|_| Error::InvalidConfiguration)?;
        let response = self
            .request(request)
            .await
            .map_err(|_| Error::Unavailable)?;
        if !response.status().is_success() {
            return Err(Error::Unavailable);
        }
        serde_json::from_slice(response.body()).map_err(|_| Error::Unavailable)
    }
}

fn allowed_endpoint(url: &Url, origin: &str) -> bool {
    url.scheme() == "https"
        && url.origin().ascii_serialization() == origin
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

async fn metadata(config: &Config, http: &Http) -> Result<(openid::Config, JWKSet<Empty>), Error> {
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
    let metadata: openid::Config =
        serde_json::from_value(value).map_err(|_| Error::InvalidConfiguration)?;
    if !metadata
        .response_types_supported
        .iter()
        .any(|value| value == "code")
        || !metadata
            .id_token_signing_alg_values_supported
            .iter()
            .any(|value| value == "RS256")
        || !metadata
            .code_challenge_methods_supported
            .as_ref()
            .is_some_and(|methods| methods.iter().any(|method| method == "S256"))
        || metadata
            .token_endpoint_auth_methods_supported
            .as_ref()
            .is_some_and(|methods| !methods.iter().any(|method| method == "client_secret_basic"))
    {
        return Err(Error::InvalidConfiguration);
    }
    for endpoint in [
        &metadata.authorization_endpoint,
        &metadata.token_endpoint,
        &metadata.jwks_uri,
    ] {
        if !allowed_endpoint(endpoint, &http.origin) {
            return Err(Error::InvalidConfiguration);
        }
    }
    let mut keys: JWKSet<Empty> = serde_json::from_value(http.json(&metadata.jwks_uri).await?)
        .map_err(|_| Error::InvalidConfiguration)?;
    if keys.keys.len() > 32 {
        return Err(Error::InvalidConfiguration);
    }
    keys.keys.retain(|key| {
        key.common.public_key_use == Some(PublicKeyUse::Signature)
            && key.common.algorithm == Some(Algorithm::Signature(SignatureAlgorithm::RS256))
            && key
                .common
                .key_id
                .as_ref()
                .is_some_and(|kid| !kid.is_empty() && kid.len() <= 128)
            && key
                .common
                .key_operations
                .as_ref()
                .is_none_or(|ops| ops == &[KeyOperations::Verify])
            && matches!(&key.algorithm, AlgorithmParameters::RSA(params)
                if params.d.is_none() && params.p.is_none() && params.q.is_none()
                    && params.dp.is_none() && params.dq.is_none() && params.qi.is_none()
                    && params.other_primes_info.is_none()
                    && (2048..=8192).contains(&params.n.bits()))
    });
    let mut ids = std::collections::HashSet::new();
    if keys.keys.is_empty()
        || keys
            .keys
            .iter()
            .any(|key| !ids.insert(key.common.key_id.clone()))
    {
        return Err(Error::InvalidConfiguration);
    }
    Ok((metadata, keys))
}

pub(crate) async fn check(config: &Config, http: &Http) -> Result<(), Error> {
    metadata(config, http).await?;
    Ok(())
}

pub(crate) async fn discover(
    config: &Config,
    secret: String,
    http: &Http,
) -> Result<Client, Error> {
    if secret.is_empty() || secret.len() > 4096 {
        return Err(Error::InvalidConfiguration);
    }
    let (metadata, keys) = metadata(config, http).await?;
    let oauth = OAuthClient::new(ClientId::new(config.client_id.clone()))
        .set_client_secret(ClientSecret::new(secret))
        .set_auth_uri(
            AuthUrl::new(metadata.authorization_endpoint.as_str().into())
                .map_err(|_| Error::InvalidConfiguration)?,
        )
        .set_token_uri(
            TokenUrl::new(metadata.token_endpoint.as_str().into())
                .map_err(|_| Error::InvalidConfiguration)?,
        )
        .set_redirect_uri(
            RedirectUrl::new(config.redirect_uri.as_str().into())
                .map_err(|_| Error::InvalidConfiguration)?,
        );
    let verifier = openid::Client::new(
        metadata.into(),
        config.client_id.clone(),
        None,
        Some(config.redirect_uri.as_str().into()),
        http.client.clone(),
        Some(keys),
    );
    Ok(Client {
        oauth,
        verifier,
        issuer: config.issuer.as_str().into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_only_invalid_grant_confirms_rejection() {
        let response = |error| {
            classify_refresh_failure(RequestTokenError::ServerResponse(BasicErrorResponse::new(
                error, None, None,
            )))
        };
        assert!(matches!(
            response(BasicErrorResponseType::InvalidGrant),
            RefreshFailure::Rejected
        ));
        for error in [
            BasicErrorResponseType::InvalidClient,
            BasicErrorResponseType::InvalidRequest,
            BasicErrorResponseType::InvalidScope,
            BasicErrorResponseType::UnauthorizedClient,
            BasicErrorResponseType::UnsupportedGrantType,
            BasicErrorResponseType::Extension("temporarily_unavailable".into()),
            BasicErrorResponseType::Extension("server_error".into()),
        ] {
            assert!(matches!(response(error), RefreshFailure::Unknown));
        }
        assert!(matches!(
            classify_refresh_failure(RequestTokenError::Request(HttpFailure)),
            RefreshFailure::Unknown
        ));
        assert!(matches!(
            classify_refresh_failure(RequestTokenError::Other("unexpected response".into())),
            RefreshFailure::Unknown
        ));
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
