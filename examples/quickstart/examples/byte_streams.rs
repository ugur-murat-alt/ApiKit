//! Authorized HTTP bytes and native binary WebSocket reference.
//! Supply APIKIT_BYTE_KEY and, for the full negative suite, APIKIT_BYTE_OTHER_KEY.
//! Keys are high-entropy environment secrets; neither the source nor reports contain them.
#[path = "byte_streams_support/mod.rs"]
pub mod byte_streams_support;

#[tokio::main]
async fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(
        apikit_cli::run_with_factory_services(
            byte_streams_support::factory,
            byte_streams_support::fixtures(),
            byte_streams_support::services(),
        )
        .await,
    )
}
