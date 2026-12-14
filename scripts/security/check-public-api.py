#!/usr/bin/env python3
"""Run the strict native comparison; apply only the recorded E1 disposition.

This parses the pinned tool's complete native verdict, not Rust signatures.
Unrecognized or incomplete output remains a failure. Recorded-evidence mode is
local-only and accepts only the exact previously observed log/receipt hashes.
"""
from __future__ import annotations

import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import signal
import subprocess
import sys
import time
import tomllib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
MANIFEST = Path(__file__).with_name("e1-api-dispositions.json")
CRATES = ("apikit", "apikit-cli", "apikit-core")
TOOL_VERSION = "cargo-semver-checks 0.52.0"
COMPILER_VERSION = "1.100.1"
MAX_OUTPUT = 16 * 1024 * 1024
TIME = r"\[\s*[0-9]+\.[0-9]+s\]"
VERSION = r"([0-9]+\.[0-9]+\.[0-9]+(?:[-+][A-Za-z0-9.+-]+)?)"
SHA = re.compile(r"[a-f0-9]{40}")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def checksum(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON object key")
        result[key] = value
    return result


def read_json(path):
    return json.loads(Path(path).read_text(), object_pairs_hook=unique_object)


def native_command(baseline):
    return ["cargo", "semver-checks", "--baseline-rev", baseline, "--all-features", "--release-type", "patch",
            "-p", "apikit-core", "-p", "apikit", "-p", "apikit-cli", "--color", "never"]


def parse_native(raw, baseline, source_root):
    require(isinstance(raw, bytes) and 0 < len(raw) <= MAX_OUTPUT, "native output is empty or exceeds its budget")
    text = raw.decode("utf-8")
    require(text.endswith("\n") and "\x1b" not in text and "\x00" not in text and "\r" not in text,
            "native output is truncated or contains unsupported controls")
    lines = [line.strip() for line in text.splitlines() if line.strip()]
    require(not any(re.match(r"(?i)(?:error|warning)(?:\[[^]]+\])?:", line) for line in lines),
            "native tool/build error or warning is not a disposition")
    cursor = 0

    def take(pattern):
        nonlocal cursor
        require(cursor < len(lines), "native output is incomplete")
        value = re.fullmatch(pattern, lines[cursor])
        require(value is not None, "native output has an unexpected or malformed record")
        cursor += 1
        return value

    if lines and lines[0].startswith("Cloning "):
        require(take(r"Cloning ([a-f0-9]{40})")[1] == baseline, "native cloned baseline differs from the actual base")
    result = {}
    root = PurePosixPath(str(source_root))
    for crate in CRATES:
        escaped = re.escape(crate)
        versions = {}
        for side in ("current", "baseline"):
            versions[side] = take(rf"Building {escaped} v{VERSION} \({side}\)")[1]
            take(rf"Built {TIME} \({side}\)")
            require(take(rf"Parsing {escaped} v{VERSION} \({side}\)")[1] == versions[side],
                    "native build/parse versions differ")
            take(rf"Parsed {TIME} \({side}\)")
        checked_versions = take(rf"Checking {escaped} v{VERSION} -> v{VERSION} \(assume patch change\)")
        require(checked_versions[1] == versions["baseline"] and checked_versions[2] == versions["current"],
                "native comparison did not use the recorded versions")
        observed = take(rf"Checked {TIME} ([0-9]+) checks: (.+)")
        counts = {"checks": int(observed[1]), "pass": 0, "fail": 0, "warn": 0, "skip": 0}
        seen = set()
        for field in observed[2].split(", "):
            part = re.fullmatch(r"([0-9]+) (pass|fail|warn|skip)", field)
            require(part is not None and part[2] not in seen, "native check counts are malformed")
            seen.add(part[2])
            counts[part[2]] = int(part[1])
        require({"pass", "skip"} <= seen and counts["checks"] > 0
                and counts["pass"] + counts["fail"] + counts["warn"] == counts["checks"]
                and counts["warn"] == 0, "native check counts are incomplete, empty or contain warnings")
        failures = {}
        while cursor < len(lines) and lines[cursor].startswith("--- failure "):
            lint = take(r"--- failure ([a-z0-9_]+): .+ ---")[1]
            require(lint not in failures, "native lint group is duplicated")
            take("Description:")
            description = 0
            while cursor < len(lines) and not lines[cursor].startswith("ref:"):
                require(description < 32 and len(lines[cursor]) <= 4096
                        and not lines[cursor].startswith(("---", "Failed in:", "Summary", "Finished", "impl:")),
                        "native lint description is malformed")
                cursor += 1
                description += 1
            require(description > 0, "native lint description is missing")
            take(r"ref: https://\S+")
            take(r"impl: https://github\.com/obi1kenobi/cargo-semver-checks/tree/v0\.52\.0/src/lints/" + re.escape(lint) + r"\.ron")
            take("Failed in:")
            items = []
            while cursor < len(lines) and lines[cursor].startswith(("field ", "variant ")):
                item = take(r"((?:field|variant) [A-Za-z_][A-Za-z0-9_.:]*) in (.+):([1-9][0-9]*)")
                source = PurePosixPath(item[2])
                require(source.is_absolute() and ".." not in source.parts and source.is_relative_to(root),
                        "native item has an unexpected source root/path")
                items.append({"item": item[1], "source": source.relative_to(root).as_posix()})
            require(items, "native failure group has no complete items")
            failures[lint] = items
        require(len(failures) == counts["fail"], "native failed-lint count and groups disagree")
        if failures:
            summary = take(r"Summary semver requires new (major|minor) version: ([0-9]+) major and ([0-9]+) minor checks failed")
            major, minor = int(summary[2]), int(summary[3])
            require(major + minor == counts["fail"] and ((major > 0) == (summary[1] == "major")),
                    "native failure summary and check counts disagree")
            verdict = {"required_bump": summary[1], "major": major, "minor": minor}
        else:
            take("Summary no semver update required")
            verdict = {"required_bump": None, "major": 0, "minor": 0}
        take(rf"Finished {TIME} {escaped}")
        result[crate] = {"versions": versions, "counts": counts, "verdict": verdict, "failures": failures}
    require(cursor == len(lines), "native output contains unexpected records after the final verdict")
    return result


def disposition(raw, returncode, baseline, source_root, manifest):
    require(SHA.fullmatch(baseline) is not None, "the actual baseline must be a full Git commit")
    require(type(returncode) is int, "native exit code is missing or malformed")
    require(manifest.get("schema") == "apikit.public-api-disposition.v1"
            and manifest.get("tool") == TOOL_VERSION and manifest.get("compiler") == COMPILER_VERSION,
            "disposition schema/tool/compiler is not the pinned reviewed protocol")
    observed = parse_native(raw, baseline, source_root)
    if returncode == 0:
        require(all(not crate["failures"] for crate in observed.values()), "native success exit conflicts with failed checks")
        return {"status": "native_compatible", "disposition_applied": False, "crates": observed}
    require(returncode == 100, "native tool failure/exit is not a reviewed compatibility result")
    require(baseline == manifest["baseline"], "actual base differs from the reviewed disposition")
    require(set(manifest["crates"]) == set(CRATES), "disposition must cover the exact compared crate set")
    for name, crate in observed.items():
        expected = manifest["crates"][name]
        for key in ("versions", "counts", "verdict"):
            require(crate[key] == expected[key], "native crate counts, versions or verdict differ from the disposition")
        require(set(crate["failures"]) == set(expected["failures"]), "unexpected or missing native lint")
        for lint, items in crate["failures"].items():
            actual = Counter((item["item"], item["source"]) for item in items)
            approved = Counter()
            for item in expected["failures"][lint]:
                require(set(item) == {"item", "source", "occurrences"} and type(item["occurrences"]) is int
                        and item["occurrences"] > 0, "invalid explicit disposition item")
                key = (item["item"], item["source"])
                require(key not in approved, "duplicate disposition item")
                approved[key] = item["occurrences"]
            require(actual == approved, "native item/path/multiplicity differs from the explicit disposition")
    require(any(crate["failures"] for crate in observed.values()), "native failure exit has no compatibility findings")
    return {"status": "accepted_intentional_unpublished_change", "disposition_applied": True, "crates": observed}


def verify_recorded(raw_path, receipt_path, baseline, manifest):
    require(not os.environ.get("GITHUB_ACTIONS") and not os.environ.get("CI"), "validate-only is forbidden in CI")
    recorded = manifest["observed_evidence"]
    require(checksum(raw_path) == recorded["raw_sha256"] and checksum(receipt_path) == recorded["receipt_sha256"],
            "validate-only accepts only the exact recorded native evidence pair")
    receipt = read_json(receipt_path)
    command = receipt["command"]
    require(isinstance(command, list) and command and Path(command[0]).name == "cargo-semver-checks"
            and command[1:] == native_command(baseline)[1:], "recorded native command differs from the strict comparison")
    require(receipt.get("base") == baseline and receipt.get("status") == 100
            and receipt.get("compiler", "").startswith("rustc " + COMPILER_VERSION + " "),
            "recorded base/compiler/exit differs from the native evidence")
    raw = Path(raw_path).read_bytes()
    return raw, receipt, recorded["source_root"]


def execute_native(command, raw_path, timeout=1500):
    started = time.monotonic()
    process = None
    receipt = {"command": command, "status": None, "failure": None}
    with raw_path.open("xb") as output:
        try:
            process = subprocess.Popen(command, cwd=ROOT, stdout=output, stderr=subprocess.STDOUT,
                                       env=dict(os.environ, CARGO_TERM_COLOR="never"), start_new_session=True)
            while process.poll() is None:
                require(time.monotonic() - started < timeout, "native comparison timed out")
                require(raw_path.stat().st_size <= MAX_OUTPUT, "native comparison exceeded its output budget")
                time.sleep(0.05)
            require(raw_path.stat().st_size <= MAX_OUTPUT, "native comparison exceeded its output budget")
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-rev", required=True)
    parser.add_argument("--evidence-dir", type=Path, required=True)
    parser.add_argument("--validate-only", action="store_true")
    parser.add_argument("--raw-log", type=Path)
    parser.add_argument("--receipt", type=Path)
    args = parser.parse_args()
    result = {"schema": "apikit.public-api-gate.v1", "status": "failed", "baseline": args.baseline_rev,
              "mode": "validate_recorded_native_evidence" if args.validate_only else "native_comparison",
              "native_rerun": not args.validate_only, "native_exit_code": None, "disposition_applied": False}
    owns_evidence = False
    try:
        require(SHA.fullmatch(args.baseline_rev) is not None, "the actual baseline must be a full Git commit")
        require(args.validate_only == (args.raw_log is not None and args.receipt is not None)
                and (args.validate_only or args.raw_log is None and args.receipt is None), "invalid recorded-evidence arguments")
        require(not args.validate_only or not os.environ.get("GITHUB_ACTIONS") and not os.environ.get("CI"),
                "validate-only is forbidden in CI")
        args.evidence_dir.mkdir(parents=True, exist_ok=False)
        owns_evidence = True
        manifest = read_json(MANIFEST)
        result["manifest_sha256"] = checksum(MANIFEST)
        result["change_record"] = manifest["change_record"]
        raw_path = args.evidence_dir / "native.log"
        if args.validate_only:
            raw, receipt, source_root = verify_recorded(args.raw_log, args.receipt, args.baseline_rev, manifest)
            shutil.copyfile(args.raw_log, raw_path)
            shutil.copyfile(args.receipt, args.evidence_dir / "native-receipt.json")
            returncode = receipt["status"]
            result["compiled_current_head"] = False
        else:
            require(os.name == "posix", "native wrapper requires POSIX process ownership")
            subprocess.run(["git", "cat-file", "-e", args.baseline_rev + "^{commit}"], cwd=ROOT, check=True, timeout=30)
            source_head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, timeout=30).decode().strip()
            working_tree_dirty = bool(subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT, timeout=30).strip())
            tool = subprocess.check_output(["cargo", "semver-checks", "--version"], cwd=ROOT, timeout=30).decode().strip()
            compiler = subprocess.check_output(["rustc", "--version"], cwd=ROOT, timeout=30).decode().strip()
            require(tool == TOOL_VERSION and compiler.startswith("rustc " + COMPILER_VERSION + " "),
                    "native tool/compiler differs from the pinned versions")
            command = native_command(args.baseline_rev)
            result.update(command=command, tool=tool, compiler=compiler, source_head=source_head,
                          working_tree_dirty=working_tree_dirty)
            print("Running strict native public API comparison against " + args.baseline_rev, flush=True)
            def interrupted(signum, frame):
                raise KeyboardInterrupt()
            previous = signal.signal(signal.SIGTERM, interrupted)
            try:
                receipt = execute_native(command, raw_path)
            finally:
                signal.signal(signal.SIGTERM, previous)
            receipt.update(compiler=compiler, tool=tool, base=args.baseline_rev, source_head=source_head,
                           working_tree_dirty=working_tree_dirty)
            (args.evidence_dir / "native-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
            returncode = receipt["status"]
            result["native_exit_code"] = returncode
            result["raw_sha256"] = checksum(raw_path)
            require(receipt["failure"] is None, "native process failure is not a compatibility verdict")
            raw = raw_path.read_bytes()
            source_root = ROOT
        result["native_exit_code"] = returncode
        result["raw_sha256"] = checksum(raw_path)
        evaluated = disposition(raw, returncode, args.baseline_rev, source_root, manifest)
        if evaluated["disposition_applied"]:
            package = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]
            require(package["publish"] is False and package["version"] == "0.3.0", "E1 disposition applies only to the unchanged unpublished version")
        result.update(evaluated)
    except (Exception, KeyboardInterrupt) as error:
        result["error_type"] = type(error).__name__
        if isinstance(error, ValueError):
            result["reason"] = str(error)
    finally:
        if owns_evidence:
            output = args.evidence_dir / "gate.json"
            if not output.exists():
                output.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0 if result["status"] != "failed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
