//! Shared reference configuration. This is authored infrastructure and is
//! counted on both sides of the APIKit/native comparison.

use identity_session::Config;
use serde::Deserialize;
use sqlx::{postgres::PgConnectOptions, ConnectOptions, PgPool};
use std::{io::Read, str::FromStr, time::Duration};

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub database_url: Option<String>,
    pub schema: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub app_origin: String,
    pub root_ca_pem: Option<String>,
    pub session_key_base64: Option<String>,
    pub isolated: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            database_url: None,
            schema: "e1_reference".into(),
            issuer: "https://localhost:18443/realms/e1".into(),
            client_id: "e1-reference".into(),
            client_secret: None,
            redirect_uri: "https://localhost:19443/auth/callback".into(),
            app_origin: "https://localhost:19443".into(),
            root_ca_pem: None,
            session_key_base64: None,
            isolated: false,
        }
    }
}

impl Settings {
    /// No service connection or credential fallback. Missing configuration is
    /// useful for offline discovery; resource startup still requires secrets.
    pub fn load() -> Result<Self, &'static str> {
        let value = match std::env::var_os("E1_CONFIG_FILE") {
            Some(path) => {
                let file =
                    std::fs::File::open(path).map_err(|_| "E1 configuration is unavailable")?;
                let mut bytes = Vec::new();
                file.take(65_537)
                    .read_to_end(&mut bytes)
                    .map_err(|_| "E1 configuration is unavailable")?;
                if bytes.len() > 65_536 {
                    return Err("E1 configuration exceeds its limit");
                }
                serde_json::from_slice(&bytes).map_err(|_| "E1 configuration is invalid")?
            }
            None => Self::default(),
        };
        if !identity_domain::valid_schema(&value.schema) {
            return Err("E1 schema configuration is invalid");
        }
        Ok(value)
    }

    pub fn session_config(&self) -> Result<Config, identity_session::Error> {
        let mut config = Config::new(
            &self.issuer,
            &self.client_id,
            &self.redirect_uri,
            &self.app_origin,
        )?
        .with_schema(self.schema.clone())?;
        if let Some(certificate) = &self.root_ca_pem {
            config = config.with_root_certificate_pem(certificate.as_bytes().to_vec())?;
        }
        Ok(config)
    }

    pub fn database_url(&self) -> Result<&str, &'static str> {
        self.database_url
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or("E1 database credential is unavailable")
    }

    pub fn provider_secret(&self) -> Result<&str, &'static str> {
        self.client_secret
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or("E1 provider credential is unavailable")
    }

    pub fn session_key(&self) -> Result<&str, &'static str> {
        self.session_key_base64
            .as_deref()
            .filter(|value| !value.is_empty())
            .ok_or("E1 session key is unavailable")
    }

    pub fn connection_options(&self, options: PgConnectOptions) -> PgConnectOptions {
        options
            .options([
                ("search_path", self.schema.as_str()),
                ("statement_timeout", "4500ms"),
                ("lock_timeout", "1500ms"),
            ])
            .disable_statement_logging()
    }

    /// Explicit fixture attestation is additional to the command's write opt-in.
    pub fn check_fixture(&self) -> Result<(), &'static str> {
        if !self.isolated || !self.schema.starts_with("e1_") {
            return Err("A disposable E1 schema and isolated configuration are required");
        }
        let options = PgConnectOptions::from_str(self.database_url()?)
            .map_err(|_| "E1 database configuration is invalid")?;
        if !matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1") {
            return Err("E1 fixtures require a loopback PostgreSQL service");
        }
        Ok(())
    }

    pub async fn native_pool(&self) -> Result<PgPool, &'static str> {
        let options = PgConnectOptions::from_str(self.database_url()?)
            .map_err(|_| "E1 database configuration is invalid")?;
        let options = self.connection_options(options);
        // Production paths require verified TLS. The only opt-out is the same
        // explicit disposable-loopback condition used by the APIKit adapter.
        let options = if self.isolated {
            self.check_fixture()?;
            options
        } else {
            options.ssl_mode(sqlx::postgres::PgSslMode::VerifyFull)
        };
        tokio::time::timeout(
            Duration::from_secs(15),
            sqlx::postgres::PgPoolOptions::new()
                .max_connections(8)
                .min_connections(0)
                .acquire_timeout(Duration::from_secs(2))
                .idle_timeout(Duration::from_secs(30))
                .connect_with(options),
        )
        .await
        .map_err(|_| "E1 database startup timed out")?
        .map_err(|_| "E1 database is unavailable")
    }
}
