#!/usr/bin/env python3
"""Run one native actual-base comparison for the combined E1/E2 public API.

The original E1/E2 parsers and evidence remain historical inputs. The current
gate checks both their guarantees against one fresh verbose native execution;
there is no recorded-evidence shortcut for the integrated candidate.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path, PurePosixPath
import re
import signal
import subprocess
import sys
import time
import tomllib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
MANIFEST = Path(__file__).with_name("integrated-api-disposition.json")


def load_parser(name, filename):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(filename))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


E1 = load_parser("historical_e1_public_api", "check-public-api.py")
E2 = load_parser("historical_e2_public_api", "check-api-disposition.py")
require = E1.require
MAX_OUTPUT = E1.MAX_OUTPUT
TOOL_VERSION = E1.TOOL_VERSION
COMPILER_VERSION = E1.COMPILER_VERSION
CRATES = E2.CRATES
SCHEMA = "apikit.integrated-public-api-disposition.v1"


def checked_text(raw):
    require(isinstance(raw, bytes) and len(raw) <= MAX_OUTPUT, "native output exceeds its budget")
    text = raw.decode("utf-8")
    require((not text or text.endswith("\n")) and not any(c in text for c in ("\x1b", "\x00", "\r")),
            "native output is truncated or contains unsupported controls")
    require(not re.search(r"^\s*(?:error|warning)(?:\[[^]]+\])?:", text, re.MULTILINE | re.IGNORECASE),
            "native tool/build error or warning is not a disposition")
    return text


def bounded_bytes(path):
    require(path.stat().st_size <= MAX_OUTPUT, "native evidence exceeds its budget")
    return path.read_bytes()


def source_path(filename, source_root):
    require(isinstance(filename, str), "native source filename is missing")
    source, root = PurePosixPath(filename), PurePosixPath(str(source_root))
    require(source.is_absolute() and ".." not in source.parts and source.is_relative_to(root),
            "native item has an unexpected source root/path")
    return source.relative_to(root).as_posix()


def detailed_findings(stdout, source_root):
    """Retain each public alias and bind its detailed JSON to its source row."""
    cursor, findings, groups = 0, [], {}
    decoder = json.JSONDecoder(object_pairs_hook=E1.unique_object)
    while cursor < len(stdout):
        cursor += len(stdout[cursor:]) - len(stdout[cursor:].lstrip())
        if cursor == len(stdout):
            break
        heading = re.match(r"--- failure ([a-z0-9_]+): [^\n]+ ---\n", stdout[cursor:])
        require(heading is not None and heading[1] in E2.LINT_KINDS, "unrecognized native failure heading")
        lint = heading[1]
        failed = re.search(r"^Failed in:\n", stdout[cursor:], re.MULTILINE)
        require(failed is not None and failed.start() < 16384, "native failure description is missing or oversized")
        prefix = stdout[cursor:cursor + failed.end()]
        cursor += failed.end()
        rows, crate = [], None
        while cursor < len(stdout):
            cursor += len(stdout[cursor:]) - len(stdout[cursor:].lstrip("\n"))
            if cursor == len(stdout) or stdout.startswith("---", cursor):
                break
            row = re.match(r"  (field|variant) ([A-Za-z_][A-Za-z0-9_.:]*) in ([^\n]+):([1-9][0-9]*)\n", stdout[cursor:])
            require(row is not None, "unexpected or incomplete native item row")
            rows.append(row[0])
            cursor += row.end()
            marker = re.match(r"[ \t]+lint rule output values:\n[ \t\n]*", stdout[cursor:])
            require(marker is not None, "native item lacks its detailed public path")
            cursor += marker.end()
            value, end = decoder.raw_decode(stdout[cursor:])
            require(isinstance(value, dict), "native detailed finding is not an object")
            cursor += end
            require(cursor < len(stdout) and stdout[cursor] == "\n", "native finding has trailing or truncated JSON")
            cursor += 1
            item_key, member_key = E2.LINT_KINDS[lint]
            finding = {"lint": lint, "path": value.get("path"), "item": value.get(item_key),
                       "member": value.get(member_key)}
            E2.finding_identity(finding)
            kind, separator = ("field", ".") if lint == "constructible_struct_adds_field" else ("variant", ":")
            require(row[1] == kind and row[2] == finding["item"] + separator + finding["member"],
                    "native detailed identity disagrees with its source row")
            require(value.get("span_filename") == row[3] and type(value.get("span_begin_line")) is int
                    and value["span_begin_line"] == int(row[4]) and type(value.get("span_end_line")) is int
                    and value["span_end_line"] >= value["span_begin_line"], "native source span disagrees with its row")
            finding["source"] = source_path(row[3], source_root)
            current_crate = finding["path"][0].replace("_", "-")
            require(crate is None or crate == current_crate, "one native lint section contains multiple crates")
            crate = current_crate
            findings.append(finding)
            require(len(findings) <= E2.MAX_FINDINGS, "native findings exceed their budget")
        require(rows and (crate, lint) not in groups, "missing or duplicated native lint group")
        groups[(crate, lint)] = prefix + "".join(rows)
    identities = [E2.finding_identity({k: v for k, v in item.items() if k != "source"}) for item in findings]
    require(len(set(identities)) == len(identities), "duplicate native public-path finding")
    return sorted(findings, key=lambda item: (item["lint"], item["path"], item["item"], item["member"])), groups


def project_verdict(stderr, groups):
    """Remove validated verbose rows/Cargo progress, preserving the complete verdict."""
    cargo_progress = re.compile(
        r"(?:Updating (?:crates\.io index|git repository .+)|Locking [0-9]+ packages to .+|"
        r"(?:Adding|Updating|Downgrading|Removing|Compiling|Documenting|Fresh|Downloaded) [A-Za-z0-9_-]+ v\S+(?: .*)?|"
        r"Checking [A-Za-z0-9_-]+ v\S+(?: \([^\n]+\))?|Downloading crates \.\.\.|"
        r"Finished `[A-Za-z0-9_-]+` profile \[[^]]+\] target\(s\) in [0-9a-z. ]+|"
        r"Blocking waiting for file lock on .+)")
    output, used, current, in_checks, completed = [], set(), None, False, 0
    for raw_line in stderr.splitlines():
        line = raw_line.strip()
        if not line:
            continue
        require(completed < len(CRATES), "unexpected native output after the final verdict")
        heading = re.fullmatch(r"Checking (apikit(?:-core|-cli)?) v\S+ -> v\S+ \(assume patch change\)", line)
        if heading:
            current, in_checks = heading[1], True
        if re.fullmatch(r"Starting [0-9]+ checks, [0-9]+ unnecessary on [0-9]+ threads", line) or re.fullmatch(
                rf"(?:PASS|FAIL|WARN) {E1.TIME}\s+(?:major|minor|patch)\s+[a-z0-9_]+", line):
            require(in_checks, "verbose lint row appears outside its crate comparison")
            continue
        if cargo_progress.fullmatch(line):
            require(not in_checks, "Cargo build output appears inside a native verdict")
            continue
        output.append(line + "\n")
        if line.startswith("Checked "):
            require(current is not None, "native count appears without a crate")
            for key, group in groups.items():
                if key[0] == current:
                    require(key not in used, "native verdict repeats a detailed failure group")
                    output.append(group)
                    used.add(key)
        if re.fullmatch(rf"Finished {E1.TIME} apikit(?:-core|-cli)?", line):
            in_checks = False
            completed += 1
    require(used == set(groups), "native failure group has no completed crate verdict")
    return "".join(output).encode()


def validate_manifest(manifest):
    require(manifest.get("schema") == SCHEMA and manifest.get("tool") == TOOL_VERSION
            and manifest.get("compiler") == COMPILER_VERSION, "integrated disposition schema/tool/compiler changed")
    require(isinstance(manifest.get("baseline"), str) and E1.SHA.fullmatch(manifest["baseline"]),
            "reviewed baseline must be a full Git commit")
    require(set(manifest.get("crates", {})) == set(CRATES), "disposition must cover all three crates")
    findings = manifest.get("findings")
    require(isinstance(findings, list) and 0 < len(findings) <= E2.MAX_FINDINGS, "missing finite reviewed findings")
    identities = []
    for item in findings:
        require(isinstance(item, dict) and set(item) == {"lint", "path", "item", "member", "source"},
                "invalid reviewed public-path finding")
        source = PurePosixPath(item["source"])
        require(not source.is_absolute() and ".." not in source.parts and source.parts[:1] == ("crates",),
                "invalid reviewed source path")
        identities.append(E2.finding_identity({k: v for k, v in item.items() if k != "source"}))
    require(len(identities) == len(set(identities)), "duplicated reviewed public-path finding")
    sources = manifest.get("source_manifests")
    require(isinstance(sources, list) and len(sources) == 2
            and {item.get("path") for item in sources} == {
                "scripts/security/e1-api-dispositions.json", "scripts/security/e2-api-disposition.json"},
            "the two original source dispositions must remain bound")
    for item in sources:
        require(set(item) == {"path", "sha256", "head"} and E1.SHA.fullmatch(item["head"])
                and re.fullmatch(r"[a-f0-9]{64}", item["sha256"])
                and E1.checksum(ROOT / item["path"]) == item["sha256"], "historical disposition hash changed")


def evaluate(stdout_raw, stderr_raw, native_exit, baseline, source_root, manifest):
    require(type(native_exit) is int and native_exit in (0, 100), "native tool/process failure is not a disposition")
    require(isinstance(baseline, str) and E1.SHA.fullmatch(baseline), "actual baseline must be a full Git commit")
    validate_manifest(manifest)
    stdout, stderr = checked_text(stdout_raw), checked_text(stderr_raw)
    findings, groups = detailed_findings(stdout, source_root)
    # E2 binds every public alias and selected lint; E1 binds full crate versions,
    # verdicts, source paths and duplicate multiplicities. Both see this one run.
    verbose_manifest = {"schema_version": 1, "tool_version": E2.TOOL_VERSION, "crates": list(CRATES),
                        "baseline_sha": manifest["baseline"], "decision": "docs/adr/0035-product-evolution-and-data-flows.md",
                        "native_check_policy": manifest["native_check_policy"],
                        "findings": [{k: v for k, v in item.items() if k != "source"} for item in manifest["findings"]]}
    verbose = E2.evaluate(stdout, stderr, native_exit, baseline, verbose_manifest)
    classic_manifest = dict(manifest, schema="apikit.public-api-disposition.v1")
    classic = E1.disposition(project_verdict(stderr, groups), native_exit, baseline, source_root, classic_manifest)
    if native_exit == 100:
        require(findings == sorted(manifest["findings"], key=lambda item: (item["lint"], item["path"], item["item"], item["member"])),
                "native public path/source differs from the integrated disposition")
    return {"status": classic["status"], "disposition_applied": classic["disposition_applied"],
            "native_exit_code": native_exit, "native_semver_compatible": native_exit == 0,
            "crates": classic["crates"], "checks_per_crate": verbose["checks_per_crate"], "findings": findings}


def native_command(baseline):
    command = ["cargo", "semver-checks", "--baseline-rev", baseline, "--all-features",
               "--release-type", "patch", "--color", "never", "-vv"]
    for crate in CRATES:
        command.extend(["-p", crate])
    return command


def execute_native(command, stdout_path, stderr_path, timeout=1500):
    started, process = time.monotonic(), None
    receipt = {"command": command, "status": None, "failure": None}
    with stdout_path.open("xb") as stdout, stderr_path.open("xb") as stderr:
        try:
            process = subprocess.Popen(command, cwd=ROOT, stdout=stdout, stderr=stderr,
                                       env=dict(os.environ, CARGO_TERM_COLOR="never"), start_new_session=True)
            while process.poll() is None:
                require(time.monotonic() - started < timeout, "native comparison timed out")
                require(max(stdout_path.stat().st_size, stderr_path.stat().st_size) <= MAX_OUTPUT,
                        "native comparison exceeded its output budget")
                time.sleep(0.05)
            require(max(stdout_path.stat().st_size, stderr_path.stat().st_size) <= MAX_OUTPUT,
                    "native comparison exceeded its output budget")
        except (Exception, KeyboardInterrupt) as error:
            receipt["failure"] = type(error).__name__
            if isinstance(error, ValueError):
                receipt["reason"] = str(error)
        finally:
            if process is not None and process.poll() is None:
                try:
                    os.killpg(process.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=5)
            if process is not None:
                receipt["status"] = process.returncode
            receipt["duration_seconds"] = time.monotonic() - started
    return receipt


def capture(*command):
    return subprocess.check_output(command, cwd=ROOT, timeout=30).decode().strip()


def source_receipt():
    status = capture("git", "status", "--porcelain")
    return {"source_head": capture("git", "rev-parse", "HEAD"),
            "source_tree": capture("git", "rev-parse", "HEAD^{tree}"),
            "working_tree_dirty": bool(status),
            "source_status_sha256": hashlib.sha256(status.encode()).hexdigest(),
            "source_diff_sha256": hashlib.sha256(capture("git", "diff", "HEAD", "--binary").encode()).hexdigest()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-rev", required=True)
    parser.add_argument("--evidence-dir", type=Path, required=True)
    args = parser.parse_args()
    package = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
    facade = tomllib.loads((ROOT / "crates/apikit/Cargo.toml").read_text())["package"]["name"]
    if package["version"] != "0.3.0" and facade == "apikit-rs":
        release_gate = load_parser("release_rename_gate", "release_rename_gate.py")
        return release_gate.run(sys.modules[__name__], args.baseline_rev, args.evidence_dir)
    report = {"schema": "apikit.integrated-public-api-gate.v1", "status": "failed", "baseline": args.baseline_rev,
              "native_rerun": False, "native_exit_code": None, "native_semver_compatible": False,
              "disposition_applied": False}
    owns_evidence = False
    try:
        require(os.name == "posix", "native wrapper requires POSIX process ownership")
        require(E1.SHA.fullmatch(args.baseline_rev), "actual baseline must be a full Git commit")
        args.evidence_dir.mkdir(parents=True, exist_ok=False)
        owns_evidence = True
        manifest = json.loads(checked_text(bounded_bytes(MANIFEST)), object_pairs_hook=E1.unique_object)
        validate_manifest(manifest)
        require(capture("git", "rev-parse", "--verify", args.baseline_rev + "^{commit}") == args.baseline_rev,
                "actual baseline did not resolve exactly")
        manifest_paths = ["Cargo.toml", *(f"crates/{crate}/Cargo.toml" for crate in CRATES)]
        E2.reject_lint_overrides([(ROOT / path).read_text() for path in manifest_paths])
        E2.reject_lint_overrides([capture("git", "show", args.baseline_rev + ":" + path) for path in manifest_paths])
        tool, compiler = capture("cargo", "semver-checks", "--version"), capture("rustc", "--version")
        require(tool == TOOL_VERSION and compiler.startswith("rustc " + COMPILER_VERSION + " "),
                "native tool/compiler differs from the pinned versions")
        source = source_receipt()
        report.update(source, command=native_command(args.baseline_rev), tool=tool, compiler=compiler,
                      manifest_sha256=E1.checksum(MANIFEST), compiled_current_head=not source["working_tree_dirty"])
        stdout_path, stderr_path = args.evidence_dir / "native.stdout.log", args.evidence_dir / "native.stderr.log"
        def interrupted(signum, frame):
            raise KeyboardInterrupt()
        previous = signal.signal(signal.SIGTERM, interrupted)
        report["native_rerun"] = True
        try:
            receipt = execute_native(report["command"], stdout_path, stderr_path)
        finally:
            signal.signal(signal.SIGTERM, previous)
        receipt.update(source, compiler=compiler, tool=tool, base=args.baseline_rev,
                       manifest_sha256=report["manifest_sha256"])
        report["native_exit_code"] = receipt["status"]
        (args.evidence_dir / "native-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
        (args.evidence_dir / "native.exit-code").write_text(str(receipt["status"]) + "\n")
        report["evidence_sha256"] = {path.name: E1.checksum(path) for path in (
            stdout_path, stderr_path, args.evidence_dir / "native-receipt.json", args.evidence_dir / "native.exit-code")}
        require(receipt["failure"] is None, "native process failure is not a compatibility verdict")
        require(source_receipt() == source and E1.checksum(MANIFEST) == report["manifest_sha256"],
                "source or disposition changed during the native comparison")
        evaluated = evaluate(bounded_bytes(stdout_path), bounded_bytes(stderr_path), receipt["status"], args.baseline_rev, ROOT, manifest)
        if evaluated["disposition_applied"]:
            package = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
            require(package["publish"] is False and package["version"] == "0.3.0",
                    "the disposition applies only to unchanged unpublished 0.3.0")
        report.update(evaluated)
    except (Exception, KeyboardInterrupt) as error:
        report["error_type"] = type(error).__name__
        if isinstance(error, ValueError):
            report["reason"] = str(error)
    finally:
        if owns_evidence:
            (args.evidence_dir / "gate.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0 if report["status"] != "failed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
