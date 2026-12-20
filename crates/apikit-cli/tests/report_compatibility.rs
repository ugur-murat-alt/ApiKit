//! External-consumer source compatibility with main at b6eeae77c85f.
//! Keep the complete literals and exhaustive patterns: constructors, defaults,
//! rest patterns or feature-specific fields would hide the regression.

use apikit::Api;
use apikit_rs_cli::{
    run_suite, run_suite_with_services, selection::Selection, CaseReport, CaseResult, RunOptions,
    RunnerError, RunnerServices, StepReport, TestReport, TestSuite,
};
use serde_json::json;
use std::future::Future;

fn legacy_case() -> CaseReport {
    CaseReport {
        id: "legacy.http".into(),
        method: "GET".into(),
        path: "/items".into(),
        expected: 200,
        actual: Some(200),
        duration_ms: Some(1.5),
        request_id: Some("legacy-request".into()),
        result: CaseResult::Passed,
        reason: None,
        failures: Vec::new(),
        lifecycle_errors: Vec::new(),
        error_code: None,
        hint: None,
        setup: Vec::new(),
        teardown: Vec::new(),
        trace: Vec::new(),
    }
}

fn legacy_step() -> StepReport {
    StepReport {
        index: 1,
        result: CaseResult::Passed,
        expected: 204,
        actual: Some(204),
        duration_ms: Some(0.5),
        failures: Vec::new(),
        lifecycle_errors: Vec::new(),
        reason: None,
        error_code: None,
    }
}

fn legacy_report() -> TestReport {
    TestReport {
        report_version: 1,
        command: "test",
        ok: true,
        mode: "in_process",
        isolation: "per_case",
        passed: 1,
        failed: 0,
        assertion_failed: 0,
        runtime_errors: 0,
        skipped: 0,
        total: 1,
        inventory_total: 1,
        filtered: 0,
        exit_code: 0,
        selection: Selection {
            strategy: "all".into(),
            reason: "no_changed_paths".into(),
            selected: vec!["legacy.http".into()],
        },
        target: None,
        cases: vec![legacy_case()],
    }
}

#[test]
fn legacy_literals_and_exhaustive_patterns_compile_with_every_feature_set() {
    let TestReport {
        report_version: _,
        command: _,
        ok: _,
        mode: _,
        isolation: _,
        passed: _,
        failed: _,
        assertion_failed: _,
        runtime_errors: _,
        skipped: _,
        total: _,
        inventory_total: _,
        filtered: _,
        exit_code: _,
        selection,
        target: _,
        cases,
    } = legacy_report();
    let cases: Vec<CaseReport> = cases;
    let CaseReport {
        id,
        method: _,
        path: _,
        expected: _,
        actual: _,
        duration_ms: _,
        request_id: _,
        result: _,
        reason: _,
        failures: _,
        lifecycle_errors: _,
        error_code: _,
        hint: _,
        setup: _,
        teardown: _,
        trace: _,
    } = cases.into_iter().next().unwrap();
    let Selection {
        strategy,
        reason,
        selected,
    } = selection;
    let StepReport {
        index,
        result: _,
        expected: _,
        actual: _,
        duration_ms: _,
        failures: _,
        lifecycle_errors: _,
        reason: _,
        error_code: _,
    } = legacy_step();
    assert_eq!(id, "legacy.http");
    assert_eq!(strategy, "all");
    assert_eq!(reason, "no_changed_paths");
    assert_eq!(selected, [id]);
    assert_eq!(index, 1);
}

#[test]
fn ordinary_http_report_keeps_the_v1_json_contract() {
    let mut report = legacy_report();
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({
            "report_version": 1,
            "command": "test",
            "ok": true,
            "mode": "in_process",
            "isolation": "per_case",
            "passed": 1,
            "failed": 0,
            "assertion_failed": 0,
            "runtime_errors": 0,
            "skipped": 0,
            "total": 1,
            "inventory_total": 1,
            "filtered": 0,
            "exit_code": 0,
            "selection": {
                "strategy": "all",
                "reason": "no_changed_paths",
                "selected": ["legacy.http"]
            },
            "cases": [{
                "id": "legacy.http",
                "method": "GET",
                "path": "/items",
                "expected": 200,
                "actual": 200,
                "duration_ms": 1.5,
                "request_id": "legacy-request",
                "result": "passed",
                "reason": null,
                "failures": [],
                "lifecycle_errors": [],
                "error_code": null,
                "hint": null
            }]
        })
    );

    report.cases[0].setup.push(legacy_step());
    report.cases[0].teardown.push(legacy_step());
    let populated = serde_json::to_value(&report).unwrap();
    let expected_step = json!({
        "index": 1,
        "result": "passed",
        "expected": 204,
        "actual": 204,
        "duration_ms": 0.5,
        "failures": [],
        "lifecycle_errors": [],
        "reason": null,
        "error_code": null
    });
    assert_eq!(populated["cases"][0]["setup"][0], expected_step);
    assert_eq!(populated["cases"][0]["teardown"][0], expected_step);
    assert!(populated["cases"][0].get("grpc").is_none());
}

fn accepts_legacy_result(_: impl Future<Output = Result<TestReport, RunnerError>>) {}

#[test]
fn legacy_runner_functions_still_return_test_report() {
    // Check the exact public output type without polling either future or
    // starting resources. A transport-specific wrapper cannot replace it.
    accepts_legacy_result(run_suite(
        || Api::new("legacy consumer"),
        TestSuite::new(),
        RunOptions::default(),
    ));
    accepts_legacy_result(run_suite_with_services(
        || Api::new("legacy consumer"),
        TestSuite::new(),
        RunOptions::default(),
        RunnerServices::new(),
    ));
}
