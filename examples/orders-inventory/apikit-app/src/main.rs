#![forbid(unsafe_code)]
use orders_apikit::{application, config::Settings};
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let settings = match Settings::from_env() {
        Ok(settings) => settings,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(3);
        }
    };
    let suite: apikit_cli::TestSuite =
        serde_json::from_str(include_str!("../../fixtures/suite.json"))
            .expect("reviewed fixture JSON");
    if let Err(error) = suite.validate() {
        eprintln!("Invalid reference fixtures: {error}");
        return ExitCode::from(3);
    }
    ExitCode::from(
        apikit_cli::run_with_factory(move || application(settings.for_factory()), suite).await,
    )
}
