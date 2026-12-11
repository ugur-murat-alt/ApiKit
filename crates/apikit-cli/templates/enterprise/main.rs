mod authentication;
mod database;
mod modules;

use apikit::{prelude::*, secrets::EnvironmentSecretProvider};
use apikit_cli::{HeaderSource, RequestSpec, TestFixture, TestSuite};
use std::sync::Arc;

fn application() -> Api {
    let infrastructure = Infrastructure::new(Arc::new(EnvironmentSecretProvider));
    // Database lifetime is one factory-owned in-memory instance. Replace this
    // resource and remove isolation attestation before selecting shared storage.
    let api = infrastructure
        .api("{{project_name}}")
        .version("0.1.0")
        .isolated_test_environment(true)
        .authenticator(authentication::authenticator(&infrastructure))
        .policy(
            "private-read",
            PolicyProfile::new(Access::Authenticated, std::time::Duration::from_secs(2), 16),
        )
        .resource_key(
            &database::DATABASE,
            apikit::integrations::sql::Sqlite::in_memory(),
        );
    authentication::register(modules::register(database::register(api)))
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
    let denied = TestFixture::new(
        "private.unauthenticated",
        RequestSpec::new("GET", "/v1/private"),
        401,
    );
    let mut request = RequestSpec::new("GET", "/v1/private");
    request.headers.insert(
        "x-api-key".into(),
        HeaderSource::Env {
            env: "APIKIT_API_KEY".into(),
        },
    );
    let mut allowed = TestFixture::new("private.authorized", request, 200);
    allowed
        .checks
        .json
        .insert("/authenticated".into(), serde_json::json!(true));
    TestSuite::new()
        .case(hello)
        .case(sql)
        .case(denied)
        .case(allowed)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(apikit_cli::run_with_factory(application, fixtures()).await)
}
