//! These tests dispatch through Api::build(), the real router/middleware, and
//! managed resources. All state is disposable memory; no live target is used.

use apikit::{axum::http::HeaderMap, prelude::*, Authorizer};
use apikit_rs_cli::{
    run_suite, CaseResult, HeaderSource, RequestSpec, ResponseChecks, RunOptions, TestFixture,
    TestSuite,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

#[derive(Default)]
struct Metrics {
    starts: AtomicUsize,
    stops: AtomicUsize,
    handlers: AtomicUsize,
    events: Mutex<Vec<&'static str>>,
}

struct Store {
    ids: tokio::sync::Mutex<BTreeSet<u64>>,
    metrics: Arc<Metrics>,
}

struct StoreResource {
    metrics: Arc<Metrics>,
    fail_start: bool,
    fail_stop: bool,
}

#[async_trait]
impl Resource for StoreResource {
    type Handle = Store;

    async fn start(&self, _: &Registry) -> Result<Store, ResourceError> {
        self.metrics.starts.fetch_add(1, Ordering::SeqCst);
        self.metrics.events.lock().unwrap().push("start");
        if self.fail_start {
            return Err(ResourceError);
        }
        Ok(Store {
            ids: tokio::sync::Mutex::new(BTreeSet::new()),
            metrics: self.metrics.clone(),
        })
    }

    async fn stop(&self, store: Arc<Store>) -> Result<(), ResourceError> {
        store.ids.lock().await.clear();
        self.metrics.stops.fetch_add(1, Ordering::SeqCst);
        self.metrics.events.lock().unwrap().push("stop");
        if self.fail_stop {
            Err(ResourceError)
        } else {
            Ok(())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewItem {
    id: u64,
}

impl Validate for NewItem {
    fn validate(&self) -> ApiResult<()> {
        if self.id == 0 {
            Err(ApiError::invalid("id must be positive"))
        } else {
            Ok(())
        }
    }
}

fn handler_entered(store: &Store) {
    store.metrics.handlers.fetch_add(1, Ordering::SeqCst);
    store.metrics.events.lock().unwrap().push("handler");
}

async fn create_item(
    State(state): State<AppState>,
    ValidatedJson(input): ValidatedJson<NewItem>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let store = state
        .resources()
        .get::<Store>("store")
        .ok_or_else(ApiError::internal)?;
    handler_entered(&store);
    if !store.ids.lock().await.insert(input.id) {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "duplicate",
            "Item already exists.",
        ));
    }
    Ok((StatusCode::CREATED, Json(json!({"id":input.id}))))
}

async fn read_value(State(state): State<AppState>) -> ApiResult<Json<Value>> {
    let store = state
        .resources()
        .get::<Store>("store")
        .ok_or_else(ApiError::internal)?;
    handler_entered(&store);
    Ok(Json(json!({"value":1})))
}

fn resource(metrics: &Arc<Metrics>, fail_start: bool, fail_stop: bool) -> ResourceSpec {
    ResourceSpec::new(
        "store",
        StoreResource {
            metrics: metrics.clone(),
            fail_start,
            fail_stop,
        },
    )
}

fn resource_app(metrics: &Arc<Metrics>, fail_start: bool, fail_stop: bool) -> Api {
    Api::new("Runner integration")
        .isolated_test_environment(true)
        .resource(resource(metrics, fail_start, fail_stop))
        .route(
            Endpoint::new(HttpMethod::Get, "/value", Access::Public, 200),
            read_value,
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/items", Access::Public, 201).contract(
                Contract::default().response_json(json!({
                    "type":"object", "required":["id"],
                    "properties":{"id":{"type":"integer", "minimum":1}}
                })),
            ),
            create_item,
        )
}

fn explicit_options() -> RunOptions {
    RunOptions {
        include_smoke: false,
        ..Default::default()
    }
}

fn create_fixture(id: &str) -> TestFixture {
    let mut request = RequestSpec::new("POST", "/items");
    request.body = Some(json!({"id":7}));
    let mut fixture = TestFixture::new(id, request, 201);
    fixture.checks.json.insert("/id".into(), json!(7));
    fixture
}

#[tokio::test]
async fn every_case_gets_fresh_resources_and_cleanup_before_the_next_case() {
    let metrics = Arc::new(Metrics::default());
    let suite = TestSuite::new()
        .case(create_fixture("create.first"))
        .case(create_fixture("create.again"));
    let report = run_suite(
        || resource_app(&metrics, false, false),
        suite,
        RunOptions {
            allow_write: true,
            ..explicit_options()
        },
    )
    .await
    .unwrap();

    // Shared resources would make the second identical insertion return 409.
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.passed, 2);
    assert_eq!(report.isolation, "per_case");
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 2);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 2);
    assert_eq!(metrics.handlers.load(Ordering::SeqCst), 2);
    assert_eq!(
        *metrics.events.lock().unwrap(),
        ["start", "handler", "stop", "start", "handler", "stop"]
    );
}

// Test-only identity fixture. This deliberately is not a deployable auth
// provider: it lets these tests exercise APIKit's real deny/allow middleware
// without process-wide environment mutation or external identity services.
struct FixtureAuthorizer;

#[async_trait]
impl Authorizer for FixtureAuthorizer {
    async fn authorize(&self, headers: &HeaderMap, _: &Access) -> ApiResult<()> {
        match headers
            .get("x-fixture-role")
            .and_then(|value| value.to_str().ok())
        {
            Some("reader") => Ok(()),
            Some(_) => Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "fixture_forbidden",
                "Fixture role denied.",
            )),
            None => Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "fixture_unauthorized",
                "Fixture identity missing.",
            )),
        }
    }
}

fn auth_app(handlers: &Arc<AtomicUsize>) -> Api {
    let handlers = handlers.clone();
    Api::new("Authentication fixture")
        .authorizer(FixtureAuthorizer)
        .route(
            Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200).contract(
                Contract::default().response_json(json!({
                    "type":"object", "required":["role"], "properties":{"role":{"const":"reader"}}
                })),
            ),
            move || {
                let handlers = handlers.clone();
                async move {
                    handlers.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"role":"reader"}))
                }
            },
        )
}

#[tokio::test]
async fn auth_cases_use_real_middleware_in_process_and_over_loopback() {
    for local in [false, true] {
        let handlers = Arc::new(AtomicUsize::new(0));
        let mut denied =
            TestFixture::new("missing-identity", RequestSpec::new("GET", "/private"), 401);
        denied
            .checks
            .json
            .insert("/code".into(), json!("fixture_unauthorized"));
        denied
            .checks
            .headers
            .insert("content-type".into(), "application/problem+json".into());
        let mut forbidden = TestFixture::new("forbidden", RequestSpec::new("GET", "/private"), 403);
        forbidden.request.headers.insert(
            "x-fixture-role".into(),
            HeaderSource::Literal("writer".into()),
        );
        forbidden
            .checks
            .json
            .insert("/code".into(), json!("fixture_forbidden"));
        let mut allowed = TestFixture::new("authorized", RequestSpec::new("GET", "/private"), 200);
        allowed.request.headers.insert(
            "x-fixture-role".into(),
            HeaderSource::Literal("reader".into()),
        );
        allowed.checks.json.insert("/role".into(), json!("reader"));

        let report = run_suite(
            || auth_app(&handlers),
            TestSuite::new().case(denied).case(forbidden).case(allowed),
            RunOptions {
                local,
                ..explicit_options()
            },
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 0, "{report:?}");
        assert_eq!(report.passed, 3);
        assert_eq!(handlers.load(Ordering::SeqCst), 1);
        assert_eq!(report.cases[0].actual, Some(401));
        assert_eq!(report.cases[1].actual, Some(403));
        assert!(report.cases.iter().all(|case| case.request_id.is_some()));
        if !local {
            assert!(report.cases[0]
                .trace
                .iter()
                .any(|event| event.stage == "authorization" && event.outcome == "rejected"));
            assert!(report.cases[2]
                .trace
                .iter()
                .any(|event| event.stage == "authorization" && event.outcome == "allowed"));
        }
    }
}

#[tokio::test]
async fn malformed_and_semantically_invalid_json_are_expected_negative_passes() {
    let metrics = Arc::new(Metrics::default());
    let mut malformed = TestFixture::new("malformed-json", RequestSpec::new("POST", "/items"), 400);
    malformed.request.raw_body = Some("{not-json".into());
    malformed
        .checks
        .json
        .insert("/code".into(), json!("invalid_json"));
    malformed
        .checks
        .headers
        .insert("Content-Type".into(), "application/problem+json".into());
    let mut invalid = TestFixture::new(
        "validation-rejected",
        RequestSpec::new("POST", "/items"),
        422,
    );
    invalid.request.body = Some(json!({"id":0}));
    invalid
        .checks
        .json
        .insert("/code".into(), json!("validation_failed"));

    let report = run_suite(
        || resource_app(&metrics, false, false),
        TestSuite::new().case(malformed).case(invalid),
        RunOptions {
            allow_write: true,
            ..explicit_options()
        },
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 0, "{report:?}");
    assert_eq!(report.passed, 2);
    assert_eq!(metrics.handlers.load(Ordering::SeqCst), 0);
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 2);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 2);
    assert!(report.cases[0]
        .trace
        .iter()
        .any(|event| event.stage == "validation_json" && event.outcome == "decode_rejected"));
    assert!(report.cases[1]
        .trace
        .iter()
        .any(|event| event.stage == "validation_json" && event.outcome == "rejected"));
}

#[tokio::test]
async fn successful_http_status_does_not_hide_a_contract_schema_mismatch() {
    let metrics = Arc::new(Metrics::default());
    let report = run_suite(
        || Api::new("Contract mismatch")
            .resource(resource(&metrics, false, false))
            .route(
                Endpoint::new(HttpMethod::Get, "/value", Access::Public, 200)
                    .contract(Contract::default().response_json(json!({
                        "type":"object", "required":["value"], "properties":{"value":{"type":"string"}}
                    }))),
                read_value,
            ),
        TestSuite::new().case(TestFixture::new("schema-mismatch", RequestSpec::new("GET", "/value"), 200)),
        explicit_options(),
    ).await.unwrap();
    assert_eq!(report.exit_code, 1);
    assert_eq!(report.failed, 1);
    assert_eq!(report.cases[0].actual, Some(200));
    assert_eq!(
        report.cases[0].failures,
        ["response does not match JSON schema"]
    );
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn independent_assertion_failures_survive_resource_shutdown_failure() {
    let metrics = Arc::new(Metrics::default());
    let mut fixture = TestFixture::new(
        "assertions-and-cleanup",
        RequestSpec::new("GET", "/value"),
        201,
    );
    fixture.checks.json.insert("/value".into(), json!(9));
    fixture
        .checks
        .headers
        .insert("x-missing".into(), "expected".into());
    fixture.checks.schema = Some(json!({"type":"object", "required":["missing"]}));
    let report = run_suite(
        || resource_app(&metrics, false, true),
        TestSuite::new().case(fixture),
        explicit_options(),
    )
    .await
    .unwrap();

    assert_eq!(report.exit_code, 3);
    assert_eq!(report.runtime_errors, 1);
    let case = &report.cases[0];
    assert_eq!(case.result, CaseResult::RuntimeError);
    assert_eq!(case.actual, Some(200));
    assert_eq!(case.failures.len(), 4);
    assert!(case
        .failures
        .iter()
        .any(|failure| failure == "unexpected HTTP status"));
    assert!(case
        .failures
        .iter()
        .any(|failure| failure == "response does not match JSON schema"));
    assert_eq!(case.lifecycle_errors, ["resource shutdown failed"]);
    assert_eq!(report.assertion_failed, 1);
    let human = report.human_summary();
    assert!(human.contains("unexpected HTTP status"));
    assert!(human.contains("response does not match JSON schema"));
    assert!(human.contains("resource shutdown failed"));
    assert!(human.contains("assertion failures"));
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn missing_secret_preflights_the_whole_suite_before_any_write() {
    let metrics = Arc::new(Metrics::default());
    let mut needs_secret =
        TestFixture::new("missing-secret", RequestSpec::new("GET", "/value"), 200);
    // No environment mutation: this process-specific name has never been set.
    let reference = format!(
        "APIKIT_CLI_TEST_MISSING_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    assert!(std::env::var_os(&reference).is_none());
    needs_secret.request.bearer_env = Some(reference.clone());
    let error = run_suite(
        || resource_app(&metrics, false, false),
        TestSuite::new()
            .case(create_fixture("earlier-write"))
            .case(needs_secret),
        RunOptions {
            allow_write: true,
            ..explicit_options()
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.exit_code, 2);
    assert!(!error.to_string().contains(&reference));
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 0);
    assert_eq!(metrics.handlers.load(Ordering::SeqCst), 0);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn missing_fixtures_and_write_gates_stay_skipped_without_resource_startup() {
    let metrics = Arc::new(Metrics::default());
    let report = run_suite(
        || {
            Api::new("Incomplete coverage")
                .isolated_test_environment(true)
                .resource(resource(&metrics, false, false))
                .authorizer(FixtureAuthorizer)
                .route(
                    Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
                    || async { "private" },
                )
                .route(
                    Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200),
                    || async { "item" },
                )
                .route(
                    Endpoint::new(HttpMethod::Post, "/items", Access::Public, 201)
                        .smoke(Smoke::new("/items").json(json!({"id":7}))),
                    create_item,
                )
        },
        TestSuite::new(),
        RunOptions::default(),
    )
    .await
    .unwrap();

    assert_eq!(report.exit_code, 2);
    assert!(!report.ok);
    assert_eq!(report.passed, 0);
    assert_eq!(report.skipped, 3);
    assert!(report
        .cases
        .iter()
        .all(|case| case.actual.is_none() && case.reason.is_some()));
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 0);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn explicit_skip_and_empty_suites_are_incomplete_not_green() {
    let metrics = Arc::new(Metrics::default());
    let mut disabled = TestFixture::new("disabled", RequestSpec::new("GET", "/value"), 200);
    disabled.skip = Some("requires optional fixture".into());
    let report = run_suite(
        || resource_app(&metrics, false, false),
        TestSuite::new().case(disabled),
        explicit_options(),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 2);
    assert_eq!(
        report.cases[0].reason.as_deref(),
        Some("requires optional fixture")
    );
    let empty = run_suite(
        || resource_app(&metrics, false, false),
        TestSuite::new(),
        explicit_options(),
    )
    .await
    .unwrap();
    assert_eq!(empty.exit_code, 2);
    assert_eq!(empty.total, 0);
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn runtime_failure_does_not_abort_other_cases_and_has_exit_precedence() {
    let metrics = Arc::new(Metrics::default());
    let factories = AtomicUsize::new(0);
    let passed = TestFixture::new("passed", RequestSpec::new("GET", "/value"), 200);
    let runtime = TestFixture::new("startup-failed", RequestSpec::new("GET", "/value"), 200);
    let failed = TestFixture::new("assertion-failed", RequestSpec::new("GET", "/value"), 201);
    let mut skipped = TestFixture::new("skipped", RequestSpec::new("GET", "/value"), 200);
    skipped.skip = Some("deliberately disabled".into());
    let report = run_suite(
        || {
            let index = factories.fetch_add(1, Ordering::SeqCst);
            // Index 0 constructs inventory only. The second runnable case fails.
            resource_app(&metrics, index == 2, false)
        },
        TestSuite::new()
            .case(passed.clone())
            .case(runtime)
            .case(failed.clone())
            .case(skipped.clone()),
        explicit_options(),
    )
    .await
    .unwrap();

    assert_eq!(report.exit_code, 3);
    assert_eq!(
        (
            report.passed,
            report.failed,
            report.runtime_errors,
            report.skipped
        ),
        (1, 1, 1, 1)
    );
    assert_eq!(report.total, 4);
    assert_eq!(report.cases[2].result, CaseResult::Failed);
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 3);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 2);

    // Validate the actual router-backed mixed report against the committed
    // public contract, not a hand-assembled approximation of the report.
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/report-v1.schema.json")).unwrap();
    let validator = jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .offline()
        .build(&schema)
        .unwrap();
    let serialized = serde_json::to_value(&report).unwrap();
    assert!(validator.is_valid(&serialized));
    let mut wrong_version = serialized.clone();
    wrong_version["report_version"] = json!(2);
    assert!(!validator.is_valid(&wrong_version));
    let mut false_success = serialized.clone();
    false_success["ok"] = json!(true);
    assert!(!validator.is_valid(&false_success));
    let mut contradictory_exit = serialized;
    contradictory_exit["exit_code"] = json!(0);
    assert!(!validator.is_valid(&contradictory_exit));

    for (cases, exit) in [
        (vec![passed.clone(), failed, skipped.clone()], 1),
        (vec![passed.clone(), skipped], 2),
        (vec![passed], 0),
    ] {
        let report = run_suite(
            || resource_app(&metrics, false, false),
            TestSuite {
                cases,
                ..Default::default()
            },
            explicit_options(),
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, exit);
        assert_eq!(report.ok, exit == 0);
        assert!(validator.is_valid(&serde_json::to_value(&report).unwrap()));
    }
}

#[tokio::test]
async fn head_omits_automatic_body_schema_but_respects_explicit_body_checks() {
    let mut explicit = TestFixture::new(
        "head-explicit-schema",
        RequestSpec::new("HEAD", "/value"),
        200,
    );
    explicit.checks.schema = Some(json!({"type":"object"}));
    let report = run_suite(
        || {
            Api::new("HEAD contract").route(
                Endpoint::new(HttpMethod::Get, "/value", Access::Public, 200).contract(
                    Contract::default()
                        .response_json(json!({"type":"object", "required":["value"]})),
                ),
                || async { Json(json!({"value":1})) },
            )
        },
        TestSuite::new()
            .case(TestFixture::new(
                "head-inherited",
                RequestSpec::new("HEAD", "/value"),
                200,
            ))
            .case(explicit),
        explicit_options(),
    )
    .await
    .unwrap();
    assert_eq!(report.cases[0].result, CaseResult::Passed);
    assert_eq!(report.cases[0].actual, Some(200));
    assert_eq!(report.cases[1].result, CaseResult::Failed);
    assert!(report.cases[1]
        .failures
        .iter()
        .any(|failure| failure == "response is not valid JSON"));
    assert_eq!((report.passed, report.failed, report.exit_code), (1, 1, 1));
}

#[tokio::test]
async fn head_fixture_does_not_replace_positive_get_body_coverage() {
    let report = run_suite(
        || {
            Api::new("HEAD coverage").route(
                Endpoint::new(HttpMethod::Get, "/value", Access::Public, 200).contract(
                    Contract::default().response_json(json!({
                        "type":"object", "required":["value"],
                        "properties":{"value":{"type":"integer"}}
                    })),
                ),
                || async { Json(json!({"value":"invalid-integer"})) },
            )
        },
        TestSuite::new().case(TestFixture::new(
            "head-only",
            RequestSpec::new("HEAD", "/value"),
            200,
        )),
        RunOptions::default(),
    )
    .await
    .unwrap();

    assert_eq!(
        (report.total, report.passed, report.failed, report.exit_code),
        (2, 1, 1, 1)
    );
    let head = report
        .cases
        .iter()
        .find(|case| case.method == "HEAD")
        .unwrap();
    assert_eq!(head.result, CaseResult::Passed);
    let get = report
        .cases
        .iter()
        .find(|case| case.method == "GET")
        .unwrap();
    assert_eq!(get.id, "smoke.GET.1");
    assert_eq!(get.actual, Some(200));
    assert_eq!(get.result, CaseResult::Failed);
    assert!(get
        .failures
        .iter()
        .any(|failure| failure == "response does not match JSON schema"));
}

#[tokio::test]
async fn long_routes_with_tilde_have_valid_bounded_generated_fixture_ids() {
    // Both '~' and this route length are valid for managed routing but are not
    // suitable for embedding verbatim in the bounded fixture identifier.
    let path = format!("/{}~{}", "a".repeat(160), "b".repeat(32));
    let report = run_suite(
        || {
            Api::new("Long route").route(
                Endpoint::new(HttpMethod::Get, path.clone(), Access::Public, 200),
                || async { Json(json!({"ok":true})) },
            )
        },
        TestSuite::new(),
        RunOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.passed, 1);
    assert_eq!(report.cases[0].id, "smoke.GET.1");
    assert!(report.cases[0].id.len() <= 128);
    assert_eq!(report.cases[0].path, path);
}

#[tokio::test]
async fn reports_use_route_patterns_and_never_include_queries_captures_or_payloads() {
    let report = run_suite(
        || {
            Api::new("Private report data").route(
                Endpoint::new(HttpMethod::Get, "/users/{id}", Access::Public, 200),
                |Path(id): Path<String>| async move {
                    Json(json!({"id":id, "value":"body-private-value"}))
                },
            )
        },
        TestSuite::new()
            .case(TestFixture::new(
                "known",
                RequestSpec::new(
                    "GET",
                    "/users/captured-private-value?token=query-private-value",
                ),
                200,
            ))
            .case(TestFixture::new(
                "unknown",
                RequestSpec::new(
                    "GET",
                    "/missing/path-private-value?token=other-query-private-value",
                ),
                404,
            )),
        explicit_options(),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 0);
    assert_eq!(report.cases[0].path, "/users/{id}");
    assert_eq!(report.cases[1].path, "<unmatched>");
    let machine = serde_json::to_string(&report).unwrap();
    let human = report.human_summary();
    for secret in [
        "captured-private-value",
        "query-private-value",
        "body-private-value",
        "path-private-value",
    ] {
        assert!(!machine.contains(secret));
        assert!(!human.contains(secret));
    }
    let value: Value = serde_json::from_str(&machine).unwrap();
    assert_eq!(value["report_version"], 1);
    assert_eq!(value["command"], "test");
    assert_eq!(value["cases"][0]["result"], "passed");
    assert_eq!(value["exit_code"], 0);
}

#[tokio::test]
async fn invalid_fixture_versions_ids_and_schemas_fail_before_resource_io() {
    let metrics = Arc::new(Metrics::default());
    let good = TestFixture::new("one", RequestSpec::new("GET", "/value"), 200);
    let mut bad_schema = good.clone();
    bad_schema.checks.schema = Some(json!({"type":"not-a-json-type"}));
    let mut remote_schema = good.clone();
    remote_schema.checks = ResponseChecks {
        schema: Some(json!({"$ref":"https://example.invalid/secret-schema"})),
        ..Default::default()
    };
    let mut invalid_status = good.clone();
    invalid_status.expected = 99;
    for suite in [
        TestSuite {
            fixture_version: 999,
            cases: vec![good.clone()],
            ..Default::default()
        },
        TestSuite::new().case(good.clone()).case(good),
        TestSuite::new().case(bad_schema),
        TestSuite::new().case(remote_schema),
        TestSuite::new().case(invalid_status),
    ] {
        let error = run_suite(
            || resource_app(&metrics, false, false),
            suite,
            explicit_options(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.exit_code, 2);
        assert!(!error.message.contains("secret-schema"));
    }
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 0);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn skipped_fixtures_validate_structure_without_resolving_credentials() {
    let metrics = Arc::new(Metrics::default());
    let mut valid = TestFixture::new("disabled-auth", RequestSpec::new("GET", "/value"), 200);
    valid.skip = Some("test identity is unavailable".into());
    valid.request.bearer_env = Some("APIKIT_VALID_BUT_UNRESOLVED_REFERENCE".into());
    let report = run_suite(
        || resource_app(&metrics, false, false),
        TestSuite::new().case(valid.clone()),
        explicit_options(),
    )
    .await
    .unwrap();
    assert_eq!((report.exit_code, report.skipped), (2, 1));

    for (method, path) in [
        ("GET\nprivate-value", "/value"),
        ("GET", "https://example.invalid/value"),
    ] {
        let mut invalid = valid.clone();
        invalid.request.method = method.into();
        invalid.request.path = path.into();
        let error = run_suite(
            || resource_app(&metrics, false, false),
            TestSuite::new().case(invalid),
            explicit_options(),
        )
        .await
        .unwrap_err();
        assert_eq!(error.exit_code, 2);
        assert!(!error.message.contains("private-value"));
    }
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 0);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_fresh_factory_cannot_drop_the_isolation_attestation_before_a_write() {
    let metrics = Arc::new(Metrics::default());
    let factories = AtomicUsize::new(0);
    let report = run_suite(
        || {
            let inventory_only = factories.fetch_add(1, Ordering::SeqCst) == 0;
            resource_app(&metrics, false, false).isolated_test_environment(inventory_only)
        },
        TestSuite::new().case(create_fixture("write")),
        RunOptions {
            allow_write: true,
            ..explicit_options()
        },
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 3);
    assert_eq!(report.runtime_errors, 1);
    assert_eq!(report.cases[0].actual, None);
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 0);
    assert_eq!(metrics.handlers.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn route_contract_drift_from_the_factory_fails_before_resource_startup() {
    let metrics = Arc::new(Metrics::default());
    let factories = AtomicUsize::new(0);
    let report = run_suite(
        || {
            let initial = factories.fetch_add(1, Ordering::SeqCst) == 0;
            Api::new("Drifting factory")
                .resource(resource(&metrics, false, false))
                .route(
                    Endpoint::new(
                        HttpMethod::Get,
                        if initial { "/value" } else { "/moved" },
                        Access::Public,
                        200,
                    ),
                    read_value,
                )
        },
        TestSuite::new().case(TestFixture::new(
            "drift",
            RequestSpec::new("GET", "/value"),
            200,
        )),
        explicit_options(),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 3);
    assert!(report.cases[0]
        .lifecycle_errors
        .iter()
        .any(|error| error.contains("changed route contracts")));
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn response_capture_failure_still_stops_managed_resources() {
    let metrics = Arc::new(Metrics::default());
    let report = run_suite(
        || {
            Api::new("Oversized response")
                .resource(resource(&metrics, false, false))
                .route(
                    Endpoint::new(HttpMethod::Get, "/large", Access::Public, 200),
                    || async { "x".repeat(1024 * 1024 + 1) },
                )
        },
        TestSuite::new().case(TestFixture::new(
            "too-large",
            RequestSpec::new("GET", "/large"),
            200,
        )),
        explicit_options(),
    )
    .await
    .unwrap();
    assert_eq!(report.exit_code, 3);
    assert_eq!(report.runtime_errors, 1);
    assert_eq!(metrics.starts.load(Ordering::SeqCst), 1);
    assert_eq!(metrics.stops.load(Ordering::SeqCst), 1);
}
