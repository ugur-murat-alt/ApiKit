#!/usr/bin/env python3
"""Prove cfg-disabled module files cannot affect one no-feature executable.

An isolated local source copy is built before and after adding compile_error!
sentinels to feature-gated facade module files. Both no-feature builds must
succeed with identical executable bytes. An all-feature positive control must
fail with every sentinel; unrelated build failure never counts as a pass.
The user's source tree is read only. No feature, threshold or product gate changes.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time

import build
from run_module_probes import stop_process


PARENTS = ("crates/apikit/src/lib.rs", "crates/apikit/src/auth/mod.rs",
           "crates/apikit/src/integrations/mod.rs", "crates/apikit/src/outbox/mod.rs",
           "crates/apikit/src/object_storage/mod.rs", "crates/apikit/src/realtime/mod.rs")
GUARDED_MODULE = re.compile(r'#\[cfg\(([^\]]+)\)\]\s*(?:pub\s+)?mod\s+(\w+)\s*;', re.S)
SENTINEL_PREFIX = "APIKIT_DISABLED_MODULE_SENTINEL_"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def selected_modules(source):
    """Select explicit positive feature guards; not test/not/platform cfgs."""
    modules = {}
    for relative in PARENTS:
        parent = source / relative
        for match in GUARDED_MODULE.finditer(parent.read_text()):
            condition, name = match.groups()
            features = re.findall(r'feature\s*=\s*"([a-z0-9-]+)"', condition)
            remainder = re.sub(r'feature\s*=\s*"[a-z0-9-]+"', "", condition)
            remainder = re.sub(r'\b(?:any|all)\b|[\s(),]', "", remainder)
            if not features or remainder:
                continue
            base = parent.parent
            candidates = [base / f"{name}.rs", base / name / "mod.rs"]
            found = [path for path in candidates if path.is_file()]
            if len(found) != 1:
                raise ValueError(f"gated module path is missing or ambiguous: {relative}: {name}")
            path = found[0]
            file = path.relative_to(source).as_posix()
            if file in modules:
                raise ValueError("duplicate selected module declaration")
            modules[file] = {"file": file, "parent": relative, "guard": match.group(0),
                "features": features, "source_sha256": digest(path), "parent_sha256": digest(parent),
                "sentinel": SENTINEL_PREFIX + hashlib.sha256(file.encode()).hexdigest()[:16]}
    if not modules:
        raise ValueError("no explicit positive feature-gated module files were found")
    return [modules[name] for name in sorted(modules)]


def tracked_source_files(source):
    names = subprocess.check_output(["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
                                    cwd=source).decode().split("\0")
    selected = set()
    for name in names:
        if (name in ("Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml")
                or name.startswith(("crates/", "benchmarks/", "examples/", ".cargo/"))):
            path = source / name
            if path.is_file():
                if path.is_symlink() or not path.resolve().is_relative_to(source):
                    raise ValueError("source snapshots do not follow symlinks outside owned inputs")
                selected.add(name)
    return selected


def isolated_source(source, destination):
    """Clone committed metadata locally, then overlay exactly the current inputs."""
    before = build.product_provenance(source / "benchmarks")
    revision = build.capture(["git", "rev-parse", "HEAD"], cwd=source)
    subprocess.run(["git", "clone", "--quiet", "--no-hardlinks", "--no-checkout", "--", str(source), str(destination)],
                   check=True, timeout=120)
    subprocess.run(["git", "checkout", "--quiet", "--detach", revision], cwd=destination, check=True, timeout=120)
    wanted = tracked_source_files(source)
    for name in tracked_source_files(destination) - wanted:
        (destination / name).unlink()
    for name in wanted:
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source / name, target)
    if build.product_provenance(source / "benchmarks")["product_source_sha256"] != before["product_source_sha256"]:
        raise ValueError("source changed while creating the isolated control; preserve this failed attempt")
    if build.product_provenance(destination / "benchmarks")["product_source_sha256"] != before["product_source_sha256"]:
        raise ValueError("isolated product-source snapshot differs from the requested source")
    return {"revision": revision, **before}


def save_report(out, report):
    temporary = out / "disabled-modules.json.tmp"
    temporary.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    temporary.replace(out / "disabled-modules.json")


def execute(command, cwd, environment, log, deadline):
    began = time.monotonic()
    with log.open("x") as output:
        process = subprocess.Popen(command, cwd=cwd, env=environment, stdout=output,
                                   stderr=subprocess.STDOUT, start_new_session=True)
        try:
            returncode = process.wait(timeout=deadline)
        finally:
            stop_process(process)
    return {"command": command, "returncode": returncode,
            "elapsed_seconds": time.monotonic() - began, "log_sha256": digest(log), "log": str(log)}


def validate_positive_control(result, log_text, modules):
    missing = [module["sentinel"] for module in modules if module["sentinel"] not in log_text]
    if result["returncode"] == 0 or missing:
        raise ValueError("positive control must fail with every declared compile-error sentinel; missing " + ", ".join(missing))
    # The exact sentinel has to appear as a compiler error, not just be echoed
    # by a shell command, path, source listing or an unrelated compiler failure.
    missing_errors = [module["sentinel"] for module in modules
                      if f"error: {module['sentinel']}" not in log_text]
    if missing_errors:
        raise ValueError("positive control lacks attributable compiler errors: " + ", ".join(missing_errors))
    return {"status": "expected_failure", "every_sentinel_observed": True, "sentinels": len(modules)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True, help="read-only APIKit repository source")
    parser.add_argument("--out", type=Path, required=True, help="new/empty owned output outside source")
    parser.add_argument("--build-timeout", type=int, default=1200)
    args = parser.parse_args()
    source, out = args.source.resolve(), args.out.resolve()
    if out.is_relative_to(source) or source.is_relative_to(out):
        parser.error("control output and read-only source must be disjoint")
    if not 60 <= args.build_timeout <= 3600:
        parser.error("build timeout must be between 60 and 3600 seconds")
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output must be empty; previous control evidence is never overwritten")
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt("disabled-module control interrupted; logs and isolated source retained")
    signal.signal(signal.SIGTERM, interrupted)
    report = {"schema_version": 1, "measurement_contract": "apikit-disabled-module-sentinel-v1",
        "control_complete": False, "source": str(source), "attempts": [], "modules": [],
        "source_read_only": True, "identical_executable_bytes": None,
        "runner_sha256": digest(Path(__file__)),
        "limitations": ["Scope is the enumerated positive-feature-gated module files, not every conditional item in shared modules.",
            "Identical executable bytes prove these disabled source files do not alter this built program's runtime; they do not prove literal zero allocator/OS work.",
            "The positive all-feature build intentionally fails; it supplies compiler reachability evidence, not active-feature functional acceptance.",
            "Enabled-unused features and active modules require separate runtime observations.",
            "No measured performance threshold, Cargo feature selection in production or source repository file is changed."]}
    save_report(out, report)
    try:
        isolated = out / "source"
        report["source_provenance"] = isolated_source(source, isolated)
        report["modules"] = selected_modules(isolated)
        environment = dict(os.environ)
        # Scope both Cargo layouts to this absolute isolated source. Cache
        # directory changes are not compiler/optimization changes.
        environment["CARGO_TARGET_DIR"] = str(out / "target")
        environment["CARGO_BUILD_BUILD_DIR"] = str(out / "build")
        environment["CARGO_TERM_COLOR"] = "never"
        builder = Path(__file__).with_name("build.py").resolve()
        for name in ("before", "disabled-poisoned"):
            if name == "disabled-poisoned":
                for module in report["modules"]:
                    path = isolated / module["file"]
                    path.write_bytes(path.read_bytes() + f'\ncompile_error!("{module["sentinel"]}");\n'.encode())
                    module["poisoned_sha256"] = digest(path)
            command = [sys.executable, str(builder), "--workspace", str(isolated / "benchmarks"),
                       "--out", str(out / name)]
            attempt = {"name": name, "status": "running", "command": command}
            report["attempts"].append(attempt)
            save_report(out, report)
            result = execute(command, isolated, environment, out / f"{name}.log", args.build_timeout)
            attempt.update(result)
            attempt["status"] = "passed" if result["returncode"] == 0 else "failed"
            save_report(out, report)
            if result["returncode"] != 0:
                raise RuntimeError(f"{name} no-feature build failed; see retained log")
        before, after = out / "before/server", out / "disabled-poisoned/server"
        report["binary_hashes"] = {"before": digest(before), "disabled_poisoned": digest(after)}
        report["identical_executable_bytes"] = before.read_bytes() == after.read_bytes()
        if not report["identical_executable_bytes"]:
            raise ValueError("no-feature executable changed after source poisoning; equivalence is unverified")
        command = ["cargo", "check", "--locked", "--release", "--manifest-path", str(isolated / "benchmarks/Cargo.toml"),
                   "-p", "apikit-bench-managed", "--bin", "apikit-bench-managed", "--no-default-features", "--all-features"]
        attempt = {"name": "enabled-positive-control", "status": "running", "command": command}
        report["attempts"].append(attempt)
        save_report(out, report)
        log = out / "enabled-positive-control.log"
        result = execute(command, isolated, environment, log, args.build_timeout)
        attempt.update(result)
        attempt.update(validate_positive_control(result, log.read_text(), report["modules"]))
        if build.product_provenance(source / "benchmarks")["product_source_sha256"] != report["source_provenance"]["product_source_sha256"]:
            raise ValueError("requested source changed during control; do not attribute the result to its latest state")
        report["control_complete"] = True
    except BaseException as error:
        if report["attempts"] and report["attempts"][-1]["status"] == "running":
            report["attempts"][-1]["status"] = "failed"
        report["failure"] = f"{type(error).__name__}: {error}"
        save_report(out, report)
        raise
    save_report(out, report)
    print(json.dumps({"complete": True, "modules": len(report["modules"]),
                      "identical_executable_bytes": True, "report": str(out / "disabled-modules.json")}))


if __name__ == "__main__":
    main()
