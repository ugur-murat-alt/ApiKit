#!/usr/bin/env python3
"""Check generated descriptors with pinned native Buf and exercise its real gate."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile


BUF_VERSION = "1.76.0"
# Official bufbuild/buf v1.76.0 release, Linux x86_64 asset. CI tool only.
BUF_SHA256 = "a5207dc47826c273d84ce310b803e802c44d5de7d00e999ab3f240905696a0b8"
CONFIG = '{"version":"v2","breaking":{"use":["FILE"]}}'
FIXTURE = '''syntax = "proto3";
package apikit.compatibility.v1;
service Probe { rpc Read(ReadRequest) returns (ReadReply); }
message ReadRequest { string id = 1; }
message ReadReply { string value = 1; }
'''


def run(buf: Path, *arguments: str, cwd: Path | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(buf), *arguments, "--timeout", "20s"],
        capture_output=True, text=True, timeout=30, check=False, cwd=cwd,
    )


def require_success(result: subprocess.CompletedProcess) -> str:
    if result.returncode != 0:
        raise ValueError(f"native Buf failed ({result.returncode}): {result.stderr or result.stdout}")
    return result.stdout.strip()


def descriptor(buf: Path, path: Path) -> dict:
    data = path.read_bytes()
    if not data or len(data) > 16 * 1024 * 1024:
        raise ValueError("descriptor must be nonempty and at most 16 MiB")
    files = require_success(run(buf, "ls-files", f"{path}#format=binpb")).splitlines()
    if not files:
        raise ValueError("descriptor contains no protobuf files")
    return {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data), "files": files}


def breaking(buf: Path, current: Path, baseline: Path) -> dict:
    result = run(buf, "breaking", f"{current}#format=binpb", "--against",
                 f"{baseline}#format=binpb", "--config", CONFIG, "--error-format", "json")
    # Buf's native incompatibility code is 100. An arbitrary tool/input error
    # must never masquerade as a successfully exercised negative fixture.
    if result.returncode not in {0, 100}:
        raise ValueError(f"native Buf breaking failed ({result.returncode}): {result.stderr or result.stdout}")
    findings = [json.loads(line) for line in result.stdout.splitlines() if line.strip()]
    if (result.returncode == 100) != bool(findings):
        raise ValueError("native Buf outcome and findings disagree")
    return {"exit_code": result.returncode, "compatible": result.returncode == 0, "findings": findings}


def fixtures(buf: Path) -> list[dict]:
    cases = [
        ("unchanged", FIXTURE, None),
        ("additive_field", FIXTURE.replace("string value = 1;", "string value = 1; string label = 2;"), None),
        ("renumbered_field", FIXTURE.replace("string value = 1;", "string value = 2;"), "FIELD_NO_DELETE"),
        ("changed_rpc_stream", FIXTURE.replace("returns (ReadReply)", "returns (stream ReadReply)"), "RPC_SAME_SERVER_STREAMING"),
    ]
    evidence = []
    with tempfile.TemporaryDirectory(prefix="apikit-protobuf-gate-") as temporary:
        root = Path(temporary)
        for name, source, expected_rule in [("baseline", FIXTURE, None), *cases]:
            folder = root / name
            folder.mkdir()
            (folder / "probe.proto").write_text(source, encoding="utf-8")
            output = root / f"{name}.binpb"
            require_success(run(buf, "build", ".", "--config", CONFIG, "--as-file-descriptor-set",
                                "--output", str(output), cwd=folder))
            if name == "baseline":
                continue
            result = breaking(buf, output, root / "baseline.binpb")
            expected_code = 100 if expected_rule else 0
            passed = result["exit_code"] == expected_code and (
                not expected_rule or any(item.get("type") == expected_rule for item in result["findings"])
            )
            evidence.append({"name": name, "expected_exit_code": expected_code, "expected_rule": expected_rule,
                             "passed": passed, **result})
        # Reject empty input and exercise native descriptor parsing as well.
        for name, data in (("empty", b""), ("malformed", b"incomplete fixture")):
            invalid = root / f"{name}.binpb"
            invalid.write_bytes(data)
            try:
                descriptor(buf, invalid)
            except ValueError:
                evidence.append({"name": f"{name}_descriptor_rejected", "passed": True})
            else:
                evidence.append({"name": f"{name}_descriptor_rejected", "passed": False})
    return evidence


def source_equivalence(buf: Path, source: Path, generated: Path) -> dict:
    # The bootstrap baseline is compiled from the complete exact-base proto
    # directory. Check that the same native path describes the current generated
    # registry contract in both directions, rather than assuming equivalent scope.
    with tempfile.TemporaryDirectory(prefix="apikit-protobuf-source-") as temporary:
        output = Path(temporary) / "source.binpb"
        require_success(run(buf, "build", ".", "--config", CONFIG,
                            "--as-file-descriptor-set", "--output", str(output), cwd=source))
        return {"source": descriptor(buf, output),
                "generated_against_source": breaking(buf, generated, output),
                "source_against_generated": breaking(buf, output, generated)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--buf", type=Path, required=True)
    parser.add_argument("--current", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--current-source", type=Path, required=True)
    parser.add_argument("--baseline-kind", choices=["committed-descriptor", "exact-base-proto-source"], required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--base-revision", required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    report = {"schema_version": 1, "status": "failed", "revision": args.revision,
              "base_revision": args.base_revision, "baseline_kind": args.baseline_kind, "rules": ["FILE"],
              "tool": {"name": "buf", "version": BUF_VERSION, "sha256": BUF_SHA256}}
    try:
        for revision in (args.revision, args.base_revision):
            if not re.fullmatch(r"[0-9a-f]{40}", revision):
                raise ValueError("current and base revisions must be full commit SHAs")
        root = Path(__file__).resolve().parents[2]
        head = subprocess.run(["git", "-C", str(root), "rev-parse", "HEAD"], capture_output=True,
                              text=True, timeout=30, check=True).stdout.strip()
        if head != args.revision:
            raise ValueError("candidate revision must equal the actual checked-out HEAD")
        subprocess.run(["git", "-C", str(root), "cat-file", "-e", f"{args.base_revision}^{{commit}}"],
                       capture_output=True, timeout=30, check=True)
        dirty = subprocess.run(["git", "-C", str(root), "status", "--porcelain=v1", "--untracked-files=all"],
                               capture_output=True, timeout=30, check=True).stdout
        report["candidate_source_state"] = "working-tree" if dirty else "clean-commit"
        buf = args.buf.resolve(strict=True)
        if hashlib.sha256(buf.read_bytes()).hexdigest() != BUF_SHA256:
            raise ValueError("Buf executable does not match the pinned official Linux x86_64 SHA-256")
        if require_success(run(buf, "--version")) != BUF_VERSION:
            raise ValueError("Buf version does not match the pinned version")
        current = args.current.resolve(strict=True)
        baseline = args.baseline.resolve(strict=True)
        # Keep hashes even if native parsing rejects a descriptor.
        for name, path in (("current", current), ("baseline", baseline)):
            data = path.read_bytes()
            report[name] = {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)}
        report["current"].update(descriptor(buf, current))
        report["baseline"].update(descriptor(buf, baseline))
        report["comparison"] = breaking(buf, current, baseline)
        report["source_equivalence"] = source_equivalence(buf, args.current_source.resolve(strict=True), current)
        report["fixtures"] = fixtures(buf)
        equivalent = all(report["source_equivalence"][direction]["compatible"]
                         for direction in ("generated_against_source", "source_against_generated"))
        if report["comparison"]["compatible"] and equivalent and all(case["passed"] for case in report["fixtures"]):
            report["status"] = "passed"
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        report["error"] = str(error)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(report, sort_keys=True))
    return 0 if report["status"] == "passed" else 1


if __name__ == "__main__":
    sys.exit(main())
