//! Optional services for the existing CLI runner. No second executor is created.
use crate::LiveTarget;
use apikit::secrets::{EnvironmentSecretProvider, SecretProvider};
use std::sync::Arc;

#[derive(Clone)]
pub struct RunnerServices {
    pub(crate) secret_provider: Arc<dyn SecretProvider>,
    pub(crate) live: Option<LiveTarget>,
}

impl Default for RunnerServices {
    fn default() -> Self {
        Self {
            secret_provider: Arc::new(EnvironmentSecretProvider),
            live: None,
        }
    }
}

impl RunnerServices {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_secret_provider(mut self, provider: Arc<dyn SecretProvider>) -> Self {
        self.secret_provider = provider;
        self
    }
    pub fn with_live_target(mut self, target: LiveTarget) -> Self {
        self.live = Some(target);
        self
    }
}

impl std::fmt::Debug for RunnerServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RunnerServices([REDACTED])")
    }
}
