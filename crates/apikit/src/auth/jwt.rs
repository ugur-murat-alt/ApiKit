//! Opt-in, asymmetric JWT access-token verification using `jsonwebtoken`.
//!
//! Keys are public JWKs, never HMAC secrets. The configured issuer, audience,
//! algorithm allowlist and explicit access-token discriminator are mandatory.
//! Identity claims are mapped only after successful signature verification.

use super::{
    bearer_token, AuthenticationError, AuthenticationMethod, Authenticator, IssuerId, Permission,
    PrincipalContext, PrincipalId, Role, SubjectId, TenantId,
};
use crate::{core::OperationContext, AppError, SecurityScheme};
use async_trait::async_trait;
use axum::http::HeaderMap;
use jsonwebtoken::{
    crypto::CryptoProvider, decode, decode_header, jwk::Jwk, Algorithm, DecodingKey,
    DecodingKeyKind, Validation,
};
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_JWKS_BYTES: usize = 256 * 1024;
const MAX_JWKS_KEYS: usize = 64;
const MAX_TOKEN_BYTES: usize = 16 * 1024;

/// Explicit allowlist; symmetric and unsigned tokens are unsupported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum JwtAlgorithm {
    Rs256,
    Rs384,
    Rs512,
    Ps256,
    Ps384,
    Ps512,
    Es256,
    Es384,
    EdDsa,
}

impl JwtAlgorithm {
    fn native(self) -> Algorithm {
        match self {
            Self::Rs256 => Algorithm::RS256,
            Self::Rs384 => Algorithm::RS384,
            Self::Rs512 => Algorithm::RS512,
            Self::Ps256 => Algorithm::PS256,
            Self::Ps384 => Algorithm::PS384,
            Self::Ps512 => Algorithm::PS512,
            Self::Es256 => Algorithm::ES256,
            Self::Es384 => Algorithm::ES384,
            Self::EdDsa => Algorithm::EdDSA,
        }
    }

    fn from_native(value: Algorithm) -> Option<Self> {
        match value {
            Algorithm::RS256 => Some(Self::Rs256),
            Algorithm::RS384 => Some(Self::Rs384),
            Algorithm::RS512 => Some(Self::Rs512),
            Algorithm::PS256 => Some(Self::Ps256),
            Algorithm::PS384 => Some(Self::Ps384),
            Algorithm::PS512 => Some(Self::Ps512),
            Algorithm::ES256 => Some(Self::Es256),
            Algorithm::ES384 => Some(Self::Es384),
            Algorithm::EdDSA => Some(Self::EdDsa),
            _ => None,
        }
    }

    fn fits_jwk(self, jwk: &Value) -> bool {
        match self {
            Self::Rs256 | Self::Rs384 | Self::Rs512 | Self::Ps256 | Self::Ps384 | Self::Ps512 => {
                jwk.get("kty").and_then(Value::as_str) == Some("RSA")
            }
            Self::Es256 | Self::Es384 => {
                jwk.get("kty").and_then(Value::as_str) == Some("EC")
                    && jwk.get("crv").and_then(Value::as_str)
                        == Some(if self == Self::Es256 {
                            "P-256"
                        } else {
                            "P-384"
                        })
            }
            Self::EdDsa => {
                jwk.get("kty").and_then(Value::as_str) == Some("OKP")
                    && jwk.get("crv").and_then(Value::as_str) == Some("Ed25519")
            }
        }
    }
}

#[derive(Clone)]
enum AccessTokenDiscriminator {
    /// RFC 9068 token type; this is not a claim of full RFC 9068 conformance.
    AtJwt,
    Claim {
        name: String,
        value: String,
    },
}

/// Trusted verification settings. No setting disables signature, issuer,
/// audience or expiration checks. Clock leeway is deliberately zero.
#[derive(Clone)]
pub struct JwtConfig {
    issuer: IssuerId,
    audience: String,
    algorithms: BTreeSet<JwtAlgorithm>,
    tenant_claim: Option<String>,
    roles_claim: Option<String>,
    permissions_claim: Option<String>,
    discriminator: AccessTokenDiscriminator,
}

impl JwtConfig {
    pub fn new(
        issuer: impl Into<String>,
        audience: impl Into<String>,
        algorithms: impl IntoIterator<Item = JwtAlgorithm>,
    ) -> Result<Self, AuthenticationError> {
        let issuer =
            IssuerId::new(issuer).map_err(|_| AuthenticationError::InvalidConfiguration)?;
        let audience = audience.into();
        if !bounded_text(&audience, 2048) {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        let mut allowed = BTreeSet::new();
        for (index, algorithm) in algorithms.into_iter().enumerate() {
            if index >= 9 {
                return Err(AuthenticationError::InvalidConfiguration);
            }
            allowed.insert(algorithm);
        }
        if allowed.is_empty() {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        let config = Self {
            issuer,
            audience,
            algorithms: allowed,
            tenant_claim: None,
            roles_claim: None,
            permissions_claim: None,
            discriminator: AccessTokenDiscriminator::AtJwt,
        };
        config.check()?;
        Ok(config)
    }

    /// Map this exact, signed top-level string claim to the tenant identity.
    /// Missing mapped claims remain absent; tenant-required policies deny them.
    pub fn tenant_claim(mut self, name: impl Into<String>) -> Result<Self, AuthenticationError> {
        self.tenant_claim = Some(valid_claim_name(name.into())?);
        self.check()?;
        Ok(self)
    }

    /// Map this signed top-level array of strings to exact role claims.
    pub fn roles_claim(mut self, name: impl Into<String>) -> Result<Self, AuthenticationError> {
        self.roles_claim = Some(valid_claim_name(name.into())?);
        self.check()?;
        Ok(self)
    }

    /// Map this signed top-level array of strings to exact permission claims.
    /// OAuth `scope` strings are not silently reinterpreted as permissions.
    pub fn permissions_claim(
        mut self,
        name: impl Into<String>,
    ) -> Result<Self, AuthenticationError> {
        self.permissions_claim = Some(valid_claim_name(name.into())?);
        self.check()?;
        Ok(self)
    }

    /// For issuers without `typ: at+jwt`, require an explicit signed discriminator
    /// such as `token_use: access`. Never configure an ID-token discriminator.
    /// The audience must still identify this resource server, not a login client.
    pub fn access_token_claim(
        mut self,
        name: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<Self, AuthenticationError> {
        let name = valid_claim_name(name.into())?;
        let value = value.into();
        if !bounded_text(&value, 128) {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        self.discriminator = AccessTokenDiscriminator::Claim { name, value };
        self.check()?;
        Ok(self)
    }

    pub fn issuer(&self) -> &str {
        self.issuer.as_str()
    }

    pub(crate) fn check(&self) -> Result<(), AuthenticationError> {
        if CryptoProvider::try_get_default().is_none() {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        let names: Vec<&str> = [
            self.tenant_claim.as_deref(),
            self.roles_claim.as_deref(),
            self.permissions_claim.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let mut unique = BTreeSet::new();
        if names.into_iter().any(|name| !unique.insert(name)) {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        if let AccessTokenDiscriminator::Claim { name, .. } = &self.discriminator {
            if unique.contains(name.as_str()) {
                return Err(AuthenticationError::InvalidConfiguration);
            }
        }
        Ok(())
    }

    pub(crate) fn header(&self, token: &str) -> Result<TokenHeader, AuthenticationError> {
        if token.is_empty() || token.len() > MAX_TOKEN_BYTES {
            return Err(AuthenticationError::InvalidCredentials);
        }
        let header = decode_header(token).map_err(|_| AuthenticationError::InvalidCredentials)?;
        let algorithm = JwtAlgorithm::from_native(header.alg)
            .filter(|algorithm| self.algorithms.contains(algorithm))
            .ok_or(AuthenticationError::InvalidCredentials)?;
        let kid = header
            .kid
            .as_deref()
            .filter(|kid| bounded_text(kid, 128))
            .ok_or(AuthenticationError::InvalidCredentials)?
            .to_owned();
        // No token-directed key fetching, embedded keys, encryption, compression
        // or extensions whose semantics this verifier does not implement.
        if header.jku.is_some()
            || header.jwk.is_some()
            || header.x5u.is_some()
            || header.enc.is_some()
            || header.zip.is_some()
            || header.crit.as_ref().is_some_and(|crit| !crit.is_empty())
        {
            return Err(AuthenticationError::InvalidCredentials);
        }
        if matches!(self.discriminator, AccessTokenDiscriminator::AtJwt)
            && !header.typ.as_deref().is_some_and(|typ| {
                typ.eq_ignore_ascii_case("at+jwt") || typ.eq_ignore_ascii_case("application/at+jwt")
            })
        {
            return Err(AuthenticationError::InvalidCredentials);
        }
        Ok(TokenHeader { kid, algorithm })
    }

    pub(crate) fn verify(
        &self,
        token: &str,
        header: &TokenHeader,
        keys: &VerificationKeys,
        method: AuthenticationMethod,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let key = keys
            .keys
            .get(&header.kid)
            .filter(|key| key.algorithm == header.algorithm)
            .ok_or(AuthenticationError::InvalidCredentials)?;
        let mut validation = Validation::new(key.algorithm.native());
        validation.set_required_spec_claims(&["iss", "sub", "aud", "exp"]);
        validation.set_issuer(&[self.issuer.as_str()]);
        validation.set_audience(&[self.audience.as_str()]);
        validation.validate_nbf = true;
        validation.leeway = 0;
        let claims = decode::<Claims>(token, &key.key, &validation)
            .map_err(|_| AuthenticationError::InvalidCredentials)?
            .claims;
        // Typed decoding and these exact checks also reject claim type confusion.
        // nbf is optional, but when present it must be a non-null integer.
        let now = SystemTime::now();
        let expiration = UNIX_EPOCH
            .checked_add(Duration::from_secs(claims.exp))
            .filter(|expiration| now < *expiration)
            .ok_or(AuthenticationError::InvalidCredentials)?;
        let now_seconds = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| AuthenticationError::Unavailable)?
            .as_secs();
        if claims.iss != self.issuer.as_str()
            || !claims.aud.matches(&self.audience)
            || claims
                .nbf
                .is_some_and(|nbf| nbf > now_seconds || nbf >= claims.exp)
        {
            return Err(AuthenticationError::InvalidCredentials);
        }
        if let AccessTokenDiscriminator::Claim { name, value } = &self.discriminator {
            if claims.attributes.get(name).and_then(Value::as_str) != Some(value.as_str()) {
                return Err(AuthenticationError::InvalidCredentials);
            }
        }
        let subject =
            SubjectId::new(claims.sub).map_err(|_| AuthenticationError::InvalidCredentials)?;
        let tenant = self
            .tenant_claim
            .as_ref()
            .and_then(|name| claims.attributes.get(name))
            .map(|value| {
                TenantId::new(
                    value
                        .as_str()
                        .ok_or(AuthenticationError::InvalidCredentials)?,
                )
                .map_err(|_| AuthenticationError::InvalidCredentials)
            })
            .transpose()?;
        let roles = mapped_claims(&claims.attributes, self.roles_claim.as_deref())?
            .into_iter()
            .map(|value| Role::new(value).map_err(|_| AuthenticationError::InvalidCredentials))
            .collect::<Result<Vec<_>, _>>()?;
        let permissions = mapped_claims(&claims.attributes, self.permissions_claim.as_deref())?
            .into_iter()
            .map(|value| {
                Permission::new(value).map_err(|_| AuthenticationError::InvalidCredentials)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let principal = PrincipalContext::from_verified(
            PrincipalId::new(self.issuer.clone(), subject),
            tenant,
            roles,
            permissions,
            method,
            Some(expiration),
        )
        .map_err(|_| AuthenticationError::InvalidCredentials)?;
        principal
            .check_validity()
            .map_err(|_| AuthenticationError::InvalidCredentials)?;
        Ok(principal)
    }
}

impl fmt::Debug for JwtConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JwtConfig([REDACTED])")
    }
}

fn bounded_text(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn valid_claim_name(name: String) -> Result<String, AuthenticationError> {
    if !bounded_text(&name, 128)
        || matches!(name.as_str(), "iss" | "aud" | "sub" | "exp" | "nbf" | "iat")
    {
        return Err(AuthenticationError::InvalidConfiguration);
    }
    Ok(name)
}

fn mapped_claims<'a>(
    claims: &'a BTreeMap<String, Value>,
    name: Option<&str>,
) -> Result<Vec<&'a str>, AuthenticationError> {
    let Some(value) = name.and_then(|name| claims.get(name)) else {
        return Ok(Vec::new());
    };
    let values = value
        .as_array()
        .ok_or(AuthenticationError::InvalidCredentials)?;
    if values.len() > super::MAX_PRINCIPAL_CLAIMS {
        return Err(AuthenticationError::InvalidCredentials);
    }
    values
        .iter()
        .map(|value| {
            value
                .as_str()
                .ok_or(AuthenticationError::InvalidCredentials)
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

impl Audience {
    fn matches(&self, audience: &str) -> bool {
        match self {
            Self::One(value) => value == audience,
            Self::Many(values) => {
                !values.is_empty()
                    && values.len() <= 32
                    && values.iter().all(|value| bounded_text(value, 2048))
                    && values.iter().any(|value| value == audience)
            }
        }
    }
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    sub: String,
    aud: Audience,
    exp: u64,
    #[serde(default, deserialize_with = "optional_timestamp")]
    nbf: Option<u64>,
    #[serde(flatten)]
    attributes: BTreeMap<String, Value>,
}

fn optional_timestamp<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    u64::deserialize(deserializer).map(Some)
}

pub(crate) struct TokenHeader {
    pub(crate) kid: String,
    algorithm: JwtAlgorithm,
}

struct VerificationKey {
    key: DecodingKey,
    algorithm: JwtAlgorithm,
}

pub(crate) struct VerificationKeys {
    keys: BTreeMap<String, VerificationKey>,
}

impl VerificationKeys {
    pub(crate) fn parse(bytes: &[u8], config: &JwtConfig) -> Result<Self, AuthenticationError> {
        if bytes.is_empty() || bytes.len() > MAX_JWKS_BYTES {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        let document: Value =
            serde_json::from_slice(bytes).map_err(|_| AuthenticationError::InvalidConfiguration)?;
        let entries = document
            .get("keys")
            .and_then(Value::as_array)
            .filter(|keys| !keys.is_empty() && keys.len() <= MAX_JWKS_KEYS)
            .ok_or(AuthenticationError::InvalidConfiguration)?;
        let mut keys = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for entry in entries {
            let kid = entry
                .get("kid")
                .and_then(Value::as_str)
                .filter(|kid| bounded_text(kid, 128))
                .ok_or(AuthenticationError::InvalidConfiguration)?;
            if !seen.insert(kid) {
                return Err(AuthenticationError::InvalidConfiguration);
            }
            // Never retain private/symmetric key material in a public key set.
            if ["d", "p", "q", "dp", "dq", "qi", "oth", "k"]
                .iter()
                .any(|name| entry.get(name).is_some())
            {
                return Err(AuthenticationError::InvalidConfiguration);
            }
            if let Some(usage) = entry.get("use") {
                if usage.as_str() != Some("sig") {
                    continue;
                }
            }
            if let Some(operations) = entry.get("key_ops") {
                let operations = operations
                    .as_array()
                    .ok_or(AuthenticationError::InvalidConfiguration)?;
                if operations.len() != 1 || operations[0].as_str() != Some("verify") {
                    continue;
                }
            }
            let candidates: Vec<_> = config
                .algorithms
                .iter()
                .copied()
                .filter(|algorithm| algorithm.fits_jwk(entry))
                .filter(|algorithm| match entry.get("alg") {
                    Some(value) => {
                        serde_json::from_value::<Algorithm>(value.clone()).ok()
                            == Some(algorithm.native())
                    }
                    None => true,
                })
                .collect();
            if candidates.is_empty() {
                continue;
            }
            // An unlabelled key may be used only if configuration pins exactly
            // one algorithm for that key type/curve. Never negotiate from JWT.
            if candidates.len() != 1 {
                return Err(AuthenticationError::InvalidConfiguration);
            }
            let jwk: Jwk = serde_json::from_value(entry.clone())
                .map_err(|_| AuthenticationError::InvalidConfiguration)?;
            let key = DecodingKey::from_jwk(&jwk)
                .map_err(|_| AuthenticationError::InvalidConfiguration)?;
            validate_public_key(&key, candidates[0])?;
            // This checks backend/algorithm availability, not complete key
            // validity: some provider constructors defer parsing until verify.
            // The separate eager checks above run before snapshot publication.
            let provider = CryptoProvider::try_get_default()
                .ok_or(AuthenticationError::InvalidConfiguration)?;
            (provider.verifier_factory)(&candidates[0].native(), &key)
                .map_err(|_| AuthenticationError::InvalidConfiguration)?;
            keys.insert(
                kid.to_owned(),
                VerificationKey {
                    key,
                    algorithm: candidates[0],
                },
            );
        }
        if keys.is_empty() {
            return Err(AuthenticationError::InvalidConfiguration);
        }
        Ok(Self { keys })
    }

    #[cfg(feature = "auth-oidc")]
    pub(crate) fn contains(&self, kid: &str) -> bool {
        self.keys.contains_key(kid)
    }
}

fn validate_public_key(
    key: &DecodingKey,
    algorithm: JwtAlgorithm,
) -> Result<(), AuthenticationError> {
    let invalid = || AuthenticationError::InvalidConfiguration;
    match algorithm {
        JwtAlgorithm::Rs256
        | JwtAlgorithm::Rs384
        | JwtAlgorithm::Rs512
        | JwtAlgorithm::Ps256
        | JwtAlgorithm::Ps384
        | JwtAlgorithm::Ps512 => {
            let DecodingKeyKind::RsaModulusExponent { n, e } = key.kind() else {
                return Err(invalid());
            };
            // Structural policy for public RSA parameters, not a cryptographic
            // implementation. Signature mathematics remain with jsonwebtoken.
            // Base64urlUInt values must use their minimal unsigned encoding.
            let first = *n.first().filter(|first| **first != 0).ok_or_else(invalid)?;
            if e.is_empty() || e.len() > 8 || e[0] == 0 {
                return Err(invalid());
            }
            let exponent = e
                .iter()
                .fold(0u64, |value, byte| (value << 8) | u64::from(*byte));
            let bits = n.len() * 8 - first.leading_zeros() as usize;
            if !(2048..=8192).contains(&bits)
                || n.last().is_none_or(|last| *last & 1 == 0)
                || exponent < 3
                || exponent & 1 == 0
            {
                return Err(invalid());
            }
        }
        JwtAlgorithm::Es256 => {
            let bytes = key.try_get_as_bytes().map_err(|_| invalid())?;
            if bytes.len() != 65 || bytes[0] != 4 {
                return Err(invalid());
            }
            p256::ecdsa::VerifyingKey::from_sec1_bytes(bytes).map_err(|_| invalid())?;
        }
        JwtAlgorithm::Es384 => {
            let bytes = key.try_get_as_bytes().map_err(|_| invalid())?;
            if bytes.len() != 97 || bytes[0] != 4 {
                return Err(invalid());
            }
            p384::ecdsa::VerifyingKey::from_sec1_bytes(bytes).map_err(|_| invalid())?;
        }
        JwtAlgorithm::EdDsa => {
            let bytes: &[u8; 32] = key
                .try_get_as_bytes()
                .map_err(|_| invalid())?
                .try_into()
                .map_err(|_| invalid())?;
            let public = ed25519_dalek::VerifyingKey::from_bytes(bytes).map_err(|_| invalid())?;
            if public.is_weak() {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// Immutable verifier for a configured public JWKS snapshot. Rotating keys
/// replaces the verifier explicitly; use `OidcAuthenticator` for bounded refresh.
pub struct JwtAuthenticator {
    config: JwtConfig,
    keys: VerificationKeys,
}

impl JwtAuthenticator {
    pub fn from_jwks(config: JwtConfig, jwks: &[u8]) -> Result<Self, AuthenticationError> {
        config.check()?;
        let keys = VerificationKeys::parse(jwks, &config)?;
        Ok(Self { config, keys })
    }
}

impl fmt::Debug for JwtAuthenticator {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JwtAuthenticator([REDACTED])")
    }
}

#[async_trait]
impl Authenticator for JwtAuthenticator {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        context.check()?;
        let token = bearer_token(headers)?;
        let header = self.config.header(token)?;
        let principal =
            self.config
                .verify(token, &header, &self.keys, AuthenticationMethod::Jwt)?;
        context.check()?;
        Ok(principal)
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }

    fn check(&self) -> Result<(), AppError> {
        self.config
            .check()
            .map_err(|_| AppError::Invalid("invalid JWT configuration".into()))
    }
}
