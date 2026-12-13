mod database;
mod modules;

use apikit::prelude::*;
use apikit_cli::{RequestSpec, TestFixture, TestSuite};

fn application() -> Api {
    // Each factory-owned Sqlite::in_memory resource is a separate database.
    // Selecting a persistent/shared database requires removing this attestation.
    let api = Api::new("{{project_name}}")
        .version("0.1.0")
        .isolated_test_environment(true)
        .resource_key(
            &database::DATABASE,
            apikit::integrations::sql::Sqlite::in_memory(),
        );
    modules::register(database::register(api))
}

fn fixtures() -> TestSuite {
    TestSuite::new()
        .case(
            TestFixture::new("hello.read", RequestSpec::new("GET", "/v1/hello"), 200)
                .assert_json("/message", serde_json::json!("Hello from APIKit")),
        )
        .case(
            TestFixture::new(
                "database.read",
                RequestSpec::new("GET", "/v1/database"),
                200,
            )
            .assert_json("/value", serde_json::json!(1)),
        )
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(apikit_cli::run_with_factory(application, fixtures()).await)
}
