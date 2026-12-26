//! `RECORDINGS_KEY_ADA=... RECORDINGS_KEY_BOB=... recordings FOLDER 127.0.0.1:8080`
#![forbid(unsafe_code)]

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let folder = arguments.next().ok_or("which folder?")?;
    let address = arguments.next().and_then(|it| it.into_string().ok());
    let running = apikit_recordings::application(folder.into())
        .build()
        .await?;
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
