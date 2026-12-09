//! Typed, explicitly loaded configuration. No watcher or implicit I/O.
use crate::{
    resilience::{valid_name, validate_policies, DependencyPolicy},
    secrets::SecretRef,
};
use serde::Deserialize;
use std::{collections::BTreeMap, io::Read, path::Path, time::Duration};
use tokio::sync::Semaphore;

const MAX_FILE_BYTES: usize = 256 * 1024;
const MAX_ENV_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Dev,
    Test,
    Prod,
}

impl Profile {
    pub fn parse(value: &str) -> Result<Self, ConfigError> {
        match value {
            "dev" => Ok(Self::Dev),
            "test" => Ok(Self::Test),
            "prod" => Ok(Self::Prod),
            _ => Err(ConfigError::InvalidProfile),
        }
    }
}

/// Errors intentionally omit paths, raw input, variable values and parser
/// diagnostics, which may contain credentials accidentally placed in config.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("invalid or missing configuration profile")]
    InvalidProfile,
    #[error("configuration file unavailable")]
    File,
    #[error("configuration input exceeds size limit")]
    TooLarge,
    #[error("invalid configuration document")]
    Document,
    #[error("invalid configuration environment value")]
    Environment,
    #[error("invalid configuration limits or references")]
    Invalid,
}

#[derive(Clone)]
pub struct Settings {
    pub profile: Profile,
    pub request_timeout_ms: u64,
    pub max_concurrent_requests: usize,
    pub max_body_bytes: usize,
    pub dependencies: BTreeMap<String, DependencyPolicy>,
    pub secrets: BTreeMap<String, SecretRef>,
}

// Do not dump arbitrary dependency or secret aliases in diagnostics.
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("profile", &self.profile)
            .field("request_timeout_ms", &self.request_timeout_ms)
            .field("max_concurrent_requests", &self.max_concurrent_requests)
            .field("max_body_bytes", &self.max_body_bytes)
            .field("dependency_count", &self.dependencies.len())
            .field("secret_count", &self.secrets.len())
            .finish()
    }
}

impl Settings {
    pub fn defaults(profile: Profile) -> Self {
        let (timeout, concurrency, body) = match profile {
            Profile::Dev => (10_000, 128, 2 * 1024 * 1024),
            Profile::Test => (5_000, 32, 2 * 1024 * 1024),
            Profile::Prod => (10_000, 64, 1024 * 1024),
        };
        Self {
            profile,
            request_timeout_ms: timeout,
            max_concurrent_requests: concurrency,
            max_body_bytes: body,
            dependencies: BTreeMap::new(),
            secrets: BTreeMap::new(),
        }
    }

    pub fn request_timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(1..=3_600_000).contains(&self.request_timeout_ms)
            || !(1..=Semaphore::MAX_PERMITS).contains(&self.max_concurrent_requests)
            || self.max_body_bytes == 0
            || self.secrets.len() > 128
            || self.secrets.keys().any(|name| !valid_name(name))
        {
            return Err(ConfigError::Invalid);
        }
        validate_policies(&self.dependencies).map_err(|_| ConfigError::Invalid)
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Patch {
    request_timeout_ms: Option<u64>,
    max_concurrent_requests: Option<usize>,
    max_body_bytes: Option<usize>,
    dependencies: Option<BTreeMap<String, DependencyPolicy>>,
    secrets: Option<BTreeMap<String, SecretRef>>,
}

impl Patch {
    fn apply(self, settings: &mut Settings) {
        if let Some(value) = self.request_timeout_ms {
            settings.request_timeout_ms = value;
        }
        if let Some(value) = self.max_concurrent_requests {
            settings.max_concurrent_requests = value;
        }
        if let Some(value) = self.max_body_bytes {
            settings.max_body_bytes = value;
        }
        if let Some(value) = self.dependencies {
            settings.dependencies = value;
        }
        if let Some(value) = self.secrets {
            settings.secrets = value;
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Document {
    base: Patch,
    dev: Patch,
    test: Patch,
    prod: Patch,
}

pub struct ConfigurationManager;

impl ConfigurationManager {
    /// The profile is explicitly selected; no fallback to dev on bad input.
    /// File reading is synchronous: invoke before starting the runtime, or
    /// arrange owned blocking I/O yourself. No file is opened when None.
    pub fn load(profile: Profile, file: Option<&Path>) -> Result<Settings, ConfigError> {
        let bytes = file
            .map(|path| {
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .map_err(|_| ConfigError::File)?
                    .take((MAX_FILE_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|_| ConfigError::File)?;
                Ok::<_, ConfigError>(bytes)
            })
            .transpose()?;
        Self::load_with(profile, bytes.as_deref(), process_env)
    }

    /// Require APIKIT_PROFILE; selecting a profile is never inferred from
    /// build mode, hostname, a configuration file or a request.
    pub fn load_from_environment(file: Option<&Path>) -> Result<Settings, ConfigError> {
        let profile = process_env("APIKIT_PROFILE")?.ok_or(ConfigError::InvalidProfile)?;
        Self::load(Profile::parse(&profile)?, file)
    }

    /// Defaults < base file < selected profile < allowlisted environment.
    /// Maps replace as a whole, not deep-merge; an empty map clears a layer.
    /// Injection supports tests without mutating process-global environment.
    pub fn load_with(
        profile: Profile,
        file: Option<&[u8]>,
        read_env: impl Fn(&str) -> Result<Option<String>, ConfigError>,
    ) -> Result<Settings, ConfigError> {
        let mut settings = Settings::defaults(profile);
        if let Some(bytes) = file {
            if bytes.len() > MAX_FILE_BYTES {
                return Err(ConfigError::TooLarge);
            }
            let document: Document =
                serde_json::from_slice(bytes).map_err(|_| ConfigError::Document)?;
            document.base.apply(&mut settings);
            match profile {
                Profile::Dev => document.dev,
                Profile::Test => document.test,
                Profile::Prod => document.prod,
            }
            .apply(&mut settings);
        }
        let read = |name| {
            let value = read_env(name)?;
            if value.as_ref().is_some_and(|v| v.len() > MAX_ENV_BYTES) {
                return Err(ConfigError::TooLarge);
            }
            Ok(value)
        };
        if let Some(value) = read("APIKIT_REQUEST_TIMEOUT_MS")? {
            settings.request_timeout_ms = value.parse().map_err(|_| ConfigError::Environment)?;
        }
        if let Some(value) = read("APIKIT_MAX_CONCURRENT_REQUESTS")? {
            settings.max_concurrent_requests =
                value.parse().map_err(|_| ConfigError::Environment)?;
        }
        if let Some(value) = read("APIKIT_MAX_BODY_BYTES")? {
            settings.max_body_bytes = value.parse().map_err(|_| ConfigError::Environment)?;
        }
        if let Some(value) = read("APIKIT_DEPENDENCIES_JSON")? {
            settings.dependencies =
                serde_json::from_str(&value).map_err(|_| ConfigError::Environment)?;
        }
        if let Some(value) = read("APIKIT_SECRET_REFS_JSON")? {
            settings.secrets =
                serde_json::from_str(&value).map_err(|_| ConfigError::Environment)?;
        }
        settings.validate()?;
        Ok(settings)
    }
}

fn process_env(name: &str) -> Result<Option<String>, ConfigError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(ConfigError::Environment),
    }
}
