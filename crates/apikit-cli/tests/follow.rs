//! Cases for live operations: subscribe, do something, expect its events.
#![cfg(all(feature = "live", feature = "websocket"))]
use apikit::{
    live::{Feed, Live, LiveLimits},
    operations::{Operation, OperationSocket, Operations},
    prelude::*,
    realtime::ConnectionPolicy,
};
use apikit_rs_cli::{run_suite, RequestSpec, RunOptions, TestFixture, TestReport, TestSuite};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Clone, Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Note {
    text: String,
    origin: Origin,
}

#[derive(Clone, Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Origin {
    line: u32,
}

fn api() -> Api {
    let feed: Feed<Note> = Live::new(LiveLimits::default())
        .feed("notes")
        .open()
        .unwrap();
    let (source, closing) = (feed.clone(), feed.clone());
    let public = |name: &str| Operation::new(name, Access::Public);
    Api::new("notes")
        // The runner calls it by a name it answers to.
        .allowed_hosts(apikit::AllowedHosts::new(["notes.example:8443"]).unwrap())
        .isolated_test_environment(true)
        .operations(
            Operations::new()
                .add_live(
                    public("notes.follow")
                        .read_only()
                        .sse("/notes", ConnectionPolicy::default()),
                    move |call, ()| {
                        let feed = source.clone();
                        async move { Ok(call.follow(&feed)?.or_now()) }
                    },
                )
                .add(public("notes.write"), move |_, text: Value| {
                    let feed = feed.clone();
                    async move {
                        let text = text.as_str().ok_or_else(|| ApiError::invalid("text"))?;
                        let origin = Origin { line: 7 };
                        let text = text.to_owned();
                        feed.publish(&Note { text, origin })
                            .map_err(ApiError::unexpected)?;
                        Ok(())
                    }
                })
                .add(public("notes.close"), move |_, ()| {
                    closing.close("closed", "No more notes.");
                    async { Ok(()) }
                }),
        )
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            OperationSocket::new(ConnectionPolicy::default()),
        )
}

fn requests() -> [RequestSpec; 2] {
    [
        RequestSpec::operation("notes.follow", Value::Null),
        RequestSpec::new("GET", "/notes"),
    ]
}

async fn run(suite: TestSuite, local: bool, smoke: bool, timeout_ms: u64) -> TestReport {
    let options = RunOptions {
        local,
        allow_write: true,
        include_smoke: smoke,
        timeout_ms,
        ..RunOptions::default()
    };
    run_suite(api, suite, options).await.unwrap()
}

/// The reason of the only case, which must not pass.
async fn reason(request: RequestSpec, local: bool) -> String {
    let suite = TestSuite::new().case(TestFixture::new("one", request, 200));
    let report = run(suite, local, false, 500).await;
    assert_ne!(report.exit_code, 0, "{report:?}");
    report.cases[0].reason.clone().unwrap()
}

#[tokio::test]
async fn a_case_sees_the_events_its_calls_cause() {
    for local in [false, true] {
        for request in requests() {
            let write = |request: RequestSpec| {
                request
                    .then("notes.write", json!("one\ntwo"))
                    .then("notes.write", json!("three"))
                    .events(2)
            };
            let suite = TestSuite::new()
                .case(
                    TestFixture::new("right", write(request.clone()), 200)
                        .assert_json("/seq", json!(0))
                        .assert_json("/events/0/text", json!("one\ntwo"))
                        .assert_json("/events/1", json!({"text": "three", "origin": {"line": 7}})),
                )
                .case(
                    TestFixture::new("wrong", write(request), 200)
                        .assert_json("/events/1/text", json!("four")),
                );
            let report = run(suite, local, false, 5_000).await;
            assert_eq!((report.passed, report.failed), (1, 1), "{report:?}");
        }
    }
}

#[tokio::test]
async fn an_event_that_never_comes_is_a_failure_with_its_reason() {
    for local in [false, true] {
        for request in requests() {
            let silent = reason(request.clone().events(1), local).await;
            assert!(silent.contains("deadline"), "{silent}");
            let closed = request.clone().then("notes.close", Value::Null).events(1);
            let closed = reason(closed, local).await;
            assert!(
                closed.contains("ended after 0 of 1 events: closed"),
                "{closed}"
            );
            let broken = request.then("notes.write", json!(1)).events(1);
            let broken = reason(broken, local).await;
            assert!(
                broken.contains("the call of notes.write after the tested one failed"),
                "{broken}"
            );
        }
        let none = reason(
            RequestSpec::operation("notes.write", json!("x")).events(1),
            local,
        )
        .await;
        assert!(none.contains("sends no events"), "{none}");
    }
}

#[tokio::test]
async fn following_without_an_expected_event_is_missing_coverage() {
    let report = run(TestSuite::new(), true, true, 5_000).await;
    let stream = report.cases.iter().find(|case| case.path == "/notes");
    assert_eq!(stream.unwrap().error_code, Some("live_events_required"));
    assert_eq!(report.exit_code, 2);
}

#[test]
fn events_belong_to_calls_and_event_streams() {
    let call = || RequestSpec::operation("notes.follow", Value::Null);
    assert!(call().then("notes.write", json!("x")).validate().is_err());
    assert!(call().events(65).validate().is_err());
    assert!(RequestSpec::new("POST", "/x").events(1).validate().is_err());
    assert!(call()
        .then("no spaces", json!(1))
        .events(1)
        .validate()
        .is_err());
    assert!(call()
        .then("notes.write", json!("x"))
        .events(1)
        .validate()
        .is_ok());
}
