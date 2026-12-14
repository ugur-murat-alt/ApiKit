#![forbid(unsafe_code)]

mod handlers;
mod http;
mod outbox;
mod runtime;
#[path = "../../support/settings.rs"]
pub mod settings;

use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    match runtime::run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(3)
        }
    }
}
