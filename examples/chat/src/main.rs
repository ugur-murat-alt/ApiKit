//! `CHAT_KEY_ADA=... CHAT_KEY_BOB=... chat 127.0.0.1:8080`
//!
//! Behind a proxy add its address or network, `CHAT_PROXIES=10.0.0.0/8,::1`.
#![forbid(unsafe_code)]

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::args().nth(1);
    let proxies = std::env::var("CHAT_PROXIES").unwrap_or_default();
    let proxies = proxies
        .split(',')
        .map(str::trim)
        .filter(|it| !it.is_empty());
    let proxies = apikit::TrustedProxies::new(proxies)?;
    let running = apikit_chat::application(proxies).build().await?;
    let listener =
        tokio::net::TcpListener::bind(address.as_deref().unwrap_or("127.0.0.1:8080")).await?;
    println!("listening on {}", listener.local_addr()?);
    let stop = apikit::core::CancellationToken::new();
    let signal = stop.clone();
    tokio::spawn(async move {
        apikit::shutdown_signal().await;
        signal.cancel();
    });
    running.serve_listener_with_shutdown(listener, stop).await?;
    Ok(())
}
