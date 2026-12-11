#![forbid(unsafe_code)]

#[tokio::main]
async fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(
        apikit_cli::run_with_factory(
            apikit_external_plugins::application,
            apikit_external_plugins::suite(),
        )
        .await,
    )
}
