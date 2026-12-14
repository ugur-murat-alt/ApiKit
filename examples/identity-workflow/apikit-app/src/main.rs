#![forbid(unsafe_code)]
use identity_apikit::{application, settings::Settings, CLEANUP};
use std::{net::SocketAddr, process::ExitCode, time::Duration};

#[tokio::main]
async fn main() -> ExitCode {
    let settings = match Settings::load() {
        Ok(settings) => settings,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(3);
        }
    };
    let args: Vec<String> = std::env::args().collect();
    #[cfg(feature = "cli")]
    if args.get(1).map(String::as_str) != Some("serve")
        || args.iter().any(|arg| arg == "--help" || arg == "-h")
    {
        return ExitCode::from(
            apikit_cli::run_with_factory(
                move || application(settings.clone()),
                apikit_cli::TestSuite::new(),
            )
            .await,
        );
    }
    let address: SocketAddr = match args.as_slice() {
        [_, command] if command == "serve" => "127.0.0.1:8080".parse().expect("static loopback"),
        [_, command, flag, value] if command == "serve" && flag == "--addr" => {
            match value.parse() {
                Ok(address) => address,
                Err(_) => {
                    eprintln!("Invalid listen address");
                    return ExitCode::from(2);
                }
            }
        }
        _ => {
            eprintln!("Usage: identity-apikit serve --addr ADDRESS");
            return ExitCode::from(2);
        }
    };
    let running = match application(settings).build().await {
        Ok(running) => running,
        Err(_) => {
            eprintln!("Identity resource startup failed");
            return ExitCode::from(3);
        }
    };
    let activated = running.start_outbox().is_ok()
        && running
            .jobs()
            .is_some_and(|jobs| jobs.schedule(CLEANUP, (), Duration::from_secs(30)).is_ok());
    if !activated {
        let _ = running.shutdown().await;
        eprintln!("Identity worker activation failed");
        return ExitCode::from(3);
    }
    match running.serve(address).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => {
            eprintln!("Identity serving or cleanup failed");
            ExitCode::from(3)
        }
    }
}
