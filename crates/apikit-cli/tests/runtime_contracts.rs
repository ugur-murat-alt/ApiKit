//! Cross-crate contracts use the same fixtures over both supported transports.
use apikit::prelude::*;
use apikit_cli::{run_suite, CaseResult, RequestSpec, RunOptions, TestFixture, TestSuite};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::Notify;

#[tokio::test]
async fn health_routes_do_not_inherit_capture_schemas_or_satisfy_user_coverage() {
    for local in [false, true] {
        let report = run_suite(
            || {
                Api::new("Health precedence").route(
                    Endpoint::new(HttpMethod::Get, "/health/{kind}", Access::Public, 200).contract(
                        Contract::default().response_json(json!({
                            "type": "object", "required": ["domain"]
                        })),
                    ),
                    || async { Json(json!({"domain": true})) },
                )
            },
            TestSuite::new()
                .case(TestFixture::new(
                    "builtin.live",
                    RequestSpec::new("GET", "/health/live?probe=1"),
                    200,
                ))
                .case(TestFixture::new(
                    "builtin.ready",
                    RequestSpec::new("GET", "/health/ready"),
                    200,
                )),
            RunOptions {
                local,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(
            (
                report.passed,
                report.failed,
                report.skipped,
                report.exit_code
            ),
            (2, 0, 1, 2)
        );
        assert!(report.cases[..2]
            .iter()
            .all(|case| case.path == "<unmatched>"));
        assert_eq!(report.cases[2].path, "/health/{kind}");
        assert_eq!(report.cases[2].result, CaseResult::Skipped);
        assert_eq!(
            report.cases[2].reason.as_deref(),
            Some("no concrete positive fixture")
        );
    }
}

fn problem_case(id: &str, method: &str, path: &str, status: u16, code: &str) -> TestFixture {
    let mut case = TestFixture::new(id, RequestSpec::new(method, path), status);
    case.checks
        .headers
        .insert("content-type".into(), "application/problem+json".into());
    case.checks.json.insert("/status".into(), json!(status));
    case.checks.json.insert("/code".into(), json!(code));
    case.checks.schema = Some(json!({
        "type": "object",
        "required": ["type", "title", "status", "code", "detail", "instance", "request_id"],
        "properties": {
            "request_id": {"type": "string", "minLength": 1},
            "instance": {"type": "string", "pattern": "^urn:uuid:"}
        }
    }));
    case
}

fn protocol_app() -> Api {
    let success = Contract::default().response_json(json!({
        "type": "object", "required": ["item"]
    }));
    Api::new("Protocol integration")
        .isolated_test_environment(true)
        .route(
            Endpoint::new(HttpMethod::Get, "/items/{id}", Access::Public, 200)
                .contract(success.clone()),
            || async { Json(json!({"item": true})) },
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/items/special", Access::Public, 201),
            || async { (StatusCode::CREATED, Json(json!({"item": true}))) },
        )
        .route_with_limits(
            Endpoint::new(HttpMethod::Post, "/limited", Access::Public, 200)
                .contract(success.clone()),
            RequestLimits::new().max_body_bytes(32),
            |Json(value): Json<Value>| async move { Json(value) },
        )
        .route(
            Endpoint::new(HttpMethod::Post, "/raw", Access::Public, 200).contract(success),
            |Json(value): Json<Value>| async move { Json(value) },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/plain-error", Access::Public, 200),
            || async { (StatusCode::BAD_REQUEST, "uncontrolled rejection detail") },
        )
}

#[tokio::test]
async fn cli_assertions_observe_normalized_protocol_errors_and_endpoint_limits() {
    for local in [false, true] {
        let missing = problem_case("missing", "GET", "/missing", 404, "not_found");
        let mut method = problem_case(
            "wrong-method",
            "GET",
            "/items/special",
            405,
            "method_not_allowed",
        );
        method.checks.headers.insert("allow".into(), "POST".into());
        let mut oversized = problem_case(
            "endpoint-limit",
            "POST",
            "/limited",
            413,
            "payload_too_large",
        );
        oversized.request.body = Some(json!({"value": "x".repeat(64)}));
        let mut malformed = problem_case("raw-extractor", "POST", "/raw", 400, "bad_request");
        malformed.request.raw_body = Some("{malformed".into());
        let plain = problem_case("plain-error", "GET", "/plain-error", 400, "bad_request");
        let mut head = TestFixture::new(
            "head-wrong-method",
            RequestSpec::new("HEAD", "/items/special"),
            405,
        );
        head.checks.headers.insert("allow".into(), "POST".into());
        head.checks
            .headers
            .insert("content-type".into(), "application/problem+json".into());

        let report = run_suite(
            protocol_app,
            TestSuite::new()
                .case(missing)
                .case(method)
                .case(oversized)
                .case(malformed)
                .case(plain)
                .case(head),
            RunOptions {
                local,
                allow_write: true,
                include_smoke: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        assert_eq!(report.exit_code, 0, "{}", report.human_summary());
        assert_eq!(report.passed, 6);
        // A static path wins even when only another method is registered.
        assert_eq!(report.cases[1].path, "<unmatched>");
        assert!(report.cases.iter().all(|case| case.request_id.is_some()));
        if !local {
            assert!(report.cases.iter().all(|case| case
                .trace
                .iter()
                .any(|event| event.stage == "request" && event.outcome == "completed")));
        }
    }
}

async fn dependency_result(Path(kind): Path<String>) -> ApiResult<Json<bool>> {
    use apikit::resilience::{OperationError, ResilienceError};
    let error = match kind.as_str() {
        "ok" => return Ok(Json(true)),
        "capacity" => ResilienceError::Capacity,
        "circuit" => ResilienceError::CircuitOpen,
        "timeout" => ResilienceError::Operation(OperationError::Deadline),
        "cancelled" => ResilienceError::Operation(OperationError::Cancelled),
        _ => ResilienceError::Transient,
    };
    Err(error.into())
}

#[tokio::test]
async fn registered_contracts_cover_dependency_problems_text_overrides_and_head() {
    for local in [false, true] {
        let mut suite = TestSuite::new().case(TestFixture::new(
            "dependency.ok",
            RequestSpec::new("GET", "/dependency/ok"),
            200,
        ));
        for (kind, status, code) in [
            ("capacity", 503, "dependency_capacity"),
            ("circuit", 503, "dependency_circuit_open"),
            ("timeout", 504, "dependency_timeout"),
            ("cancelled", 503, "dependency_cancelled"),
            ("transient", 502, "dependency_failed"),
        ] {
            let mut case = TestFixture::new(
                format!("dependency.{kind}"),
                RequestSpec::new("GET", format!("/dependency/{kind}")),
                status,
            );
            case.checks.json.insert("/status".into(), json!(status));
            case.checks.json.insert("/code".into(), json!(code));
            // No explicit schema: the registered status/problem media must be used.
            suite = suite.case(case);
        }
        let mut head = TestFixture::new(
            "dependency.head",
            RequestSpec::new("HEAD", "/dependency/capacity"),
            503,
        );
        head.checks
            .headers
            .insert("content-type".into(), "application/problem+json".into());
        let mut text = TestFixture::new(
            "text.override",
            RequestSpec::new("GET", "/ready"),
            200,
        );
        text.checks.schema = Some(json!({"type":"string", "const":"ready"}));
        let report = run_suite(
            || {
                Api::new("Dependency contract integration")
                    .route(
                        Endpoint::new(
                            HttpMethod::Get,
                            "/dependency/{kind}",
                            Access::Public,
                            200,
                        )
                        .contract(
                            Contract::default()
                                .response(200, "application/json", json!({"const":true}))
                                .problem(502)
                                .problem(503)
                                .problem(504),
                        ),
                        dependency_result,
                    )
                    .route(
                        Endpoint::new(HttpMethod::Get, "/ready", Access::Public, 200)
                            .contract(Contract::default().response(
                                200,
                                "text/plain",
                                json!({"type":"string"}),
                            )),
                        || async { "ready".to_owned() },
                    )
            },
            suite.case(head).case(text),
            RunOptions {
                local,
                include_smoke: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(report.exit_code, 0, "{}", report.human_summary());
        assert_eq!(report.passed, 8);
        assert!(report.cases.iter().all(|case| case.request_id.is_some()));
    }
}

#[derive(Default)]
struct LifetimeEvidence {
    entered: Notify,
    stopped: Notify,
    events: Mutex<Vec<&'static str>>,
    cancellation: Mutex<Option<RequestCancellation>>,
    cancelled_at_stop: Mutex<bool>,
}

struct LifetimeResource(Arc<LifetimeEvidence>);

#[async_trait]
impl Resource for LifetimeResource {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        *self.0.cancelled_at_stop.lock().unwrap() = self
            .0
            .cancellation
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(RequestCancellation::is_cancelled);
        self.0.events.lock().unwrap().push("resource_stopped");
        self.0.stopped.notify_one();
        Ok(())
    }
}

struct HandlerLifetime(Arc<LifetimeEvidence>);

impl Drop for HandlerLifetime {
    fn drop(&mut self) {
        self.0.events.lock().unwrap().push("handler_dropped");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_fixture_drops_handler_before_resource_cleanup() {
    for local in [false, true] {
        let evidence = Arc::new(LifetimeEvidence::default());
        let factory = || {
            let handler_evidence = evidence.clone();
            Api::new("Cancelled fixture")
                .resource(ResourceSpec::new(
                    "lifetime",
                    LifetimeResource(evidence.clone()),
                ))
                .route(
                    Endpoint::new(HttpMethod::Get, "/pending", Access::Public, 200),
                    move |apikit::axum::Extension(cancellation): apikit::axum::Extension<
                        RequestCancellation,
                    >| {
                        let evidence = handler_evidence.clone();
                        async move {
                            let _guard = HandlerLifetime(evidence.clone());
                            *evidence.cancellation.lock().unwrap() = Some(cancellation);
                            evidence.entered.notify_one();
                            std::future::pending::<StatusCode>().await
                        }
                    },
                )
        };
        let mut run = Box::pin(run_suite(
            factory,
            TestSuite::new().case(TestFixture::new(
                "pending",
                RequestSpec::new("GET", "/pending"),
                200,
            )),
            RunOptions {
                local,
                include_smoke: false,
                ..Default::default()
            },
        ));
        tokio::select! {
            result = &mut run => panic!("pending handler returned: {result:?}"),
            entered = tokio::time::timeout(Duration::from_secs(5), evidence.entered.notified()) => entered.unwrap(),
        }
        drop(run);
        tokio::time::timeout(Duration::from_secs(5), evidence.stopped.notified())
            .await
            .unwrap();
        assert_eq!(
            *evidence.events.lock().unwrap(),
            ["handler_dropped", "resource_stopped"]
        );
        assert!(*evidence.cancelled_at_stop.lock().unwrap());
    }
}
