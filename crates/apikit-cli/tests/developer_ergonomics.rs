//! Additive builders execute the existing runner, validation and write gates.
use apikit::prelude::*;
use apikit_rs_cli::{
    run_suite, HeaderSource, RequestSpec, ResponseChecks, RunOptions, TestFixture, TestSuite,
};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

fn app(calls: &Arc<AtomicUsize>, isolated: bool) -> Api {
    let calls = calls.clone();
    Api::new("Fixture builder consumer")
        .isolated_test_environment(isolated)
        .route(
            Endpoint::new(HttpMethod::Post, "/echo", Access::Public, 200),
            move |Json(value): Json<Value>| {
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Json(value)
                }
            },
        )
}

fn fixture() -> TestFixture {
    TestFixture::new(
        "echo.body",
        RequestSpec::new("POST", "/echo")
            .json_body(json!({"answer": 42}))
            .header("x-client-label", HeaderSource::Literal("test".into())),
        200,
    )
    .checks(
        ResponseChecks::new()
            .schema(json!({
                "type": "object", "required": ["answer"],
                "properties": {"answer": {"type": "integer"}}
            }))
            .max_ms(10_000),
    )
    .assert_json("/answer", json!(42))
    .assert_header("content-type", "application/json")
    .depends_on("src/echo.rs")
}

#[tokio::test]
async fn fluent_fixtures_assert_real_responses_and_keep_both_write_permissions() {
    for local in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        for (isolated, allow_write) in [(true, false), (false, true)] {
            let denied = run_suite(
                || app(&calls, isolated),
                TestSuite::new().case(fixture()),
                RunOptions {
                    local,
                    allow_write,
                    include_smoke: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            assert_eq!(denied.exit_code, 2);
            assert_eq!(denied.skipped, 1);
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        }
        let options = RunOptions {
            local,
            allow_write: true,
            include_smoke: false,
            ..Default::default()
        };
        let passed = run_suite(
            || app(&calls, true),
            TestSuite::new().case(fixture()),
            options.clone(),
        )
        .await
        .unwrap();
        assert_eq!(passed.exit_code, 0, "{}", passed.human_summary());
        assert_eq!(passed.passed, 1);
        let failed = run_suite(
            || app(&calls, true),
            TestSuite::new().case(fixture().assert_json("/answer", json!(0))),
            options,
        )
        .await
        .unwrap();
        assert_eq!(failed.exit_code, 1);
        assert_eq!(failed.assertion_failed, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn fluent_inputs_keep_conflict_secret_and_duplicate_validation() {
    assert!(RequestSpec::new("GET", "/echo")
        .header(
            "authorization",
            HeaderSource::Literal("private-value".into())
        )
        .validate()
        .is_err());
    assert!(RequestSpec::new("POST", "/echo")
        .json_body(Value::Null)
        .raw_body("null")
        .validate()
        .is_err());
    assert!(RequestSpec::new("GET", "/echo")
        .header("x-client-label", HeaderSource::Literal("first".into()))
        .header("X-Client-Label", HeaderSource::Literal("second".into()))
        .validate()
        .is_err());
    assert!(RequestSpec::new("GET", "/echo")
        .bearer_env("APIKIT_BUILDER_TOKEN")
        .validate()
        .is_ok());
}

#[tokio::test]
async fn fluent_schema_failure_is_visible_before_handler_execution() {
    let calls = Arc::new(AtomicUsize::new(0));
    let result = run_suite(
        || app(&calls, true),
        TestSuite::new().case(fixture().checks(ResponseChecks::new().schema(json!({
            "$ref": "https://invalid.example/must-not-be-fetched.json"
        })))),
        RunOptions {
            allow_write: true,
            include_smoke: false,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.unwrap_err().exit_code, 2);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
