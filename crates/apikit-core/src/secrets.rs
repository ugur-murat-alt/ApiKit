use crate::{OperationContext, OperationError};
use async_trait::async_trait;
use serde::{Deserialize, Deserializer};
use std::fmt;
use zeroize::Zeroizing;

const MAX_SECRET_BYTES: usize = 64 * 1024;

/// Logical provider identifier and key, not a URL or plaintext credential.
/// References are also hidden by Debug to avoid exposing provider metadata.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretRef {
    provider: String,
    key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    #[error("invalid secret reference")]
    InvalidReference,
    #[error("unsupported secret provider")]
    UnsupportedProvider,
    #[error("secret unavailable")]
    Missing,
    #[error("secret provider failed")]
    Unavailable,
    #[error("secret value empty or too large")]
    InvalidValue,
    #[error(transparent)]
    Operation(#[from] OperationError),
}

impl SecretRef {
    pub fn parse(reference: &str) -> Result<Self, SecretError> {
        let (provider, key) = reference
            .split_once(':')
            .ok_or(SecretError::InvalidReference)?;
        if provider.is_empty()
            || provider.len() > 32
            || !provider.as_bytes()[0].is_ascii_lowercase()
            || !provider
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            || key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
            || (provider == "env"
                && (!key
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
                    || key.as_bytes()[0].is_ascii_digit()))
        {
            return Err(SecretError::InvalidReference);
        }
        Ok(Self {
            provider: provider.into(),
            key: key.into(),
        })
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

impl fmt::Debug for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretRef([REDACTED])")
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Zeroizing::new(String::deserialize(deserializer)?);
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Explicitly exposed, non-serializable credential. Zeroizes its owned buffer
/// on drop; copies in callers, drivers, OS environment or logs are not erased.
pub struct SecretValue(Zeroizing<String>);

impl SecretValue {
    pub fn new(value: String) -> Result<Self, SecretError> {
        let value = Zeroizing::new(value);
        if value.is_empty() || value.len() > MAX_SECRET_BYTES {
            return Err(SecretError::InvalidValue);
        }
        Ok(Self(value))
    }

    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue([REDACTED])")
    }
}

impl fmt::Display for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Providers must be cooperative, cancellation-safe and must not log raw
/// credentials or errors. Return only the stable error categories above.
#[async_trait]
pub trait SecretProvider: Send + Sync {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError>;
}

/// Built-in local provider; reads the process environment on each resolution.
#[derive(Clone, Copy, Debug, Default)]
pub struct EnvironmentSecretProvider;

#[async_trait]
impl SecretProvider for EnvironmentSecretProvider {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.provider() != "env" {
            return Err(SecretError::UnsupportedProvider);
        }
        let value = std::env::var(reference.key()).map_err(|error| match error {
            std::env::VarError::NotPresent => SecretError::Missing,
            std::env::VarError::NotUnicode(_) => SecretError::Unavailable,
        })?;
        SecretValue::new(value)
    }
}

/// Resolve within the caller's existing deadline, without retries or caching.
pub async fn resolve_secret(
    provider: &dyn SecretProvider,
    reference: &SecretRef,
    context: &OperationContext,
) -> Result<SecretValue, SecretError> {
    context.run(provider.resolve(reference)).await?
}

/// Mask exact known plaintext occurrences in an already bounded diagnostic.
/// Longest match wins. Encodings, transformed values, other sensitive fields
/// and arbitrary app logs are NOT covered. Prefer static diagnostic codes.
pub fn redact_secrets(input: &str, values: &[&SecretValue]) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        let matched = values
            .iter()
            .map(|value| value.expose())
            .filter(|value| rest.starts_with(*value))
            .map(str::len)
            .max();
        if let Some(len) = matched {
            output.push_str("[REDACTED]");
            rest = &rest[len..];
        } else if let Some(ch) = rest.chars().next() {
            output.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    output
}
