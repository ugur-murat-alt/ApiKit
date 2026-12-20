#!/usr/bin/env python3
"""Exact-base release rename comparison; never a compatibility claim for old names."""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import tomllib

BASE = "aeeff65027d4d392e0458f4ae693c9e8b3483a05"
PATCH_SHA256 = "5d4f07dd544e28635adbd931db5a0f3fd1491f7bade58b3371970e6d27e04ff7"
MAPPING = {
    "apikit-core": ("apikit-rs-core", "apikit_rs_core", "crates/apikit-core"),
    "apikit": ("apikit-rs", "apikit_rs", "crates/apikit"),
    "apikit-cli": ("apikit-rs-cli", "apikit_rs_cli", "crates/apikit-cli"),
    "apikit-macros": ("apikit-rs-macros", "apikit_rs_macros", "crates/apikit-macros"),
}
PATCH_FILES = ("Cargo.toml", "crates/apikit-core/Cargo.toml", "crates/apikit-macros/Cargo.toml",
               "crates/apikit/Cargo.toml", "crates/apikit-cli/Cargo.toml", "examples/renamed-macros/Cargo.toml")


def checksum(data):
    return hashlib.sha256(data).hexdigest()


def validate_patch(raw, baseline, mapping):
    if baseline != BASE or mapping != MAPPING or checksum(raw) != PATCH_SHA256:
        raise ValueError("release rename requires the exact reviewed base, mapping and patch")
    headers = re.findall(rb"^diff --git a/(\S+) b/(\S+)$", raw, re.MULTILINE)
    if len(headers) != len(PATCH_FILES) or {a.decode() for a, b in headers if a == b} != set(PATCH_FILES):
        raise ValueError("release patch contains unexpected files")


def command(baseline, root=None):
    result = ["cargo", "semver-checks", "--baseline-root" if root else "--baseline-rev",
              str(root) if root else baseline, "--all-features", "--release-type", "patch", "--color", "never", "-vv"]
    for old in ("apikit-core", "apikit", "apikit-cli"):
        result.extend(["-p", MAPPING[old][0]])
    return result


def normalize(text):
    # The raw native streams are retained unchanged. Translate only the parser's
    # package-name projection; the source directory and Rust target stay distinct.
    for old, (new, _, _) in sorted(MAPPING.items(), key=lambda item: -len(item[1][0])):
        text = re.sub(r"(?<![A-Za-z0-9_-])" + re.escape(new) + r"(?![A-Za-z0-9_-])", old, text)
    return text


def evaluate(gate, stdout, stderr, status, baseline, manifest, mapped):
    gate.require(type(status) is int and status == 0, "renamed-package comparison requires native exit 0")
    gate.require(not gate.checked_text(stdout).strip(), "native success has unexpected findings")
    projected = normalize(gate.checked_text(stderr))
    counts = gate.E2.completed_comparison(projected)
    policy = manifest["native_check_policy"]
    for count in counts:
        gate.require({key: count[key] for key in policy} == policy and count["failed"] == 0,
                     "native selected rule identity or result changed")
    classic = gate.E1.parse_native(gate.project_verdict(projected, {}), baseline, gate.ROOT)
    if mapped:
        for result in classic.values():
            gate.require(result["versions"] == {"baseline": "0.3.0", "current": "1.0.0-beta"},
                         "release rename has an unexpected version transition")
    return {"status": "native_compatible_name_mapped" if mapped else "native_compatible",
            "native_exit_code": 0, "native_semver_compatible": True, "disposition_applied": False,
            "comparison_scope": "name-mapped signatures; not compatibility of old package names" if mapped else "actual base signatures",
            "crates": {MAPPING[name][0]: result for name, result in classic.items()},
            "checks_per_crate": [dict(item, crate=MAPPING[item["crate"]][0]) for item in counts]}


def run(gate, baseline, evidence):
    report = {"schema": "apikit.release-rename-public-api-gate.v1", "status": "failed",
              "baseline": baseline, "native_rerun": False, "native_exit_code": None,
              "native_semver_compatible": False, "disposition_applied": False}
    owns = False
    try:
        gate.require(os.name == "posix" and gate.E1.SHA.fullmatch(baseline), "invalid POSIX baseline")
        evidence.mkdir(parents=True, exist_ok=False)
        owns = True
        manifest = gate.E1.read_json(gate.MANIFEST)
        gate.validate_manifest(manifest)
        gate.require(gate.capture("git", "rev-parse", "--verify", baseline + "^{commit}") == baseline,
                     "actual baseline did not resolve exactly")
        base_root = tomllib.loads(gate.capture("git", "show", baseline + ":Cargo.toml"))
        base_facade = tomllib.loads(gate.capture("git", "show", baseline + ":crates/apikit/Cargo.toml"))["package"]["name"]
        mapped = base_facade == "apikit"
        gate.require(base_facade in ("apikit", "apikit-rs"), "unexpected base package identity")
        patch = Path(__file__).with_name("release-rename.patch").read_bytes()
        if mapped:
            validate_patch(patch, baseline, MAPPING)
            gate.require(base_root["workspace"]["package"]["version"] == "0.3.0", "unexpected base version")
        current = tomllib.loads((gate.ROOT / "Cargo.toml").read_text())
        if mapped:
            gate.require(current["workspace"]["package"]["version"] == "1.0.0-beta", "unexpected candidate version")
        for old, (new, target, directory) in MAPPING.items():
            package = tomllib.loads((gate.ROOT / directory / "Cargo.toml").read_text())
            gate.require(package["package"]["name"] == new and package.get("lib", {}).get("name", new.replace("-", "_")) == target,
                         "candidate package or target mapping differs")
        paths = ["Cargo.toml", *(f"{item[2]}/Cargo.toml" for item in MAPPING.values())]
        gate.E2.reject_lint_overrides([(gate.ROOT / path).read_text() for path in paths])
        gate.E2.reject_lint_overrides([gate.capture("git", "show", baseline + ":" + path) for path in paths])
        tool, compiler = gate.capture("cargo", "semver-checks", "--version"), gate.capture("rustc", "--version")
        gate.require(tool == gate.TOOL_VERSION and compiler.startswith("rustc " + gate.COMPILER_VERSION + " "),
                     "native tool/compiler differs from the pinned versions")
        source = gate.source_receipt()
        report.update(source, tool=tool, compiler=compiler, compiled_current_head=not source["working_tree_dirty"],
                      manifest_sha256=gate.E1.checksum(gate.MANIFEST), mapping=MAPPING)
        with tempfile.TemporaryDirectory(prefix="apikit-release-base-") as temporary:
            root = Path(temporary) / "base"
            if mapped:
                root.mkdir()
                archive = Path(temporary) / "base.tar"
                subprocess.run(["git", "archive", "--format=tar", "--output", str(archive), baseline],
                               cwd=gate.ROOT, check=True, timeout=60)
                with tarfile.open(archive) as tar:
                    tar.extractall(root, filter="data")
                before = {path: checksum((root / path).read_bytes()) for path in PATCH_FILES}
                patch_path = evidence / "release-rename.patch"
                patch_path.write_bytes(patch)
                subprocess.run(["git", "apply", "--check", str(patch_path.resolve())], cwd=root, check=True, timeout=30)
                subprocess.run(["git", "apply", str(patch_path.resolve())], cwd=root, check=True, timeout=30)
                after = {path: checksum((root / path).read_bytes()) for path in PATCH_FILES}
                report.update(patch_sha256=checksum(patch), baseline_file_sha256=before, mapped_file_sha256=after)
            report["command"] = command(baseline, root if mapped else None)
            stdout, stderr = evidence / "native.stdout.log", evidence / "native.stderr.log"
            report["native_rerun"] = True
            receipt = gate.execute_native(report["command"], stdout, stderr)
            report["native_exit_code"] = receipt["status"]
            receipt.update(source, compiler=compiler, tool=tool, base=baseline)
            (evidence / "native-receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
            (evidence / "native.exit-code").write_text(str(receipt["status"]) + "\n")
            names = ["native.stdout.log", "native.stderr.log", "native-receipt.json", "native.exit-code"]
            if mapped:
                names.append("release-rename.patch")
            report["evidence_sha256"] = {name: gate.E1.checksum(evidence / name) for name in names}
            gate.require(receipt["failure"] is None, "native process failure is not a compatibility verdict")
            gate.require(gate.source_receipt() == source and gate.E1.checksum(gate.MANIFEST) == report["manifest_sha256"],
                         "source or disposition changed during comparison")
            report.update(evaluate(gate, gate.bounded_bytes(stdout), gate.bounded_bytes(stderr), receipt["status"], baseline, manifest, mapped))
    except (Exception, KeyboardInterrupt) as error:
        report["error_type"] = type(error).__name__
        report["reason"] = str(error)
    finally:
        if owns:
            (evidence / "gate.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0 if report["status"] != "failed" else 1
