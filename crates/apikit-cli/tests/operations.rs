//! Typed operations by name: in process, over a real WebSocket and as coverage.
#![cfg(all(feature = "operations", feature = "websocket"))]
use apikit::{
    operations::{
        Envelope, Frame, FrameError, Incoming, JsonEnvelope, Operation, OperationSocket,
        Operations, Reply,
    },
    prelude::*,
    realtime::ConnectionPolicy,
};
use apikit_rs_cli::{
    run_suite, run_with_factory_from, CaseResult, RequestSpec, RunOptions, TestFixture, TestReport,
    TestSuite,
};
use serde_json::{json, Value};
use std::sync::OnceLock;

fn public(name: &str) -> Operation {
    Operation::new(name, Access::Public)
}

fn operations() -> Operations {
    Operations::new()
        .add(public("ping").read_only(), |_, ()| async { Ok("pong") })
        .add(public("double").read_only(), |_, value: Value| async move {
            let value = value.as_u64().ok_or_else(|| {
                ApiError::invalid("a number is needed").with_data(json!({"got": value}))
            })?;
            Ok(value * 2)
        })
        .add(public("store"), |_, value: Value| async move { Ok(value) })
        .add(public("long").read_only(), |_, ()| async {
            Ok("ş".repeat(300_000))
        })
}

#[derive(Default)]
struct Greeting(OnceLock<()>);

fn socket() -> OperationSocket {
    OperationSocket::new(ConnectionPolicy::default()).long_replies(1, 1024 * 1024)
}

fn with(socket: OperationSocket) -> Api {
    Api::new("calls")
        .isolated_test_environment(true)
        .operations(operations())
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket,
        )
}

fn api() -> Api {
    with(socket())
}

fn call(id: &str, name: &str, input: Value, expected: u16) -> TestFixture {
    TestFixture::new(id, RequestSpec::operation(name, input), expected)
}

async fn run(factory: fn() -> Api, suite: TestSuite, local: bool, smoke: bool) -> TestReport {
    let options = RunOptions {
        local,
        allow_write: true,
        include_smoke: smoke,
        ..RunOptions::default()
    };
    run_suite(factory, suite, options).await.unwrap()
}

fn results(report: &TestReport) -> Vec<(&str, CaseResult)> {
    report
        .cases
        .iter()
        .map(|case| (case.id.as_str(), case.result))
        .collect()
}

#[tokio::test]
async fn one_case_gives_the_same_answer_with_and_without_a_connection() {
    let suite = || {
        TestSuite::new()
            .case(call("result", "double", json!(4), 200).assert_json("", json!(8)))
            .case(
                call("error", "double", json!("four"), 422)
                    .assert_json("/code", json!("validation_failed"))
                    .assert_json("/data/got", json!("four")),
            )
            .case(
                call("parts", "long", Value::Null, 200).assert_json("", json!("ş".repeat(300_000))),
            )
            .case(call("unknown", "gone", Value::Null, 404))
            .case(call("wrong", "double", json!(4), 200).assert_json("", json!(9)))
    };
    for local in [false, true] {
        let report = run(api, suite(), local, false).await;
        assert_eq!(
            results(&report),
            [
                ("result", CaseResult::Passed),
                ("error", CaseResult::Passed),
                ("parts", CaseResult::Passed),
                ("unknown", CaseResult::Passed),
                ("wrong", CaseResult::Failed),
            ],
            "local={local}: {report:?}"
        );
    }
}

#[tokio::test]
async fn an_operation_without_a_case_is_missing_coverage() {
    let suite = || TestSuite::new().case(call("double", "double", json!(1), 200));
    // `ping` and `long` need nothing to be called; `store` needs its author.
    let report = run(api, suite(), true, true).await;
    assert_eq!(report.exit_code, 2);
    assert_eq!((report.passed, report.skipped), (3, 1), "{report:?}");
    let missing = report
        .cases
        .iter()
        .find(|case| case.result == CaseResult::Skipped)
        .unwrap();
    assert_eq!((&*missing.method, &*missing.path), ("CALL", "store"));

    // Without a connection the socket itself stays unproven.
    let report = run(api, suite(), false, true).await;
    assert!(report
        .cases
        .iter()
        .any(|case| case.path == "/socket" && case.result == CaseResult::Skipped));

    // A case that expects an error does not prove that the operation works.
    let negative = TestSuite::new()
        .case(call("double", "double", json!(1), 200))
        .case(call("store", "store", json!(1), 409));
    let report = run(api, negative, true, true).await;
    assert_eq!((report.failed, report.skipped), (1, 1));
}

#[tokio::test]
async fn earlier_calls_share_the_connection_and_must_succeed() {
    fn greeted() -> Api {
        with(socket().session(
            |_| Greeting::default(),
            |greeting: &Greeting, operation| {
                if operation.name() == "ping" {
                    let _ = greeting.0.set(());
                } else if greeting.0.get().is_none() {
                    return Err(ApiError::new(
                        StatusCode::FORBIDDEN,
                        "greet_first",
                        "say hello first",
                    ));
                }
                Ok(())
            },
        ))
    }
    let double = || RequestSpec::operation("double", json!(2));
    let suite = TestSuite::new()
        .case(TestFixture::new("alone", double(), 403).assert_json("/code", json!("greet_first")))
        .case(TestFixture::new(
            "greeted",
            double().before("ping", Value::Null),
            200,
        ))
        .case(TestFixture::new(
            "broken",
            double().before("gone", Value::Null),
            200,
        ));
    let report = run(greeted, suite, true, false).await;
    assert_eq!(
        results(&report),
        [
            ("alone", CaseResult::Passed),
            ("greeted", CaseResult::Passed),
            ("broken", CaseResult::RuntimeError),
        ]
    );
    let reason = report.cases[2].reason.as_deref().unwrap();
    assert!(reason.contains("the call of gone before the tested one failed"));
}

#[tokio::test]
async fn a_custom_format_is_not_guessed() {
    struct Own;
    impl Envelope for Own {
        fn read<'a>(&self, message: &'a str) -> ApiResult<Incoming<'a>> {
            JsonEnvelope.read(message)
        }
        fn reply(&self, reply: &Reply<'_>, frame: &mut Frame) -> Result<(), FrameError> {
            JsonEnvelope.reply(reply, frame)
        }
        fn notice(&self, error: &ApiError, frame: &mut Frame) -> Result<(), FrameError> {
            JsonEnvelope.notice(error, frame)
        }
    }
    let suite = || TestSuite::new().case(call("double", "double", json!(1), 200));
    fn own() -> Api {
        with(socket().envelope(Own))
    }
    let report = run(own, suite(), true, false).await;
    assert_eq!(report.exit_code, 2);
    assert_eq!(
        report.cases[0].error_code,
        Some("operation_socket_unavailable")
    );
    assert_eq!(run(own, suite(), false, false).await.exit_code, 0);
}

#[tokio::test]
async fn the_command_line_takes_a_name_where_a_request_would_stand() {
    let run = |arguments: &'static [&'static str]| async move {
        let arguments = std::iter::once(&"app").chain(arguments).copied();
        run_with_factory_from(api, TestSuite::new(), arguments).await
    };
    assert_eq!(run(&["call", "ping", "--json"]).await, 0);
    assert_eq!(run(&["call", "ping", "--local", "--json"]).await, 0);
    assert_eq!(run(&["test", "ping", "--local", "--json"]).await, 0);
    assert_eq!(
        run(&["test", "ping", "--assert-json", "=\"no\"", "--json"]).await,
        1
    );
    // Writes keep their explicit permission; names are checked before a start.
    assert_eq!(run(&["call", "store", "--json"]).await, 2);
    assert_eq!(run(&["call", "store", "--allow-write", "--json"]).await, 0);
    assert_eq!(run(&["call", "gone", "--json"]).await, 2);
    assert_eq!(run(&["trace", "ping", "--json"]).await, 2);
    for arguments in [
        &["discover", "--section", "operations", "--json"][..],
        &["check", "--json"],
    ] {
        let arguments = std::iter::once(&"app").chain(arguments).copied();
        assert_eq!(
            run_with_factory_from(api, TestSuite::new(), arguments).await,
            0
        );
    }
}

#[test]
fn a_call_takes_only_what_an_operation_understands() {
    let parse = |text: &str| {
        serde_json::from_str::<RequestSpec>(text)
            .map_err(|error| error.to_string())
            .and_then(|request| request.validate())
    };
    assert!(parse(
        r#"{"method": "CALL", "path": "double", "body": 1, "before": [{"operation": "ping"}]}"#
    )
    .is_ok());
    for wrong in [
        r#"{"method": "CALL", "path": "no spaces"}"#,
        r#"{"method": "CALL", "path": "double", "raw_body": "1"}"#,
        r#"{"method": "GET", "path": "/x", "before": [{"operation": "ping"}]}"#,
        r#"{"method": "CALL", "path": "double", "before": [{"operation": "ping", "extra": 1}]}"#,
    ] {
        assert!(parse(wrong).is_err(), "{wrong}");
    }
}
