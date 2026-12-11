//! Job commands use the application's existing owner and report only metadata.
//! A fresh CLI process cannot observe a separately running in-memory queue.
use crate::{emit, fail, fail_diagnostics, inputs, validation};
use apikit::{
    discovery::Diagnostic,
    jobs::{JobError, JobSnapshot, JobState},
    Api,
};
use clap::{Args, Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};

#[derive(Args, Debug)]
pub(crate) struct JobArgs {
    #[command(subcommand)]
    command: JobCommand,
}

#[derive(Subcommand, Debug)]
enum JobCommand {
    /// Inspect registered job contracts without starting resources or workers.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Read a saved jobs.test report; this never queries another process.
    Status {
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Execute one job in application-selected isolated resources.
    Test(JobTestArgs),
}

#[derive(Args, Debug)]
struct JobTestArgs {
    name: String,
    #[arg(long, value_name = "FILE")]
    input: PathBuf,
    #[arg(long)]
    allow_write: bool,
    #[arg(long, value_enum, default_value = "succeeded")]
    expect_state: ExpectedState,
    #[arg(long = "assert-json", value_name = "POINTER=JSON")]
    assertions: Vec<String>,
    #[arg(long, default_value_t = 15_000)]
    timeout_ms: u64,
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ExpectedState {
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    Panicked,
}

impl ExpectedState {
    fn state(self) -> JobState {
        match self {
            Self::Succeeded => JobState::Succeeded,
            Self::Failed => JobState::Failed,
            Self::TimedOut => JobState::TimedOut,
            Self::Cancelled => JobState::Cancelled,
            Self::Panicked => JobState::Panicked,
        }
    }
}

pub(crate) async fn execute(
    api: Api,
    factory: Option<&dyn Fn() -> Api>,
    args: JobArgs,
) -> u8 {
    match args.command {
        JobCommand::List { json: machine } => {
            if let Err(error) = api.check() {
                return fail_diagnostics(
                    machine,
                    "jobs.list",
                    "invalid application configuration",
                    1,
                    error.diagnostics(),
                );
            }
            let contracts = api.job_contracts();
            let names = contracts
                .iter()
                .map(|contract| contract.name.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let human = format!(
                "{} registered jobs (static inventory; no workers started)\n{}\nUse discover --json for contracts and jobs test --help for isolated execution.",
                contracts.len(), names
            );
            emit(
                machine,
                "jobs.list",
                0,
                json!({"jobs": contracts, "executed": false, "runtime_started": false}),
                human,
            )
        }
        JobCommand::Status {
            report,
            json: machine,
        } => status(report, machine),
        JobCommand::Test(args) => test(api, factory.is_some(), args).await,
    }
}

// The outer report is additive v1. Decode only the typed, redacted metadata;
// arbitrary saved payloads, error text and extra fields are never reflected.
#[derive(Deserialize)]
struct SavedTestReport {
    report_version: u32,
    command: String,
    job_snapshot: JobSnapshot,
}

fn read_snapshot(path: &std::path::Path) -> Result<JobSnapshot, &'static str> {
    let bytes = inputs::read_bounded(path).map_err(|_| "cannot read bounded job report")?;
    let report: SavedTestReport =
        serde_json::from_slice(&bytes).map_err(|_| "invalid job report metadata")?;
    let snapshot = report.job_snapshot;
    if report.report_version != crate::REPORT_VERSION
        || report.command != "jobs.test"
        || snapshot.id.0 == 0
        || snapshot.name.is_empty()
        || snapshot.name.len() > 120
        || !snapshot
            .name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        || snapshot.attempts > 8
        || snapshot.periodic
    {
        return Err("unsupported job report metadata");
    }
    Ok(snapshot)
}

fn status(report: Option<PathBuf>, machine: bool) -> u8 {
    let Some(path) = report else {
        return fail_diagnostics(
            machine,
            "jobs.status",
            "in-memory job status belongs to its running process; no report was supplied",
            2,
            vec![Diagnostic::new(
                "AK_JOB_STATUS_SCOPE",
                "This CLI invocation cannot inspect another process's in-memory jobs.",
                "docs/JOBS.md",
                "Use --report FILE with a saved jobs.test JSON report, or inspect RunningApi::jobs() inside the owning application.",
            )],
        );
    };
    let snapshot = match read_snapshot(&path) {
        Ok(snapshot) => snapshot,
        Err(message) => return fail(machine, "jobs.status", message, 2),
    };
    let human = format!(
        "{}: {:?}, {} attempts (saved report; not live status)",
        snapshot.name, snapshot.state, snapshot.attempts
    );
    emit(
        machine,
        "jobs.status",
        0,
        json!({"job_snapshot": snapshot, "source": "saved_report", "live": false, "executed": false}),
        human,
    )
}

async fn test(api: Api, factory: bool, args: JobTestArgs) -> u8 {
    let machine = args.json;
    if !factory || !api.is_isolated_test() || !args.allow_write {
        return fail_diagnostics(
            machine,
            "jobs.test",
            "job tests require a factory, application-selected isolated resources and --allow-write",
            2,
            vec![Diagnostic::new(
                "AK_JOB_TEST_ISOLATION",
                "Background jobs may write even when testing a failure.",
                "docs/JOBS.md",
                "Use run_with_factory with isolated_test_environment(true) only after selecting disposable resources, then pass --allow-write.",
            )],
        );
    }
    if !(1..=60_000).contains(&args.timeout_ms)
        || (!matches!(args.expect_state, ExpectedState::Succeeded) && !args.assertions.is_empty())
    {
        return fail(
            machine,
            "jobs.test",
            "timeout must be 1..=60000 ms; JSON result assertions require expected success",
            2,
        );
    }
    if let Err(error) = api.check() {
        return fail_diagnostics(
            machine,
            "jobs.test",
            "invalid application configuration",
            1,
            error.diagnostics(),
        );
    }
    if !api
        .job_contracts()
        .iter()
        .any(|contract| contract.name == args.name)
    {
        return fail(machine, "jobs.test", "job is not registered", 2);
    }
    let assertions = match validation::parse_json_assertions(args.assertions) {
        Ok(assertions) => assertions,
        Err(message) => return fail(machine, "jobs.test", message, 2),
    };
    let bytes = match inputs::read_bounded(&args.input) {
        Ok(bytes) => bytes,
        Err(message) => return fail(machine, "jobs.test", message, 2),
    };
    let input = match std::str::from_utf8(&bytes) {
        Ok(input) if serde_json::from_str::<Value>(input).is_ok() => input,
        _ => return fail(machine, "jobs.test", "job input must be valid JSON", 2),
    };
    let started = std::time::Instant::now();
    let running = match api.build().await {
        Ok(running) => running,
        Err(_) => return fail(machine, "jobs.test", "application startup failed", 3),
    };
    let mut lifecycle_errors = Vec::new();
    let mut failures = Vec::new();
    let mut checks = Vec::new();
    let mut snapshot = None;
    let mut input_invalid = false;
    let handle = running
        .jobs()
        .ok_or(JobError::InvalidConfiguration)
        .and_then(|jobs| jobs.submit_json(&args.name, input));
    match &handle {
        Ok(handle) => match handle.wait(Duration::from_millis(args.timeout_ms)).await {
            Ok(observed) => {
                if observed.state != args.expect_state.state() {
                    failures.push("unexpected terminal job state".to_string());
                }
                if observed.state == JobState::Succeeded {
                    match handle.result() {
                        Ok(Some(output)) => {
                            for (index, (pointer, expected)) in assertions.iter().enumerate() {
                                let passed = output.pointer(pointer) == Some(expected);
                                checks.push(json!({"index": index + 1, "passed": passed}));
                                if !passed {
                                    failures.push(format!("JSON assertion {} failed", index + 1));
                                }
                            }
                        }
                        _ => lifecycle_errors.push("job result is unavailable".to_string()),
                    }
                }
                snapshot = Some(observed);
            }
            Err(_) => {
                let _ = handle.cancel();
                lifecycle_errors.push(
                    "job observation did not complete; cancellation requested".to_string(),
                );
            }
        },
        Err(JobError::InvalidPayload) => {
            input_invalid = true;
            failures.push("job input does not satisfy its registered type or size limit".to_string());
        }
        Err(_) => lifecycle_errors.push("job submission failed".to_string()),
    }
    let shutdown_failed = running.shutdown().await.is_err();
    if shutdown_failed {
        lifecycle_errors.push("application shutdown failed".to_string());
    }
    if snapshot.is_none() {
        snapshot = handle.as_ref().ok().and_then(|handle| handle.status().ok());
    }
    let exit = if !lifecycle_errors.is_empty() {
        3
    } else if input_invalid {
        2
    } else if !failures.is_empty() {
        1
    } else {
        0
    };
    let human = if exit == 0 {
        "Job test passed; expected terminal state and supplied JSON assertions matched."
    } else {
        "Job test failed; inspect --json for redacted state, assertion and cleanup evidence."
    };
    emit(
        machine,
        "jobs.test",
        exit,
        json!({
            "job_snapshot": snapshot,
            "expected_state": args.expect_state.state(),
            "scope": "invocation", "live": false,
            "isolation": "per_invocation", "executed": handle.is_ok(),
            "duration_ms": started.elapsed().as_secs_f64() * 1000.0,
            "assertions": checks, "failures": failures,
            "lifecycle_errors": lifecycle_errors, "shutdown_failed": shutdown_failed,
            "total": 1, "passed": usize::from(exit == 0),
            "failed": usize::from(exit == 1), "runtime_errors": usize::from(exit == 3),
            "skipped": usize::from(exit == 2), "input_included": false, "output_included": false,
        }),
        human,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ReportFile(PathBuf);
    impl ReportFile {
        fn new(value: &Value) -> Self {
            let path = std::env::temp_dir()
                .join(format!("apikit-job-report-{}.json", uuid::Uuid::new_v4()));
            std::fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
            Self(path)
        }
    }
    impl Drop for ReportFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn report() -> Value {
        json!({
            "report_version": 1, "command": "jobs.test",
            "job_snapshot": {
                "id": 1, "name": "example", "state": "succeeded", "attempts": 1,
                "runs": 1, "failure": null, "periodic": false
            },
            "extra_untrusted_field": {"token": "PRIVATE_REPORT_PAYLOAD"}
        })
    }

    #[test]
    fn saved_status_decodes_only_the_typed_metadata_and_never_reflects_extra_fields() {
        let file = ReportFile::new(&report());
        let snapshot = read_snapshot(&file.0).unwrap();
        let rendered = serde_json::to_string(&snapshot).unwrap();
        assert_eq!(snapshot.state, JobState::Succeeded);
        assert!(!rendered.contains("PRIVATE_REPORT_PAYLOAD"));
        assert!(!rendered.contains("extra_untrusted_field"));
    }

    #[test]
    fn saved_status_rejects_unknown_contracts_and_invalid_snapshot_metadata() {
        for (pointer, value) in [
            ("/report_version", json!(2)),
            ("/command", json!("test")),
            ("/job_snapshot/id", json!(0)),
            ("/job_snapshot/name", json!("private\nvalue")),
            ("/job_snapshot/attempts", json!(9)),
            ("/job_snapshot/periodic", json!(true)),
            ("/job_snapshot/state", json!("invented")),
            ("/job_snapshot/failure", json!("secret driver failure")),
        ] {
            let mut value_report = report();
            *value_report.pointer_mut(pointer).unwrap() = value;
            let file = ReportFile::new(&value_report);
            assert!(read_snapshot(&file.0).is_err());
        }
        let mut value = report();
        value["job_snapshot"]["result"] = json!("PRIVATE_REPORT_PAYLOAD");
        let file = ReportFile::new(&value);
        assert!(read_snapshot(&file.0).is_err());
    }
}
