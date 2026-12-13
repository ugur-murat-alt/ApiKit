use crate::{session_error, settings::Settings};
use apikit::{
    auth::{
        AuthenticationError, AuthenticationMethod, Authenticator, IssuerId, Permission,
        PrincipalContext, PrincipalId, Role, SubjectId, TenantId,
    },
    core::{OperationContext, Registry, Resource, ResourceError, ResourceKey},
    outbox::postgres::PostgresOutbox,
    secrets::{resolve_secret, SecretError, SecretProvider, SecretRef, SecretValue},
    ApiResult, SecurityScheme, VerifiedAuthentication,
};
use async_trait::async_trait;
use axum::http::HeaderMap;
use identity_session::{Identity, Services, COOKIE_NAME, CSRF_HEADER};
use sqlx::PgPool;
use std::{
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};

pub const DATABASE: ResourceKey<PgPool> = ResourceKey::new("identity-postgres");
pub const SESSIONS: ResourceKey<SessionVerifier> = ResourceKey::new("identity-sessions");
pub const OUTBOX: ResourceKey<PostgresOutbox> = ResourceKey::new("identity-outbox");
pub const OUTBOX_NAMESPACE: &str = "identity-profile";
pub const OUTBOX_CAPACITY: u32 = 4096;

/// The reference's protected configuration file is an explicit SecretProvider.
/// It is never serialized into discovery, diagnostics or example requests.
pub struct ConfigSecrets(pub Arc<Settings>);

#[async_trait]
impl SecretProvider for ConfigSecrets {
    async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        if reference.provider() != "config" {
            return Err(SecretError::UnsupportedProvider);
        }
        if self.0.isolated {
            // Attest before even exposing the database credential: a later
            // dependent-resource check would be too late to prevent connect.
            self.0.check_fixture().map_err(|_| SecretError::Missing)?;
        }
        let value = match reference.key() {
            "database" => self.0.database_url(),
            "client" => self.0.provider_secret(),
            "session" => self.0.session_key(),
            _ => return Err(SecretError::Missing),
        }
        .map_err(|_| SecretError::Missing)?;
        SecretValue::new(value.to_owned())
    }
}

pub struct SessionResource {
    pub settings: Arc<Settings>,
    pub secrets: Arc<dyn SecretProvider>,
}

pub struct SessionVerifier {
    pub service: Services,
}

fn principal(identity: &Identity) -> Result<PrincipalContext, AuthenticationError> {
    let invalid = || AuthenticationError::InvalidCredentials;
    let expires = u64::try_from(identity.expires_at).map_err(|_| invalid())?;
    let expiration = UNIX_EPOCH
        .checked_add(Duration::from_secs(expires))
        .ok_or_else(invalid)?;
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new(identity.issuer.clone()).map_err(|_| invalid())?,
            SubjectId::new(identity.subject.clone()).map_err(|_| invalid())?,
        ),
        Some(TenantId::new(identity.tenant_id.clone()).map_err(|_| invalid())?),
        std::iter::empty::<Role>(),
        identity
            .permissions
            .iter()
            .cloned()
            .map(Permission::new)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| invalid())?,
        AuthenticationMethod::Oidc,
        Some(expiration),
    )
    .map_err(|_| invalid())
}

#[async_trait]
impl Authenticator for SessionVerifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let identity = context
            .run(self.service.authenticate(headers, false))
            .await?
            .map_err(|error| match error {
                identity_session::Error::Unauthenticated | identity_session::Error::Invalid => {
                    AuthenticationError::InvalidCredentials
                }
                identity_session::Error::InvalidConfiguration => {
                    AuthenticationError::InvalidConfiguration
                }
                _ => AuthenticationError::Unavailable,
            })?;
        principal(&identity)
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Cookie {
            name: COOKIE_NAME.into(),
        }
    }

    fn supports_csrf(&self) -> bool {
        true
    }

    async fn authenticate_with_csrf(
        &self,
        headers: &HeaderMap,
        csrf_header: &str,
        context: &OperationContext,
    ) -> ApiResult<PrincipalContext> {
        if !csrf_header.eq_ignore_ascii_case(CSRF_HEADER) {
            return Err(apikit::ApiError::internal());
        }
        let identity = context
            .run(self.service.authenticate(headers, true))
            .await?
            .map_err(session_error)?;
        principal(&identity).map_err(Into::into)
    }

    fn provides_request_context(&self) -> bool {
        true
    }

    async fn authenticate_request(
        &self,
        headers: &HeaderMap,
        csrf_header: Option<&str>,
        context: &OperationContext,
    ) -> ApiResult<VerifiedAuthentication> {
        if csrf_header.is_some_and(|name| !name.eq_ignore_ascii_case(CSRF_HEADER)) {
            return Err(apikit::ApiError::internal());
        }
        let identity = context
            .run(self.service.authenticate(headers, csrf_header.is_some()))
            .await?
            .map_err(session_error)?;
        let principal = principal(&identity)?;
        Ok(VerifiedAuthentication::new(principal).with_context(identity))
    }
}

#[async_trait]
impl Resource for SessionResource {
    type Handle = SessionVerifier;

    async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
        let context = OperationContext::new(
            tokio::time::Instant::now() + Duration::from_secs(15),
            tokio_util::sync::CancellationToken::new(),
        );
        self.start_with_context(registry, &context).await
    }

    async fn start_with_context(
        &self,
        registry: &Registry,
        context: &OperationContext,
    ) -> Result<Self::Handle, ResourceError> {
        if self.settings.isolated {
            self.settings.check_fixture().map_err(|_| ResourceError)?;
        }
        let pool = DATABASE.require(registry)?;
        let client_ref = SecretRef::parse("config:client").map_err(|_| ResourceError)?;
        let session_ref = SecretRef::parse("config:session").map_err(|_| ResourceError)?;
        let client = resolve_secret(self.secrets.as_ref(), &client_ref, context)
            .await
            .map_err(|_| ResourceError)?;
        let key = resolve_secret(self.secrets.as_ref(), &session_ref, context)
            .await
            .map_err(|_| ResourceError)?;
        let config = self.settings.session_config().map_err(|_| ResourceError)?;
        let service = context
            .run(Services::start(
                pool.as_ref().clone(),
                config,
                client.expose().to_owned(),
                key.expose().to_owned(),
            ))
            .await
            .map_err(|_| ResourceError)?
            .map_err(|_| ResourceError)?;
        Ok(SessionVerifier { service })
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        // No tasks or separate pool belong to this adapter. The existing app
        // drains its operations before the PostgreSQL dependency is closed.
        Ok(())
    }

    async fn health(&self, handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        handle.service.health().await.map_err(|_| ResourceError)?;
        Ok(Some(()))
    }
}
