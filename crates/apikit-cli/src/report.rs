//! Stable, additive v1 reports. Test payloads and credentials are never included.
use crate::selection::Selection;
use serde::Serialize;

pub const REPORT_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseResult {
    Passed,
    Failed,
    RuntimeError,
    Skipped,
}

#[derive(Debug, Serialize)]
pub struct StepReport {
    pub index: usize,
    pub result: CaseResult,
    pub expected: u16,
    pub actual: Option<u16>,
    pub duration_ms: Option<f64>,
    pub failures: Vec<String>,
    pub lifecycle_errors: Vec<String>,
    pub reason: Option<String>,
    pub error_code: Option<&'static str>,
}

impl StepReport {
    pub(crate) fn from_case(index: usize, case: CaseReport) -> Self {
        Self {
            index,
            result: case.result,
            expected: case.expected,
            actual: case.actual,
            duration_ms: case.duration_ms,
            failures: case.failures,
            lifecycle_errors: case.lifecycle_errors,
            reason: case.reason,
            error_code: case.error_code,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CaseReport {
    pub id: String,
    pub method: String,
    /// Managed route pattern, never query parameters or captured path values.
    pub path: String,
    pub expected: u16,
    pub actual: Option<u16>,
    pub duration_ms: Option<f64>,
    pub request_id: Option<String>,
    pub result: CaseResult,
    pub reason: Option<String>,
    pub failures: Vec<String>,
    pub lifecycle_errors: Vec<String>,
    pub error_code: Option<&'static str>,
    pub hint: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub setup: Vec<StepReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub teardown: Vec<StepReport>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<apikit::TraceEvent>,
    #[cfg(feature = "grpc")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grpc: Option<crate::GrpcReport>,
}

impl CaseReport {
    pub(crate) fn pending(id: String, method: String, path: String, expected: u16) -> Self {
        Self {
            id,
            method,
            path,
            expected,
            actual: None,
            duration_ms: None,
            request_id: None,
            result: CaseResult::Skipped,
            reason: None,
            failures: Vec::new(),
            lifecycle_errors: Vec::new(),
            error_code: None,
            hint: None,
            setup: Vec::new(),
            teardown: Vec::new(),
            trace: Vec::new(),
            #[cfg(feature = "grpc")]
            grpc: None,
        }
    }

    pub(crate) fn runtime_error(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        self.result = CaseResult::RuntimeError;
        self.error_code = Some("runtime_failure");
        self.hint = Some(
            "Inspect lifecycle_errors; no successful cleanup or rollback is implied by a timeout.",
        );
        self.reason = Some(reason.clone());
        self.lifecycle_errors.push(reason);
    }
}

#[derive(Debug, Serialize)]
pub struct TestReport {
    pub report_version: u32,
    pub command: &'static str,
    pub ok: bool,
    pub mode: &'static str,
    pub isolation: &'static str,
    pub passed: usize,
    pub failed: usize,
    /// Cases with assertion failures, including a simultaneous cleanup error.
    pub assertion_failed: usize,
    pub runtime_errors: usize,
    pub skipped: usize,
    pub total: usize,
    pub inventory_total: usize,
    pub filtered: usize,
    pub exit_code: u8,
    pub selection: Selection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub cases: Vec<CaseReport>,
}

impl TestReport {
    pub(crate) fn new(
        cases: Vec<CaseReport>,
        local: bool,
        isolation: &'static str,
        inventory_total: usize,
        selection: Selection,
    ) -> Self {
        let count = |result| cases.iter().filter(|case| case.result == result).count();
        let passed = count(CaseResult::Passed);
        let failed = count(CaseResult::Failed);
        let runtime_errors = count(CaseResult::RuntimeError);
        let assertion_failed = cases
            .iter()
            .filter(|case| {
                !case.failures.is_empty()
                    || case
                        .setup
                        .iter()
                        .chain(&case.teardown)
                        .any(|step| !step.failures.is_empty())
            })
            .count();
        let skipped = count(CaseResult::Skipped);
        let exit_code = if runtime_errors > 0 {
            3
        } else if failed > 0 {
            1
        } else if skipped > 0 || passed == 0 {
            2
        } else {
            0
        };
        Self {
            report_version: REPORT_VERSION,
            command: "test",
            ok: exit_code == 0,
            mode: mode(local),
            isolation,
            passed,
            failed,
            assertion_failed,
            runtime_errors,
            skipped,
            total: cases.len(),
            inventory_total,
            filtered: inventory_total.saturating_sub(cases.len()),
            exit_code,
            selection,
            target: None,
            cases,
        }
    }

    pub fn human_summary(&self) -> String {
        let mut lines = self
            .cases
            .iter()
            .map(|case| {
                let mut reasons = case.failures.clone();
                reasons.extend(case.lifecycle_errors.iter().cloned());
                if let Some(reason) = &case.reason {
                    if !reasons.contains(reason) {
                        reasons.push(reason.clone());
                    }
                }
                if let Some(code) = case.error_code {
                    reasons.push(format!("code={code}"));
                }
                if let Some(hint) = case.hint {
                    reasons.push(hint.into());
                }
                #[cfg(feature = "grpc")]
                if let Some(grpc) = &case.grpc {
                    reasons.push(format!(
                        "gRPC {} expected_code={} actual_code={} response_messages={}",
                        grpc.kind,
                        grpc.expected_code,
                        grpc.actual_code
                            .map(|code| code.to_string())
                            .unwrap_or_else(|| "-".into()),
                        grpc.response_messages,
                    ));
                }
                if !case.setup.is_empty() || !case.teardown.is_empty() {
                    reasons.push(format!(
                        "setup={} teardown={}",
                        case.setup.len(),
                        case.teardown.len()
                    ));
                }
                for (phase, steps) in [("setup", &case.setup), ("teardown", &case.teardown)] {
                    for step in steps
                        .iter()
                        .filter(|step| step.result != CaseResult::Passed)
                    {
                        let mut details = step.failures.clone();
                        details.extend(step.lifecycle_errors.iter().cloned());
                        if let Some(reason) = &step.reason {
                            if !details.contains(reason) {
                                details.push(reason.clone());
                            }
                        }
                        reasons.push(format!(
                            "{phase}[{}] {:?}: {}",
                            step.index,
                            step.result,
                            details.join(", ")
                        ));
                    }
                }
                format!(
                    "{:?} {} {} {} expected={} actual={} {}",
                    case.result,
                    case.id,
                    case.method,
                    case.path,
                    case.expected,
                    case.actual
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "-".into()),
                    reasons.join("; ")
                )
            })
            .collect::<Vec<_>>();
        lines.push(format!(
            "{} passed, {} failed, {} runtime errors, {} skipped; {} filtered; {} cases with assertion failures ({})",
            self.passed, self.failed, self.runtime_errors, self.skipped, self.filtered,
            self.assertion_failed,
            self.selection.reason
        ));
        lines.join("\n")
    }
}

pub(crate) fn mode(local: bool) -> &'static str {
    if local {
        "loopback_http"
    } else {
        "in_process"
    }
}
