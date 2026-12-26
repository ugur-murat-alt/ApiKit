//! One verdict before a release, from the checks the other commands own.
//!
//! Every check runs even when an earlier one failed. Whatever could not run is
//! reported as incomplete, never as passed. Repairs are limited to generated
//! files and to empty test cases: a breaking change, a test expectation, data,
//! migrations, secrets and access rules are only explained.
use crate::{
    contracts, examine,
    migration::{self, MigrationArgs},
    report::{CaseReport, CaseResult},
    runner::{self, Catalog, RunOptions},
    skeleton, RunnerServices, TestSuite,
};
use apikit::Api;
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

const DEFAULT_CONFIG: &str = "apikit.preflight.json";
const MAX_FINDINGS: usize = 50;

#[derive(Args, Debug)]
pub(crate) struct PreflightArgs {
    /// Which files and migration targets belong to the release. Without this
    /// option `apikit.preflight.json` is read when it exists.
    #[arg(long, value_name = "FILE")]
    config: Option<PathBuf>,
    /// Let cases that write run against isolated resources.
    #[arg(long)]
    allow_write: bool,
    /// Write the repairs shown by a run without this option, then check again.
    #[arg(long)]
    fix: bool,
    /// Accept exactly the breaking change whose digest a report printed.
    #[arg(long, value_name = "DIGEST")]
    accept_breaking: Option<String>,
    #[arg(long, value_name = "PROGRAM", default_value = "oasdiff")]
    oasdiff: PathBuf,
    /// Deadline of each test case.
    #[arg(long, default_value_t = 15_000)]
    timeout_ms: u64,
    #[arg(long)]
    json: bool,
}

/// Paths are relative to the configuration file.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    preflight_version: u32,
    #[serde(default)]
    fixtures: Option<PathBuf>,
    #[serde(default)]
    contract: Option<ContractFiles>,
    #[serde(default)]
    typescript: Option<TypescriptFile>,
    #[serde(default)]
    migrations: Option<Migrations>,
    /// Checks this application does without, each with its reason.
    #[serde(default)]
    waived: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContractFiles {
    snapshot: PathBuf,
    /// The contract of the last release. Without it the committed snapshot is
    /// the only record of what clients rely on.
    #[serde(default)]
    baseline: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(not(feature = "operations"), allow(dead_code))]
struct TypescriptFile {
    output: PathBuf,
    #[serde(default)]
    types_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Migrations {
    config: PathBuf,
    targets: Vec<String>,
}

/// Checks an application may have no use for. The rest cannot be waived.
const WAIVABLE: [&str; 2] = ["contract", "source"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Passed,
    Failed,
    /// Could not run, or ran only in part.
    Incomplete,
    /// The configuration names nothing to check.
    NotConfigured,
    Waived,
}

#[derive(Debug, Serialize)]
struct Problem {
    code: String,
    /// `failed` or `incomplete`.
    state: State,
    what: String,
    #[serde(rename = "where")]
    place: String,
    fix: String,
    /// Arguments for this program that check only this problem again.
    retry: Vec<String>,
    /// Whether `--fix` repairs it.
    repairable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    diff: Option<String>,
}

impl Problem {
    fn new(
        state: State,
        code: impl Into<String>,
        what: impl Into<String>,
        place: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            state,
            what: what.into(),
            place: place.into(),
            fix: fix.into(),
            retry: Vec::new(),
            repairable: false,
            diff: None,
        }
    }

    fn retry<'a>(mut self, arguments: impl AsRef<[&'a str]>) -> Self {
        self.retry = arguments
            .as_ref()
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect();
        self
    }

    fn repair(mut self, before: &str, after: &str) -> Self {
        self.repairable = true;
        self.diff = Some(skeleton::difference(before, after));
        self
    }
}

#[derive(Debug, Serialize)]
struct Check {
    name: &'static str,
    state: State,
    note: String,
    duration_ms: u64,
    problems: Vec<Problem>,
    #[serde(skip_serializing_if = "Value::is_null")]
    details: Value,
    /// A process or resource failed, as opposed to a wrong contract.
    #[serde(skip)]
    runtime: bool,
    #[serde(skip)]
    repairs: Vec<Repair>,
}

/// One file to write, and what it must still contain at that moment.
#[derive(Debug)]
struct Repair {
    path: PathBuf,
    before: Option<String>,
    after: String,
}

impl Check {
    fn new(name: &'static str) -> Self {
        Self {
            name,
            state: State::Passed,
            note: String::new(),
            duration_ms: 0,
            problems: Vec::new(),
            details: Value::Null,
            runtime: false,
            repairs: Vec::new(),
        }
    }

    fn settled(name: &'static str, state: State, note: impl Into<String>) -> Self {
        Self {
            state,
            note: note.into(),
            ..Self::new(name)
        }
    }

    /// The state follows from the problems, so none can be left out of it.
    fn add(&mut self, problem: Problem) {
        if problem.state == State::Failed || self.state != State::Failed {
            self.state = problem.state;
        }
        self.problems.push(problem);
    }
}

struct Preflight<'a> {
    factory: &'a dyn Fn() -> Api,
    suite: TestSuite,
    services: &'a RunnerServices,
    args: &'a PreflightArgs,
    config: Config,
    base: PathBuf,
}

const CHECKS: [&str; 7] = [
    "source",
    "application",
    "resources",
    "tests",
    "contract",
    "typescript",
    "migrations",
];

pub(crate) async fn execute(
    factory: Option<&dyn Fn() -> Api>,
    suite: TestSuite,
    args: PreflightArgs,
    services: &RunnerServices,
) -> u8 {
    let refuse = |message: &str| crate::fail(args.json, "preflight", message, 2);
    let Some(factory) = factory else {
        return refuse("preflight needs a fresh application per case; use run_with_factory");
    };
    if !(1..=3_600_000).contains(&args.timeout_ms) {
        return refuse("timeout-ms must be 1..=3600000");
    }
    let (config, base) = match load(args.config.as_deref()) {
        Ok(parts) => parts,
        Err(error) => return refuse(&error),
    };
    let preflight = Preflight {
        factory,
        suite,
        services,
        args: &args,
        config,
        base,
    };
    let mut checks = Vec::new();
    for name in CHECKS {
        checks.push(preflight.run(name).await);
    }
    let mut repairs = Vec::new();
    if args.fix {
        for check in &mut checks {
            let pending = std::mem::take(&mut check.repairs);
            if pending.is_empty() {
                continue;
            }
            let mut failure = None;
            for repair in pending {
                match apply(&repair) {
                    Ok(()) => repairs.push(json!({
                        "check": check.name, "file": repair.path,
                        "diff": skeleton::difference(repair.before.as_deref().unwrap_or(""), &repair.after),
                    })),
                    Err(error) => failure = Some((repair.path, error)),
                }
            }
            // Only a new run proves that the repair worked.
            *check = preflight.run(check.name).await;
            if let Some((path, error)) = failure {
                check.runtime = true;
                check.add(Problem::new(
                    State::Failed,
                    "repair_failed",
                    error,
                    path.display().to_string(),
                    "Check that nothing else changes the file and that it is writable, then run preflight --fix again.",
                ));
            }
        }
        if !repairs.is_empty() {
            // The repairs changed the working tree.
            checks[0] = preflight.run(CHECKS[0]).await;
        }
    }
    report(&preflight, checks, repairs)
}

fn load(path: Option<&Path>) -> Result<(Config, PathBuf), String> {
    let (path, required) = match path {
        Some(path) => (path, true),
        None => (Path::new(DEFAULT_CONFIG), false),
    };
    if !required && !path.exists() {
        return Ok((Config::default(), PathBuf::new()));
    }
    let bytes = crate::inputs::read_bounded(path)?;
    let config: Config = serde_json::from_slice(&bytes)
        .map_err(|_| "invalid preflight configuration or unknown field")?;
    if config.preflight_version != 1 {
        return Err("unsupported preflight_version; expected 1".into());
    }
    for (name, reason) in &config.waived {
        if !WAIVABLE.contains(&name.as_str()) {
            return Err(format!("only {} can be waived", WAIVABLE.join(" and ")));
        }
        if reason.trim().is_empty() || reason.len() > 256 || reason.chars().any(char::is_control) {
            return Err("a waived check needs a reason of one line".into());
        }
    }
    Ok((config, path.parent().unwrap_or(Path::new("")).to_owned()))
}

fn apply(repair: &Repair) -> Result<(), String> {
    if existing(&repair.path)? != repair.before {
        return Err("the file changed while the checks ran; nothing was written".into());
    }
    contracts::replace(&repair.path, repair.after.as_bytes())
        .map_err(|error| format!("the file could not be written: {}", error.kind))
}

/// The content of a file, or nothing when it does not exist.
fn existing(path: &Path) -> Result<Option<String>, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => contracts::read_text(path)
            .map(Some)
            .map_err(|_| "the file cannot be read".into()),
    }
}

impl Preflight<'_> {
    async fn run(&self, name: &'static str) -> Check {
        if let Some(reason) = self.config.waived.get(name) {
            return Check::settled(name, State::Waived, reason.as_str());
        }
        let started = Instant::now();
        let mut check = match name {
            "source" => self.source().await,
            "application" => self.application(),
            // Without a valid application there is nothing to run the rest on.
            "resources" | "tests" | "contract" | "typescript"
                if (self.factory)().check().is_err() =>
            {
                Check::settled(
                    name,
                    State::Incomplete,
                    "not run: the application is invalid",
                )
            }
            "resources" => self.resources().await,
            "tests" => self.tests().await,
            "contract" => self.contract().await,
            "typescript" => self.typescript(),
            _ => self.migrations().await,
        };
        if check.note.is_empty() && !check.problems.is_empty() {
            check.note = "see below".into();
        }
        check.duration_ms = started.elapsed().as_millis() as u64;
        check
    }

    fn fixtures(&self) -> Option<PathBuf> {
        self.config
            .fixtures
            .as_ref()
            .map(|path| self.base.join(path))
    }

    /// Which commit the report is about.
    async fn source(&self) -> Check {
        let mut check = Check::new("source");
        let commit = git(&["rev-parse", "HEAD"]).await;
        let changes = git(&["status", "--porcelain"]).await;
        let (Some(commit), Some(changes)) = (commit, changes) else {
            check.note = "the commit is unknown".into();
            check.add(Problem::new(
                State::Incomplete,
                "commit_unknown",
                "The report cannot name the commit it checked.",
                "the current directory",
                "Run inside the Git checkout with git installed, or waive \"source\" with a reason.",
            ));
            return check;
        };
        let commit = commit.trim().to_owned();
        let changed: Vec<_> = changes.lines().collect();
        check.note = format!("commit {commit}");
        if !changed.is_empty() {
            let mut files: Vec<_> = changed
                .iter()
                .take(10)
                .map(|line| line.get(3..).unwrap_or(line).to_owned())
                .collect();
            if changed.len() > files.len() {
                files.push(format!("{} more", changed.len() - files.len()));
            }
            check.add(Problem::new(
                State::Incomplete,
                "uncommitted_changes",
                "The working tree differs from the commit, so the results do not describe it.",
                files.join(", "),
                "Commit or remove the changes, build again and repeat preflight.",
            ));
        }
        check.details = json!({"commit": commit, "changed_files": changed.len()});
        check
    }

    fn application(&self) -> Check {
        let mut check = Check::new("application");
        let api = (self.factory)();
        let fixtures = self.fixtures();
        // The tests report a configured file that does not exist.
        let present = fixtures.as_deref().filter(|path| path.exists());
        match crate::check(&api, self.suite.clone(), present, self.services) {
            Ok(payload) => {
                check.note = format!(
                    "{} endpoints, {} registered cases",
                    payload["endpoints"], payload["registered_fixtures"]
                );
            }
            Err(refusal) => {
                for diagnostic in &refusal.diagnostics {
                    check.add(
                        Problem::new(
                            State::Failed,
                            diagnostic.code,
                            format!("{} {}", refusal.message, diagnostic.message),
                            diagnostic.subject.as_deref().unwrap_or("the application"),
                            diagnostic.remediation,
                        )
                        .retry(["check"]),
                    );
                }
                if check.problems.is_empty() {
                    check.add(
                        Problem::new(
                            State::Failed,
                            "application_invalid",
                            refusal.message,
                            "the application",
                            "Run check and correct what it reports.",
                        )
                        .retry(["check"]),
                    );
                }
            }
        }
        check
    }

    async fn resources(&self) -> Check {
        let mut check = Check::new("resources");
        match examine((self.factory)()).await {
            Ok((_, payload, _)) => {
                let resources = payload["resources"].as_array().map_or(0, Vec::len);
                check.note = format!("{resources} resources started, probed and stopped");
                for diagnostic in payload["diagnostics"].as_array().into_iter().flatten() {
                    let text = |key: &str| diagnostic[key].as_str().unwrap_or("").to_owned();
                    let unprobed = text("code") == "AK_HEALTH_UNPROBED";
                    check.add(
                        Problem::new(
                            if unprobed {
                                State::Incomplete
                            } else {
                                State::Failed
                            },
                            text("code"),
                            text("message"),
                            diagnostic["subject"].as_str().unwrap_or("resources"),
                            text("remediation"),
                        )
                        .retry(["doctor"]),
                    );
                }
                check.runtime = payload["shutdown_failed"] == true;
            }
            Err(refusal) => {
                check.runtime = true;
                check.note = "the application did not start".into();
                for diagnostic in &refusal.diagnostics {
                    check.add(
                        Problem::new(
                            State::Failed,
                            diagnostic.code,
                            format!("{}: {}", refusal.message, diagnostic.message),
                            diagnostic.subject.as_deref().unwrap_or("resources"),
                            diagnostic.remediation,
                        )
                        .retry(["doctor"]),
                    );
                }
                if check.problems.is_empty() {
                    check.add(
                        Problem::new(
                            State::Failed,
                            "startup_failed",
                            refusal.message,
                            "resources",
                            "Make the configured resources reachable and read the log of this run.",
                        )
                        .retry(["doctor"]),
                    );
                }
            }
        }
        check
    }

    async fn tests(&self) -> Check {
        let mut check = Check::new("tests");
        let fixtures = self.fixtures();
        let present = fixtures.as_deref().filter(|path| path.exists());
        let (mut suite, services) =
            match crate::merge_fixture_file(self.suite.clone(), present, self.services) {
                Ok(parts) => parts,
                Err(error) => {
                    check.note = "not run: the cases cannot be read".into();
                    check.add(
                        Problem::new(
                            State::Incomplete,
                            "cases_unreadable",
                            error.message,
                            shown(present),
                            "Correct the case; nothing was run.",
                        )
                        .retry(["check"]),
                    );
                    return check;
                }
            };
        let registered: BTreeSet<_> = suite.cases.iter().map(|case| case.id.clone()).collect();
        let mut unfilled = BTreeSet::new();
        for case in &mut suite.cases {
            if skeleton::unfilled(case) {
                unfilled.insert(case.id.clone());
                case.skip = Some("the generated case is not filled in".into());
            }
        }
        let api = (self.factory)();
        let catalog = runner::catalog(&api);
        let options = RunOptions {
            allow_write: self.args.allow_write,
            local: true,
            timeout_ms: self.args.timeout_ms,
            ..RunOptions::default()
        };
        let mut cases = match runner::run_with_api_services_detailed(
            api,
            Some(self.factory),
            suite.clone(),
            options.clone(),
            &services,
        )
        .await
        {
            Ok(report) => report.into_report().cases,
            Err(error) => {
                check.note = "the cases could not run".into();
                check.runtime = error.exit_code == 3;
                check.add(
                    Problem::new(
                        if error.exit_code == 2 {
                            State::Incomplete
                        } else {
                            State::Failed
                        },
                        "tests_not_run",
                        error.message,
                        "the test cases",
                        "Correct the named input, for example a missing credential, and run the tests.",
                    )
                    .retry(["test", "--all", "--local"]),
                );
                return check;
            }
        };
        self.without_connection(&mut cases, suite, options, &services)
            .await;
        let mut missing = Vec::new();
        for case in &cases {
            if let Some(problem) = self.case_problem(case, &registered, &unfilled, &catalog) {
                check.runtime |= case.result == CaseResult::RuntimeError;
                if problem.code == "case_missing" {
                    missing.push((case, check.problems.len()));
                }
                check.add(problem);
            }
        }
        let count = |result| cases.iter().filter(|case| case.result == result).count();
        check.note = format!(
            "{} passed, {} failed, {} not run",
            count(CaseResult::Passed),
            count(CaseResult::Failed) + count(CaseResult::RuntimeError),
            count(CaseResult::Skipped)
        );
        if cases.is_empty() {
            check.add(Problem::new(
                State::Incomplete,
                "no_cases",
                "There is nothing to test.",
                "the application",
                "Register an endpoint or an operation.",
            ));
        }
        self.skeletons(&mut check, &missing, &registered, &catalog, fixtures);
        check
    }

    /// An operation no connection speaks for is still called, in process.
    async fn without_connection(
        &self,
        cases: &mut [CaseReport],
        suite: TestSuite,
        options: RunOptions,
        services: &RunnerServices,
    ) {
        let ids: Vec<_> = cases
            .iter()
            .filter(|case| case.error_code == Some("operation_socket_unavailable"))
            .map(|case| case.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let options = RunOptions {
            local: false,
            case_ids: ids,
            ..options
        };
        // A failure leaves the cases as they are: not run.
        if let Ok(report) = runner::run_with_api_services_detailed(
            (self.factory)(),
            Some(self.factory),
            suite,
            options,
            services,
        )
        .await
        {
            for case in report.into_report().cases {
                if let Some(place) = cases.iter_mut().find(|known| known.id == case.id) {
                    *place = case;
                }
            }
        }
    }

    fn case_problem(
        &self,
        case: &CaseReport,
        registered: &BTreeSet<String>,
        unfilled: &BTreeSet<String>,
        catalog: &Catalog,
    ) -> Option<Problem> {
        let subject = if case.method == crate::inputs::CALL {
            format!("operation {}", case.path)
        } else {
            format!("{} {}", case.method, case.path)
        };
        let place = format!("case {} ({subject})", case.id);
        let mut problem = match case.result {
            CaseResult::Passed => return None,
            CaseResult::Failed => {
                let mut what = case
                    .setup
                    .iter()
                    .chain(&case.teardown)
                    .flat_map(|step| &step.failures)
                    .chain(&case.failures)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ");
                if let Some(actual) = case.actual.filter(|actual| *actual != case.expected) {
                    what.push_str(&format!(" (expected {}, got {actual})", case.expected));
                }
                Problem::new(
                    State::Failed,
                    "case_failed",
                    what,
                    place,
                    "Correct the function. Change the expectation yourself only when the new behaviour is intended.",
                )
            }
            CaseResult::RuntimeError => Problem::new(
                State::Failed,
                "case_error",
                case.reason
                    .clone()
                    .unwrap_or_else(|| "the case ended without a response".into()),
                place,
                case.hint.unwrap_or("Read the log of this run."),
            ),
            CaseResult::Skipped if unfilled.contains(&case.id) => Problem::new(
                State::Incomplete,
                "case_unfilled",
                "The generated case still holds placeholders, so it proves nothing.",
                place,
                format!(
                    "Replace every {} with a real value and delete the \"skip\" line.",
                    skeleton::PLACEHOLDER
                ),
            ),
            CaseResult::Skipped if !registered.contains(&case.id) => {
                let written = skeleton::of(&case.id, catalog, registered).is_some();
                Problem::new(
                    State::Incomplete,
                    "case_missing",
                    "No case proves that this works.",
                    subject,
                    if written {
                        "Add a case that expects success."
                    } else {
                        "Add a case in Rust: this transport needs a typed exchange."
                    },
                )
            }
            CaseResult::Skipped if case.error_code == Some("write_not_enabled") => Problem::new(
                State::Incomplete,
                "write_not_enabled",
                "The case writes and was not allowed to.",
                place,
                "Pass --allow-write; the application must use disposable resources and say so with isolated_test_environment(true).",
            ),
            CaseResult::Skipped => Problem::new(
                State::Incomplete,
                "case_skipped",
                case.reason.clone().unwrap_or_default(),
                place,
                case.hint.unwrap_or("Remove the reason for skipping it."),
            ),
        };
        problem.retry = ["test", "--case", &case.id, "--local"]
            .map(str::to_owned)
            .to_vec();
        if self.args.allow_write {
            problem.retry.push("--allow-write".into());
        }
        if let Some(path) = self.fixtures().filter(|path| path.exists()) {
            problem.retry.push("--fixtures".into());
            problem.retry.push(path.display().to_string());
        }
        Some(problem)
    }

    /// Offer one empty case for each missing one, as a single file change.
    fn skeletons(
        &self,
        check: &mut Check,
        missing: &[(&CaseReport, usize)],
        registered: &BTreeSet<String>,
        catalog: &Catalog,
        fixtures: Option<PathBuf>,
    ) {
        let mut texts = Vec::new();
        for (case, problem) in missing {
            let Some(text) = skeleton::of(&case.id, catalog, registered) else {
                continue;
            };
            let problem = &mut check.problems[*problem];
            if fixtures.is_none() {
                problem.fix.push_str(
                    " Name a \"fixtures\" file in the preflight configuration to have an empty case written.",
                );
                continue;
            }
            problem.fix = "Let --fix write an empty case, then fill it in.".into();
            problem.repairable = true;
            problem.diff = Some(skeleton::difference("", &text));
            texts.push(text);
        }
        let Some(path) = fixtures.filter(|path| !texts.is_empty() || !path.exists()) else {
            return;
        };
        let written = existing(&path).and_then(|before| {
            let after = skeleton::insert(before.as_deref(), &texts)?;
            Ok(Repair {
                path: path.clone(),
                before,
                after,
            })
        });
        match written {
            Ok(repair) => {
                if repair.before.is_none() {
                    // A mistyped path would otherwise drop its cases unseen.
                    check.add(
                        Problem::new(
                            State::Failed,
                            "fixtures_missing",
                            "The configured file with test cases does not exist.",
                            path.display().to_string(),
                            "Correct the path, or let --fix create the file.",
                        )
                        .retry(["test", "--list", "--fixtures", &path.display().to_string()])
                        .repair("", &repair.after),
                    );
                }
                check.repairs.push(repair);
            }
            Err(error) => {
                for (_, problem) in missing {
                    let problem = &mut check.problems[*problem];
                    problem.repairable = false;
                    problem.fix = format!("Add the case by hand: {error}.");
                }
            }
        }
    }

    async fn contract(&self) -> Check {
        let mut check = Check::new("contract");
        let Some(files) = &self.config.contract else {
            check.note = "nothing records what clients rely on".into();
            check.add(Problem::new(
                State::Incomplete,
                "contract_not_recorded",
                "Without a committed contract a breaking change cannot be seen.",
                DEFAULT_CONFIG,
                "Name a \"contract\" snapshot in the preflight configuration, or waive \"contract\" with a reason.",
            ));
            return check;
        };
        let snapshot = self.base.join(&files.snapshot);
        let shown_snapshot = snapshot.display().to_string();
        let document = match (self.factory)()
            .openapi()
            .map_err(|_| "the contract cannot be exported")
            .and_then(|document| {
                contracts::canonical(&document)
                    .map(|text| (document, text))
                    .map_err(|error| error.kind)
            }) {
            Ok(document) => document,
            Err(error) => {
                check.add(
                    Problem::new(
                        State::Failed,
                        "contract_invalid",
                        error,
                        "the application",
                        "Run openapi and correct the registration it refuses.",
                    )
                    .retry(["openapi"]),
                );
                return check;
            }
        };
        let (document, current) = document;
        let current = String::from_utf8(current).unwrap_or_default();

        let compatible = self
            .compatibility(&mut check, files, &snapshot, &document, &current)
            .await;

        let retry = [
            "contract",
            "snapshot",
            "--output",
            &shown_snapshot,
            "--check",
        ];
        let before = match existing(&snapshot) {
            Ok(before) => before,
            Err(error) => {
                check.add(
                    Problem::new(
                        State::Failed,
                        "snapshot_unreadable",
                        error,
                        &shown_snapshot,
                        "Restore the file from version control.",
                    )
                    .retry(retry),
                );
                return check;
            }
        };
        // Formatting and key order are not part of the contract.
        let same = before
            .as_deref()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
            .and_then(|value| contracts::canonical(&value).ok())
            .is_some_and(|text| text == current.as_bytes());
        if same {
            if check.note.is_empty() {
                check.note = "the committed contract is current and compatible".into();
            }
            return check;
        }
        let problem = Problem::new(
            State::Failed,
            if before.is_some() {
                "snapshot_outdated"
            } else {
                "snapshot_missing"
            },
            "The committed contract is not the one the application offers.",
            &shown_snapshot,
            "Review the difference and let --fix write it.",
        )
        .retry(retry);
        if compatible {
            check.add(problem.repair(before.as_deref().unwrap_or(""), &current));
            check.repairs.push(Repair {
                path: snapshot,
                before,
                after: current,
            });
        } else {
            check.add(Problem {
                fix: "Settle the compatibility question above first; --fix does not write a contract that may break clients.".into(),
                ..problem
            });
        }
        check
    }

    /// Whether clients of the last contract keep working, or somebody accepted
    /// exactly this change.
    async fn compatibility(
        &self,
        check: &mut Check,
        files: &ContractFiles,
        snapshot: &Path,
        document: &Value,
        current: &str,
    ) -> bool {
        let released = files.baseline.as_ref().map(|path| self.base.join(path));
        let baseline = released.as_deref().unwrap_or(snapshot);
        let place = baseline.display().to_string();
        let tool = self.args.oasdiff.display().to_string();
        let mut retry = vec!["contract", "breaking", "--baseline", &place];
        if tool != "oasdiff" {
            retry.extend(["--tool", &tool]);
        }
        if !baseline.exists() {
            if released.is_some() {
                check.add(
                    Problem::new(
                        State::Incomplete,
                        "baseline_missing",
                        "The contract of the last release is missing, so compatibility is unknown.",
                        &place,
                        "Restore it from the release. Before a first release leave \"baseline\" out of the configuration.",
                    )
                    .retry(&retry),
                );
            }
            // A first snapshot has no earlier clients to break.
            return released.is_none();
        }
        let previous = match contracts::read_document(baseline) {
            Ok(previous) => contracts::canonical(&previous).unwrap_or_default(),
            Err(error) => {
                check.add(
                    Problem::new(
                        State::Failed,
                        error.kind,
                        "The recorded contract cannot be read, so compatibility is unknown.",
                        &place,
                        "Restore the file from version control.",
                    )
                    .retry(&retry),
                );
                return false;
            }
        };
        if previous == current.as_bytes() {
            return true;
        }
        let digest = digest(&[&previous, current.as_bytes()]);
        let result = contracts::breaking(document, baseline, &self.args.oasdiff, 60_000).await;
        let (exit, report) = match result {
            Ok(result) => result,
            Err(error) => {
                check.note = "compatibility is unknown".into();
                check.add(
                    Problem::new(
                        State::Incomplete,
                        error.kind,
                        "The compatibility check could not run.",
                        tool.as_str(),
                        format!(
                            "Install oasdiff {} or name it with --oasdiff.",
                            contracts::OASDIFF_VERSION
                        ),
                    )
                    .retry(&retry),
                );
                return false;
            }
        };
        if exit == 0 {
            check.note = "changed without breaking clients".into();
            return true;
        }
        let findings: Vec<_> = report["findings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|finding| finding["level"].as_u64().is_none_or(|level| level >= 3))
            .collect();
        if self.args.accept_breaking.as_deref() == Some(&digest) {
            check.note = format!("{} breaking changes were accepted", findings.len());
            check.details = json!({"accepted_breaking": digest, "findings": findings});
            return true;
        }
        for finding in findings.iter().take(MAX_FINDINGS) {
            let text = |key: &str| finding[key].as_str().unwrap_or("");
            let place = match text("path").strip_prefix("/x-apikit-operations/") {
                Some(name) => format!("operation {name}"),
                None => format!("{} {}", text("operation"), text("path")),
            };
            check.add(
                Problem::new(
                    State::Failed,
                    "breaking_change",
                    text("text"),
                    place,
                    format!("Keep the old contract, for example beside the new one. If clients are ready for it, accept exactly this change with --accept-breaking {digest}."),
                )
                .retry(&retry),
            );
        }
        if findings.is_empty() {
            check.add(
                Problem::new(
                    State::Failed,
                    "breaking_change",
                    "The comparison reports a breaking change.",
                    &place,
                    "Read the findings of contract breaking --json.",
                )
                .retry(&retry),
            );
        }
        check.note = format!("{} breaking changes", findings.len().max(1));
        check.details = json!({"breaking_digest": digest, "findings": findings.len()});
        false
    }

    #[cfg(not(feature = "operations"))]
    fn typescript(&self) -> Check {
        if self.config.typescript.is_none() {
            return Check::settled("typescript", State::NotConfigured, "no client types named");
        }
        Check::settled(
            "typescript",
            State::Incomplete,
            "not run: needs the CLI feature operations",
        )
    }

    #[cfg(feature = "operations")]
    fn typescript(&self) -> Check {
        let Some(file) = &self.config.typescript else {
            return Check::settled("typescript", State::NotConfigured, "no client types named");
        };
        let mut check = Check::new("typescript");
        let path = self.base.join(&file.output);
        let place = path.display().to_string();
        let mut retry = vec!["contract", "typescript", "--output", &place, "--check"];
        if file.types_only {
            retry.push("--types-only");
        }
        let retry: Vec<_> = retry.into_iter().map(str::to_owned).collect();
        let generated = crate::typescript(&(self.factory)(), file.types_only);
        let state = generated.and_then(|after| Ok((existing(&path)?, after)));
        match state {
            Ok((Some(before), after)) if before == after => {
                check.note = "the client types are current".into();
            }
            Ok((before, after)) => {
                let mut problem = Problem::new(
                    State::Failed,
                    if before.is_some() {
                        "client_types_outdated"
                    } else {
                        "client_types_missing"
                    },
                    "The client types do not match the operations.",
                    &place,
                    "Review the difference and let --fix write it.",
                )
                .repair(before.as_deref().unwrap_or(""), &after);
                problem.retry = retry;
                check.add(problem);
                check.repairs.push(Repair {
                    path,
                    before,
                    after,
                });
            }
            Err(error) => {
                let mut problem = Problem::new(
                    State::Failed,
                    "client_types_failed",
                    error,
                    &place,
                    "Correct the named operation or the file, then generate the types again.",
                );
                problem.retry = retry;
                check.add(problem);
            }
        }
        check
    }

    async fn migrations(&self) -> Check {
        let Some(migrations) = self
            .config
            .migrations
            .as_ref()
            .filter(|migrations| !migrations.targets.is_empty())
        else {
            return Check::settled(
                "migrations",
                State::NotConfigured,
                "no migration target named",
            );
        };
        let mut check = Check::new("migrations");
        let config = self.base.join(&migrations.config);
        let shown_config = config.display().to_string();
        for target in &migrations.targets {
            let args = MigrationArgs {
                config: config.clone(),
                target: target.clone(),
                status: true,
                apply: false,
                allow_write: false,
                confirm_target: None,
                timeout_ms: 60_000,
                json: true,
            };
            let place = format!("migration target {target}");
            let retry = [
                "migrate",
                "--config",
                &shown_config,
                "--target",
                target,
                "--status",
            ];
            match migration::execute(&args, self.services.secret_provider.as_ref()).await {
                Ok(report) => {
                    let pending: Vec<_> = report["migrations"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|migration| migration["state"] == "pending")
                        .map(|migration| migration["version"].to_string())
                        .collect();
                    if !pending.is_empty() {
                        check.add(
                            Problem::new(
                                State::Failed,
                                "migration_pending",
                                format!("Not applied: {}.", pending.join(", ")),
                                place,
                                "Review the SQL and apply it with your own procedure; preflight never touches data.",
                            )
                            .retry(retry),
                        );
                    }
                }
                Err(error) => check.add(
                    Problem::new(
                        if error.code == 1 {
                            State::Failed
                        } else {
                            State::Incomplete
                        },
                        error.reason,
                        error.message,
                        place,
                        "Correct the target or make its database reachable. Preflight only reads it.",
                    )
                    .retry(retry),
                ),
            }
        }
        check.note = format!("{} targets read", migrations.targets.len());
        check
    }
}

fn shown(path: Option<&Path>) -> String {
    path.map_or_else(
        || "the registered cases".into(),
        |path| path.display().to_string(),
    )
}

/// Short enough to type, and different for every pair of contracts.
fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn git(arguments: &[&str]) -> Option<String> {
    let run = tokio::process::Command::new("git")
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(20), run)
        .await
        .ok()?
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Which program gave the verdict. A debug build is not what gets released, so
/// only an optimized one is hashed.
fn build() -> Value {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let executable = std::env::current_exe().ok();
    let hash = executable
        .as_ref()
        .filter(|_| !cfg!(debug_assertions))
        .and_then(|path| {
            let mut file = std::fs::File::open(path).ok()?;
            let mut hash = Sha256::new();
            std::io::copy(&mut file, &mut hash).ok()?;
            Some(format!("{:x}", hash.finalize()))
        });
    let modified = executable
        .and_then(|path| path.metadata().ok()?.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|time| time.as_secs());
    json!({
        "profile": profile, "executable_sha256": hash, "executable_modified_unix": modified,
        "apikit_version": env!("CARGO_PKG_VERSION"),
    })
}

fn report(preflight: &Preflight<'_>, checks: Vec<Check>, repairs: Vec<Value>) -> u8 {
    let any = |state| checks.iter().any(|check| check.state == state);
    let failed = any(State::Failed);
    let (exit, verdict) = if checks.iter().any(|check| check.runtime) {
        (3, "not_ready")
    } else if failed {
        (1, "not_ready")
    } else if any(State::Incomplete) {
        (2, "partially_verified")
    } else {
        (0, "ready")
    };
    let api = (preflight.factory)();
    let mut human = Vec::new();
    for repair in &repairs {
        human.push(format!(
            "repaired {}\n{}",
            repair["file"].as_str().unwrap_or(""),
            repair["diff"].as_str().unwrap_or("")
        ));
    }
    human.push(format!(
        "{} · {} {}",
        match verdict {
            "ready" => "READY",
            "not_ready" => "NOT READY",
            _ => "PARTIALLY VERIFIED",
        },
        api.name(),
        api.api_version()
    ));
    for check in &checks {
        human.push(format!(
            "  {:<12} {:<15} {}",
            check.name,
            match check.state {
                State::Passed => "passed",
                State::Failed => "FAILED",
                State::Incomplete => "INCOMPLETE",
                State::NotConfigured => "not configured",
                State::Waived => "waived",
            },
            check.note
        ));
    }
    let mut repairable = false;
    for (index, (check, problem)) in checks
        .iter()
        .flat_map(|check| check.problems.iter().map(move |problem| (check, problem)))
        .enumerate()
    {
        repairable |= problem.repairable;
        human.push(format!(
            "\n{}. {}: {} [{}]\n   where: {}\n   fix:   {}",
            index + 1,
            check.name,
            problem.what,
            problem.code,
            problem.place,
            problem.fix
        ));
        if !problem.retry.is_empty() {
            human.push(format!("   retry: {}", problem.retry.join(" ")));
        }
        if let Some(diff) = &problem.diff {
            human.push(diff.clone());
        }
    }
    if repairable {
        human.push("\nRepeat with --fix to write the differences shown above.".into());
    }
    crate::emit(
        preflight.args.json,
        "preflight",
        exit,
        json!({
            "verdict": verdict,
            "api": {"name": api.name(), "version": api.api_version()},
            "build": build(),
            "checks": checks, "repairs": repairs,
        }),
        human.join("\n"),
    )
}
