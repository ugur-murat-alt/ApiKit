#!/usr/bin/env python3
"""Count declared consumer source and retain real local acceptance/CLI attempts.

This never estimates agent tokens from bytes or reports test duration as task time.
It does not install tools, compile, contact services or launch a CI workflow.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import platform
import statistics
import subprocess
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
PORTFOLIO = ROOT / "examples/developer-productivity"


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def count(path: Path) -> dict:
    """Nonblank/noncomment physical lines, deliberately not an AST metric."""
    lines = path.read_text(encoding="utf-8").splitlines()
    significant = 0
    block = False
    for line in lines:
        value = line.strip()
        if not value:
            continue
        if block:
            if "*/" not in value:
                continue
            value = value.split("*/", 1)[1].strip()
            block = False
        if value.startswith("/*"):
            if "*/" not in value:
                block = True
                continue
            value = value.split("*/", 1)[1].strip()
        if not value or (path.suffix == ".rs" and value.startswith("//")):
            continue
        if path.suffix in {".toml", ".py"} and value.startswith("#"):
            continue
        significant += 1
    return {"path": str(path.relative_to(ROOT)), "sha256": sha256(path),
            "physical_lines": len(lines), "code_lines": significant}


def category(patterns: list[str]) -> dict:
    discovered = set()
    for pattern in patterns:
        matches = {path.resolve() for path in PORTFOLIO.glob(pattern) if path.is_file()}
        if not matches:
            raise ValueError(f"Missing declared measurement input: {pattern}")
        discovered.update(matches)
    paths = sorted(discovered)
    if any(not path.is_relative_to(ROOT) for path in paths):
        raise ValueError("Measurement inputs must remain inside this checkout")
    files = [count(path) for path in paths]
    return {"code_lines": sum(entry["code_lines"] for entry in files),
            "physical_lines": sum(entry["physical_lines"] for entry in files), "files": files}


def percentage(baseline: int, candidate: int) -> float | None:
    return round(100 * (baseline - candidate) / baseline, 2) if baseline else None


def arithmetic_verdict(baseline: int, candidate: int, threshold: int, applicable: bool) -> str:
    if not applicable:
        return "not_applicable"
    if baseline <= 0:
        return "unverified"
    return "met" if 100 * (baseline - candidate) >= threshold * baseline else "missed"


def source_measurement() -> dict:
    scope_path = PORTFOLIO / "comparison.json"
    scope = json.loads(scope_path.read_text())
    profiles = {}
    classified = set()
    shared_business = category(scope["shared_business"])
    shared_configuration = category(scope["shared_configuration"])
    verification = category(scope["verification_and_measurement"])
    for group in (shared_business, shared_configuration, verification):
        classified.update(entry["path"] for entry in group["files"])
    for name, declaration in scope["profiles"].items():
        groups = {key: category(declaration[key]) for key in (
            "apikit_infrastructure", "axum_infrastructure", "apikit_configuration",
            "axum_configuration", "shared_infrastructure")}
        for group in groups.values():
            classified.update(entry["path"] for entry in group["files"])
        common = groups["shared_infrastructure"]
        candidate = groups["apikit_infrastructure"]["code_lines"] + common["code_lines"]
        baseline = groups["axum_infrastructure"]["code_lines"] + common["code_lines"]
        burden_candidate = candidate + groups["apikit_configuration"]["code_lines"] + shared_configuration["code_lines"]
        burden_baseline = baseline + groups["axum_configuration"]["code_lines"] + shared_configuration["code_lines"]
        reduction = percentage(baseline, candidate)
        applicable = declaration["applicable"]
        arithmetic = {
            "apikit_infrastructure_lines": candidate, "axum_infrastructure_lines": baseline,
            "infrastructure_reduction_percent": reduction,
            "apikit_combined_authored_burden": burden_candidate,
            "axum_combined_authored_burden": burden_baseline,
            "combined_authored_reduction_percent": percentage(burden_baseline, burden_candidate),
            "primary_20_percent_arithmetic": arithmetic_verdict(baseline, candidate, 20, applicable),
            "advanced_40_percent_arithmetic": arithmetic_verdict(baseline, candidate, 40, applicable),
        }
        profiles[name] = {"applicable": applicable,
                          "applicability_reason": declaration["applicability_reason"],
                          "categories": groups, "arithmetic": arithmetic,
                          "product_verdict": "not_applicable" if not applicable else "unverified",
                          "verdict_reason": "Scoped acceptance is reported separately; declared capability differences and missing matched task trials prevent whole-product or agent-productivity acceptance."}
    sources = {str(path.relative_to(ROOT)) for package in ("domain", "apikit-app", "axum-app")
               for path in (PORTFOLIO / package / "src").rglob("*.rs")}
    if sources - classified:
        raise ValueError(f"Unclassified consumer sources: {sorted(sources - classified)}")

    # Reuse the enterprise reference's existing rules without rewriting history.
    enterprise_path = ROOT / "examples/orders-inventory/scripts/measure_code.py"
    spec = importlib.util.spec_from_file_location("enterprise_code_measurement", enterprise_path)
    if spec is None or spec.loader is None:
        raise ValueError("Enterprise measurement module is unavailable")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    enterprise = module.measure()
    return {"measurement_version": 1, "target_set": scope["target_set"],
            "scope_manifest_sha256": sha256(scope_path),
            "metric": "nonblank_noncomment_physical_source_lines",
            "profiles": profiles, "shared_business": shared_business,
            "shared_configuration": shared_configuration, "verification_and_measurement": verification,
            "enterprise_current_source": enterprise,
            "non_equivalent_capabilities": scope["non_equivalent_capabilities"],
            "exclusions": scope["exclusions"]}


def valid_report(report: object, label: str, exit_code: int | None) -> bool:
    if exit_code != 0 or not isinstance(report, dict) or report.get("report_version") != 1:
        return False
    if label == "paired-reference-acceptance":
        results = report.get("results", [])
        expected = {(profile, variant) for profile in ("minimal", "sqlite_crud")
                    for variant in ("axum", "apikit")}
        if report.get("passed") is not True or report.get("kind") != "scoped_reference_acceptance" \
                or not isinstance(results, list) or len(results) != 4 \
                or any(not isinstance(entry, dict) for entry in results):
            return False
        if any(not isinstance(entry.get("profile"), str) or not isinstance(entry.get("variant"), str)
               for entry in results):
            return False
        if {(entry.get("profile"), entry.get("variant")) for entry in results} != expected:
            return False
        if any(entry.get("passed") is not True or type(entry.get("accepted_cases")) is not int
               or entry["accepted_cases"] <= 0 for entry in results):
            return False
        return all(len({entry["accepted_cases"] for entry in results if entry["profile"] == profile}) == 1
                   for profile in ("minimal", "sqlite_crud"))
    if report.get("ok") is not True or report.get("exit_code") != 0:
        return False
    command = "test" if label == "cli-local-case" else "check" if label == "cli-check" else "discover"
    if report.get("command") != command:
        return False
    if label != "cli-local-case":
        return True
    cases = report.get("cases", [])
    return (report.get("passed") == report.get("total") == 1
            and all(report.get(field) == 0 for field in ("failed", "skipped", "runtime_errors", "assertion_failed"))
            and isinstance(cases, list) and len(cases) == 1 and isinstance(cases[0], dict)
            and cases[0].get("id") == "products.missing" and cases[0].get("result") == "passed"
            and cases[0].get("failures") == cases[0].get("lifecycle_errors") == [])


def invoke(binary: Path, arguments: list[str], label: str, attempt: int) -> dict:
    start = time.perf_counter_ns()
    try:
        process = subprocess.run([str(binary), *arguments], cwd=ROOT,
                                 text=True, capture_output=True, timeout=30, check=False)
        stdout, stderr, returncode = process.stdout, process.stderr, process.returncode
        timed_out = False
    except subprocess.TimeoutExpired as error:
        stdout = error.stdout or b""
        stderr = error.stderr or b""
        stdout = stdout.decode(errors="replace") if isinstance(stdout, bytes) else stdout
        stderr = stderr.decode(errors="replace") if isinstance(stderr, bytes) else stderr
        returncode, timed_out = None, True
    except OSError as error:
        stdout, stderr, returncode, timed_out = "", str(error), None, False
    elapsed_ms = (time.perf_counter_ns() - start) / 1_000_000
    try:
        report = json.loads(stdout)
    except ValueError:
        report = None
    return {"case": label, "attempt": attempt, "arguments": arguments,
            "elapsed_ms": round(elapsed_ms, 4), "exit_code": returncode,
            "timed_out": timed_out, "success": valid_report(report, label, returncode),
            "stdout_bytes": len(stdout.encode()), "stdout_sha256": hashlib.sha256(stdout.encode()).hexdigest(),
            "report": report, "stderr": stderr,
            "invalid_stdout": stdout if report is None else None}


def summarize(attempts: list[dict]) -> dict:
    summaries = {}
    for name in sorted({attempt["case"] for attempt in attempts}):
        selected = [attempt for attempt in attempts if attempt["case"] == name]
        times = [attempt["elapsed_ms"] for attempt in selected]
        summaries[name] = {"attempt_count": len(selected),
                           "success_count": sum(attempt["success"] for attempt in selected),
                           "median_ms": round(statistics.median(times), 4),
                           "min_ms": min(times), "max_ms": max(times),
                           "stdout_bytes": [attempt["stdout_bytes"] for attempt in selected],
                           "warm_service_free_under_1s": (
                               "met_in_observed_trials" if name == "cli-local-case"
                               and all(attempt["success"] and attempt["elapsed_ms"] < 1000 for attempt in selected)
                               else "unverified")}
    return summaries


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--check", type=Path, help="Check only reproducible source accounting in an existing report")
    parser.add_argument("--acceptance-binary", type=Path)
    parser.add_argument("--cli-binary", type=Path, help="Freshly built quickstart binary; never an arbitrary remote target")
    parser.add_argument("--allow-write", action="store_true", help="Acknowledge only private in-memory SQLite writes")
    parser.add_argument("--repetitions", type=int, default=5)
    args = parser.parse_args()
    if args.output is None and args.check is None:
        parser.error("provide a new --output path or --check an existing report")
    if args.check and (args.acceptance_binary or args.cli_binary):
        parser.error("--check is a read-only source check; run new experiments with a new --output")
    if args.output is not None and args.output.exists():
        parser.error("output already exists; retain prior evidence and choose a new report path")
    if not 5 <= args.repetitions <= 30:
        parser.error("repetitions must be between 5 and 30; failed attempts are retained")
    if args.acceptance_binary and not args.allow_write:
        parser.error("--acceptance-binary requires --allow-write for disposable SQLite acceptance")
    sources = source_measurement()
    if args.check and json.loads(args.check.read_text())["source_measurement"] != sources:
        raise SystemExit("Consumer source accounting changed; retain the old report and create a new revision.")
    if args.check and args.output is None:
        print("Verified source classifications, hashes and arithmetic against the retained report.")
        return 0
    attempts = []
    binaries = {}
    for kind, supplied in (("acceptance", args.acceptance_binary), ("cli", args.cli_binary)):
        if supplied is None:
            continue
        binary = supplied.resolve(strict=True)
        binaries[kind] = {"path": str(binary), "sha256": sha256(binary),
                          "source_binding": "Caller must freshly build this artifact from the measured source; a file name alone is not provenance."}
        if kind == "acceptance":
            attempts.append(invoke(binary, ["--allow-write"], "paired-reference-acceptance", 1))
        else:
            cases = [
                ("cli-discover-full", ["discover", "--json"]),
                ("cli-discover-focused", ["discover", "--section", "endpoints,tests", "--json"]),
                ("cli-discover-guides", ["discover", "--section", "guides,features", "--json"]),
                ("cli-check", ["check", "--json"]),
                ("cli-local-case", ["test", "--case", "products.missing", "--json"]),
            ]
            # Each round keeps every attempt; these are already-built command
            # observations, never independent agent/developer trials.
            for iteration in range(1, args.repetitions + 1):
                ordered = cases if iteration % 2 else list(reversed(cases))
                for label, arguments in ordered:
                    attempts.append(invoke(binary, arguments, label, iteration))
    revision = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT,
                              text=True, capture_output=True, check=True).stdout.strip()
    tracked_diff = subprocess.run(["git", "diff", "--binary", "HEAD"], cwd=ROOT,
                                  capture_output=True, check=True).stdout
    result = {"report_version": 1, "source_measurement": sources,
              "provenance": {"checked_out_revision": revision,
                             "tracked_worktree_diff_sha256": hashlib.sha256(tracked_diff).hexdigest(),
                             "source_hashes_identify_worktree_candidate": True,
                             "platform": platform.platform(), "python": platform.python_version(),
                             "binaries": binaries},
              "experiments": {"attempts": attempts, "summaries": summarize(attempts),
                              "harness_subprocess_invocations": len(attempts),
                              "timing_scope": "already-built command wall time; not development time, cold startup, or runtime capacity",
                              "context_size_scope": "serialized report bytes; not model tokens or tool-call savings"},
              "unmeasured": {metric: {"status": "unverified", "reason": "No matched independent task trials with complete telemetry were run."}
                             for metric in ("development_time", "agent_input_output_tokens", "agent_tool_calls",
                                            "error_correction_cycles", "configuration_operations", "billed_cost")}}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    print(json.dumps({"profiles": {name: profile["arithmetic"] for name, profile in sources["profiles"].items()},
                      "experiments": result["experiments"]["summaries"], "output": str(args.output)}, indent=2))
    return 1 if any(not attempt["success"] for attempt in attempts) else 0


if __name__ == "__main__":
    sys.exit(main())
