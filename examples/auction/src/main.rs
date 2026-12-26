//! A program with its own command line and lifecycle. It owns signals and the
//! listener; the APIKit commands are one of its subcommands.
//!
//! ```sh
//! AUCTION_KEY=... auction 127.0.0.1:8080         # serve
//! AUCTION_HOSTS=auction.example AUCTION_KEY=... auction 0.0.0.0:80
//! AUCTION_KEY=... auction api test --all --local --allow-write
//! AUCTION_KEY=... auction api preflight --config examples/auction/apikit.preflight.json --allow-write
//! ```
#![forbid(unsafe_code)]
use apikit::core::CancellationToken;
use apikit_auction::{application, services, suite};
use apikit_auction::{application, run, services, suite};
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1).peekable();
    if arguments.peek().is_some_and(|argument| argument == "api") {
        return apikit_cli::run_with_factory_services_from(
            application,
            suite(),
            services(),
            arguments,
        )
        .await
        .into();
    }
    let address = std::env::args().nth(1);
    match serve(address.as_deref().unwrap_or("127.0.0.1:8080")).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("auction: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve(address: &str) -> Result<(), Box<dyn std::error::Error>> {
    let running = application().build().await?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    println!("listening on {}", listener.local_addr()?);
    let stop = CancellationToken::new();
    let signal = stop.clone();
    tokio::spawn(async move {
        apikit::shutdown_signal().await;
        signal.cancel();
    });
    run(running, listener, stop).await?;
    Ok(())
}
