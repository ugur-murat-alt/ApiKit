#!/usr/bin/env python3
"""Run the unchanged native SemVer comparison; classify only reviewed E2 findings.

Native status 100 remains a compatibility failure in the retained report. The
separate disposition only accepts the exact owner-authorized unpublished changes.
The native selected lint set is unchanged. The parser targets pinned
cargo-semver-checks 0.52.0's -vv
result objects; unknown/missing output fails closed instead of guessing.
"""
from __future__ import annotations

import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import tomllib

TOOL_VERSION = "0.52.0"
CRATES = ("apikit-core", "apikit", "apikit-cli")
MAX_LOG_BYTES = 16 * 1024 * 1024
MAX_FINDINGS = 256
LINT_KINDS = {
    "constructible_struct_adds_field": ("struct_name", "field_name"),
    "enum_variant_added": ("enum_name", "variant_name"),
}


class DispositionError(ValueError):
    pass


def bounded_text(path: Path) -> str:
    if path.stat().st_size > MAX_LOG_BYTES:
        raise DispositionError("native log exceeds the finite evidence limit")
    return path.read_text(encoding="utf-8")


def finding_identity(finding: dict) -> tuple:
    if not isinstance(finding, dict) or set(finding) != {"lint", "path", "item", "member"}:
        raise DispositionError("unexpected reviewed finding fields")
    if finding["lint"] not in LINT_KINDS:
        raise DispositionError("unsupported finding rule; explicit parser review required")
    path = finding["path"]
    if not isinstance(path, list) or not 2 <= len(path) <= 16:
        raise DispositionError("invalid public item path")
    for value in [*path, finding["item"], finding["member"]]:
        if not isinstance(value, str) or not value or len(value) > 256 or not re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]*", value):
            raise DispositionError("invalid public item identifier")
    if path[0] not in {name.replace("-", "_") for name in CRATES}:
        raise DispositionError("unexpected crate in public finding")
    if path[-1] != finding["item"]:
        raise DispositionError("public path and item do not agree")
    return finding["lint"], tuple(path), finding["item"], finding["member"]


def parse_findings(stdout: str) -> list[dict]:
    if len(stdout.encode("utf-8")) > MAX_LOG_BYTES or "\x1b" in stdout:
        raise DispositionError("invalid or oversized native result output")
    headings = list(re.finditer(r"^--- (failure|warning) ([a-z_0-9]+): [^\n]+ ---$", stdout, re.MULTILINE))
    findings: list[dict] = []
    for index, heading in enumerate(headings):
        level, lint = heading.groups()
        if level != "failure" or lint not in LINT_KINDS:
            raise DispositionError("unreviewed native rule or warning")
        end = headings[index + 1].start() if index + 1 < len(headings) else len(stdout)
        section = stdout[heading.end():end]
        markers = list(re.finditer(r"^\s*lint rule output values:\s*\n", section, re.MULTILINE))
        rows = re.findall(r"^  (?:field|variant) [^\n]+$", section, re.MULTILINE)
        if not markers or len(markers) != len(rows):
            raise DispositionError("native result rows and detailed evidence disagree")
        for marker in markers:
            try:
                result, _ = json.JSONDecoder().raw_decode(section[marker.end():].lstrip())
            except (json.JSONDecodeError, RecursionError) as error:
                raise DispositionError("invalid detailed native finding") from error
            if not isinstance(result, dict):
                raise DispositionError("native finding must be an object")
            item_key, member_key = LINT_KINDS[lint]
            finding = {"lint": lint, "path": result.get("path"),
                       "item": result.get(item_key), "member": result.get(member_key)}
            finding_identity(finding)
            findings.append(finding)
            if len(findings) > MAX_FINDINGS:
                raise DispositionError("too many native findings")
    if stdout.count("lint rule output values:") != len(findings):
        raise DispositionError("native finding outside a recognized failure section")
    if "--- failure" in stdout and not headings:
        raise DispositionError("unrecognized native failure heading")
    identities = [finding_identity(finding) for finding in findings]
    if len(set(identities)) != len(identities):
        raise DispositionError("duplicate native finding")
    return sorted(findings, key=finding_identity)


def lint_set_sha256(lints: list[str]) -> str:
    return hashlib.sha256(("\n".join(sorted(lints)) + "\n").encode()).hexdigest()


def completed_comparison(stderr: str) -> list[dict]:
    if len(stderr.encode("utf-8")) > MAX_LOG_BYTES or "\x1b" in stderr:
        raise DispositionError("invalid or oversized native progress output")
    checking = list(re.finditer(r"^\s*Checking (apikit(?:-core|-cli)?) v[^\n]+ -> v[^\n]+$", stderr, re.MULTILINE))
    finished = re.findall(r"^\s*Finished\s+\[\s*[0-9.]+s\]\s+(apikit(?:-core|-cli)?)\s*$", stderr, re.MULTILINE)
    if Counter(match.group(1) for match in checking) != Counter(CRATES) or Counter(finished) != Counter(CRATES):
        raise DispositionError("all three actual-base crate comparisons must finish exactly once")
    checks_pattern = r"^\s*Checked\s+\[\s*[0-9.]+s\]\s+(\d+) checks: (\d+) pass, (?:(\d+) fail, (\d+) warn, )?(\d+) skip\s*$"
    if len(re.findall(checks_pattern, stderr, re.MULTILINE)) != len(CRATES):
        raise DispositionError("missing native check-count evidence")
    reports = []
    for index, heading in enumerate(checking):
        crate = heading.group(1)
        end = checking[index + 1].start() if index + 1 < len(checking) else len(stderr)
        section = stderr[heading.end():end]
        completions = re.findall(r"^\s*Finished\s+\[\s*[0-9.]+s\]\s+(apikit(?:-core|-cli)?)\s*$", section, re.MULTILINE)
        checks = re.findall(checks_pattern, section, re.MULTILINE)
        if completions != [crate] or len(checks) != 1:
            raise DispositionError("native crate progress is incomplete or interleaved")
        selected, passed, failed, warned, skipped = checks[0]
        values = tuple(map(int, (selected, passed, failed or "0", warned or "0", skipped)))
        if values[0] <= 0 or values[0] != sum(values[1:4]) or values[3] != 0:
            raise DispositionError("empty, warning-bearing or inconsistent native checks")
        starts = re.findall(r"^\s*Starting (\d+) checks, (\d+) unnecessary on \d+ threads\s*$", section, re.MULTILINE)
        if starts != [(selected, skipped)]:
            raise DispositionError("native start and completion counts disagree")
        rows = re.findall(r"^\s*(PASS|FAIL|WARN)\s+\[\s*[0-9.]+s\]\s+(?:major|minor|patch)\s+([a-z_0-9]+)\s*$", section, re.MULTILINE)
        lints = [lint for _, lint in rows]
        outcomes = Counter(outcome for outcome, _ in rows)
        if len(set(lints)) != values[0] or len(lints) != values[0] or outcomes["PASS"] != values[1] or outcomes["FAIL"] != values[2] or outcomes["WARN"]:
            raise DispositionError("native lint rows and summary counts disagree")
        reports.append({"crate": crate, "selected": values[0], "passed": values[1],
                        "failed": values[2], "default_skipped": values[4],
                        "selected_lints_sha256": lint_set_sha256(lints),
                        "failed_lints": sorted(lint for outcome, lint in rows if outcome == "FAIL")})
    return sorted(reports, key=lambda report: CRATES.index(report["crate"]))


def reject_lint_overrides(manifests: list[str]) -> None:
    for text in manifests:
        manifest = tomllib.loads(text)
        for section in ("workspace", "package"):
            if "cargo-semver-checks" in manifest.get(section, {}).get("metadata", {}):
                raise DispositionError("repository native lint overrides are outside this reviewed disposition")


def evaluate(stdout: str, stderr: str, native_exit: int, base_sha: str, manifest: dict) -> dict:
    if not re.fullmatch(r"[0-9a-f]{40}", base_sha):
        raise DispositionError("actual Git base must be a full commit SHA")
    if native_exit not in (0, 100):
        raise DispositionError("native comparison did not complete; tool/build/witness errors are not exceptions")
    if (manifest.get("schema_version") != 1 or manifest.get("tool_version") != TOOL_VERSION
            or manifest.get("crates") != list(CRATES)
            or not isinstance(manifest.get("baseline_sha"), str)
            or not re.fullmatch(r"[0-9a-f]{40}", manifest["baseline_sha"])
            or manifest.get("decision") != "docs/adr/0035-product-evolution-and-data-flows.md"):
        raise DispositionError("invalid reviewed disposition manifest")
    reviewed = manifest.get("findings")
    if not isinstance(reviewed, list) or not 1 <= len(reviewed) <= MAX_FINDINGS:
        raise DispositionError("reviewed disposition requires a finite nonempty finding list")
    expected = {finding_identity(finding) for finding in reviewed}
    if len(expected) != len(reviewed):
        raise DispositionError("duplicate reviewed finding")
    counts = completed_comparison(stderr)
    policy = manifest.get("native_check_policy")
    if not isinstance(policy, dict) or set(policy) != {"selected", "default_skipped", "selected_lints_sha256"}:
        raise DispositionError("missing exact native selected-rule policy")
    if (type(policy["selected"]) is not int or not 1 <= policy["selected"] <= 4096
            or type(policy["default_skipped"]) is not int or not 0 <= policy["default_skipped"] <= 4096
            or not isinstance(policy["selected_lints_sha256"], str)
            or not re.fullmatch(r"[0-9a-f]{64}", policy["selected_lints_sha256"])):
        raise DispositionError("invalid exact native selected-rule policy")
    for count in counts:
        if {key: count[key] for key in policy} != policy:
            raise DispositionError("native selected or default-unnecessary rule set changed")
    findings = parse_findings(stdout)
    actual = {finding_identity(finding) for finding in findings}
    failed_rules = {(count["crate"].replace("-", "_"), lint) for count in counts for lint in count["failed_lints"]}
    if failed_rules != {(finding["path"][0], finding["lint"]) for finding in findings}:
        raise DispositionError("native failed rules and detailed findings disagree")
    if bool(findings) != (native_exit == 100):
        raise DispositionError("native exit status disagrees with parsed findings")
    if base_sha == manifest.get("baseline_sha"):
        if actual != expected:
            raise DispositionError("actual native findings differ from the exact reviewed E2 set")
        disposition = "accepted_unpublished_e2_redesign"
    elif findings:
        raise DispositionError("no reviewed exceptions apply to this actual Git base")
    else:
        disposition = "semver_compatible"
    return {"report_version": 1, "tool_version": TOOL_VERSION, "base_sha": base_sha,
            "native_exit_code": native_exit, "native_semver_compatible": native_exit == 0,
            "disposition": disposition, "crates": list(CRATES), "checks_per_crate": counts,
            "findings": findings}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base-sha", required=True)
    parser.add_argument("--manifest", type=Path, default=Path("scripts/security/e2-api-disposition.json"))
    parser.add_argument("--output", type=Path, default=Path("target/api-disposition"))
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=True)
    report = {"report_version": 1, "disposition": "rejected", "base_sha": args.base_sha}
    try:
        if not re.fullmatch(r"[0-9a-f]{40}", args.base_sha):
            raise DispositionError("actual Git base must be a full commit SHA")
        base = subprocess.check_output(["git", "rev-parse", "--verify", f"{args.base_sha}^{{commit}}"], text=True).strip()
        if base != args.base_sha:
            raise DispositionError("actual Git base did not resolve exactly")
        manifest_paths = ["Cargo.toml", *(f"crates/{crate}/Cargo.toml" for crate in CRATES)]
        reject_lint_overrides([Path(path).read_text(encoding="utf-8") for path in manifest_paths])
        reject_lint_overrides([subprocess.check_output(["git", "show", f"{base}:{path}"], text=True) for path in manifest_paths])
        version = subprocess.check_output(["cargo", "semver-checks", "--version"], text=True).strip()
        if version != f"cargo-semver-checks {TOOL_VERSION}":
            raise DispositionError("native tool version differs from the reviewed parser")
        stdout_path, stderr_path = args.output / "native.stdout.log", args.output / "native.stderr.log"
        command = ["cargo", "semver-checks", "--baseline-rev", base, "--all-features",
                   "--release-type", "patch", "--color", "never", "-vv"]
        for crate in CRATES:
            command.extend(["-p", crate])
        with stdout_path.open("w", encoding="utf-8") as stdout, stderr_path.open("w", encoding="utf-8") as stderr:
            process = subprocess.Popen(command, stdout=stdout, stderr=stderr, start_new_session=True)
            try:
                native_exit = process.wait(timeout=1500)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
                (args.output / "native.exit-code").write_text("timeout\n", encoding="utf-8")
                raise
        (args.output / "native.exit-code").write_text(f"{native_exit}\n", encoding="utf-8")
        report["native_exit_code"] = native_exit
        manifest = json.loads(bounded_text(args.manifest))
        report = evaluate(bounded_text(stdout_path), bounded_text(stderr_path), native_exit, base, manifest)
        report["command"] = command
        report["head_sha"] = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        report["dirty_worktree"] = bool(subprocess.check_output(["git", "status", "--porcelain"], text=True).strip())
        report["evidence_sha256"] = {path.name: hashlib.sha256(path.read_bytes()).hexdigest() for path in (stdout_path, stderr_path)}
        exit_code = 0
    except (DispositionError, OSError, subprocess.SubprocessError, json.JSONDecodeError) as error:
        report["error"] = str(error)
        exit_code = 1
    (args.output / "disposition.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
