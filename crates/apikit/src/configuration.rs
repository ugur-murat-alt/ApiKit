//! Explicit adapter from the typed core settings to the existing HTTP config.
pub use apikit_core::configuration::{ConfigError, ConfigurationManager, Profile, Settings};

impl TryFrom<&Settings> for crate::Config {
    type Error = ConfigError;

    fn try_from(settings: &Settings) -> Result<Self, Self::Error> {
        settings.validate()?;
        Ok(Self {
            request_timeout: settings.request_timeout(),
            max_concurrent_requests: settings.max_concurrent_requests,
            max_body_bytes: settings.max_body_bytes,
        })
    }
}
