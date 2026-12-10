mod modules;

use apikit::Api;
use apikit_cli::{RequestSpec, TestFixture, TestSuite};

fn application() -> Api {
    // No isolation attestation: adding a persistent dependency must never
    // silently authorize CLI write tests.
    modules::register(Api::new("{{project_name}}").version("0.1.0"))
}

fn fixtures() -> TestSuite {
    let mut hello = TestFixture::new("hello.read", RequestSpec::new("GET", "/v1/hello"), 200);
    hello.checks.json.insert("/message".into(), serde_json::json!("Hello from APIKit"));
    TestSuite::new().case(hello)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(apikit_cli::run_with_factory(application, fixtures()).await)
}
