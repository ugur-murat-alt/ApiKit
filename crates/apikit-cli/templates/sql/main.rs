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
    let mut hello = TestFixture::new("hello.read", RequestSpec::new("GET", "/v1/hello"), 200);
    hello
        .checks
        .json
        .insert("/message".into(), serde_json::json!("Hello from APIKit"));
    let mut sql = TestFixture::new(
        "database.read",
        RequestSpec::new("GET", "/v1/database"),
        200,
    );
    sql.checks
        .json
        .insert("/value".into(), serde_json::json!(1));
    TestSuite::new().case(hello).case(sql)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(apikit_cli::run_with_factory(application, fixtures()).await)
}
