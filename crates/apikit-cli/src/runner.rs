//! Fixture inventory and explicit per-case application ownership.
use crate::{
    inputs::{self, PreparedRequest, RequestSpec},
    report::{CaseReport, CaseResult, DetailedTestReport, StepReport, TestReport},
    selection::{self, Selection},
    transport,
    validation::{PreparedChecks, ResponseChecks},
    RunnerServices,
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
const MAX_STEPS: usize = 16;
const MAX_PREPARED_BYTES: usize = 16 * 1024 * 1024;

/// A bounded setup or teardown request through the same router and assertions.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FixtureStep {
    pub request: RequestSpec,
    pub expected: u16,
    #[serde(default)]
    pub checks: ResponseChecks,
}

impl FixtureStep {
    pub fn new(request: RequestSpec, expected: u16) -> Self {
        Self {
            request,
            expected,
            checks: ResponseChecks::default(),
        }
    }

    /// Attach assertions to this existing setup/teardown step. Phase execution
    /// still requires explicit write opt-in and isolated resources.
    pub fn checks(mut self, checks: ResponseChecks) -> Self {
        self.checks = checks;
        self
    }
}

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
    #[serde(default)]
    pub setup: Vec<FixtureStep>,
    #[serde(default)]
    pub teardown: Vec<FixtureStep>,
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
            setup: Vec::new(),
            teardown: Vec::new(),
        }
    }

    /// Replace this fixture's response checks without changing its HTTP status,
    /// execution mode or write/isolation requirements.
    pub fn checks(mut self, checks: ResponseChecks) -> Self {
        self.checks = checks;
        self
    }

    /// Add an actual response JSON assertion through the existing validator.
    pub fn assert_json(mut self, pointer: impl Into<String>, expected: serde_json::Value) -> Self {
        self.checks = self.checks.json(pointer, expected);
        self
    }

    /// Add an actual response-header assertion through the existing validator.
    pub fn assert_header(mut self, name: impl Into<String>, expected: impl Into<String>) -> Self {
        self.checks = self.checks.header(name, expected);
        self
    }

    /// Add one explicit source dependency. Narrow test selection still requires
    /// the application's complete-map attestation and conservative fallback.
    pub fn depends_on(mut self, path: impl Into<String>) -> Self {
        self.depends_on.push(path.into());
        self
    }

    /// Add an ordered setup step to the same owned case lifecycle.
    pub fn setup(mut self, step: FixtureStep) -> Self {
        self.setup.push(step);
        self
    }

    /// Add an ordered teardown step. Teardown and resource cleanup failures
    /// remain visible even when the main response assertions pass.
    pub fn teardown(mut self, step: FixtureStep) -> Self {
        self.teardown.push(step);
        self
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

    /// Shared offline assertion check for static commands. Keep this separate
    /// from structural `validate`: the execution path prepares each selected
    /// case once, with its actual endpoint contract, and reuses that validator.
    pub(crate) fn invalid_response_checks(&self) -> Option<&str> {
        self.cases.iter().find_map(|case| {
            PreparedChecks::new(&case.checks, None)
                .is_err()
                .then_some(case.id.as_str())
        })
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
            if case.setup.len() > MAX_STEPS || case.teardown.len() > MAX_STEPS {
                return Err(RunnerError::usage(
                    "fixture setup/teardown exceeds 16 steps per phase",
                ));
            }
            for step in case.setup.iter().chain(&case.teardown) {
                step.request.validate().map_err(RunnerError::usage)?;
                if !(100..=599).contains(&step.expected) {
                    return Err(RunnerError::usage(
                        "fixture step expected status must be 100..=599",
                    ));
                }
                PreparedChecks::new(&step.checks, None).map_err(RunnerError::usage)?;
            }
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
/// Live targets require the additive run_suite_with_services entry point. All cases execute sequentially.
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

/// Run the same fixture engine with an explicit credential provider and,
/// optionally, an authorized read-only HTTP target.
/// Use [`run_suite_with_services_detailed`] to retain native gRPC diagnostics.
pub async fn run_suite_with_services<F>(
    factory: F,
    suite: TestSuite,
    options: RunOptions,
    services: RunnerServices,
) -> Result<TestReport, RunnerError>
where
    F: Fn() -> Api,
{
    run_with_api_services(factory(), Some(&factory), suite, options, &services).await
}

/// Run the same fixture engine, retaining transport-specific diagnostics in an
/// owned report. Serialize the result for the same JSON contract as the CLI.
pub async fn run_suite_detailed<F>(
    factory: F,
    suite: TestSuite,
    options: RunOptions,
) -> Result<DetailedTestReport, RunnerError>
where
    F: Fn() -> Api,
{
    run_suite_with_services_detailed(factory, suite, options, RunnerServices::default()).await
}

/// Run with explicit services and retain native gRPC diagnostics as well as
/// the legacy result, assertion failures and lifecycle errors.
pub async fn run_suite_with_services_detailed<F>(
    factory: F,
    suite: TestSuite,
    options: RunOptions,
    services: RunnerServices,
) -> Result<DetailedTestReport, RunnerError>
where
    F: Fn() -> Api,
{
    run_with_api_services_detailed(factory(), Some(&factory), suite, options, &services).await
}

/// Everything a request can address: managed endpoints and operations by name.
pub(crate) struct Catalog {
    pub http: Vec<Endpoint>,
    /// Each operation as a contract with its name as the path. GET stands for
    /// a read-only operation, POST for any other.
    pub operations: Vec<Endpoint>,
    /// Positions of the operations no endpoint covers.
    uncovered: Vec<usize>,
    pub socket: Option<String>,
    /// Names of the operations that send events.
    pub live: BTreeSet<String>,
    /// Paths of their event streams.
    pub streams: BTreeSet<String>,
}

pub(crate) fn catalog(api: &Api) -> Catalog {
    #[allow(unused_mut)]
    let mut catalog = Catalog {
        http: api.endpoints(),
        operations: Vec::new(),
        uncovered: Vec::new(),
        socket: None,
        live: BTreeSet::new(),
        streams: BTreeSet::new(),
    };
    #[cfg(feature = "operations")]
    for (index, operation) in api.operation_contracts().into_iter().enumerate() {
        use apikit::{operations::OperationTransport, Contract, HttpMethod};
        let mut over_http = false;
        let mut signs_in = false;
        for transport in operation.transports {
            match transport {
                OperationTransport::Http { .. } => over_http = true,
                OperationTransport::Sse { path } => {
                    over_http = true;
                    catalog.streams.insert(path);
                }
                OperationTransport::WebSocket {
                    path,
                    format: "json",
                    sign_in,
                    or_headers,
                } => {
                    let sign_in = sign_in.filter(|_| !or_headers);
                    // One that takes the credentials of the case as they are.
                    if catalog.socket.is_none() || (signs_in && sign_in.is_none()) {
                        catalog.socket = Some(path);
                        signs_in = sign_in.is_some();
                    }
                }
                OperationTransport::WebSocket { .. } => {}
            }
        }
        if !over_http {
            catalog.uncovered.push(index);
        }
        let mut output = operation.output;
        if let Some(events) = operation.events {
            catalog.live.insert(operation.name.clone());
            add_events(&mut output, events);
        }
        let mut contract = Contract::default().response_json(output);
        contract.request_schema = operation.input;
        catalog.operations.push(
            Endpoint::new(
                if operation.read_only {
                    HttpMethod::Get
                } else {
                    HttpMethod::Post
                },
                operation.name,
                operation.access,
                200,
            )
            .contract(contract),
        );
    }
    catalog
}

/// A case sees the reply and the events after it as one value.
#[cfg(feature = "operations")]
fn add_events(output: &mut serde_json::Value, mut events: serde_json::Value) {
    use serde_json::{json, Value};
    // References start at the root of a document, and there is one root now.
    fn rebase(value: &mut Value) {
        match value {
            Value::Object(object) => {
                if let Some(Value::String(reference)) = object.get_mut("$ref") {
                    if reference == "#" {
                        *reference = "#/$defs/event".into();
                    } else if let Some(name) = reference.strip_prefix("#/$defs/") {
                        *reference = format!("#/$defs/event.{name}");
                    }
                }
                object.values_mut().for_each(rebase);
            }
            Value::Array(values) => values.iter_mut().for_each(rebase),
            _ => {}
        }
    }
    rebase(&mut events);
    let inner = events
        .as_object_mut()
        .and_then(|events| {
            events.remove("$schema");
            events.remove("$defs")
        })
        .and_then(|inner| inner.as_object().cloned());
    for (name, schema) in inner.into_iter().flatten() {
        output["$defs"][format!("event.{name}")] = schema;
    }
    output["$defs"]["event"] = events;
    output["properties"]["events"] = json!({"type": "array", "items": {"$ref": "#/$defs/event"}});
}

impl Catalog {
    /// Tell a prepared call what the registration knows about it.
    pub(crate) fn bind(&self, request: &mut PreparedRequest) {
        let then = &request.then;
        if let Some(call) = &mut request.call {
            call.socket = self.socket.clone();
            let (tested, others) = call.calls.split_last().expect("the tested call");
            call.live = self.live.contains(&tested.operation);
            call.stray = others
                .iter()
                .chain(then)
                .find(|call| self.live.contains(&call.operation))
                .map(|call| call.operation.clone());
            call.protected = call.calls.iter().chain(then).any(|call| {
                self.operations
                    .iter()
                    .find(|operation| operation.path == call.operation)
                    .is_none_or(|operation| operation.access != Access::Public)
            });
        }
    }
}

pub(crate) fn find_endpoint<'a>(
    catalog: &'a Catalog,
    method: &str,
    path: &str,
) -> Option<&'a Endpoint> {
    if method == inputs::CALL {
        return catalog
            .operations
            .iter()
            .find(|operation| operation.path == path);
    }
    let endpoints = &catalog.http;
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
    let endpoints = catalog(api);
    check_suite_credentials(&endpoints, &suite)?;
    if !include_smoke {
        return Ok(suite);
    }
    for (index, endpoint) in endpoints.http.iter().enumerate() {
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
            None if endpoint.read_only() && !endpoint.path.contains('{') => {}
            None => case.skip = Some("no concrete positive fixture".into()),
        }
        if endpoint.access != Access::Public {
            case.skip = Some("no registered positive authenticated fixture".into());
        }
        if endpoint.contract.protocol_transition {
            case.skip = Some("protocol transition requires an explicit isolated fixture".into());
        }
        suite.cases.push(case);
        // Generated cases do not have a proven dependency map.
        suite.dependency_map_complete = false;
    }
    // An operation that is also an endpoint is covered, or missing, there.
    for index in &endpoints.uncovered {
        let operation = &endpoints.operations[*index];
        if suite.cases.iter().any(|case| {
            case.request.is_operation()
                && case.request.path == operation.path
                && case.expected == operation.success
        }) {
            continue;
        }
        let mut case = TestFixture::new(
            format!("smoke.CALL.{}", index + 1),
            RequestSpec::new(inputs::CALL, &operation.path),
            operation.success,
        );
        if !operation.read_only()
            || operation.access != Access::Public
            || operation.contract.request_schema.is_some()
        {
            case.skip = Some("no positive case calls this operation".into());
        }
        suite.cases.push(case);
        suite.dependency_map_complete = false;
    }
    suite.validate()?;
    Ok(suite)
}

pub(crate) fn request_read_only(endpoints: &Catalog, request: &RequestSpec) -> bool {
    let harmless = |name: &String| {
        find_endpoint(endpoints, inputs::CALL, name).is_some_and(Endpoint::read_only)
    };
    let mut others = request.before.iter().chain(&request.then);
    if !others.all(|call| harmless(&call.operation)) {
        return false;
    }
    if request.is_operation() {
        return harmless(&request.path);
    }
    matches!(request.method.as_str(), "GET" | "HEAD" | "OPTIONS")
        && find_endpoint(endpoints, &request.method, &request.path)
            .is_none_or(|endpoint| !endpoint.contract.protocol_transition)
}

/// Contract-selected CSRF headers are credentials even when an application
/// chooses an unusual name that the generic redaction heuristics do not know.
pub(crate) fn check_contract_credentials(
    endpoints: &Catalog,
    request: &RequestSpec,
) -> Result<(), RunnerError> {
    if let Some(header) = find_endpoint(endpoints, &request.method, &request.path)
        .and_then(|endpoint| endpoint.contract.csrf_header.as_ref())
    {
        if request.headers.iter().any(|(name, source)| {
            name.eq_ignore_ascii_case(header) && matches!(source, inputs::HeaderSource::Literal(_))
        }) {
            return Err(RunnerError::usage(
                "CSRF credentials require an environment or secret reference",
            ));
        }
    }
    Ok(())
}

pub(crate) fn check_suite_credentials(
    endpoints: &Catalog,
    suite: &TestSuite,
) -> Result<(), RunnerError> {
    for case in &suite.cases {
        for request in std::iter::once(&case.request)
            .chain(case.setup.iter().map(|step| &step.request))
            .chain(case.teardown.iter().map(|step| &step.request))
        {
            check_contract_credentials(endpoints, request)?;
        }
    }
    Ok(())
}

fn path_of(endpoint: Option<&Endpoint>) -> String {
    endpoint.map_or_else(String::new, |endpoint| endpoint.path.clone())
}

struct Plan {
    case: CaseReport,
    request: Option<PreparedRequest>,
    checks: PreparedChecks,
    read_only: bool,
    setup: Vec<StepPlan>,
    teardown: Vec<StepPlan>,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    exchange: Option<crate::RealtimeExchange>,
    #[cfg(feature = "grpc")]
    grpc_exchange: Option<crate::GrpcExchange>,
}

struct StepPlan {
    expected: u16,
    request: PreparedRequest,
    checks: PreparedChecks,
}

pub(crate) async fn run_with_api(
    api: Api,
    factory: Option<&dyn Fn() -> Api>,
    suite: TestSuite,
    options: RunOptions,
) -> Result<TestReport, RunnerError> {
    run_with_api_services(api, factory, suite, options, &RunnerServices::default()).await
}

pub(crate) async fn run_with_api_services(
    api: Api,
    factory: Option<&dyn Fn() -> Api>,
    suite: TestSuite,
    options: RunOptions,
    services: &RunnerServices,
) -> Result<TestReport, RunnerError> {
    run_with_api_services_detailed(api, factory, suite, options, services)
        .await
        .map(DetailedTestReport::into_report)
}

pub(crate) async fn run_with_api_services_detailed(
    api: Api,
    factory: Option<&dyn Fn() -> Api>,
    suite: TestSuite,
    options: RunOptions,
    services: &RunnerServices,
) -> Result<DetailedTestReport, RunnerError> {
    if options.local && services.live.is_some() {
        return Err(RunnerError::usage("--local cannot be combined with --live"));
    }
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
    let endpoints = catalog(&api);
    #[cfg(feature = "grpc")]
    let grpc_contracts = api.grpc_contracts();
    #[cfg(feature = "grpc")]
    let expected_grpc_inventory = (
        serde_json::to_value(&grpc_contracts).map_err(|_| RunnerError::configuration())?,
        api.protobuf_descriptor_sets(),
    );
    #[cfg(any(feature = "websocket", feature = "sse"))]
    let connections = api.connection_contracts();
    let expected_inventory = serde_json::to_value((&endpoints.http, &endpoints.operations))
        .map_err(|_| RunnerError::configuration())?;
    #[cfg(any(feature = "websocket", feature = "sse"))]
    crate::exchange::validate_inventory(&suite, &services.exchanges)?;
    #[cfg(feature = "grpc")]
    crate::grpc::validate_inventory(&api, &suite, services)?;
    let suite = inventory(&api, suite, options.include_smoke)?;
    #[cfg(feature = "grpc")]
    let suite = crate::grpc::complete_inventory(&api, suite, services, options.include_smoke)?;
    let mut suite = suite;
    // A successful call over the connection exercises its handshake too.
    if options.local
        && suite
            .cases
            .iter()
            .any(|case| case.request.is_operation() && case.expected == 200 && case.skip.is_none())
    {
        if let Some(index) = endpoints
            .http
            .iter()
            .position(|endpoint| Some(&endpoint.path) == endpoints.socket.as_ref())
        {
            let id = format!("smoke.GET.{}", index + 1);
            suite.cases.retain(|case| case.id != id);
        }
    }
    let suite = suite;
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
    #[cfg(feature = "grpc")]
    let mut grpc_reports = std::collections::BTreeMap::new();
    let credentials = apikit::core::OperationContext::new(
        tokio::time::Instant::now() + Duration::from_millis(options.timeout_ms),
        apikit::core::CancellationToken::new(),
    );
    let mut prepared_bytes = 0usize;
    // Preflight every selected input before resource startup. Missing secrets,
    // malformed schemas and typoed fixtures cannot leave an earlier write done.
    for fixture in suite
        .cases
        .into_iter()
        .filter(|case| selected.contains(case.id.as_str()))
    {
        #[cfg(feature = "grpc")]
        let grpc_exchange = services.grpc_exchanges.get(&fixture.id).cloned();
        #[cfg(feature = "grpc")]
        if grpc_exchange.is_some()
            && (!options.local || services.live.is_some() || factory.is_none())
        {
            return Err(RunnerError::usage(
                "gRPC exchanges require --local and a per-case app factory; named HTTP live targets are not gRPC targets",
            ));
        }
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let exchange = services.exchanges.get(&fixture.id).cloned();
        #[cfg(any(feature = "websocket", feature = "sse"))]
        if exchange.is_some() && (!options.local || services.live.is_some() || factory.is_none()) {
            return Err(RunnerError::usage(
                "realtime exchanges require --local and a per-case app factory; live targets are not supported",
            ));
        }
        let endpoint = find_endpoint(&endpoints, &fixture.request.method, &fixture.request.path);
        let protocol_transition =
            endpoint.is_some_and(|endpoint| endpoint.contract.protocol_transition);
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let successful_realtime = endpoint.is_some_and(|endpoint| {
            fixture.expected == endpoint.success
                && connections.iter().any(|connection| {
                    connection.endpoint.method == endpoint.method
                        && connection.endpoint.path == endpoint.path
                })
        });
        let path = endpoint
            .map(|endpoint| endpoint.path.clone())
            .unwrap_or_else(|| "<unmatched>".into());
        let mut case = CaseReport::pending(
            fixture.id,
            fixture.request.method.clone(),
            path,
            fixture.expected,
        );
        #[cfg(feature = "grpc")]
        if let Some(exchange) = &grpc_exchange {
            // Owned by this run, including skipped and pre-dispatch failures.
            grpc_reports.insert(case.id.clone(), exchange.pending_report());
        }
        let mut checks = fixture.checks;
        if let Some(limit) = options.max_ms {
            checks.max_ms = Some(checks.max_ms.map_or(limit, |own| own.min(limit)));
        }
        // HEAD has no body; negative cases select only their declared status.
        let endpoint = endpoint.filter(|_| fixture.request.method != "HEAD");
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let stream = exchange.is_some();
        #[cfg(not(any(feature = "websocket", feature = "sse")))]
        let stream = false;
        #[cfg(feature = "grpc")]
        let stream = stream || grpc_exchange.is_some();
        let checks = if stream {
            PreparedChecks::new(&checks, None)
        } else {
            PreparedChecks::for_endpoint(&checks, endpoint, fixture.expected)
        }
        .map_err(RunnerError::usage)?;
        prepared_bytes = prepared_bytes.saturating_add(checks.byte_assertion_storage());
        if prepared_bytes > MAX_PREPARED_BYTES {
            return Err(RunnerError::usage("prepared fixture byte assertions exceed the 16 MiB suite limit; narrow the selected cases"));
        }
        let operation = fixture.request.is_operation();
        let follows = fixture.request.events > 0;
        if !operation && follows && !endpoints.streams.contains(&path_of(endpoint)) {
            return Err(RunnerError::usage(
                "only a live operation and its event stream have events to wait for",
            ));
        }
        if (operation || follows) && services.live.is_some() {
            return Err(RunnerError::usage(
                "operations are called in process or with --local; live targets take HTTP requests",
            ));
        }
        let has_steps = !fixture.setup.is_empty() || !fixture.teardown.is_empty();
        if has_steps && (services.live.is_some() || factory.is_none()) {
            return Err(RunnerError::usage("fixture setup/teardown requires a local per-case factory; live and shared modes cannot execute steps"));
        }
        if let Some(target) = &services.live {
            target
                .url(&fixture.request.path)
                .map_err(RunnerError::usage)?;
        }
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let sends = exchange
            .as_ref()
            .is_some_and(crate::RealtimeExchange::requires_write);
        #[cfg(not(any(feature = "websocket", feature = "sse")))]
        let sends = false;
        let harmless = request_read_only(&endpoints, &fixture.request);
        let read_only = harmless && !has_steps && !sends;
        case.reason = fixture.skip;
        #[cfg(feature = "operations")]
        if case.reason.is_none() && operation && options.local && endpoints.socket.is_none() {
            case.reason = Some(crate::operations::NO_SOCKET.into());
            case.error_code = Some("operation_socket_unavailable");
            case.hint = Some("Run this case without --local, or add an operation socket.");
        }
        #[cfg(feature = "grpc")]
        if case.reason.is_none()
            && grpc_contracts
                .iter()
                .any(|contract| contract.endpoint.path == fixture.request.path)
            && grpc_exchange.is_none()
        {
            case.reason = Some("gRPC coverage requires an explicit typed native exchange".into());
            case.error_code = Some("grpc_exchange_required");
            case.hint = Some("Bind a GrpcExchange to this fixture and use --local --allow-write with isolated resources.");
        }
        #[cfg(any(feature = "websocket", feature = "sse"))]
        if case.reason.is_none() && successful_realtime && exchange.is_none() && !follows {
            case.reason =
                Some("successful realtime coverage requires an explicit message exchange".into());
            case.error_code = Some("realtime_exchange_required");
            case.hint = Some(
                "Add a RealtimeExchange for this fixture and run with --local; WebSocket also requires isolated resources and --allow-write.",
            );
            if endpoint.is_some_and(|endpoint| endpoints.streams.contains(&endpoint.path)) {
                case.reason = Some("following a live operation needs an event to wait for".into());
                case.error_code = Some("live_events_required");
                case.hint = Some(
                    "Say how many events to wait for in \"events\" and which calls cause them in \"then\".",
                );
            }
        }
        if case.reason.is_none()
            && services.live.is_some()
            && (!fixture.request.read_only() || protocol_transition)
        {
            case.reason = Some(
                "live tests are read-only; mutations and protocol transitions are blocked".into(),
            );
            case.error_code = Some("live_write_blocked");
            case.hint = Some("Use an isolated local fixture with --allow-write for mutations.");
        }
        if case.reason.is_none() && !read_only && !(options.allow_write && api.is_isolated_test()) {
            case.reason = Some(
                "write test or fixture steps require isolated resources and --allow-write".into(),
            );
            case.error_code = Some("write_not_enabled");
            case.hint = Some(
                "Select disposable resources in the app factory and explicitly use --allow-write.",
            );
        }
        if case.reason.is_some() && case.error_code.is_none() {
            case.error_code = Some("fixture_skipped");
            case.hint = Some("Supply a runnable fixture; skipped coverage is incomplete.");
        }
        let request = if case.reason.is_some() {
            None
        } else {
            // A read-only operation needs no permission to write; its method
            // alone does not say so.
            let declared = (operation || follows) && harmless;
            let mut request = fixture
                .request
                .prepare_with_provider(
                    declared || api.is_isolated_test(),
                    declared || options.allow_write,
                    services.secret_provider.as_ref(),
                    &credentials,
                )
                .await
                .map_err(RunnerError::usage)?;
            endpoints.bind(&mut request);
            Some(request)
        };
        if let Some(request) = &request {
            account_prepared(request, &mut prepared_bytes)?;
        }
        #[cfg(feature = "grpc")]
        if let Some(exchange) = &grpc_exchange {
            prepared_bytes = prepared_bytes.saturating_add(exchange.prepared_bytes());
            if prepared_bytes > MAX_PREPARED_BYTES {
                return Err(RunnerError::usage(
                    "prepared requests and gRPC messages exceed the 16 MiB suite limit",
                ));
            }
        }
        #[cfg(any(feature = "websocket", feature = "sse"))]
        if let Some(exchange) = &exchange {
            prepared_bytes = prepared_bytes.saturating_add(exchange.validate()?);
            if prepared_bytes > MAX_PREPARED_BYTES {
                return Err(RunnerError::usage(
                    "prepared requests and realtime payloads exceed the 16 MiB suite limit",
                ));
            }
        }
        let (setup, teardown) = if request.is_some() {
            (
                prepare_steps(
                    fixture.setup,
                    &endpoints,
                    services,
                    &credentials,
                    &mut prepared_bytes,
                )
                .await?,
                prepare_steps(
                    fixture.teardown,
                    &endpoints,
                    services,
                    &credentials,
                    &mut prepared_bytes,
                )
                .await?,
            )
        } else {
            (Vec::new(), Vec::new())
        };
        plans.push(Plan {
            case,
            request,
            checks,
            read_only,
            setup,
            teardown,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            exchange,
            #[cfg(feature = "grpc")]
            grpc_exchange,
        });
    }
    let deadline = Duration::from_millis(options.timeout_ms);
    let mut cases = Vec::with_capacity(plans.len());
    let isolation = if services.live.is_some() {
        "remote_unverified"
    } else if factory.is_some() {
        "per_case"
    } else {
        "shared"
    };
    if let Some(target) = &services.live {
        // This app supplies only route metadata. No local Resource::start or
        // factory setup is evidence about the remote deployment.
        drop(api);
        for mut plan in plans {
            if let Some(request) = plan.request.take() {
                let result = target.dispatch(request.request, deadline).await;
                record_response(
                    &mut plan.case,
                    &plan.checks,
                    result,
                    &request.redactor,
                    request.sends_credential,
                );
            }
            cases.push(plan.case);
        }
    } else if let Some(factory) = factory {
        // The inventory-only instance was never started. Every case starts fresh.
        drop(api);
        for mut plan in plans {
            let Some(request) = plan.request.take() else {
                cases.push(plan.case);
                continue;
            };
            let case_api = factory();
            if !(plan.read_only || options.allow_write && case_api.is_isolated_test()) {
                plan.case
                    .runtime_error("application factory did not select isolated test resources");
                cases.push(plan.case);
                continue;
            }
            let produced = catalog(&case_api);
            if serde_json::to_value((&produced.http, &produced.operations))
                .ok()
                .as_ref()
                != Some(&expected_inventory)
            {
                plan.case
                    .runtime_error("application factory changed route contracts between cases");
                cases.push(plan.case);
                continue;
            }
            #[cfg(feature = "grpc")]
            if serde_json::to_value(case_api.grpc_contracts())
                .ok()
                .as_ref()
                != Some(&expected_grpc_inventory.0)
                || case_api.protobuf_descriptor_sets() != expected_grpc_inventory.1
            {
                plan.case
                    .runtime_error("application factory changed protobuf contracts between cases");
                cases.push(plan.case);
                continue;
            }
            let local_listener = if options.local {
                match transport::local_listener().await {
                    Ok(listener) => Some(listener),
                    Err(error) => {
                        plan.case.runtime_error(&error);
                        cases.push(plan.case);
                        continue;
                    }
                }
            } else {
                None
            };
            match case_api.build().await {
                Ok(running) => {
                    let running = Arc::new(running);
                    let setup_ok = execute_steps(
                        &mut plan.case,
                        std::mem::take(&mut plan.setup),
                        &running,
                        options.local,
                        deadline,
                        true,
                        local_listener.as_ref(),
                    )
                    .await;
                    if setup_ok {
                        execute_case_plan(
                            &mut plan,
                            &running,
                            request,
                            options.local,
                            deadline,
                            local_listener.as_ref(),
                            #[cfg(feature = "grpc")]
                            &mut grpc_reports,
                        )
                        .await;
                    }
                    // Teardown is best-effort through every declared step even
                    // after setup, assertion or earlier cleanup-step failure.
                    execute_steps(
                        &mut plan.case,
                        std::mem::take(&mut plan.teardown),
                        &running,
                        options.local,
                        deadline,
                        false,
                        local_listener.as_ref(),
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
                        execute_case_plan(
                            &mut plan,
                            &running,
                            request,
                            options.local,
                            deadline,
                            None,
                            #[cfg(feature = "grpc")]
                            &mut grpc_reports,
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
    let mut report = TestReport::new(cases, options.local, isolation, inventory_total, selection);
    if let Some(target) = &services.live {
        report.mode = "live_http";
        report.target = Some(target.name().into());
    }
    Ok(DetailedTestReport {
        report,
        #[cfg(feature = "grpc")]
        grpc: grpc_reports,
    })
}

async fn execute_case_plan(
    plan: &mut Plan,
    running: &Arc<apikit::RunningApi>,
    request: PreparedRequest,
    local: bool,
    deadline: Duration,
    listener: Option<&Arc<tokio::net::TcpListener>>,
    #[cfg(feature = "grpc")] grpc_reports: &mut std::collections::BTreeMap<
        String,
        crate::GrpcReport,
    >,
) {
    #[cfg(feature = "grpc")]
    if let Some(exchange) = &plan.grpc_exchange {
        let Some(listener) = listener else {
            plan.case
                .runtime_error("gRPC fixture has no owned loopback listener");
            return;
        };
        match transport::dispatch_grpc(
            transport::router(running),
            request.request,
            deadline,
            running.clone(),
            listener.clone(),
            exchange,
        )
        .await
        {
            Ok(response) => {
                // Native Tonic exposes grpc-status, not the transport HTTP status.
                // Leave actual null instead of inventing a successful HTTP result.
                plan.case.actual = None;
                plan.case.duration_ms = Some(response.ms);
                grpc_reports.insert(plan.case.id.clone(), response.report);
                plan.case.failures = response.failures;
                plan.case
                    .failures
                    .extend(plan.checks.duration_failures(response.ms));
                plan.case.result = if plan.case.failures.is_empty() {
                    CaseResult::Passed
                } else {
                    CaseResult::Failed
                };
                if !plan.case.failures.is_empty() {
                    plan.case.error_code = Some("assertion_failed");
                    plan.case.hint = Some("Inspect native gRPC code and typed response assertions; HTTP 200 is not RPC success.");
                    plan.case.reason = plan.case.failures.first().cloned();
                }
            }
            Err(error) => plan.case.runtime_error(error),
        }
        return;
    }
    #[cfg(any(feature = "websocket", feature = "sse"))]
    if let Some(exchange) = &plan.exchange {
        let Some(listener) = listener else {
            plan.case
                .runtime_error("realtime fixture has no owned loopback listener");
            return;
        };
        let result = transport::dispatch_exchange(
            transport::router(running),
            request.request,
            deadline,
            Some(running.clone()),
            listener.clone(),
            exchange,
        )
        .await;
        record_response(
            &mut plan.case,
            &plan.checks,
            result,
            &request.redactor,
            request.sends_credential,
        );
        return;
    }
    execute_plan(
        &mut plan.case,
        &plan.checks,
        running,
        request,
        local,
        deadline,
        listener,
    )
    .await;
}

/// An unexpected 401 says something about the request, not about the function.
pub(crate) fn unauthenticated(expected: u16, actual: Option<u16>) -> bool {
    actual == Some(401) && expected != 401
}

pub(crate) const SENDS_NO_CREDENTIAL: &str = "The case sends no credential. Name the header the authenticator reads, with its value from an environment variable or a secret.";
const CREDENTIAL_REFUSED: &str = "The credential was refused. Check the value behind it first; doctor checks the application's own credentials.";

async fn execute_plan(
    case: &mut CaseReport,
    checks: &PreparedChecks,
    running: &Arc<apikit::RunningApi>,
    prepared: PreparedRequest,
    local: bool,
    deadline: Duration,
    local_listener: Option<&Arc<tokio::net::TcpListener>>,
) {
    let sends_credential = prepared.sends_credential;
    if prepared.call.is_some() || prepared.events > 0 {
        #[cfg(feature = "operations")]
        {
            let redactor = prepared.redactor.clone();
            let result =
                crate::operations::dispatch(running, prepared, local, deadline, local_listener)
                    .await;
            record_response(case, checks, result, &redactor, sends_credential);
        }
        #[cfg(not(feature = "operations"))]
        case.runtime_error("calling operations needs the CLI feature operations");
        return;
    }
    let result = if let Some(listener) = local_listener {
        transport::dispatch_local(
            transport::router(running),
            prepared.request,
            deadline,
            Some(running.clone()),
            listener.clone(),
        )
        .await
    } else {
        transport::dispatch(
            transport::router(running),
            prepared.request,
            local,
            deadline,
            Some(running.clone()),
        )
        .await
    };
    record_response(case, checks, result, &prepared.redactor, sends_credential);
}

fn record_response(
    case: &mut CaseReport,
    checks: &PreparedChecks,
    result: Result<transport::ResponseData, String>,
    redactor: &inputs::Redactor,
    sends_credential: bool,
) {
    match result {
        Ok(response) => {
            case.actual = Some(response.status);
            case.duration_ms = Some(response.ms);
            case.request_id = response
                .headers
                .get("x-request-id")
                .and_then(|value| value.to_str().ok())
                .map(|value| redactor.redact_str(value));
            case.failures = checks
                .failures(
                    response.status,
                    case.expected,
                    &response.headers,
                    &response.body,
                    response.ms,
                )
                .into_iter()
                .map(|failure| redactor.redact_str(&failure))
                .collect();
            #[cfg(any(feature = "websocket", feature = "sse"))]
            case.failures.extend(response.exchange_failures);
            case.result = if case.failures.is_empty() {
                CaseResult::Passed
            } else {
                CaseResult::Failed
            };
            if !case.failures.is_empty() {
                case.error_code = Some("assertion_failed");
                case.hint = Some("Review expected status/schema/assertions; status success alone does not prove business behavior.");
                if unauthenticated(case.expected, case.actual) {
                    case.hint = Some(if sends_credential {
                        CREDENTIAL_REFUSED
                    } else {
                        SENDS_NO_CREDENTIAL
                    });
                }
            }
            case.reason = case.failures.first().cloned();
            case.trace = response.trace;
        }
        Err(error) => case.runtime_error(error),
    }
}

fn account_prepared(prepared: &PreparedRequest, total: &mut usize) -> Result<(), RunnerError> {
    use hyper::body::Body as _;
    let body = prepared
        .request
        .body()
        .size_hint()
        .upper()
        .unwrap_or(inputs::MAX_INPUT as u64) as usize;
    let headers = prepared
        .request
        .headers()
        .iter()
        .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
        .sum::<usize>();
    *total = total.saturating_add(body).saturating_add(headers);
    if *total > MAX_PREPARED_BYTES {
        return Err(RunnerError::usage(
            "prepared fixture requests exceed the 16 MiB suite limit; narrow the selected cases",
        ));
    }
    Ok(())
}

async fn prepare_steps(
    steps: Vec<FixtureStep>,
    endpoints: &Catalog,
    services: &RunnerServices,
    context: &apikit::core::OperationContext,
    total: &mut usize,
) -> Result<Vec<StepPlan>, RunnerError> {
    let mut plans = Vec::with_capacity(steps.len());
    for step in steps {
        let endpoint = find_endpoint(endpoints, &step.request.method, &step.request.path)
            .filter(|_| step.request.method != "HEAD");
        let checks = PreparedChecks::for_endpoint(&step.checks, endpoint, step.expected)
            .map_err(RunnerError::usage)?;
        *total = total.saturating_add(checks.byte_assertion_storage());
        let mut request = step
            .request
            .prepare_with_provider(true, true, services.secret_provider.as_ref(), context)
            .await
            .map_err(RunnerError::usage)?;
        endpoints.bind(&mut request);
        account_prepared(&request, total)?;
        plans.push(StepPlan {
            expected: step.expected,
            request,
            checks,
        });
    }
    Ok(plans)
}

async fn execute_steps(
    parent: &mut CaseReport,
    steps: Vec<StepPlan>,
    running: &Arc<apikit::RunningApi>,
    local: bool,
    deadline: Duration,
    setup: bool,
    local_listener: Option<&Arc<tokio::net::TcpListener>>,
) -> bool {
    let mut ok = true;
    for (index, step) in steps.into_iter().enumerate() {
        let mut case = CaseReport::pending(
            String::new(),
            step.request.request.method().to_string(),
            "<fixture-step>".into(),
            step.expected,
        );
        if !setup || ok {
            execute_plan(
                &mut case,
                &step.checks,
                running,
                step.request,
                local,
                deadline,
                local_listener,
            )
            .await;
            if case.result != CaseResult::Passed {
                ok = false;
                parent.runtime_error(if setup {
                    "fixture setup step failed; main request was not executed"
                } else {
                    "fixture teardown step failed"
                });
                parent.error_code = Some(if setup {
                    "fixture_setup_failed"
                } else {
                    "fixture_teardown_failed"
                });
                parent.hint = if unauthenticated(case.expected, case.actual) {
                    case.hint
                } else {
                    Some("Inspect setup/teardown step results; resource shutdown is still attempted.")
                };
            }
        } else {
            case.reason = Some("earlier setup step failed".into());
        }
        let report = StepReport::from_case(index + 1, case);
        if setup {
            parent.setup.push(report);
        } else {
            parent.teardown.push(report);
        }
    }
    ok
}
