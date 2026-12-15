//! The application maps provider results; APIKit owns the reusable protocol glue.
use apikit::auth::oidc_client as oidc;
use identity_session::{provider_contract::*, Config, Error, Services};

struct ProviderClient(oidc::OidcClient);

fn error(value: oidc::Error) -> Error {
    match value {
        oidc::Error::InvalidConfiguration => Error::InvalidConfiguration,
        oidc::Error::Unauthenticated => Error::Unauthenticated,
        oidc::Error::Unavailable => Error::Unavailable,
    }
}

fn tokens(value: oidc::Tokens) -> Tokens {
    Tokens {
        refresh_token: value.refresh_token,
        identity: value.identity.map(|value| VerifiedIdentity {
            issuer: value.issuer,
            subject: value.subject,
            auth_time: value.auth_time,
        }),
    }
}

pub async fn start(
    pool: sqlx::PgPool,
    config: Config,
    secret: String,
    key: String,
) -> Result<Services, Error> {
    let mut provider =
        oidc::Config::new(config.issuer(), config.client_id(), config.redirect_uri())
            .map_err(error)?;
    if let Some(pem) = config.root_certificate_pem() {
        provider = provider
            .with_root_certificate_pem(pem.to_vec())
            .map_err(error)?;
    }
    let client = async {
        oidc::OidcClient::discover(provider, secret)
            .await
            .map(ProviderClient)
            .map_err(error)
    };
    Services::start_with_provider(pool, config, client, key).await
}

#[async_trait::async_trait]
impl Provider for ProviderClient {
    async fn check(&self) -> Result<(), Error> {
        self.0.check().await.map_err(error)
    }
    async fn login(&self) -> Result<Login, Error> {
        let value = self.0.login().await.map_err(error)?;
        Ok(Login {
            location: value.location,
            state: value.state,
            pending: value.pending,
        })
    }
    async fn exchange_code(
        &self,
        code: &str,
        state: &str,
        issuer: Option<&str>,
        pending: &PendingState,
    ) -> Result<Tokens, Error> {
        self.0
            .exchange_code(code, state, issuer, pending)
            .await
            .map(tokens)
            .map_err(error)
    }
    async fn exchange_refresh(
        &self,
        refresh: String,
        nonce: &str,
    ) -> Result<Tokens, RefreshFailure> {
        self.0
            .exchange_refresh(refresh, nonce)
            .await
            .map(tokens)
            .map_err(|value| match value {
                oidc::RefreshFailure::Rejected => RefreshFailure::Rejected,
                oidc::RefreshFailure::Unknown => RefreshFailure::Unknown,
            })
    }
}
