//! Consumer of untouched pinned-generator output, using a disposable session
//! created by the real provider/browser acceptance driver.
use apikit_client::apis::{configuration::Configuration, default_api, Error};
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, ORIGIN};
use rustls::pki_types::{pem::PemObject, CertificateDer};
use serde::Deserialize;
use std::{io::Read, process::ExitCode, sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Context {
    base_url: String,
    root_ca_pem_file: String,
    cookie_name: String,
    cookie_value: String,
    csrf_token: String,
    expected_user_id: String,
}

fn configuration(context: &Context, authenticated: bool) -> Result<Configuration, &'static str> {
    let url = reqwest::Url::parse(&context.base_url).map_err(|_| "Invalid fixture URL")?;
    if url.scheme() != "https"
        || url.host_str() != Some("localhost")
        || context.cookie_name != "__Host-apikit-session"
    {
        return Err("SDK acceptance requires the disposable HTTPS fixture");
    }
    let pem = std::fs::read(&context.root_ca_pem_file).map_err(|_| "Fixture CA unavailable")?;
    let mut roots = rustls::RootCertStore::empty();
    for certificate in CertificateDer::pem_slice_iter(&pem) {
        roots
            .add(certificate.map_err(|_| "Invalid fixture CA")?)
            .map_err(|_| "Invalid fixture CA")?;
    }
    // Client-local provider, no process-global trust/provider mutation.
    #[allow(deprecated)]
    let mut tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|_| "Invalid TLS setup")?
    .with_root_certificates(roots)
    .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let mut headers = HeaderMap::new();
    headers.insert(
        ORIGIN,
        HeaderValue::from_str(&url.origin().ascii_serialization()).map_err(|_| "Invalid origin")?,
    );
    if authenticated {
        let mut cookie =
            HeaderValue::from_str(&format!("{}={}", context.cookie_name, context.cookie_value))
                .map_err(|_| "Invalid cookie")?;
        cookie.set_sensitive(true);
        headers.insert(COOKIE, cookie);
    }
    Ok(Configuration {
        base_path: context.base_url.clone(),
        client: reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .default_headers(headers)
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| "SDK HTTP setup failed")?,
        // The generated default also constructs an unconfigured HTTP client.
        // Specify its data fields so this consumer has exactly one client and
        // retains the explicit, client-local TLS provider and trust roots.
        user_agent: Some("APIKit identity acceptance".into()),
        basic_auth: None,
        oauth_access_token: None,
        bearer_access_token: None,
        api_key: None,
    })
}

fn status<T>(error: Error<T>, expected: u16) -> Result<(), &'static str> {
    match error {
        Error::ResponseError(response) if response.status.as_u16() == expected => {
            let body: serde_json::Value =
                serde_json::from_str(&response.content).map_err(|_| "Invalid problem response")?;
            if body["status"] != expected {
                return Err("Problem status mismatch");
            }
            Ok(())
        }
        _ => Err("Unexpected generated-client rejection"),
    }
}

async fn run(context: &Context) -> Result<(), &'static str> {
    let config = configuration(context, true)?;
    let anonymous = configuration(context, false)?;
    let profile = default_api::me(&config)
        .await
        .map_err(|_| "SDK profile read failed")?;
    if profile.id != context.expected_user_id {
        return Err("SDK identity mismatch");
    }
    status(
        default_api::me(&anonymous)
            .await
            .err()
            .ok_or("Anonymous SDK call was accepted")?,
        401,
    )?;
    let original = default_api::preferences(&config)
        .await
        .map_err(|_| "SDK preferences failed")?;
    let replacement = serde_json::from_value(
        serde_json::json!({"theme":"dark","locale":"tr","email_notifications":true}),
    )
    .map_err(|_| "SDK model invalid")?;
    let saved = default_api::replace_preferences(&config, &context.csrf_token, replacement)
        .await
        .map_err(|_| "SDK replacement failed")?;
    if saved.theme != "dark" || saved.locale != "tr" || !saved.email_notifications {
        return Err("SDK replacement mismatch");
    }
    if default_api::preferences(&config)
        .await
        .map_err(|_| "SDK persisted read failed")?
        != saved
    {
        return Err("SDK persistence mismatch");
    }
    status(
        default_api::replace_preferences(&config, "invalid-token", saved.clone())
            .await
            .err()
            .ok_or("Invalid SDK CSRF was accepted")?,
        403,
    )?;
    let update = serde_json::from_value(serde_json::json!({"display_name":"SDK Rust Profile"}))
        .map_err(|_| "SDK update model invalid")?;
    if default_api::update_profile(&config, &context.csrf_token, update)
        .await
        .map_err(|_| "SDK profile update failed")?
        .display_name
        != "SDK Rust Profile"
    {
        return Err("SDK profile update mismatch");
    }
    let grants = default_api::permissions(&config)
        .await
        .map_err(|_| "SDK grants failed")?;
    if !grants.iter().any(|grant| grant == "directory:read") {
        return Err("SDK grants mismatch");
    }
    if default_api::users(&config, Some(20), Some(0))
        .await
        .map_err(|_| "SDK directory failed")?
        .items
        .is_empty()
    {
        return Err("SDK directory was empty");
    }
    if default_api::user(&config, &context.expected_user_id)
        .await
        .map_err(|_| "SDK object failed")?
        .id
        != context.expected_user_id
    {
        return Err("SDK object mismatch");
    }
    if !default_api::sessions(&config)
        .await
        .map_err(|_| "SDK session list failed")?
        .iter()
        .any(|session| session.current)
    {
        return Err("SDK current session missing");
    }
    default_api::refresh(&config, &context.csrf_token)
        .await
        .map_err(|_| "SDK refresh failed")?;
    default_api::me(&config)
        .await
        .map_err(|_| "SDK refreshed session failed")?;
    default_api::replace_preferences(&config, &context.csrf_token, original)
        .await
        .map_err(|_| "SDK restore failed")?;
    // The browser owns navigation/code exchange. This explicit isolated call
    // proves the generated Rust transport accepts a bodyless303 without
    // following the provider or trying to deserialize a Problem success body.
    default_api::login(&config)
        .await
        .map_err(|_| "SDK redirect response failed")?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = async {
        let path = std::env::var_os("E1_SDK_CONTEXT_FILE").ok_or("Missing private SDK context")?;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .map_err(|_| "SDK context unavailable")?
            .take(16_385)
            .read_to_end(&mut bytes)
            .map_err(|_| "SDK context unavailable")?;
        if bytes.len() > 16_384 {
            return Err("SDK context too large");
        }
        let context: Context = serde_json::from_slice(&bytes).map_err(|_| "Invalid SDK context")?;
        tokio::time::timeout(Duration::from_secs(25), run(&context))
            .await
            .map_err(|_| "SDK acceptance deadline expired")?
    }
    .await;
    match result {
        Ok(()) => {
            println!(
                "{}",
                serde_json::json!({"status":"passed","operations":["GET /auth/login","GET /me","PATCH /me","GET /me/preferences","PUT /me/preferences","GET /me/permissions","GET /me/sessions","GET /users","GET /users/{user_id}","POST /auth/refresh"]})
            );
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
