use apikit_rs_core::{
    configuration::{ConfigError, ConfigurationManager, Profile, Settings},
    secrets::{
        redact_secrets, resolve_secret, EnvironmentSecretProvider, SecretError, SecretProvider,
        SecretRef, SecretValue,
    },
    CancellationToken, OperationContext, OperationError,
};
use async_trait::async_trait;
use std::{future::pending, time::Duration};
use tokio::time::Instant;

#[test]
fn explicit_precedence_and_profile_defaults() {
    let file = br#"{
        "base": {"request_timeout_ms": 3000, "max_body_bytes": 4000},
        "test": {"request_timeout_ms": 1000, "max_concurrent_requests": 4},
        "prod": {"request_timeout_ms": 8000}
    }"#;
    let settings = ConfigurationManager::load_with(Profile::Test, Some(file), |name| {
        Ok((name == "APIKIT_REQUEST_TIMEOUT_MS").then(|| "2000".to_string()))
    })
    .unwrap();
    assert_eq!(settings.request_timeout_ms, 2000);
    assert_eq!(settings.max_concurrent_requests, 4);
    assert_eq!(settings.max_body_bytes, 4000);
    let prod = ConfigurationManager::load_with(Profile::Prod, Some(file), |_| Ok(None)).unwrap();
    assert_eq!(prod.request_timeout_ms, 8000);
    assert_eq!(
        prod.max_concurrent_requests,
        Settings::defaults(Profile::Prod).max_concurrent_requests
    );
    assert_eq!(
        Profile::parse("production"),
        Err(ConfigError::InvalidProfile)
    );
}

#[test]
fn maps_replace_entire_layers_and_invalid_values_fail_closed() {
    let file = br#"{
        "base": {"dependencies": {"db": {}}, "secrets": {"token": "env:API_TOKEN"}},
        "prod": {"dependencies": {"http": {"max_in_flight": 2}}, "secrets": {}}
    }"#;
    let settings =
        ConfigurationManager::load_with(Profile::Prod, Some(file), |_| Ok(None)).unwrap();
    assert!(!settings.dependencies.contains_key("db"));
    assert_eq!(settings.dependencies["http"].max_in_flight, 2);
    assert!(settings.secrets.is_empty());
    let settings = ConfigurationManager::load_with(Profile::Prod, Some(file), |name| {
        Ok((name == "APIKIT_DEPENDENCIES_JSON").then(|| "{}".to_string()))
    })
    .unwrap();
    assert!(settings.dependencies.is_empty());
    let result = ConfigurationManager::load_with(Profile::Dev, None, |name| {
        Ok((name == "APIKIT_REQUEST_TIMEOUT_MS").then(|| "0".to_string()))
    });
    assert_eq!(result.unwrap_err(), ConfigError::Invalid);
    let result = ConfigurationManager::load_with(Profile::Dev, None, |name| {
        Ok((name == "APIKIT_MAX_BODY_BYTES").then(|| "credential-do-not-print".to_string()))
    });
    assert_eq!(result.unwrap_err(), ConfigError::Environment);
}

#[test]
fn strict_documents_and_diagnostics_do_not_echo_inputs() {
    for file in [
        br#"{"base":{"request_timeout_ms":"sensitive-value"}}"#.as_slice(),
        br#"{"base":{"unknown-sensitive-key":1}}"#.as_slice(),
        br#"{"base":{"secrets":{"token":"plaintext-password"}}}"#.as_slice(),
    ] {
        let err =
            ConfigurationManager::load_with(Profile::Dev, Some(file), |_| Ok(None)).unwrap_err();
        assert_eq!(err, ConfigError::Document);
        assert_eq!(err.to_string(), "invalid configuration document");
    }
    let bytes = vec![b' '; 256 * 1024 + 1];
    assert_eq!(
        ConfigurationManager::load_with(Profile::Dev, Some(&bytes), |_| Ok(None)).unwrap_err(),
        ConfigError::TooLarge
    );
    assert_eq!(
        ConfigurationManager::load_with(Profile::Dev, None, |_| Ok(Some("a".repeat(65_537))))
            .unwrap_err(),
        ConfigError::TooLarge
    );
}

#[test]
fn references_and_values_are_redacted_and_plaintext_not_accepted_as_reference() {
    let reference = SecretRef::parse("env:API_TOKEN").unwrap();
    assert_eq!(reference.provider(), "env");
    assert_eq!(reference.key(), "API_TOKEN");
    assert!(!format!("{reference:?}").contains("API_TOKEN"));
    for invalid in [
        "literal-secret",
        "env:abc",
        "env:9TOKEN",
        "env:SECRET=VALUE",
        "vault:/path",
        "vault://host/key",
    ] {
        assert_eq!(
            SecretRef::parse(invalid),
            Err(SecretError::InvalidReference)
        );
    }
    let value = SecretValue::new("very-secret".to_string()).unwrap();
    let short = SecretValue::new("very".to_string()).unwrap();
    assert_eq!(format!("{value}"), "[REDACTED]");
    assert_eq!(format!("{value:?}"), "SecretValue([REDACTED])");
    assert_eq!(
        redact_secrets("α very-secret very very-secret", &[&short, &value]),
        "α [REDACTED] [REDACTED] [REDACTED]"
    );
    assert_eq!(
        SecretValue::new(String::new()).unwrap_err(),
        SecretError::InvalidValue
    );
}

struct PendingProvider;

#[async_trait]
impl SecretProvider for PendingProvider {
    async fn resolve(&self, _reference: &SecretRef) -> Result<SecretValue, SecretError> {
        pending().await
    }
}

struct LocalProvider;

#[async_trait]
impl SecretProvider for LocalProvider {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.provider() != "local" {
            return Err(SecretError::UnsupportedProvider);
        }
        SecretValue::new("test-only-value".into())
    }
}

#[tokio::test(start_paused = true)]
async fn provider_resolution_obeys_deadline_cancellation_and_dispatch_contract() {
    let reference = SecretRef::parse("local:test").unwrap();
    let token = CancellationToken::new();
    let ctx = OperationContext::new(Instant::now() + Duration::from_millis(5), token.clone());
    let value = resolve_secret(&LocalProvider, &reference, &ctx)
        .await
        .unwrap();
    assert_eq!(value.expose(), "test-only-value");
    assert_eq!(
        resolve_secret(&EnvironmentSecretProvider, &reference, &ctx)
            .await
            .unwrap_err(),
        SecretError::UnsupportedProvider
    );
    assert_eq!(
        resolve_secret(&PendingProvider, &reference, &ctx)
            .await
            .unwrap_err(),
        SecretError::Operation(OperationError::Deadline)
    );
    token.cancel();
    let ctx = OperationContext::new(Instant::now() + Duration::from_secs(1), token);
    assert_eq!(
        resolve_secret(&LocalProvider, &reference, &ctx)
            .await
            .unwrap_err(),
        SecretError::Operation(OperationError::Cancelled)
    );
}
