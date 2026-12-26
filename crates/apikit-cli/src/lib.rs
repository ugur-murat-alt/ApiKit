#![forbid(unsafe_code)]
//! Embedded CLI and fixture runner using the application's real router.
//! Use run_with_factory to rebuild managed test resources for every case.

mod contracts;
mod discovery;
#[cfg(any(feature = "websocket", feature = "sse"))]
mod exchange;
#[cfg(feature = "live")]
mod follow;
#[cfg(feature = "grpc")]
mod grpc;
pub mod inputs;
#[cfg(feature = "jobs")]
mod jobs;
pub mod live;
pub mod migration;
#[cfg(feature = "operations")]
mod operations;
#[cfg(feature = "outbox")]
mod outbox;
mod preflight;
pub mod report;
pub mod runner;
pub mod selection;
mod services;
mod skeleton;
mod transport;
#[cfg(feature = "operations")]
mod typescript;
pub mod validation;

#[cfg(any(feature = "websocket", feature = "sse"))]
pub use exchange::{RealtimeExchange, RealtimeSuite};
#[cfg(feature = "grpc")]
pub use grpc::{GrpcExchange, GrpcReport};
pub use inputs::{ByteBody, HeaderSource, OperationCall, RequestSpec};
pub use live::LiveTarget;
pub use report::{
    CaseReport, CaseResult, DetailedTestReport, StepReport, TestReport, REPORT_VERSION,
};
pub use runner::{
    run_suite, run_suite_detailed, run_suite_with_services, run_suite_with_services_detailed,
    FixtureStep, RunOptions, RunnerError, TestFixture, TestSuite, FIXTURE_VERSION,
};
pub use services::RunnerServices;
#[cfg(feature = "operations")]
pub use typescript::typescript;
pub use validation::ResponseChecks;

use apikit::{discovery::Diagnostic, Api};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::{ffi::OsString, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

#[derive(Parser, Debug)]
#[command(name = "apikit-app", about = "APIKit embedded development CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: SocketAddr,
    },
    /// Inspect managed endpoints and fixture coverage without starting resources.
    Routes {
        #[arg(long)]
        json: bool,
    },
    /// Discover endpoint, resource, plugin, feature, policy, schema and test metadata without startup.
    Discover {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        fixtures: Option<PathBuf>,
        /// Return selected sections after validating the complete application.
        #[arg(long = "section", value_enum, value_delimiter = ',')]
        sections: Vec<discovery::Section>,
    },
    /// Validate static resource, plugin, route and response contracts without resource I/O.
    Check {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        fixtures: Option<PathBuf>,
    },
    /// Start resources, probe once, and stop; unprobed resources are incomplete.
    Doctor {
        #[arg(long)]
        json: bool,
    },
    Health {
        #[arg(long)]
        json: bool,
    },
    /// Export the registered OpenAPI document (not a CLI report).
    Openapi {
        #[arg(long)]
        pretty: bool,
    },
    /// Snapshot, compare and generate clients from the canonical route registry.
    Contract(contracts::ContractArgs),
    /// Execute a real router request and print a bounded, redacted response.
    Call(CallArgs),
    /// Capture actual in-process middleware stages without response payloads.
    Trace(CallArgs),
    /// Validate one request or a registry of positive and negative fixtures.
    Test(Box<TestArgs>),
    /// Discover registered jobs and test them through the application task owner.
    #[cfg(feature = "jobs")]
    Jobs(jobs::JobArgs),
    /// Discover outbox configuration or read persisted delivery metadata.
    #[cfg(feature = "outbox")]
    Outbox(outbox::OutboxArgs),
    /// Run every check a release depends on and give one verdict. Repairs
    /// generated files on request; publishes and deploys nothing.
    Preflight(preflight::PreflightArgs),
    /// Inspect or explicitly apply configured SQLx migrations.
    Migrate(migration::MigrationArgs),
}

#[derive(Args, Debug, Default)]
struct RequestArgs {
    #[arg(long, conflicts_with_all = ["raw_body", "byte_body"])]
    body: Option<PathBuf>,
    /// Raw body file, including intentionally malformed JSON for negative tests.
    #[arg(long, conflicts_with_all = ["body", "byte_body"])]
    raw_body: Option<PathBuf>,
    /// Opaque octet file (bounded to 2 MiB), sent in chunks of at most 64 KiB.
    #[arg(long, conflicts_with_all = ["body", "raw_body"])]
    byte_body: Option<PathBuf>,
    /// Send the byte file without a declared length, using native HTTP framing.
    #[arg(long, requires = "byte_body")]
    unknown_byte_length: bool,
    #[arg(short = 'H', long = "header", value_name = "NAME=VALUE")]
    headers: Vec<String>,
    #[arg(long = "header-env", value_name = "NAME=ENV")]
    header_env: Vec<String>,
    #[arg(long, value_name = "ENV")]
    bearer_env: Option<String>,
    #[arg(long = "header-secret", value_name = "NAME=PROVIDER:KEY")]
    header_secret: Vec<String>,
    #[arg(long, value_name = "PROVIDER:KEY", conflicts_with = "bearer_env")]
    bearer_secret: Option<String>,
}

#[derive(Args, Debug)]
struct CallArgs {
    /// HTTP method, or the name of an operation when no path follows.
    #[arg(value_name = "METHOD|OPERATION")]
    method: String,
    path: Option<String>,
    #[command(flatten)]
    request: RequestArgs,
    #[arg(long)]
    allow_write: bool,
    #[arg(long)]
    local: bool,
    #[arg(long)]
    json: bool,
    #[arg(long, default_value_t = 15_000)]
    timeout_ms: u64,
}

#[derive(Args, Debug)]
struct TestArgs {
    /// HTTP method, or the name of an operation when no path follows.
    #[arg(value_name = "METHOD|OPERATION")]
    method: Option<String>,
    path: Option<String>,
    #[arg(long)]
    all: bool,
    /// Add a strict versioned fixture registry from a JSON file.
    #[arg(long)]
    fixtures: Option<PathBuf>,
    #[arg(long = "case", value_name = "ID")]
    cases: Vec<String>,
    /// Repeatable changed paths; uncertain dependencies always select all cases.
    #[arg(long, value_name = "PATH")]
    changed: Vec<PathBuf>,
    /// List the fixture inventory without starting resources.
    #[arg(long)]
    list: bool,
    #[command(flatten)]
    request: RequestArgs,
    #[arg(long)]
    expect: Option<u16>,
    #[arg(long = "assert-json", value_name = "POINTER=JSON")]
    assertions: Vec<String>,
    #[arg(long = "assert-header", value_name = "NAME=VALUE")]
    header_assertions: Vec<String>,
    #[arg(long, value_name = "FILE")]
    schema: Option<PathBuf>,
    #[arg(long)]
    max_ms: Option<u64>,
    #[arg(long, default_value_t = 15_000)]
    timeout_ms: u64,
    /// Named, explicitly authorized read-only HTTP target.
    #[arg(
        long,
        value_name = "NAME",
        requires = "targets",
        conflicts_with = "local"
    )]
    live: Option<String>,
    #[arg(long, value_name = "FILE", requires = "live")]
    targets: Option<PathBuf>,
    #[arg(long)]
    local: bool,
    #[arg(long)]
    allow_write: bool,
    #[arg(long)]
    json: bool,
}

/// Backward-compatible entry point. Legacy smoke suites share one lifecycle;
/// reports explicitly identify shared isolation. Prefer the factory entry point.
pub async fn run(api: Api) -> u8 {
    run_from(api, std::env::args_os()).await
}

/// Equivalent to run with explicit arguments, including `argv[0]`.
pub async fn run_from<I, T>(api: Api, args: I) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    init_logging();
    let command = match parse(args) {
        Ok(command) => command,
        Err(exit) => return exit,
    };
    execute(
        api,
        None,
        TestSuite::new(),
        command,
        &RunnerServices::default(),
    )
    .await
}

/// Factory construction must perform no I/O, use the same route contracts on
/// each call, and allocate disposable resources inside Resource::start.
pub async fn run_with_factory<F>(factory: F, suite: TestSuite) -> u8
where
    F: Fn() -> Api,
{
    run_with_factory_from(factory, suite, std::env::args_os()).await
}

pub async fn run_with_factory_from<F, I, T>(factory: F, suite: TestSuite, args: I) -> u8
where
    F: Fn() -> Api,
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    run_with_factory_services_from(factory, suite, RunnerServices::default(), args).await
}

/// Configure the existing credential provider/transport for embedded commands.
pub async fn run_with_factory_services<F>(
    factory: F,
    suite: TestSuite,
    services: RunnerServices,
) -> u8
where
    F: Fn() -> Api,
{
    run_with_factory_services_from(factory, suite, services, std::env::args_os()).await
}

pub async fn run_with_factory_services_from<F, I, T>(
    factory: F,
    suite: TestSuite,
    services: RunnerServices,
    args: I,
) -> u8
where
    F: Fn() -> Api,
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    init_logging();
    let command = match parse(args) {
        Ok(command) => command,
        Err(exit) => return exit,
    };
    execute(factory(), Some(&factory), suite, command, &services).await
}

fn init_logging() {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .try_init();
}

fn parse<I, T>(args: I) -> Result<Command, u8>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    let machine = args.iter().any(|arg| arg == "--json");
    match Cli::try_parse_from(args) {
        Ok(cli) => Ok(cli.command),
        Err(error)
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) =>
        {
            let _ = error.print();
            Err(0)
        }
        // Clap may quote credential-bearing arguments. Do not print raw errors.
        Err(_) => Err(fail(
            machine,
            "cli",
            "invalid command arguments; use --help",
            2,
        )),
    }
}

fn emit(machine: bool, command: &str, exit: u8, mut value: Value, human: impl AsRef<str>) -> u8 {
    if let Some(object) = value.as_object_mut() {
        object.insert("report_version".into(), json!(REPORT_VERSION));
        object.insert("command".into(), json!(command));
        object.insert("ok".into(), json!(exit == 0));
        object.insert("exit_code".into(), json!(exit));
    }
    if machine {
        println!("{value}");
    } else {
        println!("{}", human.as_ref());
    }
    exit
}

fn fail(machine: bool, command: &str, message: impl AsRef<str>, exit: u8) -> u8 {
    if machine {
        let (code, hint) = match exit {
            1 => ("validation_failed", "Inspect the declared contract and assertion results."),
            2 => ("invalid_or_incomplete_input", "Check command options, fixture coverage and credential references; use --help."),
            _ => ("runtime_failure", "Inspect resource, network or process availability; a timeout does not imply rollback."),
        };
        emit(
            true,
            command,
            exit,
            json!({"error": message.as_ref(), "error_code": code, "hint": hint}),
            "",
        )
    } else {
        eprintln!("error: {}", message.as_ref());
        exit
    }
}

fn fail_diagnostics(
    machine: bool,
    command: &str,
    message: &str,
    exit: u8,
    diagnostics: Vec<Diagnostic>,
) -> u8 {
    if !machine {
        eprintln!("error: {message}");
        for diagnostic in diagnostics {
            eprintln!("{diagnostic}");
        }
        return exit;
    }
    // Preserve the v1 generic error_code/hint contract. Specific codes are
    // additive entries in diagnostics, not a replacement of existing fields.
    let (code, hint) = match exit {
        1 => (
            "validation_failed",
            "Inspect the declared contract and assertion results.",
        ),
        2 => (
            "invalid_or_incomplete_input",
            "Check command options, fixture coverage and credential references; use --help.",
        ),
        _ => (
            "runtime_failure",
            "Inspect resource, network or process availability; a timeout does not imply rollback.",
        ),
    };
    emit(
        true,
        command,
        exit,
        json!({
            "error": message, "error_code": code, "hint": hint, "diagnostics": diagnostics,
        }),
        "",
    )
}

fn merge_fixture_file(
    mut suite: TestSuite,
    path: Option<&std::path::Path>,
    services: &RunnerServices,
) -> Result<(TestSuite, RunnerServices), RunnerError> {
    #[cfg(any(feature = "websocket", feature = "sse"))]
    let mut services = services.clone();
    #[cfg(not(any(feature = "websocket", feature = "sse")))]
    let services = services.clone();
    if let Some(path) = path {
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let (added, replace_registered) = {
            let document = RealtimeSuite::from_file(path)?;
            let replace = document.replaces_registered();
            let mut file_services = services.clone();
            if replace {
                file_services.exchanges.clear();
                #[cfg(feature = "grpc")]
                file_services.grpc_exchanges.clear();
            }
            let (added, updated_services) = document.into_runner_parts(file_services)?;
            services = updated_services;
            (added, replace)
        };
        #[cfg(not(any(feature = "websocket", feature = "sse")))]
        let (added, replace_registered) = (TestSuite::from_file(path)?, false);
        if replace_registered {
            suite = added;
        } else {
            suite.dependency_map_complete = if suite.cases.is_empty() {
                added.dependency_map_complete
            } else {
                suite.dependency_map_complete && added.dependency_map_complete
            };
            suite.cases.extend(added.cases);
        }
    }
    suite.validate()?;
    #[cfg(any(feature = "websocket", feature = "sse"))]
    exchange::validate_inventory(&suite, &services.exchanges)?;
    #[cfg(feature = "grpc")]
    grpc::validate_bindings(&suite, &services.grpc_exchanges)?;
    Ok((suite, services))
}

fn fixture_diagnostic() -> Diagnostic {
    Diagnostic::new(
        "AK_FIXTURE_INVALID", "Fixture metadata or response checks are invalid.",
        "docs/CLI-RUNNER.md",
        "Use fixture_version 1, unique bounded case IDs, valid request/header references, supported response schemas, and at most 16 steps per phase.",
    )
}

async fn execute(
    api: Api,
    factory: Option<&dyn Fn() -> Api>,
    suite: TestSuite,
    command: Command,
    services: &RunnerServices,
) -> u8 {
    match command {
        Command::Serve { addr } => match api.build().await {
            Ok(running) => match running.serve(addr).await {
                Ok(()) => 0,
                Err(_) => fail(false, "serve", "server or resource shutdown failed", 3),
            },
            Err(_) => fail(false, "serve", "application startup failed", 3),
        },
        Command::Routes { json: machine } => {
            if api.check().is_err() {
                return fail(machine, "routes", "invalid application configuration", 1);
            }
            let inventory = match runner::inventory(&api, suite, true) {
                Ok(suite) => suite,
                Err(error) => return fail(machine, "routes", &error.message, error.exit_code),
            };
            #[cfg(feature = "grpc")]
            let inventory = match grpc::complete_inventory(&api, inventory, services, true) {
                Ok(suite) => suite,
                Err(error) => return fail(machine, "routes", error.message, error.exit_code),
            };
            let endpoints = runner::catalog(&api);
            // Preserve v1 contract metadata; fixture bodies, header values and
            // credential references are never part of the route inventory.
            let routes = endpoints.http.iter().map(|endpoint| {
                let fixtures = inventory.cases.iter().filter(|case| {
                    runner::find_endpoint(&endpoints, &case.request.method, &case.request.path)
                        .is_some_and(|matched| matched.method == endpoint.method && matched.path == endpoint.path)
                }).map(|case| json!({"id": case.id, "expected": case.expected, "disabled": case.skip.is_some()})).collect::<Vec<_>>();
                json!({
                    "method": endpoint.method, "path": endpoint.path, "access": endpoint.access,
                    "success": endpoint.success, "policy": endpoint.policy,
                    "contract": endpoint.contract,
                    "operation_id": endpoint.contract.operation_id,
                    "has_response_schema": endpoint.contract.response_schema.is_some() || !endpoint.contract.responses.is_empty(), "fixtures": fixtures,
                })
            }).collect::<Vec<_>>();
            let human = endpoints
                .http
                .iter()
                .map(|endpoint| {
                    format!(
                        "{:<6} {:<32} {:?} -> {}",
                        endpoint.method.as_str(),
                        endpoint.path,
                        endpoint.access,
                        endpoint.success
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let payload = json!({"api": api.name(), "routes": routes});
            #[cfg(any(feature = "websocket", feature = "sse"))]
            let payload = {
                let mut payload = payload;
                payload["connections"] = json!(api.connection_contracts());
                payload
            };
            #[cfg(feature = "grpc")]
            let payload = {
                let mut payload = payload;
                payload["grpc"] = json!(api.grpc_contracts());
                payload
            };
            emit(machine, "routes", 0, payload, human)
        }
        Command::Discover {
            json: machine,
            fixtures,
            sections,
        } => {
            let (suite, services) = match merge_fixture_file(suite, fixtures.as_deref(), services) {
                Ok(parts) => parts,
                Err(error) => {
                    return fail_diagnostics(
                        machine,
                        "discover",
                        &error.message,
                        error.exit_code,
                        vec![fixture_diagnostic()],
                    )
                }
            };
            let document = match api.inventory() {
                Ok(document) => document,
                Err(error) => {
                    return fail_diagnostics(
                        machine,
                        "discover",
                        "invalid application configuration",
                        1,
                        error.diagnostics(),
                    )
                }
            };
            match discovery::extend(document, &api, suite, factory.is_some(), &services) {
                Ok(document) => {
                    let mut human = discovery::human(&document);
                    if !sections.is_empty() {
                        human.push_str("\nCounts above describe the full inventory. JSON returns only the selected sections; the complete application and fixtures were validated.");
                    }
                    emit(
                        machine,
                        "discover",
                        0,
                        discovery::select(document, &sections),
                        human,
                    )
                }
                Err(error) => fail_diagnostics(
                    machine,
                    "discover",
                    &error.message,
                    error.exit_code,
                    vec![fixture_diagnostic()],
                ),
            }
        }
        Command::Check {
            json: machine,
            fixtures,
        } => match check(&api, suite, fixtures.as_deref(), services) {
            Ok(payload) => emit(
                machine,
                "check",
                0,
                payload,
                "OK: static resource, plugin, route and response contracts",
            ),
            Err(refusal) => refusal.report(machine, "check"),
        },
        Command::Openapi { pretty } => match api.openapi() {
            Ok(value) => {
                if pretty {
                    match serde_json::to_string_pretty(&value) {
                        Ok(value) => println!("{value}"),
                        Err(_) => {
                            return fail(
                                false,
                                "openapi",
                                "could not serialize OpenAPI document",
                                3,
                            )
                        }
                    }
                } else {
                    println!("{value}");
                }
                0
            }
            Err(_) => fail(false, "openapi", "invalid application contract", 1),
        },
        Command::Contract(args) => contracts::execute(api, args).await,
        Command::Doctor { json: machine } => doctor(api, machine, "doctor").await,
        Command::Health { json: machine } => doctor(api, machine, "health").await,
        Command::Call(args) => call(api, args, false, services).await,
        Command::Trace(args) => call(api, args, true, services).await,
        Command::Test(args) => test(api, factory, suite, *args, services).await,
        #[cfg(feature = "jobs")]
        Command::Jobs(args) => jobs::execute(api, factory, args).await,
        #[cfg(feature = "outbox")]
        Command::Outbox(args) => outbox::execute(api, args).await,
        Command::Preflight(args) => preflight::execute(factory, suite, args, services).await,
        Command::Migrate(args) => migration::run(args, services.secret_provider.as_ref()).await,
    }
}

/// Why a command could not give its ordinary report.
pub(crate) struct Refusal {
    pub message: String,
    pub exit: u8,
    pub diagnostics: Vec<Diagnostic>,
}

impl Refusal {
    fn new(message: impl AsRef<str>, exit: u8, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            message: message.as_ref().to_owned(),
            exit,
            diagnostics,
        }
    }

    fn report(self, machine: bool, command: &str) -> u8 {
        fail_diagnostics(machine, command, &self.message, self.exit, self.diagnostics)
    }
}

/// Validate the application and its fixtures without starting anything.
fn check(
    api: &Api,
    suite: TestSuite,
    fixtures: Option<&std::path::Path>,
    services: &RunnerServices,
) -> Result<Value, Refusal> {
    if let Err(error) = api.check() {
        return Err(Refusal::new(
            "invalid application configuration",
            1,
            error.diagnostics(),
        ));
    }
    let (suite, _services) = match merge_fixture_file(suite, fixtures, services) {
        Ok(parts) => parts,
        Err(error) => {
            return Err(Refusal::new(
                &error.message,
                error.exit_code,
                vec![fixture_diagnostic()],
            ))
        }
    };
    if let Err(error) = runner::check_suite_credentials(&runner::catalog(api), &suite) {
        return Err(Refusal::new(
            &error.message,
            error.exit_code,
            vec![fixture_diagnostic()],
        ));
    }
    #[cfg(feature = "grpc")]
    if let Err(error) = grpc::validate_inventory(api, &suite, &_services) {
        return Err(Refusal::new(
            &error.message,
            error.exit_code,
            vec![fixture_diagnostic()],
        ));
    }
    for endpoint in api
        .endpoints()
        .into_iter()
        .chain(runner::catalog(api).operations)
    {
        if validation::check_endpoint_schemas(&endpoint)
            .and_then(|()| {
                validation::check_header_schemas(
                    &api.request_headers(endpoint.method, &endpoint.path),
                )
            })
            .is_err()
        {
            return Err(Refusal::new("invalid or unsupported registered route schema", 2, vec![Diagnostic::new(
                            "AK_SCHEMA_UNSUPPORTED", "A registered schema cannot be validated offline.",
                            "docs/CONTRACT-TOOLING.md",
                            "Use bounded Draft 2020-12 schemas with local references; external network/filesystem references are not supported.",
                        ).subject(if endpoint.path.starts_with('/') { format!("{} {}", endpoint.method.as_str(), endpoint.path) } else { format!("operation {}", endpoint.path) })]));
        }
    }
    if let Some(id) = suite.invalid_response_checks() {
        return Err(Refusal::new(
            "invalid fixture response checks",
            2,
            vec![fixture_diagnostic().subject(id)],
        ));
    }
    let payload = json!({"endpoints": api.endpoints().len(), "registered_fixtures": suite.cases.len(), "plugins": api.plugin_inventory(), "diagnostics": []});
    #[cfg(feature = "grpc")]
    let payload = {
        let mut payload = payload;
        payload["grpc"] = json!(api.grpc_contracts());
        payload["grpc_exchanges"] = json!(_services.grpc_exchanges.len());
        payload
    };
    #[cfg(any(feature = "websocket", feature = "sse"))]
    let payload = {
        let mut payload = payload;
        payload["connections"] = json!(api.connection_contracts());
        payload
    };
    Ok(payload)
}

async fn doctor(api: Api, machine: bool, command: &str) -> u8 {
    match examine(api).await {
        Ok((exit, payload, human)) => emit(machine, command, exit, payload, human),
        Err(refusal) => refusal.report(machine, command),
    }
}

/// Start the resources, probe each once and stop them.
pub(crate) async fn examine(api: Api) -> Result<(u8, Value, String), Refusal> {
    if let Err(error) = api.check() {
        return Err(Refusal::new(
            "invalid application configuration",
            1,
            error.diagnostics(),
        ));
    }
    #[cfg(any(feature = "websocket", feature = "sse"))]
    let connections = api.connection_contracts();
    #[cfg(feature = "grpc")]
    let grpc_contracts = api.grpc_contracts();
    let plugins = api.plugin_inventory();
    let running = match api.build().await {
        Ok(running) => running,
        Err(error) => {
            return Err(Refusal::new(
                "application startup failed",
                3,
                error.diagnostics(),
            ));
        }
    };
    let reports = running.probe_resources().await;
    let credentials = running
        .check_credentials(&apikit::core::OperationContext::new(
            tokio::time::Instant::now() + Duration::from_secs(10),
            apikit::core::CancellationToken::new(),
        ))
        .await
        .err();
    let shutdown_error = running.shutdown().await.err();
    let shutdown_failed = shutdown_error.is_some();
    let Some(reports) = reports else {
        let mut diagnostics = vec![Diagnostic::new(
            "AK_HEALTH_UNAVAILABLE",
            "The health probe could not complete.",
            "docs/CORE-LIFECYCLE.md",
            "Keep the resource owner alive during probes and inspect lifecycle shutdown state.",
        )];
        if let Some(error) = shutdown_error {
            diagnostics.extend(error.diagnostics());
        }
        return Err(Refusal::new("health probe unavailable", 3, diagnostics));
    };
    let mut diagnostics = reports
        .iter()
        .filter_map(|report| {
            apikit::discovery::health_diagnostic(report.status)
                .map(|diagnostic| diagnostic.subject(report.name.clone()))
        })
        .collect::<Vec<_>>();
    diagnostics.extend(
        credentials
            .as_ref()
            .map(apikit::discovery::credential_diagnostic),
    );
    if let Some(error) = shutdown_error {
        diagnostics.extend(error.diagnostics());
    }
    let unread = credentials
        .as_ref()
        .is_some_and(|defect| defect.unavailable);
    let degraded =
        reports.iter().any(|report| !report.available()) || credentials.is_some() && !unread;
    let unprobed = reports
        .iter()
        .filter(|report| report.status == apikit::core::ProbeStatus::Unprobed)
        .count();
    let exit = if shutdown_failed {
        3
    } else if degraded {
        1
    } else if unprobed > 0 || unread {
        2
    } else {
        0
    };
    let state = if shutdown_failed {
        "CLEANUP FAILED"
    } else if degraded {
        "DEGRADED"
    } else if unprobed > 0 || unread {
        "INCOMPLETE"
    } else {
        "READY"
    };
    let mut human = reports
        .iter()
        .map(|report| format!("{}: {:?}", report.name, report.status))
        .collect::<Vec<_>>()
        .join("\n");
    for diagnostic in &diagnostics {
        human.push_str(&format!("\n{diagnostic}"));
    }
    let payload = json!({
        "basis": "on_demand", "unprobed": unprobed, "resources": reports,
        "shutdown_failed": shutdown_failed,
        "diagnostics": diagnostics,
        "plugins": plugins,
        "plugin_health_basis": "resource_reports",
    });
    #[cfg(any(feature = "websocket", feature = "sse"))]
    let payload = {
        let mut payload = payload;
        payload["connections"] = json!(connections);
        payload["connection_probe_performed"] = json!(false);
        payload
    };
    #[cfg(feature = "grpc")]
    let payload = {
        let mut payload = payload;
        payload["grpc"] = json!(grpc_contracts);
        payload["grpc_probe_performed"] = json!(false);
        payload
    };
    Ok((
        exit,
        payload,
        format!("{state} ({unprobed} unprobed)\n{human}"),
    ))
}

/// One argument names an operation, two are an HTTP method and path.
fn target(first: String, path: Option<String>) -> (String, String) {
    match path {
        Some(path) => (first, path),
        None => (inputs::CALL.into(), first),
    }
}

fn request_spec(method: String, path: String, args: RequestArgs) -> Result<RequestSpec, String> {
    let mut request = RequestSpec::new(method, path);
    request.headers = inputs::parse_headers(&args.headers, &args.header_env)?;
    inputs::add_secret_headers(
        &mut request.headers,
        &args.header_secret,
        args.bearer_secret.as_deref(),
    )?;
    request.bearer_env = args.bearer_env;
    if let Some(path) = args.body {
        let bytes = inputs::read_bounded(&path)?;
        request.body =
            Some(serde_json::from_slice(&bytes).map_err(|_| {
                "request body must be valid JSON; use --raw-body for malformed input"
            })?);
    }
    if let Some(path) = args.raw_body {
        request.raw_body = Some(
            String::from_utf8(inputs::read_bounded(&path)?)
                .map_err(|_| "raw body must be UTF-8")?,
        );
    }
    if let Some(path) = args.byte_body {
        let bytes = inputs::read_bounded(&path)?;
        let mut body = ByteBody::new(bytes.chunks(64 * 1024).map(<[u8]>::to_vec).collect());
        body.known_length = !args.unknown_byte_length;
        request.byte_body = Some(body);
    }
    Ok(request)
}

async fn call(api: Api, args: CallArgs, trace: bool, services: &RunnerServices) -> u8 {
    let command = if trace { "trace" } else { "call" };
    if services.live.is_some() {
        return fail(
            args.json,
            command,
            "live transport is available only through test",
            2,
        );
    }
    if !(1..=3_600_000).contains(&args.timeout_ms) {
        return fail(args.json, command, "timeout-ms must be 1..=3600000", 2);
    }
    if trace && args.local {
        return fail(
            args.json,
            command,
            "trace capture requires in-process mode",
            2,
        );
    }
    if api.check().is_err() {
        return fail(args.json, command, "invalid application configuration", 1);
    }
    let (method, path) = target(args.method, args.path);
    let specification = match request_spec(method, path, args.request) {
        Ok(request) => request,
        Err(error) => return fail(args.json, command, error, 2),
    };
    let endpoints = runner::catalog(&api);
    if let Err(error) = runner::check_contract_credentials(&endpoints, &specification) {
        return fail(args.json, command, error.message, error.exit_code);
    }
    let operation = specification.is_operation();
    if operation && trace {
        return fail(
            args.json,
            command,
            "an operation has no middleware stages to trace; use call",
            2,
        );
    }
    if operation && runner::find_endpoint(&endpoints, inputs::CALL, &specification.path).is_none() {
        return fail(
            args.json,
            command,
            "no operation has this name; an HTTP call needs METHOD and PATH",
            2,
        );
    }
    let harmless = runner::request_read_only(&endpoints, &specification);
    if !(harmless || api.is_isolated_test() && args.allow_write) {
        return fail(
            args.json,
            command,
            "mutations and protocol transitions require isolated resources and --allow-write",
            2,
        );
    }
    #[cfg(feature = "grpc")]
    if api
        .grpc_contracts()
        .iter()
        .any(|contract| contract.endpoint.path == specification.path)
    {
        return fail(args.json, command, "gRPC methods require a typed GrpcExchange; use test --local --allow-write --case with the registered fixture ID", 2);
    }
    let credentials = apikit::core::OperationContext::new(
        tokio::time::Instant::now() + Duration::from_millis(args.timeout_ms),
        apikit::core::CancellationToken::new(),
    );
    let mut request = match specification
        .prepare_with_provider(
            operation && harmless || api.is_isolated_test(),
            operation && harmless || args.allow_write,
            services.secret_provider.as_ref(),
            &credentials,
        )
        .await
    {
        Ok(request) => request,
        Err(error) => return fail(args.json, command, error, 2),
    };
    endpoints.bind(&mut request);
    let running = match api.build().await {
        Ok(running) => running,
        Err(_) => return fail(args.json, command, "application startup failed", 3),
    };
    let running = Arc::new(running);
    let deadline = Duration::from_millis(args.timeout_ms);
    let redactor = request.redactor.clone();
    let result = if operation {
        #[cfg(feature = "operations")]
        {
            operations::dispatch(&running, request, args.local, deadline, None).await
        }
        #[cfg(not(feature = "operations"))]
        Err("calling operations needs the CLI feature operations".to_owned())
    } else {
        transport::dispatch(
            transport::router(&running),
            request.request,
            args.local,
            deadline,
            Some(running.clone()),
        )
        .await
    };
    let shutdown_failed = transport::shutdown(running).await.is_err();
    match result {
        Ok(response) => {
            let exit = if shutdown_failed {
                3
            } else if (200..300).contains(&response.status) {
                0
            } else {
                1
            };
            let id = response
                .headers
                .get("x-request-id")
                .and_then(|value| value.to_str().ok())
                .map(|value| redactor.redact_str(value));
            let mut value = json!({"status": response.status, "duration_ms": response.ms, "request_id": id, "mode": report::mode(args.local), "shutdown_failed": shutdown_failed});
            let human = if trace {
                value["stages"] = json!(response.trace);
                let stages = response
                    .trace
                    .iter()
                    .map(|event| {
                        format!(
                            "{:>9.3} ms  {:<24} {}",
                            event.elapsed_ms, event.stage, event.outcome
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                format!("HTTP {}\n{stages}", response.status)
            } else {
                let mut body =
                    serde_json::from_slice::<Value>(&response.body).unwrap_or_else(|_| {
                        Value::String(String::from_utf8_lossy(&response.body).into_owned())
                    });
                redactor.sanitize_json(&mut body);
                let human = format!(
                    "HTTP {} · {:.2} ms\nrequest-id: {}\n{}",
                    response.status,
                    response.ms,
                    id.as_deref().unwrap_or("-"),
                    body
                );
                value["body"] = body;
                human
            };
            emit(args.json, command, exit, value, human)
        }
        Err(error) => fail(
            args.json,
            command,
            if shutdown_failed {
                "request failed and resource shutdown failed"
            } else {
                &error
            },
            3,
        ),
    }
}

async fn test(
    api: Api,
    factory: Option<&dyn Fn() -> Api>,
    mut suite: TestSuite,
    args: TestArgs,
    services: &RunnerServices,
) -> u8 {
    let mut services = services.clone();
    if let (Some(name), Some(path)) = (&args.live, &args.targets) {
        let target = match LiveTarget::from_file(path, name) {
            Ok(target) => target,
            Err(error) => return fail(args.json, "test", error.message, error.exit_code),
        };
        services = services.with_live_target(target);
    }
    if args.list && services.live.is_some() {
        return fail(
            args.json,
            "test",
            "--list inspects local inventory; omit --live for inventory",
            2,
        );
    }
    if args.fixtures.is_some() && factory.is_none() && services.live.is_none() {
        return fail(
            args.json,
            "test",
            "fixture registries require the application to use run_with_factory",
            2,
        );
    }
    if let Some(path) = &args.fixtures {
        #[cfg(any(feature = "websocket", feature = "sse"))]
        let (added, replace_registered) = {
            let document = match RealtimeSuite::from_file(path) {
                Ok(document) => document,
                Err(error) => return fail(args.json, "test", error.message, error.exit_code),
            };
            // An explicit exchange map is a complete realtime fixture document.
            // Preserve credentials/target settings while replacing its suite and
            // message assertions together; ordinary v1 files still add cases.
            let replace = document.replaces_registered();
            let mut file_services = services.clone();
            if replace {
                file_services.exchanges.clear();
                #[cfg(feature = "grpc")]
                file_services.grpc_exchanges.clear();
            }
            match document.into_runner_parts(file_services) {
                Ok((suite, updated_services)) => {
                    services = updated_services;
                    (suite, replace)
                }
                Err(error) => return fail(args.json, "test", error.message, error.exit_code),
            }
        };
        #[cfg(not(any(feature = "websocket", feature = "sse")))]
        let (added, replace_registered) = match TestSuite::from_file(path) {
            Ok(suite) => (suite, false),
            Err(error) => return fail(args.json, "test", error.message, error.exit_code),
        };
        if replace_registered {
            suite = added;
        } else {
            suite.dependency_map_complete = if suite.cases.is_empty() {
                added.dependency_map_complete
            } else {
                suite.dependency_map_complete && added.dependency_map_complete
            };
            suite.cases.extend(added.cases);
        }
    }
    let suite_mode = args.all || args.list || !args.cases.is_empty();
    let request_options = args.request.body.is_some()
        || args.request.raw_body.is_some()
        || args.request.byte_body.is_some()
        || !args.request.headers.is_empty()
        || !args.request.header_env.is_empty()
        || args.request.bearer_env.is_some()
        || args.request.bearer_secret.is_some()
        || !args.request.header_secret.is_empty();
    if suite_mode {
        if args.method.is_some()
            || args.path.is_some()
            || request_options
            || args.expect.is_some()
            || !args.assertions.is_empty()
            || !args.header_assertions.is_empty()
            || args.schema.is_some()
        {
            return fail(args.json, "test", "suite selection cannot be combined with an explicit request or response assertions", 2);
        }
        if args.list {
            if !args.cases.is_empty() || !args.changed.is_empty() {
                return fail(
                    args.json,
                    "test",
                    "--list cannot be combined with case or changed filters",
                    2,
                );
            }
            if api.check().is_err() {
                return fail(args.json, "test", "invalid application configuration", 1);
            }
            #[cfg(any(feature = "websocket", feature = "sse"))]
            if let Err(error) = exchange::validate_inventory(&suite, &services.exchanges) {
                return fail(args.json, "test", error.message, error.exit_code);
            }
            #[cfg(feature = "grpc")]
            if let Err(error) = grpc::validate_inventory(&api, &suite, &services) {
                return fail(args.json, "test", error.message, error.exit_code);
            }
            let inventory = match runner::inventory(&api, suite, true) {
                Ok(suite) => suite,
                Err(error) => return fail(args.json, "test", error.message, error.exit_code),
            };
            #[cfg(feature = "grpc")]
            let inventory = match grpc::complete_inventory(&api, inventory, &services, true) {
                Ok(suite) => suite,
                Err(error) => return fail(args.json, "test", error.message, error.exit_code),
            };
            let endpoints = runner::catalog(&api);
            let cases = inventory.cases.iter().map(|case| {
                let entry = json!({
                "id": case.id, "method": case.request.method,
                "path": runner::find_endpoint(&endpoints, &case.request.method, &case.request.path).map(|endpoint| endpoint.path.as_str()).unwrap_or("<unmatched>"),
                "expected": case.expected, "disabled": case.skip.is_some(),
                "negative": !(200..300).contains(&case.expected) && case.expected != 101,
                "declared_success": runner::find_endpoint(&endpoints, &case.request.method, &case.request.path)
                    .is_some_and(|endpoint| endpoint.success == case.expected),
                });
                #[cfg(feature = "grpc")]
                let entry = {
                    let mut entry = entry;
                    if let Some(exchange) = services.grpc_exchanges.get(&case.id) {
                        let report = exchange.pending_report();
                        entry["transport"] = json!("grpc");
                        entry["negative"] = json!(report.expected_code != 0);
                        entry["grpc"] = json!(report);
                    }
                    entry
                };
                entry
            }).collect::<Vec<_>>();
            let human = inventory
                .cases
                .iter()
                .map(|case| {
                    format!(
                        "{} {} expected={}{}",
                        case.id,
                        case.request.method,
                        case.expected,
                        if case.skip.is_some() { " disabled" } else { "" }
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            return emit(
                args.json,
                "test_inventory",
                0,
                json!({"cases": cases, "total": inventory.cases.len(), "executed": false}),
                human,
            );
        }
    } else {
        if args.fixtures.is_some() || !args.changed.is_empty() {
            return fail(
                args.json,
                "test",
                "--fixtures and --changed require --all or --case",
                2,
            );
        }
        let Some((method, path)) = args.method.map(|first| target(first, args.path)) else {
            return fail(
                args.json,
                "test",
                "use test METHOD PATH, test OPERATION, test --all, or test --case ID",
                2,
            );
        };
        let endpoints = runner::catalog(&api);
        let expected = match args.expect.or_else(|| {
            runner::find_endpoint(&endpoints, &method, &path).map(|endpoint| endpoint.success)
        }) {
            Some(status) if (100..=599).contains(&status) => status,
            _ => return fail(
                args.json,
                "test",
                "no matching endpoint or operation, or invalid expected status; specify --expect",
                2,
            ),
        };
        let request = match request_spec(method, path, args.request) {
            Ok(request) => request,
            Err(error) => return fail(args.json, "test", error, 2),
        };
        let mut checks = ResponseChecks {
            json: match validation::parse_json_assertions(args.assertions) {
                Ok(assertions) => assertions,
                Err(error) => return fail(args.json, "test", error, 2),
            },
            headers: match validation::parse_header_assertions(args.header_assertions) {
                Ok(assertions) => assertions,
                Err(error) => return fail(args.json, "test", error, 2),
            },
            ..ResponseChecks::default()
        };
        if let Some(path) = args.schema {
            let bytes = match inputs::read_bounded(&path) {
                Ok(bytes) => bytes,
                Err(error) => return fail(args.json, "test", error, 2),
            };
            checks.schema = match serde_json::from_slice(&bytes) {
                Ok(schema) => Some(schema),
                Err(_) => return fail(args.json, "test", "response schema must be valid JSON", 2),
            };
        }
        let mut fixture = TestFixture::new("request", request, expected);
        fixture.checks = checks;
        suite = TestSuite::new().case(fixture);
        #[cfg(any(feature = "websocket", feature = "sse"))]
        services.exchanges.clear();
        #[cfg(feature = "grpc")]
        services.grpc_exchanges.clear();
    }
    let options = RunOptions {
        allow_write: args.allow_write,
        local: args.local,
        max_ms: args.max_ms,
        timeout_ms: args.timeout_ms,
        case_ids: args.cases,
        changed: args.changed,
        include_smoke: suite_mode,
    };
    match runner::run_with_api_services_detailed(api, factory, suite, options, &services).await {
        Ok(report) => {
            if args.json {
                match serde_json::to_string(&report) {
                    Ok(report) => println!("{report}"),
                    Err(_) => return fail(true, "test", "could not serialize test report", 3),
                }
            } else {
                println!("{}", report.human_summary());
            }
            report.exit_code
        }
        Err(error) => fail(args.json, "test", error.message, error.exit_code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_accepts_contract_commands_without_changing_existing_command_flags() {
        for arguments in [
            vec![
                "app",
                "contract",
                "snapshot",
                "--output",
                "contract.json",
                "--check",
                "--json",
            ],
            vec![
                "app",
                "contract",
                "breaking",
                "--baseline",
                "base.json",
                "--timeout-ms",
                "1000",
                "--json",
            ],
            vec![
                "app",
                "contract",
                "sdk",
                "--language",
                "rust",
                "--output",
                "sdk/rust",
                "--json",
            ],
            vec![
                "app",
                "contract",
                "sdk",
                "--language",
                "typescript",
                "--output",
                "sdk/ts",
            ],
        ] {
            assert!(matches!(parse(arguments), Ok(Command::Contract(_))));
        }
        assert!(Cli::try_parse_from([
            "app",
            "contract",
            "sdk",
            "--language",
            "custom",
            "--output",
            "sdk"
        ])
        .is_err());
        assert!(Cli::try_parse_from(["app", "contract", "breaking"]).is_err());
    }

    #[test]
    fn cli_accepts_fixture_headers_schema_and_negative_inputs() {
        assert!(Cli::try_parse_from([
            "app",
            "test",
            "--all",
            "--fixtures",
            "cases.json",
            "--changed",
            "src/items.rs",
            "--json"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "app",
            "test",
            "POST",
            "/items",
            "--raw-body",
            "bad.json",
            "--expect",
            "400",
            "--bearer-env",
            "TEST_TOKEN",
            "--allow-write",
            "--assert-header",
            "content-type=application/problem+json"
        ])
        .is_ok());
        assert!(Cli::try_parse_from([
            "app",
            "call",
            "GET",
            "/items",
            "--body",
            "a",
            "--raw-body",
            "b"
        ])
        .is_err());
    }

    #[test]
    fn live_targets_and_provider_credentials_require_explicit_complete_options() {
        assert!(Cli::try_parse_from([
            "app",
            "test",
            "GET",
            "/value",
            "--live",
            "dev",
            "--targets",
            "targets.json",
            "--bearer-secret",
            "vault:token"
        ])
        .is_ok());
        assert!(Cli::try_parse_from(["app", "test", "GET", "/value", "--live", "dev"]).is_err());
        assert!(
            Cli::try_parse_from(["app", "test", "GET", "/value", "--targets", "targets.json"])
                .is_err()
        );
        assert!(Cli::try_parse_from([
            "app",
            "test",
            "GET",
            "/value",
            "--live",
            "dev",
            "--targets",
            "targets.json",
            "--local"
        ])
        .is_err());
        assert!(Cli::try_parse_from([
            "app",
            "call",
            "GET",
            "/value",
            "--bearer-secret",
            "vault:token",
            "--bearer-env",
            "TOKEN"
        ])
        .is_err());
    }

    #[test]
    fn parser_errors_are_stable_usage_exits_in_json_mode() {
        assert!(matches!(
            parse([
                "app",
                "test",
                "GET",
                "/x",
                "--expect",
                "not-a-status",
                "--json"
            ]),
            Err(2)
        ));
        assert!(matches!(parse(["app", "unknown", "--json"]), Err(2)));
    }

    #[test]
    fn discovery_sections_are_explicit_repeatable_and_reject_invalid_values() {
        let command = parse([
            "app",
            "discover",
            "--section",
            "endpoints,tests",
            "--section",
            "guides",
            "--json",
        ])
        .unwrap();
        assert!(matches!(command, Command::Discover { sections, .. }
            if sections == [discovery::Section::Endpoints, discovery::Section::Tests, discovery::Section::Guides]));
        for section in ["", "unrecognized", "endpoints,,tests"] {
            assert!(matches!(
                parse(["app", "discover", "--section", section, "--json"]),
                Err(2)
            ));
        }
    }

    #[tokio::test]
    async fn focused_discovery_does_not_hide_invalid_unselected_contracts() {
        let api = Api::new("Invalid hidden endpoint").route(
            apikit::Endpoint::new(
                apikit::HttpMethod::Get,
                "/private",
                apikit::Access::Authenticated,
                200,
            ),
            || async { "protected" },
        );
        assert_eq!(
            run_from(api, ["app", "discover", "--section", "guides", "--json"]).await,
            1
        );
        let invalid = TestSuite::new().case(TestFixture::new(
            "broken",
            RequestSpec::new("GET", "https://invalid.example/"),
            200,
        ));
        assert_eq!(
            run_with_factory_from(
                || Api::new("Invalid hidden fixture"),
                invalid,
                ["app", "discover", "--section", "resources", "--json"],
            )
            .await,
            2
        );
    }

    #[tokio::test]
    async fn discovery_check_and_runner_reject_invalid_fixture_assertions_before_startup() {
        use apikit::core::{Registry, Resource, ResourceError, ResourceSpec};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountStarts(Arc<AtomicUsize>);
        #[async_trait::async_trait]
        impl Resource for CountStarts {
            type Handle = ();
            async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
                Ok(())
            }
        }

        let starts = Arc::new(AtomicUsize::new(0));
        let factory = || {
            Api::new("Static fixture assertions")
                .resource(ResourceSpec::new("counted", CountStarts(starts.clone())))
                .route(
                    apikit::Endpoint::new(
                        apikit::HttpMethod::Get,
                        "/ok",
                        apikit::Access::Public,
                        200,
                    ),
                    || async { apikit::axum::Json(json!({"value": true})) },
                )
        };
        for checks in [
            ResponseChecks::new().max_ms(0),
            ResponseChecks::new().json("not-a-json-pointer", json!(true)),
        ] {
            let suite = TestSuite::new().case(
                TestFixture::new("invalid.checks", RequestSpec::new("GET", "/ok"), 200)
                    .checks(checks),
            );
            for args in [
                vec!["app", "discover", "--json"],
                vec!["app", "discover", "--section", "guides", "--json"],
                vec!["app", "check", "--json"],
            ] {
                assert_eq!(run_with_factory_from(factory, suite.clone(), args).await, 2);
            }
            let error = run_suite(
                factory,
                suite,
                RunOptions {
                    include_smoke: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
            assert_eq!(error.exit_code, 2);
        }
        assert_eq!(starts.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn legacy_entry_point_keeps_real_single_request_support() {
        let api = Api::new("legacy").route(
            apikit::Endpoint::new(apikit::HttpMethod::Get, "/ok", apikit::Access::Public, 200),
            || async { "ok" },
        );
        assert_eq!(
            run_from(api, ["app", "test", "GET", "/ok", "--json"]).await,
            0
        );
    }
}
