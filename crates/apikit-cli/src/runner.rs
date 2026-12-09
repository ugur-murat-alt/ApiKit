//! Fixture inventory and explicit per-case application ownership.
use crate::{
    inputs::{self, PreparedRequest, RequestSpec},
    report::{CaseReport, CaseResult, TestReport},
    selection::{self, Selection},
    transport,
    validation::{PreparedChecks, ResponseChecks},
};
use apikit::{Access, Api, Endpoint};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub const FIXTURE_VERSION: u32 = 1;
const MAX_CASES: usize = 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestFixture {
    pub id: String,
    pub request: RequestSpec,
    pub expected: u16,
    #[serde(default)]
    pub checks: ResponseChecks,
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Explicitly disabled cases remain visible and make the run incomplete.
    #[serde(default)]
    pub skip: Option<String>,
}

impl TestFixture {
    pub fn new(id: impl Into<String>, request: RequestSpec, expected: u16) -> Self {
        Self {
            id: id.into(),
            request,
            expected,
            checks: ResponseChecks::default(),
            depends_on: Vec::new(),
            skip: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestSuite {
    pub fixture_version: u32,
    #[serde(default)]
    pub dependency_map_complete: bool,
    pub cases: Vec<TestFixture>,
}

impl Default for TestSuite {
    fn default() -> Self {
        Self {
            fixture_version: FIXTURE_VERSION,
            dependency_map_complete: false,
            cases: Vec::new(),
        }
    }
}

impl TestSuite {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn case(mut self, case: TestFixture) -> Self {
        self.cases.push(case);
        self
    }

    pub fn from_file(path: &Path) -> Result<Self, RunnerError> {
        let data = inputs::read_bounded(path).map_err(RunnerError::usage)?;
        let suite: Self = serde_json::from_slice(&data)
            .map_err(|_| RunnerError::usage("invalid fixture JSON or unknown fixture field"))?;
        suite.validate()?;
        Ok(suite)
    }

    pub fn validate(&self) -> Result<(), RunnerError> {
        if self.fixture_version != FIXTURE_VERSION {
            return Err(RunnerError::usage(
                "unsupported fixture_version; expected 1",
            ));
        }
        if self.cases.len() > MAX_CASES {
            return Err(RunnerError::usage("fixture count exceeds CLI limit"));
        }
        let mut ids = BTreeSet::new();
        for case in &self.cases {
            case.request.validate().map_err(RunnerError::usage)?;
            if case.id.is_empty()
                || case.id.len() > 128
                || !case
                    .id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-/{}".contains(&b))
                || !ids.insert(&case.id)
            {
                return Err(RunnerError::usage(
                    "fixture IDs must be unique, nonempty, bounded identifiers",
                ));
            }
            if !(100..=599).contains(&case.expected) {
                return Err(RunnerError::usage(
                    "fixture expected status must be 100..=599",
                ));
            }
            if case.skip.as_ref().is_some_and(|reason| {
                reason.trim().is_empty()
                    || reason.len() > 256
                    || reason.chars().any(char::is_control)
            }) {
                return Err(RunnerError::usage(
                    "skip reason must be nonempty, single-line and at most 256 bytes",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct RunOptions {
    pub allow_write: bool,
    pub local: bool,
    pub max_ms: Option<u64>,
    pub timeout_ms: u64,
    /// Empty selects the complete inventory. Nonempty IDs are explicit scope.
    pub case_ids: Vec<String>,
    pub changed: Vec<PathBuf>,
    /// Fill route coverage gaps using legacy Endpoint::smoke metadata.
    pub include_smoke: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            allow_write: false,
            local: false,
            max_ms: None,
            timeout_ms: 15_000,
            case_ids: Vec::new(),
            changed: Vec::new(),
            include_smoke: true,
        }
    }
}

#[derive(Debug)]
pub struct RunnerError {
    pub exit_code: u8,
    pub message: String,
}
impl RunnerError {
    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self {
            exit_code: 2,
            message: message.into(),
        }
    }
    pub(crate) fn configuration() -> Self {
        Self {
            exit_code: 1,
            message: "invalid application configuration; run check".into(),
        }
    }
}
impl std::fmt::Display for RunnerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for RunnerError {}

/// Run fixtures against a fresh app and resource lifecycle for every selected
/// case. The factory must select disposable resources; it is not a sandbox.
/// No remote target is accepted. All cases execute sequentially.
pub async fn run_suite<F>(
    factory: F,
    suite: TestSuite,
    options: RunOptions,
) -> Result<TestReport, RunnerError>
where
    F: Fn() -> Api,
{
    let api = factory();
    run_with_api(api, Some(&factory), suite, options).await
}

pub(crate) fn find_endpoint<'a>(
    endpoints: &'a [Endpoint],
    method: &str,
    path: &str,
) -> Option<&'a Endpoint> {
    // Axum's built-in static health routes outrank any user capture route.
    // They have no Endpoint contract and cannot satisfy its fixture coverage.
    let uri = apikit::origin_uri(path)?;
    if matches!(uri.path(), "/health/live" | "/health/ready") {
        return None;
    }
    let method = if method == "HEAD" { "GET" } else { method };
    let priority = |pattern: &str| {
        pattern
            .split('/')
            .map(|segment| !segment.starts_with('{'))
            .collect::<Vec<_>>()
    };
    let best = endpoints
        .iter()
        .filter(|endpoint| apikit::matches_path(&endpoint.path, path))
        .map(|endpoint| priority(&endpoint.path))
        .max()?;
    endpoints.iter().find(|endpoint| {
        endpoint.method.as_str() == method
            && apikit::matches_path(&endpoint.path, path)
            && priority(&endpoint.path) == best
    })
}

pub(crate) fn inventory(
    api: &Api,
    mut suite: TestSuite,
    include_smoke: bool,
) -> Result<TestSuite, RunnerError> {
    suite.validate()?;
    if !include_smoke {
        return Ok(suite);
    }
    let endpoints = api.endpoints();
    for (index, endpoint) in endpoints.iter().enumerate() {
        // A negative-only fixture does not silently satisfy positive coverage.
        let covered = suite.cases.iter().any(|case| {
            case.expected == endpoint.success
                && case.request.method == endpoint.method.as_str()
                && find_endpoint(&endpoints, &case.request.method, &case.request.path).is_some_and(
                    |matched| matched.method == endpoint.method && matched.path == endpoint.path,
                )
        });
        if covered {
            continue;
        }
        let id = format!("smoke.{}.{}", endpoint.method.as_str(), index + 1);
        let mut case = TestFixture::new(
            id,
            RequestSpec::new(endpoint.method.as_str(), &endpoint.path),
            endpoint.success,
        );
        match &endpoint.smoke {
            Some(smoke) => {
                case.request.path.clone_from(&smoke.path);
                case.request.body.clone_from(&smoke.body);
            }
            None if endpoint.method.read_only() && !endpoint.path.contains('{') => {}
            None => case.skip = Some("no concrete positive fixture".into()),
        }
        if endpoint.access != Access::Public {
            case.skip = Some("no registered positive authenticated fixture".into());
        }
        suite.cases.push(case);
        // Generated cases do not have a proven dependency map.
        suite.dependency_map_complete = false;
    }
    suite.validate()?;
    Ok(suite)
}

struct Plan {
    case: CaseReport,
    request: Option<PreparedRequest>,
    checks: PreparedChecks,
    read_only: bool,
}

pub(crate) async fn run_with_api(
    api: Api,
    factory: Option<&dyn Fn() -> Api>,
    suite: TestSuite,
    options: RunOptions,
) -> Result<TestReport, RunnerError> {
    if options.max_ms == Some(0) || !(1..=3_600_000).contains(&options.timeout_ms) {
        return Err(RunnerError::usage(
            "duration limits must be positive; timeout-ms must be at most 3600000",
        ));
    }
    if !options.case_ids.is_empty() && !options.changed.is_empty() {
        return Err(RunnerError::usage(
            "--case cannot be combined with --changed",
        ));
    }
    api.check().map_err(|_| RunnerError::configuration())?;
    let endpoints = api.endpoints();
    let expected_inventory =
        serde_json::to_value(&endpoints).map_err(|_| RunnerError::configuration())?;
    let suite = inventory(&api, suite, options.include_smoke)?;
    let inventory_total = suite.cases.len();
    let dependencies = suite
        .cases
        .iter()
        .map(|case| (case.id.clone(), case.depends_on.clone()))
        .collect::<Vec<_>>();
    let selection = if options.case_ids.is_empty() {
        selection::select_existing(
            &dependencies,
            &options.changed,
            suite.dependency_map_complete,
        )
    } else {
        let all_ids: BTreeSet<_> = suite.cases.iter().map(|case| case.id.as_str()).collect();
        if options
            .case_ids
            .iter()
            .any(|id| !all_ids.contains(id.as_str()))
        {
            return Err(RunnerError::usage("unknown fixture ID in --case"));
        }
        let wanted: BTreeSet<_> = options.case_ids.iter().map(String::as_str).collect();
        Selection {
            strategy: "explicit".into(),
            reason: "explicit case IDs".into(),
            selected: suite
                .cases
                .iter()
                .filter(|case| wanted.contains(case.id.as_str()))
                .map(|case| case.id.clone())
                .collect(),
        }
    };
    let selected: BTreeSet<_> = selection.selected.iter().map(String::as_str).collect();
    let mut plans = Vec::new();
    // Preflight every selected input before resource startup. Missing secrets,
    // malformed schemas and typoed fixtures cannot leave an earlier write done.
    for fixture in suite
        .cases
        .into_iter()
        .filter(|case| selected.contains(case.id.as_str()))
    {
        let endpoint = find_endpoint(&endpoints, &fixture.request.method, &fixture.request.path);
        let path = endpoint
            .map(|endpoint| endpoint.path.clone())
            .unwrap_or_else(|| "<unmatched>".into());
        let mut case = CaseReport::pending(
            fixture.id,
            fixture.request.method.clone(),
            path,
            fixture.expected,
        );
        let mut checks = fixture.checks;
        if let Some(limit) = options.max_ms {
            checks.max_ms = Some(checks.max_ms.map_or(limit, |own| own.min(limit)));
        }
        // HEAD has no JSON body, and error scenarios must never inherit a 2xx schema.
        let schema = endpoint
            .filter(|endpoint| {
                endpoint.success == fixture.expected && fixture.request.method != "HEAD"
            })
            .and_then(|endpoint| endpoint.contract.response_schema.as_ref());
        let checks = PreparedChecks::new(&checks, schema).map_err(RunnerError::usage)?;
        let read_only = fixture.request.read_only();
        case.reason = fixture.skip;
        if case.reason.is_none() && !read_only && !(options.allow_write && api.is_isolated_test()) {
            case.reason = Some("write test requires isolated resources and --allow-write".into());
        }
        let request = if case.reason.is_some() {
            None
        } else {
            Some(
                fixture
                    .request
                    .prepare(api.is_isolated_test(), options.allow_write)
                    .map_err(RunnerError::usage)?,
            )
        };
        plans.push(Plan {
            case,
            request,
            checks,
            read_only,
        });
    }
    let deadline = Duration::from_millis(options.timeout_ms);
    let mut cases = Vec::with_capacity(plans.len());
    let isolation = if factory.is_some() {
        "per_case"
    } else {
        "shared"
    };
    if let Some(factory) = factory {
        // The inventory-only instance was never started. Every case starts fresh.
        drop(api);
        for mut plan in plans {
            let Some(request) = plan.request.take() else {
                cases.push(plan.case);
                continue;
            };
            let case_api = factory();
            if !plan.read_only && !(options.allow_write && case_api.is_isolated_test()) {
                plan.case
                    .runtime_error("application factory did not select isolated test resources");
                cases.push(plan.case);
                continue;
            }
            if serde_json::to_value(case_api.endpoints()).ok().as_ref() != Some(&expected_inventory)
            {
                plan.case
                    .runtime_error("application factory changed route contracts between cases");
                cases.push(plan.case);
                continue;
            }
            match case_api.build().await {
                Ok(running) => {
                    let running = Arc::new(running);
                    execute_plan(
                        &mut plan.case,
                        &plan.checks,
                        &running,
                        request,
                        options.local,
                        deadline,
                    )
                    .await;
                    if transport::shutdown(running).await.is_err() {
                        plan.case.runtime_error("resource shutdown failed");
                    }
                }
                Err(_) => plan.case.runtime_error("application startup failed"),
            }
            cases.push(plan.case);
        }
    } else if plans.iter().any(|plan| plan.request.is_some()) {
        match api.build().await {
            Ok(running) => {
                let running = Arc::new(running);
                for mut plan in plans {
                    if let Some(request) = plan.request.take() {
                        execute_plan(
                            &mut plan.case,
                            &plan.checks,
                            &running,
                            request,
                            options.local,
                            deadline,
                        )
                        .await;
                    }
                    cases.push(plan.case);
                }
                if transport::shutdown(running).await.is_err() {
                    // Retain all assertion outcomes and skipped cases; annotate
                    // the last executed case with the shared cleanup failure.
                    if let Some(case) = cases
                        .iter_mut()
                        .rev()
                        .find(|case| case.result != CaseResult::Skipped)
                    {
                        case.runtime_error("shared resource shutdown failed");
                    }
                }
            }
            Err(_) => {
                for mut plan in plans {
                    if plan.request.is_some() {
                        plan.case.runtime_error("application startup failed");
                    }
                    cases.push(plan.case);
                }
            }
        }
    } else {
        cases.extend(plans.into_iter().map(|plan| plan.case));
    }
    Ok(TestReport::new(
        cases,
        options.local,
        isolation,
        inventory_total,
        selection,
    ))
}

async fn execute_plan(
    case: &mut CaseReport,
    checks: &PreparedChecks,
    running: &Arc<apikit::RunningApi>,
    prepared: PreparedRequest,
    local: bool,
    deadline: Duration,
) {
    match transport::dispatch(
        running.router(),
        prepared.request,
        local,
        deadline,
        Some(running.clone()),
    )
    .await
    {
        Ok(response) => {
            case.actual = Some(response.status);
            case.duration_ms = Some(response.ms);
            case.request_id = response
                .headers
                .get("x-request-id")
                .and_then(|value| value.to_str().ok())
                .map(|value| prepared.redactor.redact_str(value));
            case.failures = checks.failures(
                response.status,
                case.expected,
                &response.headers,
                &response.body,
                response.ms,
            );
            case.result = if case.failures.is_empty() {
                CaseResult::Passed
            } else {
                CaseResult::Failed
            };
            case.reason = case.failures.first().cloned();
            case.trace = response.trace;
        }
        Err(error) => case.runtime_error(error),
    }
}
