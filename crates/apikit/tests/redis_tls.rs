#![cfg(feature = "cache-redis")]

use apikit::{
    core::{Registry, Resource},
    integrations::redis::{RedisCacheConfig, RedisCacheResource},
};
use std::{process::Command, sync::Arc, time::Duration};
use tokio::io::AsyncReadExt;

// Keep this test in its own integration-test process: a provider installed by
// an unrelated HTTP test would hide a broken standalone cache-redis feature.
#[test]
fn redis_provider_is_selected_only_by_tls_use() {
    const CHILD: &str = "APIKIT_REDIS_TLS_REGRESSION_CHILD";
    const URL_ENV: &str = "APIKIT_REDIS_TLS_REGRESSION_URL";
    let mode = std::env::var(CHILD).ok();
    if mode.is_none() {
        // Configure the resource only in a child environment; no test mutates
        // the shared process environment while other runtime threads execute.
        for mode in ["automatic", "application-selected"] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "redis_provider_is_selected_only_by_tls_use"])
                .env(CHILD, mode)
                .env(URL_ENV, "redis://127.0.0.1:0/")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "isolated provider regression ({mode}) failed: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
        return;
    }

    assert!(rustls::crypto::CryptoProvider::get_default().is_none());
    let selected = (mode.as_deref() == Some("application-selected")).then(|| {
        // An application may initialize its native provider before APIKit.
        // Capture its exact identity; neither plaintext nor TLS may replace it.
        let _config = rustls::ClientConfig::builder();
        rustls::crypto::CryptoProvider::get_default()
            .unwrap()
            .clone()
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let resource = RedisCacheResource::from_env(
                URL_ENV,
                RedisCacheConfig {
                    connections: 1,
                    connect_timeout: Duration::from_secs(1),
                    ..Default::default()
                },
            )
            .allow_unencrypted_test_connection();
            assert!(resource.start(&Registry::default()).await.is_err());
            // Even a failed plaintext startup previously installed ring as
            // the process-wide provider. Leave this decision to the app/TLS.
            assert_provider_unchanged(selected.as_ref());
            native_tls_requires_a_completed_handshake(selected.as_ref()).await;
        });
}

fn assert_provider_unchanged(expected: Option<&Arc<rustls::crypto::CryptoProvider>>) {
    match expected {
        Some(expected) => assert!(Arc::ptr_eq(
            rustls::crypto::CryptoProvider::get_default().unwrap(),
            expected
        )),
        None => assert!(rustls::crypto::CryptoProvider::get_default().is_none()),
    }
}

async fn native_tls_requires_a_completed_handshake(
    selected: Option<&Arc<rustls::crypto::CryptoProvider>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let client = redis::Client::open(format!("rediss://{address}/")).unwrap();
    // Constructing a client must leave the application free to select a
    // provider before the first TLS operation.
    assert_provider_unchanged(selected);
    let config = redis::AsyncConnectionConfig::new()
        .set_connection_timeout(Duration::from_secs(2))
        .set_response_timeout(Duration::from_secs(2));

    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            client.get_multiplexed_async_connection_with_config(&config),
            async {
                let (mut peer, _) = listener.accept().await.unwrap();
                let mut header = [0; 5];
                peer.read_exact(&mut header).await.unwrap();
                assert_eq!(header[0], 22, "the first record must be a TLS handshake");
                // Closing the owned peer without a valid TLS handshake must
                // fail the connection; a rediss URL never downgrades to RESP.
            }
        )
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    if selected.is_some() {
        assert_provider_unchanged(selected);
    }
}
