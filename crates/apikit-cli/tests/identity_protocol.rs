//! CLI protocol operations are explicit isolated fixtures, even when HTTP uses GET.
use apikit::{
    auth::{AuthenticationError, Authenticator},
    axum::{
        http::{HeaderMap, HeaderValue},
        response::Redirect,
    },
    core::OperationContext,
    prelude::*,
};
use apikit_rs_cli::{
    run_from, run_suite, run_suite_with_services, validation::PreparedChecks, CaseResult,
    HeaderSource, LiveTarget, RequestSpec, ResponseChecks, RunOptions, RunnerServices, TestFixture,
    TestSuite,
};
use async_trait::async_trait;
use serde_json::json;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

fn protocol(hits: Arc<AtomicUsize>, isolated: bool) -> Api {
    Api::new("protocol fixture")
        .isolated_test_environment(isolated)
        .route(
            Endpoint::new(HttpMethod::Get, "/login", Access::Public, 303).contract(
                Contract::default()
                    .redirect()
                    .protocol_transition()
                    .private_no_store(),
            ),
            move || {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Redirect::to("/complete")
                }
            },
        )
}
fn suite(method: &str, expected: u16) -> TestSuite {
    TestSuite::new().case(TestFixture::new(
        "identity.protocol",
        RequestSpec::new(method, "/login"),
        expected,
    ))
}
fn options(allow_write: bool, local: bool) -> RunOptions {
    RunOptions {
        allow_write,
        local,
        include_smoke: false,
        ..Default::default()
    }
}

#[tokio::test]
async fn protocol_smoke_is_incomplete_and_only_explicit_isolated_opt_in_dispatches() {
    let hits = Arc::new(AtomicUsize::new(0));
    let report = run_suite(
        || protocol(hits.clone(), true),
        TestSuite::new(),
        RunOptions {
            allow_write: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 2);
    assert_eq!(report.cases[0].result, CaseResult::Skipped);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    for (isolated, allow_write) in [(false, false), (false, true), (true, false)] {
        let report = run_suite(
            || protocol(hits.clone(), isolated),
            suite("GET", 303),
            options(allow_write, false),
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 2);
        assert_eq!(report.cases[0].error_code, Some("write_not_enabled"));
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
    for local in [false, true] {
        let report = run_suite(
            || protocol(hits.clone(), true),
            suite("GET", 303),
            options(true, local),
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 0);
        assert_eq!(report.cases[0].actual, Some(303));
    }
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    let report = run_suite(
        || protocol(hits.clone(), true),
        suite("HEAD", 405),
        options(true, false),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 0);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn protocol_get_is_never_sent_to_a_live_target() {
    let hits = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = LiveTarget::from_slice(&serde_json::to_vec(&json!({"target_version":1,"targets":{"fixture":{"base_url":format!("http://{}/", listener.local_addr().unwrap()),"authorized":true,"environment":"test"}}})).unwrap(), "fixture").unwrap();
    let report = run_suite_with_services(
        || protocol(hits.clone(), true),
        suite("GET", 303),
        options(true, false),
        RunnerServices::new().with_live_target(target),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 2);
    assert_eq!(report.cases[0].error_code, Some("live_write_blocked"));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn call_and_trace_require_protocol_opt_in_and_keep_non_2xx_exit_meaning() {
    let hits = Arc::new(AtomicUsize::new(0));
    for command in ["call", "trace"] {
        assert_eq!(
            run_from(
                protocol(hits.clone(), true),
                ["fixture", command, "GET", "/login", "--json"]
            )
            .await,
            2
        );
        assert_eq!(hits.load(Ordering::SeqCst), 0);
    }
    // Existing call/trace v1 behavior: a declared redirect is still non-2xx.
    assert_eq!(
        run_from(
            protocol(hits.clone(), true),
            [
                "fixture",
                "call",
                "GET",
                "/login",
                "--json",
                "--allow-write"
            ]
        )
        .await,
        1
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

struct NeverAuthenticate;
#[async_trait]
impl Authenticator for NeverAuthenticate {
    async fn authenticate(
        &self,
        _: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        panic!("credentials must be rejected during offline preflight")
    }
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Cookie {
            name: "__Host-fixture".into(),
        }
    }
    fn supports_csrf(&self) -> bool {
        true
    }
}
fn csrf_app() -> Api {
    async fn invalid_credential() -> apikit::axum::http::StatusCode {
        panic!("invalid literal credential reached handler")
    }

    Api::new("csrf credential handling")
        .isolated_test_environment(true)
        .authenticator(NeverAuthenticate)
        .route(
            Endpoint::new(HttpMethod::Post, "/rotate", Access::Authenticated, 200)
                .contract(Contract::default().csrf("x-unusual-proof")),
            invalid_credential,
        )
}

#[tokio::test]
async fn contract_selected_csrf_names_require_references_without_echoing_values() {
    let literal = "private-test-fixture-value";
    let fixture = TestFixture::new(
        "csrf.literal",
        RequestSpec::new("POST", "/rotate")
            .header("X-Unusual-Proof", HeaderSource::Literal(literal.into())),
        200,
    );
    let error = run_suite(
        csrf_app,
        TestSuite::new().case(fixture),
        options(true, false),
    )
    .await
    .unwrap_err();
    assert_eq!(error.exit_code, 2);
    assert!(!error.to_string().contains(literal));
    for command in ["check", "discover"] {
        let fixture = TestFixture::new(
            "csrf.literal",
            RequestSpec::new("POST", "/rotate")
                .header("X-Unusual-Proof", HeaderSource::Literal(literal.into())),
            200,
        );
        assert_eq!(
            apikit_rs_cli::run_with_factory_from(
                csrf_app,
                TestSuite::new().case(fixture),
                ["fixture", command, "--json"]
            )
            .await,
            2
        );
    }
    assert_eq!(
        run_from(
            csrf_app(),
            [
                "fixture",
                "call",
                "POST",
                "/rotate",
                "--allow-write",
                "--header",
                "X-Unusual-Proof=private-test-fixture-value"
            ]
        )
        .await,
        2
    );
}

#[tokio::test]
async fn static_check_compiles_registered_response_header_schemas() {
    let api = Api::new("invalid header schema").route(
        Endpoint::new(HttpMethod::Get, "/me", Access::Public, 200).contract(
            Contract::default().response_header(
                200,
                "x-proof",
                json!({"type":"string", "pattern":"["}),
            ),
        ),
        || async {},
    );
    assert_eq!(run_from(api, ["fixture", "check", "--json"]).await, 2);
}

#[test]
fn redirect_and_response_header_assertions_use_registered_contracts_and_safe_failures() {
    let endpoint = Endpoint::new(HttpMethod::Get, "/login", Access::Public, 303)
        .contract(Contract::default().redirect());
    let checks =
        PreparedChecks::for_endpoint(&ResponseChecks::default(), Some(&endpoint), 303).unwrap();
    let mut headers = HeaderMap::new();
    assert_eq!(checks.failures(303, 303, &headers, b"", 1.0).len(), 1);
    headers.insert("location", HeaderValue::from_static("/complete"));
    assert!(checks.failures(303, 303, &headers, b"", 1.0).is_empty());
    assert_eq!(
        checks
            .failures(303, 303, &headers, b"unexpected body", 1.0)
            .len(),
        1
    );
    let endpoint = Endpoint::new(HttpMethod::Get, "/me", Access::Public, 200).contract(
        Contract::default().response_header(
            200,
            "x-proof",
            json!({"type":"string", "minLength":4, "pattern":"^test$"}),
        ),
    );
    let checks =
        PreparedChecks::for_endpoint(&ResponseChecks::default(), Some(&endpoint), 200).unwrap();
    headers.insert(
        "x-proof",
        HeaderValue::from_static("private-test-fixture-value"),
    );
    let failures = checks.failures(200, 200, &headers, b"", 1.0);
    assert_eq!(failures.len(), 1);
    assert!(!failures[0].contains("private-test-fixture-value"));
    headers.insert("x-proof", HeaderValue::from_static("test"));
    assert!(checks.failures(200, 200, &headers, b"", 1.0).is_empty());
}
