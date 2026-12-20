#![cfg(any(feature = "websocket", feature = "sse"))]
//! Actual loopback exchanges share the existing fixture lifecycle and reports.
use apikit::{prelude::*, realtime::ConnectionPolicy};
use apikit_rs_cli::{
    run_suite_with_services, RealtimeExchange, RealtimeSuite, RequestSpec, RunOptions,
    RunnerServices, TestFixture, TestSuite,
};
#[cfg(feature = "websocket")]
use apikit_rs_cli::{CaseResult, FixtureStep};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[derive(Default)]
struct Counts {
    starts: AtomicUsize,
    stops: AtomicUsize,
    active: AtomicUsize,
    setup: AtomicUsize,
    teardown: AtomicUsize,
}
struct Disposable(Arc<Counts>);
#[async_trait]
impl Resource for Disposable {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.starts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        assert_eq!(self.0.active.load(Ordering::SeqCst), 0);
        self.0.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
struct Active(Arc<Counts>);
impl Active {
    fn new(counts: Arc<Counts>) -> Self {
        counts.active.fetch_add(1, Ordering::SeqCst);
        Self(counts)
    }
}
impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

fn app(counts: &Arc<Counts>, isolated: bool, silent: bool) -> Api {
    let setup = counts.clone();
    let teardown = counts.clone();
    let api = Api::new("realtime fixtures")
        .isolated_test_environment(isolated)
        .resource(ResourceSpec::new("fixture", Disposable(counts.clone())))
        .route(
            Endpoint::new(HttpMethod::Post, "/setup", Access::Public, 204),
            move || {
                let counts = setup.clone();
                async move {
                    counts.setup.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            },
        )
        .route(
            Endpoint::new(HttpMethod::Delete, "/teardown", Access::Public, 204),
            move || {
                let counts = teardown.clone();
                async move {
                    counts.teardown.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            },
        );
    #[cfg(feature = "websocket")]
    let api = {
        let counts = counts.clone();
        api.websocket::<Value, Value, _, _>(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            ConnectionPolicy::default(),
            move |_, mut connection| {
                let counts = counts.clone();
                async move {
                    let _active = Active::new(counts);
                    if silent {
                        std::future::pending::<()>().await;
                    }
                    while let Some(value) = connection.recv().await? {
                        connection.send(value).await?;
                    }
                    Ok(())
                }
            },
        )
    };
    #[cfg(feature = "sse")]
    let api = {
        let counts = counts.clone();
        api.sse::<Value, _, _>(
            Endpoint::new(HttpMethod::Get, "/events", Access::Public, 200),
            ConnectionPolicy::default(),
            move |_, connection| {
                let counts = counts.clone();
                async move {
                    let _active = Active::new(counts);
                    if !silent {
                        connection.send(json!({"value": 7})).await?;
                    }
                    std::future::pending::<()>().await;
                    Ok(())
                }
            },
        )
    };
    api
}

fn options() -> RunOptions {
    RunOptions {
        local: true,
        allow_write: true,
        include_smoke: false,
        timeout_ms: 2_000,
        ..Default::default()
    }
}

fn services(id: &str, exchange: RealtimeExchange) -> RunnerServices {
    RunnerServices::new()
        .with_realtime_exchange(id, exchange)
        .unwrap()
}

#[cfg(feature = "websocket")]
fn websocket_case() -> TestFixture {
    let mut case = TestFixture::new("echo", RequestSpec::new("GET", "/socket"), 101);
    case.setup
        .push(FixtureStep::new(RequestSpec::new("POST", "/setup"), 204));
    case.teardown.push(FixtureStep::new(
        RequestSpec::new("DELETE", "/teardown"),
        204,
    ));
    case
}

#[cfg(feature = "websocket")]
fn echo_exchange(expected: Value) -> RealtimeExchange {
    RealtimeExchange::WebSocket {
        send: vec![json!({"value":"private-message"})],
        receive: vec![expected],
    }
}

#[cfg(all(feature = "websocket", feature = "byte-streams"))]
fn binary_app(counts: &Arc<Counts>) -> Api {
    let owned = counts.clone();
    app(counts, true, false).websocket_binary(
        Endpoint::new(HttpMethod::Get, "/binary", Access::Public, 101),
        ConnectionPolicy::default(),
        move |_, mut connection| {
            let counts = owned.clone();
            async move {
                let _active = Active::new(counts);
                while let Some(bytes) = connection.recv().await? {
                    connection.send(bytes).await?;
                }
                Ok(())
            }
        },
    )
}

#[cfg(all(feature = "websocket", feature = "byte-streams"))]
#[tokio::test]
async fn binary_exchange_preserves_messages_redaction_and_owned_cleanup() {
    for matches in [true, false] {
        let counts = Arc::new(Counts::default());
        let message = vec![0, 255, 128, 13, 10];
        let exchange = RealtimeExchange::WebSocketBinary {
            send: vec![Vec::new(), message.clone()],
            receive: vec![Vec::new(), if matches { message } else { vec![77] }],
        };
        let report = run_suite_with_services(
            || binary_app(&counts),
            TestSuite::new().case(TestFixture::new(
                "binary",
                RequestSpec::new("GET", "/binary"),
                101,
            )),
            options(),
            services("binary", exchange),
        )
        .await
        .unwrap();
        assert_eq!(report.runtime_errors, 0);
        assert_eq!(
            report.cases[0].result,
            if matches {
                CaseResult::Passed
            } else {
                CaseResult::Failed
            }
        );
        assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
        assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
        assert_eq!(counts.active.load(Ordering::SeqCst), 0);
        let encoded = serde_json::to_string(&report).unwrap();
        assert!(!encoded.contains("[0,255,128,13,10]"));
    }
}

#[cfg(all(feature = "websocket", feature = "byte-streams"))]
#[tokio::test]
async fn binary_exchange_refuses_json_frames_and_retains_write_opt_in() {
    let counts = Arc::new(Counts::default());
    let case = TestFixture::new("wrong-codec", RequestSpec::new("GET", "/socket"), 101);
    let exchange = RealtimeExchange::WebSocketBinary {
        send: vec![vec![1]],
        receive: vec![vec![1]],
    };
    let report = run_suite_with_services(
        || app(&counts, true, false),
        TestSuite::new().case(case),
        options(),
        services("wrong-codec", exchange.clone()),
    )
    .await
    .unwrap();
    assert_ne!(report.exit_code, 0);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
    let case = TestFixture::new("blocked", RequestSpec::new("GET", "/binary"), 101);
    let report = run_suite_with_services(
        || binary_app(&counts),
        TestSuite::new().case(case),
        RunOptions {
            allow_write: false,
            ..options()
        },
        services("blocked", exchange),
    )
    .await
    .unwrap();
    assert_ne!(report.exit_code, 0);
    assert_eq!(report.cases[0].error_code, Some("write_not_enabled"));
}

#[cfg(all(feature = "websocket", feature = "byte-streams"))]
#[test]
fn binary_exchange_fixture_document_is_bounded_and_uses_explicit_codec() {
    let valid = br#"{"fixture_version":1,"cases":[{"id":"binary","request":{"method":"GET","path":"/binary"},"expected":101}],"exchanges":{"binary":{"transport":"websocket_binary","send":[[0,255]],"receive":[[0,255]]}}}"#;
    assert!(RealtimeSuite::from_slice(valid).is_ok());
    let invalid = br#"{"fixture_version":1,"cases":[{"id":"binary","request":{"method":"GET","path":"/binary"},"expected":101}],"exchanges":{"binary":{"transport":"websocket_binary","send":[[256]],"receive":[[0]]}}}"#;
    assert!(RealtimeSuite::from_slice(invalid).is_err());
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn real_websocket_exchange_preserves_fixture_phases_and_redacted_failures() {
    for matches in [true, false] {
        let counts = Arc::new(Counts::default());
        let expected = if matches {
            json!({"value":"private-message"})
        } else {
            json!(null)
        };
        let report = run_suite_with_services(
            || app(&counts, true, false),
            TestSuite::new().case(websocket_case()),
            options(),
            services("echo", echo_exchange(expected)),
        )
        .await
        .unwrap();
        assert_eq!(report.runtime_errors, 0);
        assert_eq!(
            report.cases[0].result,
            if matches {
                CaseResult::Passed
            } else {
                CaseResult::Failed
            }
        );
        assert_eq!(report.cases[0].actual, Some(101));
        assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
        assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
        assert_eq!(counts.setup.load(Ordering::SeqCst), 1);
        assert_eq!(counts.teardown.load(Ordering::SeqCst), 1);
        assert!(!serde_json::to_string(&report)
            .unwrap()
            .contains("private-message"));
    }
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn websocket_get_requires_write_opt_in_and_isolation_before_start() {
    for (isolated, allow_write) in [(true, false), (false, true)] {
        let counts = Arc::new(Counts::default());
        let case = TestFixture::new("echo", RequestSpec::new("GET", "/socket"), 101);
        let report = run_suite_with_services(
            || app(&counts, isolated, false),
            TestSuite::new().case(case),
            RunOptions {
                allow_write,
                ..options()
            },
            services("echo", echo_exchange(json!(null))),
        )
        .await
        .unwrap();
        assert_eq!(report.skipped, 1);
        assert_eq!(report.exit_code, 2);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
    }
}

#[cfg(feature = "sse")]
#[tokio::test]
async fn real_sse_message_does_not_wait_for_stream_eof_and_shutdown_joins_producer() {
    let counts = Arc::new(Counts::default());
    let report = run_suite_with_services(
        || app(&counts, false, false),
        TestSuite::new().case(TestFixture::new(
            "events",
            RequestSpec::new("GET", "/events"),
            200,
        )),
        RunOptions {
            allow_write: false,
            ..options()
        },
        services(
            "events",
            RealtimeExchange::Sse {
                receive: vec![json!({"value":7})],
            },
        ),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.cases[0].actual, Some(200));
    assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
}

fn selected_fixture() -> (TestFixture, RealtimeExchange) {
    #[cfg(feature = "sse")]
    {
        (
            TestFixture::new("selected", RequestSpec::new("GET", "/events"), 200),
            RealtimeExchange::Sse {
                receive: vec![json!({"value":7})],
            },
        )
    }
    #[cfg(all(feature = "websocket", not(feature = "sse")))]
    {
        (
            TestFixture::new("selected", RequestSpec::new("GET", "/socket"), 101),
            echo_exchange(json!({"value":"private-message"})),
        )
    }
}

#[tokio::test]
async fn exchange_deadline_retains_runtime_failure_and_cleans_resources() {
    let counts = Arc::new(Counts::default());
    let (case, exchange) = selected_fixture();
    let report = run_suite_with_services(
        || app(&counts, true, true),
        TestSuite::new().case(case),
        RunOptions {
            timeout_ms: 50,
            ..options()
        },
        services("selected", exchange),
    )
    .await
    .unwrap();
    assert_eq!(report.runtime_errors, 1);
    assert_eq!(report.exit_code, 3);
    assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn exchanges_reject_in_process_and_live_modes_before_resource_start() {
    for live in [false, true] {
        let counts = Arc::new(Counts::default());
        let (case, exchange) = selected_fixture();
        let mut services = services("selected", exchange);
        if live {
            let target = apikit_rs_cli::LiveTarget::from_slice(
                br#"{"target_version":1,"targets":{"owned":{"base_url":"https://example.invalid/","authorized":true,"environment":"test"}}}"#,
                "owned",
            ).unwrap();
            services = services.with_live_target(target);
        }
        let result = run_suite_with_services(
            || app(&counts, true, false),
            TestSuite::new().case(case),
            RunOptions {
                local: false,
                ..options()
            },
            services,
        )
        .await;
        assert_eq!(result.unwrap_err().exit_code, 2);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn exchange_documents_keep_v1_strictness_and_bound_messages() {
    let (_, exchange) = selected_fixture();
    let services = services("selected", exchange);
    // Static parser must reject unknown/duplicate fields, not discard them
    // while separating the additive exchanges map.
    for bytes in [
        br#"{"fixture_version":1,"fixture_version":1,"cases":[]}"#.as_slice(),
        br#"{"fixture_version":1,"cases":[],"unknown":true}"#.as_slice(),
    ] {
        assert!(RealtimeSuite::from_slice(bytes).is_err());
    }
    assert!(format!("{services:?}").contains("REDACTED"));
    #[cfg(feature = "sse")]
    {
        assert!(RunnerServices::new()
            .with_realtime_exchange(
                "oversized",
                RealtimeExchange::Sse {
                    receive: vec![json!("x".repeat(65_536))]
                },
            )
            .is_err());
        assert!(RealtimeSuite::from_slice(
            br#"{"fixture_version":1,"cases":[],"exchanges":{"x":{"transport":"sse","receive":[1]},"x":{"transport":"sse","receive":[2]}}}"#,
        ).is_err());
    }
    #[cfg(feature = "websocket")]
    assert!(RunnerServices::new()
        .with_realtime_exchange(
            "empty",
            RealtimeExchange::WebSocket {
                send: Vec::new(),
                receive: Vec::new()
            },
        )
        .is_err());
}

#[tokio::test]
async fn successful_stream_without_exchange_is_incomplete_before_resource_start() {
    for local in [false, true] {
        let counts = Arc::new(Counts::default());
        let (case, _) = selected_fixture();
        let report = run_suite_with_services(
            || app(&counts, true, false),
            TestSuite::new().case(case),
            RunOptions { local, ..options() },
            RunnerServices::new(),
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 2);
        assert_eq!(report.skipped, 1);
        assert_eq!(
            report.cases[0].error_code,
            Some("realtime_exchange_required")
        );
        assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
        assert_eq!(counts.active.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn autogenerated_stream_smoke_cannot_claim_message_coverage() {
    let counts = Arc::new(Counts::default());
    let report = run_suite_with_services(
        || app(&counts, true, false),
        TestSuite::new(),
        RunOptions {
            include_smoke: true,
            ..options()
        },
        RunnerServices::new(),
    )
    .await
    .unwrap();
    let streams = usize::from(cfg!(feature = "websocket")) + usize::from(cfg!(feature = "sse"));
    assert_eq!(
        report
            .cases
            .iter()
            .filter(|case| case.error_code == Some("realtime_exchange_required"))
            .count(),
        streams,
    );
    assert_eq!(report.exit_code, 2);
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn negative_http_fixture_for_stream_still_exercises_middleware() {
    let counts = Arc::new(Counts::default());
    let (mut case, _) = selected_fixture();
    case.request.method = "HEAD".into();
    case.expected = 405;
    let report = run_suite_with_services(
        || app(&counts, true, false),
        TestSuite::new().case(case),
        options(),
        RunnerServices::new(),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.cases[0].actual, Some(405));
    assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
    assert_eq!(counts.active.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn embedded_cli_reads_additive_exchange_document_and_uses_same_runner() {
    #[cfg(feature = "sse")]
    let document = json!({
        "fixture_version":1,
        "cases":[{"id":"selected","request":{"method":"GET","path":"/events"},"expected":200}],
        "exchanges":{"selected":{"transport":"sse","receive":[{"value":7}]}}
    });
    #[cfg(all(feature = "websocket", not(feature = "sse")))]
    let document = json!({
        "fixture_version":1,
        "cases":[{"id":"selected","request":{"method":"GET","path":"/socket"},"expected":101}],
        "exchanges":{"selected":{"transport":"websocket","send":[{"value":9}],"receive":[{"value":9}]}}
    });
    struct FixtureFile(std::path::PathBuf);
    impl Drop for FixtureFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let file = FixtureFile(
        std::env::temp_dir().join(format!("apikit-realtime-{}.json", uuid::Uuid::new_v4(),)),
    );
    std::fs::write(&file.0, serde_json::to_vec(&document).unwrap()).unwrap();
    let counts = Arc::new(Counts::default());
    let args = vec![
        "fixture".to_owned(),
        "test".into(),
        "--case".into(),
        "selected".into(),
        "--local".into(),
        "--allow-write".into(),
        "--fixtures".into(),
        file.0.to_str().unwrap().into(),
        "--json".into(),
    ];
    let (builtin, exchange) = selected_fixture();
    let mut unused_builtin = builtin.clone();
    unused_builtin.id = "unused_builtin".into();
    let wrong_exchange = match exchange {
        #[cfg(all(feature = "websocket", feature = "byte-streams"))]
        RealtimeExchange::WebSocketBinary { send, .. } => RealtimeExchange::WebSocketBinary {
            send,
            receive: vec![vec![77]],
        },
        #[cfg(feature = "websocket")]
        RealtimeExchange::WebSocket { send, .. } => RealtimeExchange::WebSocket {
            send,
            receive: vec![json!("built-in expectation must be replaced")],
        },
        #[cfg(feature = "sse")]
        RealtimeExchange::Sse { .. } => RealtimeExchange::Sse {
            receive: vec![json!("built-in expectation must be replaced")],
        },
    };
    let builtin_services = services("selected", wrong_exchange.clone())
        .with_realtime_exchange("unused_builtin", wrong_exchange)
        .unwrap();
    let code = apikit_rs_cli::run_with_factory_services_from(
        || app(&counts, true, false),
        TestSuite::new().case(builtin).case(unused_builtin),
        builtin_services,
        args,
    )
    .await;
    assert_eq!(code, 0);
    assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
}
