use crate::Error;
use std::time::Duration;
use url::Url;

#[derive(Clone, Debug)]
pub struct Config {
    pub(crate) issuer: Url,
    pub(crate) client_id: String,
    pub(crate) redirect_uri: Url,
    pub(crate) app_origin: String,
    pub(crate) schema: String,
    pub(crate) root_certificate_pem: Option<Vec<u8>>,
    pub(crate) session_ttl: Duration,
}

impl Config {
    /// Offline validation only. All origins and callback destinations belong to
    /// the operator; no incoming request selects a provider or tenant.
    pub fn new(
        issuer: impl Into<String>,
        client_id: impl Into<String>,
        redirect_uri: impl Into<String>,
        app_origin: impl Into<String>,
    ) -> Result<Self, Error> {
        let issuer = https_url(&issuer.into())?;
        let client_id = client_id.into();
        let redirect_uri = https_url(&redirect_uri.into())?;
        let app = https_url(&app_origin.into())?;
        if client_id.is_empty()
            || client_id.len() > 128
            || client_id.chars().any(char::is_control)
            || !matches!(app.path(), "" | "/")
            || redirect_uri.origin() != app.origin()
            || redirect_uri.path() != "/auth/callback"
        {
            return Err(Error::InvalidConfiguration);
        }
        Ok(Self {
            issuer,
            client_id,
            redirect_uri,
            app_origin: app.origin().ascii_serialization(),
            schema: "public".into(),
            root_certificate_pem: None,
            session_ttl: Duration::from_secs(3600),
        })
    }

    pub fn with_root_certificate_pem(mut self, pem: Vec<u8>) -> Result<Self, Error> {
        if pem.is_empty() || pem.len() > 64 * 1024 {
            return Err(Error::InvalidConfiguration);
        }
        reqwest::Certificate::from_pem(&pem).map_err(|_| Error::InvalidConfiguration)?;
        self.root_certificate_pem = Some(pem);
        Ok(self)
    }

    pub fn with_schema(mut self, schema: impl Into<String>) -> Result<Self, Error> {
        let schema = schema.into();
        if !identity_domain::valid_schema(&schema) {
            return Err(Error::InvalidConfiguration);
        }
        self.schema = schema;
        Ok(self)
    }

    pub fn with_session_ttl(mut self, duration: Duration) -> Result<Self, Error> {
        if !(60..=86_400).contains(&duration.as_secs()) {
            return Err(Error::InvalidConfiguration);
        }
        self.session_ttl = duration;
        Ok(self)
    }

    pub fn schema(&self) -> &str {
        &self.schema
    }

    pub fn issuer(&self) -> &str {
        self.issuer.as_str()
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }
    pub fn redirect_uri(&self) -> &str {
        self.redirect_uri.as_str()
    }
    pub fn root_certificate_pem(&self) -> Option<&[u8]> {
        self.root_certificate_pem.as_deref()
    }

    pub fn app_origin(&self) -> &str {
        &self.app_origin
    }
}

fn https_url(value: &str) -> Result<Url, Error> {
    if value.len() > 2048 {
        return Err(Error::InvalidConfiguration);
    }
    let url = Url::parse(value).map_err(|_| Error::InvalidConfiguration)?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err(Error::InvalidConfiguration);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_and_callback_are_operator_pinned_https() {
        let make =
            |issuer, redirect| Config::new(issuer, "client", redirect, "https://app.example");
        assert!(make(
            "https://issuer.example/realm",
            "https://app.example/auth/callback"
        )
        .is_ok());
        for issuer in [
            "http://issuer.example",
            "https://u:p@issuer.example",
            "https://issuer.example/#x",
        ] {
            assert!(make(issuer, "https://app.example/auth/callback").is_err());
        }
        assert!(make(
            "https://issuer.example",
            "https://other.example/auth/callback"
        )
        .is_err());
    }
}
