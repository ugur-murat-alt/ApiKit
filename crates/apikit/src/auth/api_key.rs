//! Bounded header API-key verification using explicit SecretProvider references.
//!
//! Keys must be randomly generated high-entropy values (at least 32 printable
//! bytes), not passwords. This adapter neither issues keys nor stores passwords.
//! Each request resolves the configured references again, so provider rotation
//! is visible without a separate credential cache or background task.

use super::{
    single_header, AuthenticationError, Authenticator, CredentialDefect, PrincipalContext,
};
use crate::{
    core::OperationContext,
    secrets::{resolve_secret, SecretProvider, SecretRef},
    AppError, SecurityScheme,
};
use async_trait::async_trait;
use axum::http::{HeaderMap, HeaderName};
use sha2::{Digest, Sha256};
use std::{fmt, sync::Arc};
use subtle::ConstantTimeEq;

const MAX_CREDENTIALS: usize = 64;
const MIN_KEY_BYTES: usize = 32;
const MAX_KEY_BYTES: usize = 4096;

/// Application-controlled identity assignment. A request cannot choose or
/// override its subject, issuer, tenant, roles or permissions with headers.
#[derive(Clone)]
pub struct ApiKeyCredential {
    reference: SecretRef,
    principal: PrincipalContext,
}

impl ApiKeyCredential {
    pub fn new(reference: SecretRef, principal: PrincipalContext) -> Self {
        Self {
            reference,
            principal,
        }
    }
}

impl fmt::Debug for ApiKeyCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKeyCredential([REDACTED])")
    }
}

pub struct ApiKeyAuthenticator {
    header: HeaderName,
    provider: Arc<dyn SecretProvider>,
    credentials: Vec<ApiKeyCredential>,
}

impl fmt::Debug for ApiKeyAuthenticator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ApiKeyAuthenticator")
            .field("credential_count", &self.credentials.len())
            .finish_non_exhaustive()
    }
}

impl ApiKeyAuthenticator {
    /// Construct without I/O. At most 64 unique references are allowed; they
    /// are resolved sequentially under the request's single operation budget.
    /// Use a dedicated header such as `x-api-key`, never Authorization/Cookie.
    pub fn new(
        header: impl AsRef<str>,
        provider: Arc<dyn SecretProvider>,
        credentials: Vec<ApiKeyCredential>,
    ) -> Result<Self, AppError> {
        let header =
            HeaderName::from_bytes(header.as_ref().as_bytes()).map_err(|_| invalid_config())?;
        let authenticator = Self {
            header,
            provider,
            credentials,
        };
        authenticator.check()?;
        Ok(authenticator)
    }
}

fn invalid_config() -> AppError {
    AppError::Invalid("invalid API key authentication configuration".into())
}

fn valid_key(value: &str) -> bool {
    (MIN_KEY_BYTES..=MAX_KEY_BYTES).contains(&value.len())
        && value
            .bytes()
            .all(|byte| (0x21..=0x7e).contains(&byte) && byte != b',')
}

#[async_trait]
impl Authenticator for ApiKeyAuthenticator {
    fn check(&self) -> Result<(), AppError> {
        if self.credentials.is_empty()
            || self.credentials.len() > MAX_CREDENTIALS
            || matches!(
                self.header.as_str(),
                "authorization"
                    | "proxy-authorization"
                    | "cookie"
                    | "set-cookie"
                    | "host"
                    | "origin"
                    | "referer"
                    | "content-length"
                    | "content-type"
                    | "connection"
                    | "transfer-encoding"
                    | "forwarded"
            )
            || self.header.as_str().starts_with("access-control-")
            || self.header.as_str().starts_with("x-forwarded-")
        {
            return Err(invalid_config());
        }
        for (index, credential) in self.credentials.iter().enumerate() {
            if credential.principal.authentication_method() != super::AuthenticationMethod::ApiKey
                || self.credentials[..index]
                    .iter()
                    .any(|other| other.reference == credential.reference)
            {
                return Err(invalid_config());
            }
        }
        Ok(())
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::ApiKeyHeader {
            name: self.header.as_str().into(),
        }
    }

    async fn check_credentials(&self, context: &OperationContext) -> Result<(), CredentialDefect> {
        let mut known = Vec::with_capacity(self.credentials.len());
        for (index, credential) in self.credentials.iter().enumerate() {
            let defect = |reason, unavailable| CredentialDefect {
                subject: format!(
                    "API key {} of {} for header {}",
                    index + 1,
                    self.credentials.len(),
                    self.header
                ),
                reason,
                unavailable,
            };
            let key = resolve_secret(self.provider.as_ref(), &credential.reference, context)
                .await
                .map_err(|_| defect("its secret cannot be read here", true))?;
            if !valid_key(key.expose()) {
                return Err(defect(
                    "not 32 to 4096 printable characters without spaces or commas",
                    false,
                ));
            }
            let digest = Sha256::digest(key.expose().as_bytes());
            if known.contains(&digest) {
                return Err(defect("the same key as an earlier one", false));
            }
            known.push(digest);
            if credential.principal.check_validity().is_err() {
                return Err(defect("its identity has expired", false));
            }
        }
        Ok(())
    }

    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        context.check()?;
        let candidate = single_header(headers, &self.header, MAX_KEY_BYTES)?;
        if !valid_key(candidate) {
            return Err(AuthenticationError::InvalidCredentials);
        }
        // Mature libraries implement both hashing and fixed-size comparison.
        // Hashing avoids a length-dependent comparison of the secret buffers.
        // This is not a claim that provider I/O or the whole request is constant-time.
        let candidate_digest = Sha256::digest(candidate.as_bytes());
        let mut matched = None;
        let mut matches = 0usize;
        for (index, credential) in self.credentials.iter().enumerate() {
            let expected =
                resolve_secret(self.provider.as_ref(), &credential.reference, context).await?;
            if !valid_key(expected.expose()) {
                return Err(AuthenticationError::Unavailable);
            }
            let expected_digest = Sha256::digest(expected.expose().as_bytes());
            if bool::from(candidate_digest[..].ct_eq(&expected_digest[..])) {
                matched = Some(index);
                matches += 1;
            }
        }
        context.check()?;
        if matches > 1 {
            // Duplicate key material must never ambiguously select an identity.
            return Err(AuthenticationError::Unavailable);
        }
        let principal =
            &self.credentials[matched.ok_or(AuthenticationError::InvalidCredentials)?].principal;
        principal
            .check_validity()
            .map_err(|_| AuthenticationError::InvalidCredentials)?;
        Ok(principal.clone())
    }
}
