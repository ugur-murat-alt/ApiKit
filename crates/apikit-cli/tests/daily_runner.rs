//! Disposable router and loopback regressions for the existing runner's daily
//! workflow. No third-party endpoint or persistent database is contacted.
use apikit::{
    prelude::*,
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
};
use apikit_cli::{
    run_suite, run_suite_with_services, CaseResult, FixtureStep, HeaderSource, LiveTarget,
    RequestSpec, RunOptions, RunnerServices, TestFixture, TestSuite,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

#[derive(Default)]
struct Counts {
    starts: AtomicUsize,
    stops: AtomicUsize,
    reads: AtomicUsize,
    seeds: AtomicUsize,
    deletes: AtomicUsize,
}
struct ResourceState {
    value: AtomicUsize,
    counts: Arc<Counts>,
}
struct Disposable(Arc<Counts>);
#[async_trait]
impl Resource for Disposable {
    type Handle = ResourceState;
    async fn start(&self, _: &Registry) -> Result<ResourceState, ResourceError> {
        self.0.starts.fetch_add(1, Ordering::SeqCst);
        Ok(ResourceState {
            value: AtomicUsize::new(0),
            counts: self.0.clone(),
        })
    }
    async fn stop(&self, _: Arc<ResourceState>) -> Result<(), ResourceError> {
        self.0.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}
fn app(counts: &Arc<Counts>) -> Api {
    Api::new("disposable daily runner")
        .isolated_test_environment(true)
        .resource(ResourceSpec::new("state", Disposable(counts.clone())))
        .route(
            Endpoint::new(HttpMethod::Get, "/value", Access::Public, 200),
            |State(state): State<AppState>| async move {
                let data = state.resources().get::<ResourceState>("state").unwrap();
                data.counts.reads.fetch_add(1, Ordering::SeqCst);
                Json(json!({"value":data.value.load(Ordering::SeqCst)}))
            },
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/seed", Access::Public, 201),
            |State(state): State<AppState>| async move {
                let data = state.resources().get::<ResourceState>("state").unwrap();
                data.value.store(7, Ordering::SeqCst);
                data.counts.seeds.fetch_add(1, Ordering::SeqCst);
                StatusCode::CREATED
            },
        )
        .route(
            Endpoint::new(HttpMethod::Delete, "/seed", Access::Public, 204),
            |State(state): State<AppState>| async move {
                let data = state.resources().get::<ResourceState>("state").unwrap();
                data.value.store(0, Ordering::SeqCst);
                data.counts.deletes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            },
        )
        .route(
            Endpoint::new(HttpMethod::Delete, "/fail", Access::Public, 204),
            || async { StatusCode::INTERNAL_SERVER_ERROR },
        )
}
fn options() -> RunOptions {
    RunOptions {
        allow_write: true,
        include_smoke: false,
        ..Default::default()
    }
}
fn sequence(id: &str) -> TestFixture {
    let mut case = TestFixture::new(id, RequestSpec::new("GET", "/value"), 200);
    case.checks.json.insert("/value".into(), json!(7));
    case.setup
        .push(FixtureStep::new(RequestSpec::new("POST", "/seed"), 201));
    case.teardown
        .push(FixtureStep::new(RequestSpec::new("DELETE", "/seed"), 204));
    case
}

#[tokio::test]
async fn setup_and_teardown_share_one_isolated_case_and_reset_between_cases() {
    for local in [false, true] {
        let counts = Arc::new(Counts::default());
        let report = run_suite(
            || app(&counts),
            TestSuite::new()
                .case(sequence("first"))
                .case(sequence("second")),
            RunOptions { local, ..options() },
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 0);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 2);
        assert_eq!(counts.stops.load(Ordering::SeqCst), 2);
        assert_eq!(counts.reads.load(Ordering::SeqCst), 2);
        assert_eq!(counts.seeds.load(Ordering::SeqCst), 2);
        assert_eq!(counts.deletes.load(Ordering::SeqCst), 2);
        assert!(report
            .cases
            .iter()
            .all(|case| case.setup[0].result == CaseResult::Passed
                && case.teardown[0].result == CaseResult::Passed));
        validate_report(&report);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn local_fixture_authority_is_stable_through_teardown_after_main_failure() {
    use apikit::axum::http::HeaderMap;
    use std::sync::Mutex;

    for expected_phase in [2, 99] {
        let counts = Arc::new(Counts::default());
        let authorities = Arc::new(Mutex::new(Vec::new()));
        let mut suite = TestSuite::new();
        for id in ["first", "second"] {
            let request = RequestSpec::new("GET", "/authority");
            let mut case = TestFixture::new(id, request.clone(), 200);
            case.checks
                .json
                .insert("/phase".into(), json!(expected_phase));
            let mut setup = FixtureStep::new(request.clone(), 200);
            setup.checks.json.insert("/phase".into(), json!(1));
            case.setup.push(setup);
            let mut teardown = FixtureStep::new(request, 200);
            teardown.checks.json.insert("/phase".into(), json!(3));
            case.teardown.push(teardown);
            suite = suite.case(case);
        }
        let report = run_suite(
            || {
                let authorities = authorities.clone();
                app(&counts).route(
                    Endpoint::new(HttpMethod::Get, "/authority", Access::Public, 200),
                    move |headers: HeaderMap, State(state): State<AppState>| {
                        let authorities = authorities.clone();
                        async move {
                            let authority = headers["host"].to_str().unwrap().to_owned();
                            let address: std::net::SocketAddr = authority.parse().unwrap();
                            assert!(address.ip().is_loopback());
                            assert_ne!(address.port(), 0);
                            authorities.lock().unwrap().push(authority);
                            let data = state.resources().get::<ResourceState>("state").unwrap();
                            let phase = data.value.fetch_add(1, Ordering::SeqCst) + 1;
                            Json(json!({"phase": phase}))
                        }
                    },
                )
            },
            suite,
            RunOptions {
                local: true,
                ..options()
            },
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, u8::from(expected_phase != 2));
        assert_eq!(report.skipped, 0);
        assert_eq!(report.runtime_errors, 0);
        assert_eq!(counts.starts.load(Ordering::SeqCst), 2);
        assert_eq!(counts.stops.load(Ordering::SeqCst), 2);
        assert!(report.cases.iter().all(|case| {
            case.setup[0].result == CaseResult::Passed
                && case.teardown[0].result == CaseResult::Passed
        }));
        let authorities = authorities.lock().unwrap();
        assert_eq!(authorities.len(), 6);
        for phases in authorities.as_chunks::<3>().0 {
            assert_eq!(phases[0], phases[1]);
            assert_eq!(phases[1], phases[2]);
        }
        // Each factory case starts again at phase 1. Ephemeral ports may be
        // reused after a case closes, so different port numbers are not assumed.
        validate_report(&report);
    }
}

#[tokio::test]
async fn failed_setup_skips_main_and_later_setup_but_runs_every_teardown() {
    let counts = Arc::new(Counts::default());
    let mut case = sequence("setup.failure");
    case.setup[0].expected = 202;
    case.setup
        .push(FixtureStep::new(RequestSpec::new("POST", "/seed"), 201));
    case.teardown.insert(
        0,
        FixtureStep::new(RequestSpec::new("DELETE", "/fail"), 204),
    );
    let report = run_suite(|| app(&counts), TestSuite::new().case(case), options())
        .await
        .unwrap();
    assert_eq!(report.exit_code, 3);
    assert_eq!(report.assertion_failed, 1);
    let case = &report.cases[0];
    assert_eq!(case.actual, None);
    assert_eq!(case.setup[0].result, CaseResult::Failed);
    assert_eq!(case.setup[1].result, CaseResult::Skipped);
    assert_eq!(case.teardown[0].result, CaseResult::Failed);
    assert_eq!(case.teardown[1].result, CaseResult::Passed);
    assert_eq!(case.lifecycle_errors.len(), 2);
    let human = report.human_summary();
    assert!(human.contains("setup[1] Failed: unexpected HTTP status"));
    assert!(human.contains("setup[2] Skipped: earlier setup step failed"));
    assert!(human.contains("teardown[1] Failed: unexpected HTTP status"));
    assert_eq!(counts.reads.load(Ordering::SeqCst), 0);
    assert_eq!(counts.seeds.load(Ordering::SeqCst), 1);
    assert_eq!(counts.deletes.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
    validate_report(&report);
}

#[tokio::test]
async fn main_assertion_and_teardown_failures_remain_visible_together() {
    let counts = Arc::new(Counts::default());
    let mut case = sequence("assertion.failure");
    case.expected = 201;
    case.teardown.insert(
        0,
        FixtureStep::new(RequestSpec::new("DELETE", "/fail"), 204),
    );
    let report = run_suite(|| app(&counts), TestSuite::new().case(case), options())
        .await
        .unwrap();
    assert_eq!(report.exit_code, 3);
    assert_eq!(report.assertion_failed, 1);
    assert_eq!(report.cases[0].failures, ["unexpected HTTP status"]);
    assert_eq!(
        report.cases[0].teardown[0].failures,
        ["unexpected HTTP status"]
    );
    assert_eq!(counts.deletes.load(Ordering::SeqCst), 1);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn fixture_steps_need_write_opt_in_and_are_bounded_before_startup() {
    let counts = Arc::new(Counts::default());
    let report = run_suite(
        || app(&counts),
        TestSuite::new().case(sequence("blocked")),
        RunOptions {
            allow_write: false,
            ..options()
        },
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 2);
    assert_eq!(report.skipped, 1);
    assert_eq!(report.cases[0].error_code, Some("write_not_enabled"));
    let mut oversized = sequence("too.many");
    oversized.setup = vec![FixtureStep::new(RequestSpec::new("GET", "/value"), 200); 17];
    assert_eq!(
        run_suite(|| app(&counts), TestSuite::new().case(oversized), options())
            .await
            .unwrap_err()
            .exit_code,
        2
    );
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
}

struct Provider {
    calls: AtomicUsize,
    pending: bool,
    missing: bool,
}
#[async_trait]
impl SecretProvider for Provider {
    async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.pending {
            return std::future::pending().await;
        }
        if self.missing {
            return Err(SecretError::Missing);
        }
        SecretValue::new("known-provider-credential".into())
    }
}
fn provider(pending: bool, missing: bool) -> Arc<Provider> {
    Arc::new(Provider {
        calls: AtomicUsize::new(0),
        pending,
        missing,
    })
}
fn secret_request() -> RequestSpec {
    let mut request = RequestSpec::new("GET", "/value");
    request.headers.insert(
        "authorization".into(),
        HeaderSource::BearerSecret {
            bearer_secret: SecretRef::parse("vault:test_credential").unwrap(),
        },
    );
    request
}

#[tokio::test]
async fn provider_resolution_is_bounded_and_redacts_values_and_references() {
    let request = secret_request();
    let provider = provider(false, false);
    let context = apikit::core::OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(1),
        apikit::core::CancellationToken::new(),
    );
    let prepared = request
        .prepare_with_provider(false, false, provider.as_ref(), &context)
        .await
        .unwrap();
    assert_eq!(
        prepared.request.headers()["authorization"],
        "Bearer known-provider-credential"
    );
    assert_eq!(
        prepared.redactor.redact_str("known-provider-credential"),
        "[REDACTED]"
    );
    assert!(!format!("{request:?} {prepared:?}").contains("test_credential"));
    let pending = self::provider(true, false);
    let deadline = apikit::core::OperationContext::new(
        tokio::time::Instant::now() + Duration::from_millis(10),
        apikit::core::CancellationToken::new(),
    );
    assert!(request
        .prepare_with_provider(false, false, pending.as_ref(), &deadline)
        .await
        .is_err());
    let token = apikit::core::CancellationToken::new();
    token.cancel();
    let cancelled = apikit::core::OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(1),
        token,
    );
    let before = provider.calls.load(Ordering::SeqCst);
    assert!(request
        .prepare_with_provider(false, false, provider.as_ref(), &cancelled)
        .await
        .is_err());
    assert_eq!(provider.calls.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn missing_teardown_secret_prevents_every_setup_and_resource_start() {
    let counts = Arc::new(Counts::default());
    let mut later = sequence("later");
    later.teardown[0].request.headers = secret_request().headers;
    let report = run_suite_with_services(
        || app(&counts),
        TestSuite::new().case(sequence("first")).case(later),
        options(),
        RunnerServices::new().with_secret_provider(provider(false, true)),
    )
    .await
    .unwrap_err();
    assert_eq!(report.exit_code, 2);
    assert!(!report.to_string().contains("test_credential"));
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
    assert_eq!(counts.seeds.load(Ordering::SeqCst), 0);
}

fn live_target(address: std::net::SocketAddr) -> LiveTarget {
    LiveTarget::from_slice(&serde_json::to_vec(&json!({"target_version":1,"targets":{"local":{"base_url":format!("http://{address}/api/"),"authorized":true,"environment":"test"}}})).unwrap(), "local").unwrap()
}

#[tokio::test]
async fn live_mode_reuses_assertions_without_local_resource_startup_and_does_not_follow_redirects()
{
    use apikit::axum::{http::HeaderMap, routing::get, Router};
    let counts = Arc::new(Counts::default());
    let live_hits = Arc::new(AtomicUsize::new(0));
    let hits = live_hits.clone();
    let remote = Router::new()
        .route(
            "/api/value",
            get(move |headers: HeaderMap| {
                let hits = hits.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(headers["authorization"], "Bearer known-provider-credential");
                    (
                        [("x-request-id", "known-provider-credential")],
                        Json(json!({"value":7})),
                    )
                }
            }),
        )
        .route(
            "/api/redirect",
            get(|| async { (StatusCode::FOUND, [("location", "/api/value")]) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        apikit::axum::serve(listener, remote)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let mut value = TestFixture::new("remote.value", secret_request(), 200);
    value.checks.json.insert("/value".into(), json!(7));
    let redirect = TestFixture::new("remote.redirect", RequestSpec::new("GET", "/redirect"), 302);
    let report = run_suite_with_services(
        || app(&counts),
        TestSuite::new().case(value).case(redirect),
        options(),
        RunnerServices::new()
            .with_secret_provider(provider(false, false))
            .with_live_target(live_target(address)),
    )
    .await
    .unwrap();
    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.mode, "live_http");
    assert_eq!(report.isolation, "remote_unverified");
    assert_eq!(report.target.as_deref(), Some("local"));
    assert_eq!(report.cases[0].request_id.as_deref(), Some("[REDACTED]"));
    assert!(report.cases.iter().all(|case| case.trace.is_empty()));
    assert_eq!(live_hits.load(Ordering::SeqCst), 1);
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
    let output = serde_json::to_string(&report).unwrap();
    assert!(!output.contains("known-provider-credential"));
    assert!(!output.contains(&address.to_string()));
    validate_report(&report);
}

#[tokio::test]
async fn live_writes_and_fixture_sequences_never_connect_even_with_write_opt_in() {
    let counts = Arc::new(Counts::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = live_target(listener.local_addr().unwrap());
    let services = RunnerServices::new().with_live_target(target);
    let report = run_suite_with_services(
        || app(&counts),
        TestSuite::new().case(TestFixture::new(
            "blocked",
            RequestSpec::new("POST", "/seed"),
            201,
        )),
        options(),
        services.clone(),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 2);
    assert_eq!(report.cases[0].error_code, Some("live_write_blocked"));
    assert_eq!(
        run_suite_with_services(
            || app(&counts),
            TestSuite::new().case(sequence("steps")),
            options(),
            services
        )
        .await
        .unwrap_err()
        .exit_code,
        2
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
}

fn validate_report(report: &apikit_cli::TestReport) {
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/report-v1.schema.json")).unwrap();
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .build(&schema)
        .unwrap();
    assert!(validator.is_valid(&serde_json::to_value(report).unwrap()));
}
