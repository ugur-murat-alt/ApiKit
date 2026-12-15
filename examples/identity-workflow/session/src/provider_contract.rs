//! Neutral seam between the same local-session authority and the two real
//! provider implementations. No APIKit dependency or authentication bypass.
use crate::Error;
pub use huskarl::grant::authorization_code::PendingState;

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
pub enum RefreshFailure {
    Rejected,
    Unknown,
}

/// Trusted verifier. The calling request/resource owns its futures, deadline
/// and cancellation; no implementation may detach work or retry an exchange.
#[async_trait::async_trait]
pub trait Provider: Send + Sync {
    async fn check(&self) -> Result<(), Error>;
    async fn login(&self) -> Result<Login, Error>;
    async fn exchange_code(
        &self,
        code: &str,
        state: &str,
        issuer: Option<&str>,
        pending: &PendingState,
    ) -> Result<Tokens, Error>;
    async fn exchange_refresh(
        &self,
        refresh: String,
        nonce: &str,
    ) -> Result<Tokens, RefreshFailure>;
}
