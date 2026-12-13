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
        .case(TestFixture::new(
            "private.unauthenticated",
            RequestSpec::new("GET", "/v1/private"),
            401,
        ))
        .case(
            TestFixture::new(
                "private.authorized",
                RequestSpec::new("GET", "/v1/private").header(
                    "x-api-key",
                    HeaderSource::Env {
                        env: "APIKIT_API_KEY".into(),
                    },
                ),
                200,
            )
            .assert_json("/authenticated", serde_json::json!(true)),
        )
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(apikit_cli::run_with_factory(application, fixtures()).await)
}
