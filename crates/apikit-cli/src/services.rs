//! Optional services for the existing CLI runner. No second executor is created.
use crate::LiveTarget;
#[cfg(any(feature = "websocket", feature = "sse"))]
use crate::RealtimeExchange;
#[cfg(any(feature = "websocket", feature = "sse", feature = "grpc"))]
use crate::RunnerError;
use apikit::secrets::{EnvironmentSecretProvider, SecretProvider};
#[cfg(any(feature = "websocket", feature = "sse", feature = "grpc"))]
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct RunnerServices {
    pub(crate) secret_provider: Arc<dyn SecretProvider>,
    pub(crate) live: Option<LiveTarget>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub(crate) exchanges: BTreeMap<String, RealtimeExchange>,
    #[cfg(feature = "grpc")]
    pub(crate) grpc_exchanges: BTreeMap<String, crate::GrpcExchange>,
}

impl Default for RunnerServices {
    fn default() -> Self {
        Self {
            secret_provider: Arc::new(EnvironmentSecretProvider),
            live: None,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            exchanges: BTreeMap::new(),
            #[cfg(feature = "grpc")]
            grpc_exchanges: BTreeMap::new(),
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

    /// Bind typed native Tonic request/response assertions to an existing case.
    #[cfg(feature = "grpc")]
    pub fn with_grpc_exchange(
        mut self,
        id: impl Into<String>,
        exchange: crate::GrpcExchange,
    ) -> Result<Self, RunnerError> {
        let id = id.into();
        if id.is_empty()
            || id.len() > 128
            || self.grpc_exchanges.len() >= 1024
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._:-/{}".contains(&byte))
            || self.grpc_exchanges.contains_key(&id)
        {
            return Err(RunnerError::usage("invalid or duplicate gRPC fixture ID"));
        }
        self.grpc_exchanges.insert(id, exchange);
        Ok(self)
    }
}

impl std::fmt::Debug for RunnerServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RunnerServices([REDACTED])")
    }
}
