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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub trace: Vec<apikit::TraceEvent>,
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
            trace: Vec::new(),
        }
    }

    pub(crate) fn runtime_error(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        self.result = CaseResult::RuntimeError;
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
            .filter(|case| !case.failures.is_empty())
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
