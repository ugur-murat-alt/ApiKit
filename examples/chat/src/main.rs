//! `CHAT_KEY_ADA=... CHAT_KEY_BOB=... chat 127.0.0.1:8080`
#![forbid(unsafe_code)]

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address = std::env::args().nth(1);
    let running = apikit_chat::application().build().await?;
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
