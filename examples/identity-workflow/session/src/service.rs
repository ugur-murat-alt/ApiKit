use crate::vault::{Purpose, Vault};
use crate::{
    cookie_id, now, provider, session_cookie, single_header, BrowserResponse, CallbackQuery,
    CleanupCounts, Config, Error, Identity, SessionInfo, CSRF_HEADER, MIGRATION_SQL,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use http::HeaderMap;
use identity_domain::{Preferences, Profile, User, UserPage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction};
use std::{
    collections::HashSet,
    fmt,
    sync::{Arc, Mutex},
};
use subtle::ConstantTimeEq;
use tower_sessions::{Expiry, Session};
use tower_sessions_sqlx_store::PostgresStore;
use uuid::Uuid;
use zeroize::Zeroizing;

const LOGIN_TTL: i64 = 300;
const SESSION_KEY: &str = "application_session";
const MAX_SESSION_ROWS: i64 = 10_000;

#[derive(Clone)]
pub struct Services {
    pool: PgPool,
    config: Config,
    store: Arc<PostgresStore>,
    provider: Arc<dyn crate::provider_contract::Provider>,
    vault: Arc<Vault>,
    active_refresh: Arc<Mutex<HashSet<String>>>,
}

impl fmt::Debug for Services {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Services").finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct ChallengeSecrets {
    browser_id: String,
    pending: crate::provider_contract::PendingState,
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    session_id: String,
    issuer: String,
    subject: String,
    generation: i64,
    refresh_token: String,
    original_nonce: String,
    auth_time: Option<i64>,
    csrf: String,
}

/// A request-scoped liveness witness only. PostgreSQL is the durable fence.
/// Dropping/cancelling the provider future removes this witness immediately;
/// a persisted in-flight record can never be retried or accepted after restart.
struct ActiveRefresh {
    set: Arc<Mutex<HashSet<String>>>,
    attempt: String,
}

impl Drop for ActiveRefresh {
    fn drop(&mut self) {
        if let Ok(mut set) = self.set.lock() {
            set.remove(&self.attempt);
        }
    }
}

impl Services {
    /// Explicit fixture/deployment operation. Startup never creates schema.
    pub async fn migrate(pool: &PgPool, config: &Config) -> Result<(), Error> {
        if !identity_domain::valid_schema(&config.schema) {
            return Err(Error::InvalidConfiguration);
        }
        let mut tx = pool.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE SCHEMA IF NOT EXISTS \"{}\"",
            config.schema
        )))
        .execute(&mut *tx)
        .await?;
        identity_domain::select_schema(&mut tx, &config.schema).await?;
        sqlx::raw_sql(identity_domain::MIGRATION_SQL)
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(MIGRATION_SQL).execute(&mut *tx).await?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Self::native_store(pool, config)?.migrate().await?;
        let mut tx = pool.begin().await?;
        identity_domain::select_schema(&mut tx, &config.schema).await?;
        // The native store owns its record format. This database-side bound
        // also covers short-lived orphan records after an interrupted callback.
        sqlx::raw_sql(
            "CREATE OR REPLACE FUNCTION identity_bound_browser_sessions() RETURNS trigger LANGUAGE plpgsql SET search_path FROM CURRENT AS $$
             BEGIN
               IF octet_length(NEW.data) > 4096 THEN RAISE EXCEPTION 'session capacity exceeded'; END IF;
               PERFORM singleton FROM identity_admission WHERE singleton FOR UPDATE;
               IF NOT EXISTS (SELECT 1 FROM identity_browser_sessions WHERE id=NEW.id)
                 AND (SELECT count(*) FROM identity_browser_sessions)>=20000
               THEN RAISE EXCEPTION 'session capacity exceeded'; END IF;
               RETURN NEW;
             END $$;
             CREATE OR REPLACE TRIGGER identity_browser_capacity BEFORE INSERT ON identity_browser_sessions
               FOR EACH ROW EXECUTE FUNCTION identity_bound_browser_sessions();",
        ).execute(&mut *tx).await?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(())
    }

    /// Starts no tasks and owns no second pool. The enclosing resource owns
    /// startup cancellation/deadline and the lifetime of the provided pool.
    pub async fn start(
        pool: PgPool,
        config: Config,
        client_secret: String,
        encryption_key: String,
    ) -> Result<Self, Error> {
        let provider = provider::NativeProvider::start(config.clone(), client_secret);
        Self::start_with_provider(pool, config, provider, encryption_key).await
    }

    /// The same local authority and persistence use an explicit real provider.
    /// Validate storage/key configuration before polling provider startup; the
    /// enclosing operation owns every future and its cancellation/deadline.
    pub async fn start_with_provider<P: crate::provider_contract::Provider + 'static>(
        pool: PgPool,
        config: Config,
        provider: impl std::future::Future<Output = Result<P, Error>>,
        encryption_key: String,
    ) -> Result<Self, Error> {
        let encryption_key = Zeroizing::new(encryption_key);
        let vault = Vault::new(&encryption_key)?;
        let store = Arc::new(Self::native_store(&pool, &config)?);
        let provider = Arc::new(provider.await?);
        let services = Self {
            pool,
            config,
            store,
            provider,
            vault: Arc::new(vault),
            active_refresh: Arc::new(Mutex::new(HashSet::new())),
        };
        let mut tx = services.begin().await?;
        sqlx::query("SELECT id FROM identity_sessions LIMIT 0")
            .execute(&mut *tx)
            .await?;
        tx.rollback().await?;
        Ok(services)
    }

    fn native_store(pool: &PgPool, config: &Config) -> Result<PostgresStore, Error> {
        PostgresStore::new(pool.clone())
            .with_schema_name(&config.schema)
            .map_err(|_| Error::InvalidConfiguration)?
            .with_table_name("identity_browser_sessions")
            .map_err(|_| Error::InvalidConfiguration)
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Real read-only doctor/readiness probe. It does not rotate credentials,
    /// create fixtures or refresh the immutable verifier snapshot implicitly.
    pub async fn health(&self) -> Result<(), Error> {
        let mut tx = self.begin().await?;
        sqlx::query("SELECT id FROM identity_sessions LIMIT 0")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SELECT browser_id FROM identity_login_challenges LIMIT 0")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SELECT id FROM identity_browser_sessions LIMIT 0")
            .execute(&mut *tx)
            .await?;
        tx.rollback().await?;
        self.provider.check().await?;
        Ok(())
    }

    async fn begin(&self) -> Result<Transaction<'_, Postgres>, Error> {
        let mut tx = self.pool.begin().await?;
        identity_domain::select_schema(&mut tx, &self.config.schema).await?;
        Ok(tx)
    }

    /// Recheck the authoritative session and membership in the caller's current
    /// transaction, holding their locks through its business write and outbox.
    /// The caller has selected this service's schema on the same connection.
    pub async fn authorize_connection(
        &self,
        connection: &mut PgConnection,
        identity: &Identity,
    ) -> Result<(), Error> {
        identity_domain::permissions(connection, &identity.scope()).await?;
        let row = sqlx::query("SELECT s.refresh_state,s.refresh_attempt FROM identity_sessions s JOIN identity_users u ON u.id=s.user_id WHERE s.id=$1 AND s.user_id=$2 AND s.tenant_id=$3 AND s.revoked_at IS NULL AND s.expires_at>$4 AND u.issuer=$5 AND u.subject=$6 FOR SHARE OF s")
            .bind(&identity.session_id).bind(&identity.user_id).bind(&identity.tenant_id).bind(now()?)
            .bind(&identity.issuer).bind(&identity.subject).fetch_optional(connection).await?.ok_or(Error::Unauthenticated)?;
        let state: String = row.try_get("refresh_state")?;
        let attempt: Option<String> = row.try_get("refresh_attempt")?;
        if self.usable_state(&state, attempt.as_deref()) {
            Ok(())
        } else {
            Err(Error::Unauthenticated)
        }
    }

    fn usable_state(&self, state: &str, attempt: Option<&str>) -> bool {
        state == "ready"
            || (state == "in_flight"
                && attempt.is_some_and(|attempt| {
                    self.active_refresh
                        .lock()
                        .is_ok_and(|set| set.contains(attempt))
                }))
    }

    async fn lock_session_owner(
        &self,
        connection: &mut PgConnection,
        identity: &Identity,
    ) -> Result<(), Error> {
        // Session-set mutations serialize per authoritative owner, preventing
        // cross-revocation lock inversions while no provider I/O holds the lock.
        let active: Option<bool> = sqlx::query_scalar(
            "SELECT active FROM identity_memberships WHERE user_id=$1 AND tenant_id=$2 FOR UPDATE",
        )
        .bind(&identity.user_id)
        .bind(&identity.tenant_id)
        .fetch_optional(connection)
        .await?;
        if active == Some(true) {
            Ok(())
        } else {
            Err(Error::Forbidden)
        }
    }

    fn browser_session(
        &self,
        id: Option<tower_sessions::session::Id>,
        expiry: i64,
    ) -> Result<Session, Error> {
        let expiry =
            time::OffsetDateTime::from_unix_timestamp(expiry).map_err(|_| Error::Unavailable)?;
        Ok(Session::new(
            id,
            self.store.clone(),
            Some(Expiry::AtDateTime(expiry)),
        ))
    }

    pub async fn login(&self, _headers: &HeaderMap) -> Result<BrowserResponse, Error> {
        let current = now()?;
        let login = self.provider.login().await?;
        let browser = self.browser_session(None, current + LOGIN_TTL)?;
        browser
            .insert("purpose", "login")
            .await
            .map_err(|_| Error::Unavailable)?;
        browser.save().await.map_err(|_| Error::OutcomeUnknown)?;
        let id = browser.id().ok_or(Error::Unavailable)?;
        let secrets = self.vault.seal(
            Purpose::Challenge,
            &ChallengeSecrets {
                browser_id: id.to_string(),
                pending: login.pending,
            },
        )?;
        let mut tx = self.begin().await?;
        let maximum: i64 = sqlx::query_scalar(
            "SELECT max_challenges FROM identity_admission WHERE singleton FOR UPDATE",
        )
        .fetch_one(&mut *tx)
        .await?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM identity_login_challenges")
            .fetch_one(&mut *tx)
            .await?;
        if count >= maximum || count >= MAX_SESSION_ROWS {
            tx.rollback().await?;
            browser.flush().await.map_err(|_| Error::Unavailable)?;
            return Err(Error::Unavailable);
        }
        sqlx::query("INSERT INTO identity_login_challenges (browser_id,state_hash,expires_at,secrets) VALUES ($1,$2,$3,$4)")
            .bind(id.to_string()).bind(Sha256::digest(login.state.as_bytes()).as_slice())
            .bind(current + LOGIN_TTL).bind(secrets).execute(&mut *tx).await?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(BrowserResponse {
            location: login.location,
            set_cookie: vec![session_cookie(id, LOGIN_TTL)],
        })
    }

    pub async fn callback(
        &self,
        query: &CallbackQuery,
        headers: &HeaderMap,
    ) -> Result<BrowserResponse, Error> {
        let current = now()?;
        let state = query
            .state
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or(Error::Unauthenticated)?;
        if query
            .iss
            .as_ref()
            .is_some_and(|issuer| issuer != self.config.issuer.as_str())
            || query.error.as_ref().is_some_and(|e| e.len() > 128)
            || query
                .error_description
                .as_ref()
                .is_some_and(|e| e.len() > 1024)
            || query.session_state.as_ref().is_some_and(|e| e.len() > 256)
        {
            return Err(Error::Unauthenticated);
        }
        let browser_id = cookie_id(headers)?;
        let browser = self.browser_session(Some(browser_id), current + LOGIN_TTL)?;
        if browser
            .get::<String>("purpose")
            .await
            .map_err(|_| Error::Unavailable)?
            .as_deref()
            != Some("login")
        {
            return Err(Error::Unauthenticated);
        }
        let mut tx = self.begin().await?;
        let encrypted: Option<String> = sqlx::query_scalar("DELETE FROM identity_login_challenges WHERE browser_id=$1 AND state_hash=$2 AND expires_at>$3 RETURNING secrets")
            .bind(browser_id.to_string()).bind(Sha256::digest(state.as_bytes()).as_slice()).bind(current)
            .fetch_optional(&mut *tx).await?;
        let encrypted = encrypted.ok_or(Error::Unauthenticated)?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        let challenge: ChallengeSecrets = self.vault.open(Purpose::Challenge, &encrypted)?;
        if challenge.browser_id != browser_id.to_string() || query.error.is_some() {
            return Err(Error::Unauthenticated);
        }
        let code = query
            .code
            .as_deref()
            .filter(|c| !c.is_empty() && c.len() <= 4096)
            .ok_or(Error::Unauthenticated)?;
        let original_nonce = challenge
            .pending
            .nonce
            .clone()
            .ok_or(Error::Unauthenticated)?;
        let token = self
            .provider
            .exchange_code(code, state, query.iss.as_deref(), &challenge.pending)
            .await?;
        let claims = token.identity.ok_or(Error::Unauthenticated)?;
        let issuer = claims.issuer;
        let subject = claims.subject;
        let ttl = self.config.session_ttl.as_secs() as i64;
        let authenticated_browser = self.browser_session(None, current + ttl)?;
        let public_id = Uuid::new_v4().to_string();
        authenticated_browser
            .insert(SESSION_KEY, &public_id)
            .await
            .map_err(|_| Error::Unavailable)?;
        authenticated_browser
            .save()
            .await
            .map_err(|_| Error::OutcomeUnknown)?;
        let authenticated_id = authenticated_browser.id().ok_or(Error::Unavailable)?;
        let mut csrf = Zeroizing::new([0u8; 32]);
        getrandom::fill(csrf.as_mut()).map_err(|_| Error::Unavailable)?;
        let credentials = self.vault.seal(
            Purpose::Credentials,
            &Credentials {
                session_id: public_id.clone(),
                issuer: issuer.clone(),
                subject: subject.clone(),
                generation: 0,
                refresh_token: token.refresh_token,
                original_nonce,
                auth_time: claims.auth_time,
                csrf: URL_SAFE_NO_PAD.encode(csrf.as_ref()),
            },
        )?;
        let mut tx = self.begin().await?;
        let maximum: i64 = sqlx::query_scalar(
            "SELECT max_sessions FROM identity_admission WHERE singleton FOR UPDATE",
        )
        .fetch_one(&mut *tx)
        .await?;
        let total: i64 = sqlx::query_scalar("SELECT count(*) FROM identity_sessions")
            .fetch_one(&mut *tx)
            .await?;
        if total >= maximum || total >= MAX_SESSION_ROWS {
            return Err(Error::Unavailable);
        }
        let member = sqlx::query("SELECT u.id,m.tenant_id FROM identity_users u JOIN identity_memberships m ON m.user_id=u.id WHERE u.issuer=$1 AND u.subject=$2 AND m.active AND m.is_default FOR SHARE OF m")
            .bind(&issuer).bind(&subject).fetch_optional(&mut *tx).await?.ok_or(Error::Forbidden)?;
        let user_id: String = member.try_get("id")?;
        let tenant_id: String = member.try_get("tenant_id")?;
        let existing: i64 = sqlx::query_scalar("SELECT count(*) FROM identity_sessions WHERE user_id=$1 AND tenant_id=$2 AND revoked_at IS NULL AND expires_at>$3")
            .bind(&user_id).bind(&tenant_id).bind(current).fetch_one(&mut *tx).await?;
        if existing >= 20 {
            return Err(Error::Unavailable);
        }
        sqlx::query("INSERT INTO identity_sessions (id,browser_id,user_id,tenant_id,created_at,expires_at,credentials) VALUES ($1,$2,$3,$4,$5,$6,$7)")
            .bind(&public_id).bind(authenticated_id.to_string()).bind(user_id).bind(tenant_id)
            .bind(current).bind(current + ttl).bind(credentials).execute(&mut *tx).await?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(BrowserResponse {
            location: "/me".into(),
            set_cookie: vec![session_cookie(authenticated_id, ttl)],
        })
    }

    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        csrf_required: bool,
    ) -> Result<Identity, Error> {
        let current = now()?;
        let browser_id = cookie_id(headers)?;
        let browser = self.browser_session(
            Some(browser_id),
            current + self.config.session_ttl.as_secs() as i64,
        )?;
        let public_id: String = browser
            .get(SESSION_KEY)
            .await
            .map_err(|_| Error::Unavailable)?
            .ok_or(Error::Unauthenticated)?;
        if public_id.len() != 36 {
            return Err(Error::Unauthenticated);
        }
        let mut tx = self.begin().await?;
        let row = sqlx::query("SELECT s.id,s.user_id,s.tenant_id,s.expires_at,s.generation,s.refresh_state,s.refresh_attempt,s.credentials,u.issuer,u.subject,m.permissions FROM identity_sessions s JOIN identity_users u ON u.id=s.user_id JOIN identity_memberships m ON m.user_id=s.user_id AND m.tenant_id=s.tenant_id WHERE s.id=$1 AND s.browser_id=$2 AND s.revoked_at IS NULL AND s.expires_at>$3 AND m.active")
            .bind(&public_id).bind(browser_id.to_string()).bind(current).fetch_optional(&mut *tx).await?.ok_or(Error::Unauthenticated)?;
        let state: String = row.try_get("refresh_state")?;
        let generation: i64 = row.try_get("generation")?;
        let attempt: Option<String> = row.try_get("refresh_attempt")?;
        if !self.usable_state(&state, attempt.as_deref()) {
            return Err(Error::Unauthenticated);
        }
        let credentials: Credentials = self
            .vault
            .open(Purpose::Credentials, row.try_get("credentials")?)?;
        let issuer: String = row.try_get("issuer")?;
        let subject: String = row.try_get("subject")?;
        if credentials.session_id != public_id
            || credentials.issuer != issuer
            || credentials.subject != subject
            || credentials.generation != generation - i64::from(state == "in_flight")
        {
            return Err(Error::Unauthenticated);
        }
        if csrf_required
            && (single_header(headers, "origin")? != self.config.app_origin
                || !bool::from(
                    single_header(headers, CSRF_HEADER)?
                        .as_bytes()
                        .ct_eq(credentials.csrf.as_bytes()),
                ))
        {
            return Err(Error::Forbidden);
        }
        Ok(Identity {
            user_id: row.try_get("user_id")?,
            tenant_id: row.try_get("tenant_id")?,
            issuer,
            subject,
            session_id: public_id,
            permissions: row.try_get("permissions")?,
            expires_at: row.try_get("expires_at")?,
            csrf: credentials.csrf,
        })
    }

    pub async fn refresh(&self, headers: &HeaderMap) -> Result<(), Error> {
        let identity = self.authenticate(headers, true).await?;
        let current = now()?;
        let attempt = Uuid::new_v4().to_string();
        {
            let mut active = self.active_refresh.lock().map_err(|_| Error::Unavailable)?;
            if active.len() >= 64 {
                return Err(Error::Unavailable);
            }
            active.insert(attempt.clone());
        }
        let _active = ActiveRefresh {
            set: self.active_refresh.clone(),
            attempt: attempt.clone(),
        };
        let mut tx = self.begin().await?;
        self.lock_session_owner(&mut tx, &identity).await?;
        self.authorize_connection(&mut tx, &identity).await?;
        let row = sqlx::query("UPDATE identity_sessions SET refresh_state='in_flight',refresh_attempt=$2,refresh_started_at=$3,generation=generation+1 WHERE id=$1 AND user_id=$4 AND tenant_id=$5 AND refresh_state='ready' AND revoked_at IS NULL AND expires_at>$3 RETURNING credentials,generation")
            .bind(&identity.session_id).bind(&attempt).bind(current).bind(&identity.user_id).bind(&identity.tenant_id)
            .fetch_optional(&mut *tx).await?.ok_or(Error::Conflict)?;
        let generation: i64 = row.try_get("generation")?;
        let mut credentials: Credentials = self
            .vault
            .open(Purpose::Credentials, row.try_get("credentials")?)?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        let response = self
            .provider
            .exchange_refresh(
                credentials.refresh_token.clone(),
                &credentials.original_nonce,
            )
            .await;
        let token = match response {
            Ok(token) => token,
            Err(error) => {
                let rejected = matches!(error, crate::provider_contract::RefreshFailure::Rejected);
                self.fail_refresh(&identity.session_id, &attempt, generation, rejected)
                    .await?;
                return Err(if rejected {
                    Error::Unauthenticated
                } else {
                    Error::OutcomeUnknown
                });
            }
        };
        if bool::from(
            token
                .refresh_token
                .as_bytes()
                .ct_eq(credentials.refresh_token.as_bytes()),
        ) || token.identity.as_ref().is_some_and(|claims| {
            claims.subject != credentials.subject
                || claims.issuer != credentials.issuer
                || claims
                    .auth_time
                    .is_some_and(|time| Some(time) != credentials.auth_time)
        }) {
            self.fail_refresh(&identity.session_id, &attempt, generation, false)
                .await?;
            return Err(Error::OutcomeUnknown);
        }
        credentials.refresh_token = token.refresh_token;
        credentials.generation = generation;
        let encrypted = self.vault.seal(Purpose::Credentials, &credentials)?;
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, &identity).await?;
        let changed = sqlx::query("UPDATE identity_sessions SET credentials=$4,refresh_state='ready',refresh_started_at=NULL WHERE id=$1 AND refresh_attempt=$2 AND generation=$3 AND refresh_state='in_flight' AND revoked_at IS NULL AND expires_at>$5")
            .bind(&identity.session_id).bind(&attempt).bind(generation).bind(encrypted).bind(now()?)
            .execute(&mut *tx).await?.rows_affected();
        if changed != 1 {
            return Err(Error::Unauthenticated);
        }
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(())
    }

    async fn fail_refresh(
        &self,
        session: &str,
        attempt: &str,
        generation: i64,
        rejected: bool,
    ) -> Result<(), Error> {
        let mut tx = self.begin().await?;
        sqlx::query("UPDATE identity_sessions SET refresh_state=$4,refresh_started_at=NULL,revoked_at=$5,credentials='' WHERE id=$1 AND refresh_attempt=$2 AND generation=$3 AND revoked_at IS NULL")
            .bind(session).bind(attempt).bind(generation).bind(if rejected { "revoked" } else { "uncertain" })
            .bind(if rejected { Some(now()?) } else { None }).execute(&mut *tx).await?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)
    }

    /// Permanent local logout. Provider SSO logout is intentionally not invoked;
    /// the transport contract reports that separate outcome as not requested.
    pub async fn logout(&self, headers: &HeaderMap) -> Result<(), Error> {
        let identity = self.authenticate(headers, true).await?;
        self.revoke_session(&identity, &identity.session_id).await?;
        Ok(())
    }

    pub async fn list_sessions(&self, identity: &Identity) -> Result<Vec<SessionInfo>, Error> {
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, identity).await?;
        let rows = sqlx::query("SELECT id,created_at,expires_at FROM identity_sessions WHERE user_id=$1 AND tenant_id=$2 AND revoked_at IS NULL AND expires_at>$3 ORDER BY created_at,id LIMIT 50")
            .bind(&identity.user_id).bind(&identity.tenant_id).bind(now()?).fetch_all(&mut *tx).await?;
        rows.into_iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                Ok(SessionInfo {
                    current: id == identity.session_id,
                    id,
                    created_at: row.try_get("created_at")?,
                    expires_at: row.try_get("expires_at")?,
                })
            })
            .collect()
    }

    pub async fn revoke_session(
        &self,
        identity: &Identity,
        session_id: &str,
    ) -> Result<bool, Error> {
        if session_id.len() != 36 {
            return Err(Error::NotFound);
        }
        let mut tx = self.begin().await?;
        self.lock_session_owner(&mut tx, identity).await?;
        self.authorize_connection(&mut tx, identity).await?;
        let affected = sqlx::query("UPDATE identity_sessions SET revoked_at=COALESCE(revoked_at,$4),refresh_state='revoked',refresh_started_at=NULL,generation=generation+1,credentials='' WHERE id=$1 AND user_id=$2 AND tenant_id=$3")
            .bind(session_id).bind(&identity.user_id).bind(&identity.tenant_id).bind(now()?)
            .execute(&mut *tx).await?.rows_affected();
        if affected != 1 {
            return Err(Error::NotFound);
        }
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(session_id == identity.session_id)
    }

    pub async fn revoke_all(&self, identity: &Identity) -> Result<(), Error> {
        let mut tx = self.begin().await?;
        self.lock_session_owner(&mut tx, identity).await?;
        self.authorize_connection(&mut tx, identity).await?;
        sqlx::query("UPDATE identity_sessions SET revoked_at=COALESCE(revoked_at,$3),refresh_state='revoked',refresh_started_at=NULL,generation=generation+1,credentials='' WHERE user_id=$1 AND tenant_id=$2 AND revoked_at IS NULL")
            .bind(&identity.user_id).bind(&identity.tenant_id).bind(now()?).execute(&mut *tx).await?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(())
    }

    pub async fn profile(&self, identity: &Identity) -> Result<Profile, Error> {
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, identity).await?;
        Ok(identity_domain::profile(&mut tx, &identity.scope()).await?)
    }

    pub async fn preferences(&self, identity: &Identity) -> Result<Preferences, Error> {
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, identity).await?;
        Ok(identity_domain::preferences(&mut tx, &identity.scope()).await?)
    }

    pub async fn put_preferences(
        &self,
        identity: &Identity,
        preferences: &Preferences,
    ) -> Result<Preferences, Error> {
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, identity).await?;
        let result =
            identity_domain::put_preferences(&mut tx, &identity.scope(), preferences).await?;
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(result)
    }

    pub async fn users(
        &self,
        identity: &Identity,
        limit: u32,
        offset: u32,
    ) -> Result<UserPage, Error> {
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, identity).await?;
        Ok(identity_domain::users(&mut tx, &identity.scope(), limit, offset).await?)
    }

    pub async fn user(&self, identity: &Identity, user_id: &str) -> Result<User, Error> {
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, identity).await?;
        Ok(identity_domain::user(&mut tx, &identity.scope(), user_id).await?)
    }

    pub async fn permissions(&self, identity: &Identity) -> Result<Vec<String>, Error> {
        let mut tx = self.begin().await?;
        self.authorize_connection(&mut tx, identity).await?;
        Ok(identity_domain::permissions(&mut tx, &identity.scope()).await?)
    }

    /// Bounded periodic cleanup under the caller's existing supervisor. Expired
    /// sessions retain closed/uncertain outcome metadata for seven days; removed
    /// credentials are never made retryable. No task is spawned here.
    pub async fn cleanup_expired(&self, limit: u32) -> Result<CleanupCounts, Error> {
        if !(1..=256).contains(&limit) {
            return Err(Error::Invalid);
        }
        let current = now()?;
        let mut tx = self.begin().await?;
        let challenges = sqlx::query("DELETE FROM identity_login_challenges WHERE browser_id IN (SELECT browser_id FROM identity_login_challenges WHERE expires_at<=$1 ORDER BY expires_at LIMIT $2)")
            .bind(current).bind(i64::from(limit)).execute(&mut *tx).await?.rows_affected();
        let sessions = sqlx::query("DELETE FROM identity_sessions WHERE id IN (SELECT id FROM identity_sessions WHERE expires_at<$1 ORDER BY expires_at LIMIT $2)")
            .bind(current - 7 * 86_400).bind(i64::from(limit)).execute(&mut *tx).await?.rows_affected();
        let browser_sessions = sqlx::query("DELETE FROM identity_browser_sessions WHERE id IN (SELECT id FROM identity_browser_sessions WHERE expiry_date<=to_timestamp($1::double precision) ORDER BY expiry_date LIMIT $2)")
            .bind(current).bind(i64::from(limit)).execute(&mut *tx).await?.rows_affected();
        tx.commit().await.map_err(|_| Error::OutcomeUnknown)?;
        Ok(CleanupCounts {
            challenges,
            sessions,
            browser_sessions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::URL_SAFE;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn invalid_session_key_does_not_poll_provider_startup() {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .min_connections(0)
            .max_connections(1)
            .connect_lazy("postgres://unused@127.0.0.1:1/unused")
            .unwrap();
        let config = Config::new(
            "https://issuer.example/realm",
            "test-client",
            "https://app.example/auth/callback",
            "https://app.example",
        )
        .unwrap();
        let polls = AtomicUsize::new(0);
        let provider = || async {
            polls.fetch_add(1, Ordering::SeqCst);
            Err::<provider::NativeProvider, _>(Error::Unavailable)
        };

        let invalid = Services::start_with_provider(
            pool.clone(),
            config.clone(),
            provider(),
            "invalid-key".into(),
        )
        .await;
        assert!(matches!(invalid, Err(Error::InvalidConfiguration)));
        assert_eq!(polls.load(Ordering::SeqCst), 0);

        // A valid local configuration reaches the provider exactly once. Its
        // categorical failure prevents any PostgreSQL operation in this test.
        let valid = Services::start_with_provider(
            pool.clone(),
            config,
            provider(),
            base64::Engine::encode(&URL_SAFE, [7u8; 32]),
        )
        .await;
        assert!(matches!(valid, Err(Error::Unavailable)));
        assert_eq!(polls.load(Ordering::SeqCst), 1);
        assert_eq!(pool.size(), 0);
        pool.close().await;
    }
}
