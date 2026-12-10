//! Outbound HTTP adapters, separate from inbound access policy.
//!
//! [`HttpClient`] retains the original native-client escape hatch: applications
//! using its `reqwest::Client` handle own egress, active capacity and body limits.
//! [`ManagedHttpClient`] adds an explicitly configured, bounded request path.
use crate::core::{Registry, Resource, ResourceError};
use async_trait::async_trait;
pub use reqwest;
use std::{sync::Arc, time::Duration};

mod managed;
pub use managed::*;

pub struct HttpClient {
    pub connect_timeout: Duration,
    pub timeout: Duration,
    pub idle_per_host: usize,
}
impl Default for HttpClient {
    fn default() -> Self {
        Self {
            connect_timeout: Duration::from_secs(3),
            timeout: Duration::from_secs(10),
            idle_per_host: 8,
        }
    }
}
#[async_trait]
impl Resource for HttpClient {
    type Handle = reqwest::Client;
    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        if self.connect_timeout.is_zero()
            || self.timeout.is_zero()
            || self.connect_timeout > self.timeout
        {
            return Err(ResourceError);
        }
        reqwest::Client::builder()
            .connect_timeout(self.connect_timeout)
            .timeout(self.timeout)
            .pool_max_idle_per_host(self.idle_per_host)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|_| ResourceError)
    }
    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        // reqwest closes its pool when the last client clone is dropped. No claim
        // of forced closure; the application must release client handles first.
        Ok(())
    }
}
