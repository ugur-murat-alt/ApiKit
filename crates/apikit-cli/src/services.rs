//! Optional services for the existing CLI runner. No second executor is created.
use crate::LiveTarget;
#[cfg(any(feature = "websocket", feature = "sse"))]
use crate::{RealtimeExchange, RunnerError};
use apikit::secrets::{EnvironmentSecretProvider, SecretProvider};
#[cfg(any(feature = "websocket", feature = "sse"))]
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct RunnerServices {
    pub(crate) secret_provider: Arc<dyn SecretProvider>,
    pub(crate) live: Option<LiveTarget>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub(crate) exchanges: BTreeMap<String, RealtimeExchange>,
}

impl Default for RunnerServices {
    fn default() -> Self {
        Self {
            secret_provider: Arc::new(EnvironmentSecretProvider),
            live: None,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            exchanges: BTreeMap::new(),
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
    /// Attach bounded message assertions to an explicit fixture ID. Exchanges
    /// run through the same fixture lifecycle and reports, only with --local.
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub fn with_realtime_exchange(
        mut self,
        id: impl Into<String>,
        exchange: RealtimeExchange,
    ) -> Result<Self, RunnerError> {
        let id = id.into();
        if id.is_empty()
            || id.len() > 128
            || self.exchanges.len() >= 1024
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:-/{}".contains(&byte))
            || self.exchanges.contains_key(&id)
        {
            return Err(RunnerError::usage(
                "invalid or duplicate realtime fixture ID",
            ));
        }
        exchange.validate()?;
        self.exchanges.insert(id, exchange);
        Ok(self)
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
