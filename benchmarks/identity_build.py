#!/usr/bin/env python3
"""Preserve matched release binaries for the real E1 identity workload.

Uses the existing compiler-artifact validator and provenance inventory. Both
applications are built together from the frozen example workspace. Embedded
mode retains the default CLI; deployment explicitly disables workspace default
features. This is an active application comparison, not unused-feature isolation.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import time

import build
from product_targets import BUILD_ENVIRONMENT_KEYS
from run_module_probes import stop_process


CONTRACT = "e1-owned-https-pg-identity-v1"
PROVENANCE_FILES = (
    "cargo-artifacts.jsonl", "cargo-metadata.json", "Cargo.lock",
    "apikit-dependencies.txt", "apikit-features.txt", "axum-dependencies.txt", "axum-features.txt",
)
PRODUCT_PATHS = ("Cargo.toml", "Cargo.lock", "apikit-app", "axum-app", "domain", "session", "support")
MEASUREMENT_PATHS = (
    "benchmarks/identity_build.py", "benchmarks/identity_profile.py",
    "benchmarks/run.py", "benchmarks/build.py", "benchmarks/product_targets.py",
    "benchmarks/run_module_probes.py",
    "examples/identity-workflow/scripts/fixture_support.py",
    "examples/identity-workflow/scripts/clients.py",
    "examples/identity-workflow/scripts/response_gate.py",
    "examples/identity-workflow/fixtures/keycloak.json",
    "examples/identity-workflow/fixtures/users.json",
    "scripts/run-transport-tests.py", "scripts/transport_tls_fixture.py",
)


def sha256(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as source:
        for chunk in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def inventory(root, paths):
    files, digest = {}, hashlib.sha256()
    for name in sorted(set(paths)):
        path = root / name
        if not path.is_file():
            raise FileNotFoundError("required measurement source is missing: " + name)
        value = sha256(path)
        files[name] = value
        digest.update(name.encode() + b"\0" + value.encode() + b"\0")
    return {"sha256": digest.hexdigest(), "files": files}


def source_inputs(root):
    prefix = "examples/identity-workflow/"
    names = subprocess.check_output([
        "git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
        *[prefix + name for name in PRODUCT_PATHS],
    ], cwd=root).decode().split("\0")
    return {
        "framework": build.product_provenance(root / "benchmarks"),
        "identity": inventory(root, filter(None, names)),
        "measurement": inventory(root, MEASUREMENT_PATHS),
        "cargo_configuration": inventory(root, [name for name in (
            "rust-toolchain", "rust-toolchain.toml", ".cargo/config", ".cargo/config.toml",
            prefix + ".cargo/config", prefix + ".cargo/config.toml",
        ) if (root / name).is_file()]),
    }


def checkpoint(path, value):
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n")
    temporary.replace(path)


def fixed_environment(environment):
    result = dict(environment)
    if (result.get("CARGO_BUILD_TARGET") or result.get("RUSTFLAGS")
            or result.get("CARGO_ENCODED_RUSTFLAGS")
            or any(value for key, value in result.items() if key.startswith("CARGO_TARGET_") and key.endswith("_RUSTFLAGS"))
            or result.get("CARGO_PROFILE_RELEASE_OPT_LEVEL") not in (None, "3")
            or result.get("CARGO_PROFILE_RELEASE_DEBUG") not in (None, "1")
            or result.get("CARGO_PROFILE_RELEASE_LTO") not in (None, "false", "off")
            or result.get("CARGO_PROFILE_RELEASE_CODEGEN_UNITS") not in (None, "16")):
        raise ValueError("identity timing requires the native debug=1 opt-level=3 no-LTO release preset without Rust flag overrides")
    result.update(CARGO_PROFILE_RELEASE_OPT_LEVEL="3", CARGO_PROFILE_RELEASE_DEBUG="1",
                  CARGO_PROFILE_RELEASE_LTO="false", CARGO_PROFILE_RELEASE_CODEGEN_UNITS="16",
                  CARGO_INCREMENTAL="0")
    return result


def mode_arguments(mode):
    if mode not in ("embedded", "deployment"):
        raise ValueError("unknown identity build mode")
    return ["--no-default-features"] if mode == "deployment" else []


def mode_features(package, mode):
    mode_arguments(mode)
    features = build.resolved_features(
        package, ["default"] if mode == "embedded" and "default" in package["features"] else [],
    )
    if package["name"] == "identity-apikit":
        if mode == "deployment" and ("cli" not in package["features"] or not any(
                row["optional"] and (
                    row["name"] == "apikit-cli" and row.get("rename") in (None, "apikit-cli")
                    or row["name"] == "apikit-rs-cli" and row.get("rename") == "apikit-cli"
                ) for row in package["dependencies"])):
            raise ValueError("deployment mode requires the identity application's optional cli feature")
        if "cli" in package["features"] and ("cli" in features) != (mode == "embedded"):
            raise ValueError("identity CLI features differ from the requested build mode")
    return features


def cache_scope(workspace, cache_root, mode):
    mode_arguments(mode)
    identity = hashlib.sha256(str(workspace.resolve()).encode()).hexdigest()[:20]
    return cache_root.resolve() / ("identity-release-" + identity + "-" + mode)


def bounded_build(command, workspace, environment, stdout, stderr, timeout):
    """Use the existing owned-process stop path on timeout or cancellation."""
    process = subprocess.Popen(command, cwd=workspace, env=environment, stdout=stdout,
                               stderr=stderr, start_new_session=True)
    try:
        returncode = process.wait(timeout=timeout)
        if returncode:
            raise subprocess.CalledProcessError(returncode, command)
    finally:
        stop_process(process)


def interrupted(_signum, _frame):
    raise KeyboardInterrupt("identity release build interrupted; partial evidence is retained")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--cache-root", type=Path, required=True)
    parser.add_argument("--mode", choices=("embedded", "deployment"), default="embedded")
    parser.add_argument("--build-timeout", type=int, default=1200)
    args = parser.parse_args()
    if not 60 <= args.build_timeout <= 3600:
        parser.error("build timeout must be between 60 and 3600 seconds")
    root, out = Path(__file__).resolve().parent.parent, args.out.resolve()
    workspace = root / "examples/identity-workflow"
    environment = fixed_environment(os.environ)
    feature_args = mode_arguments(args.mode)
    scope = cache_scope(workspace, args.cache_root, args.mode)
    target, intermediates = scope / "target", scope / "build"
    environment.update(CARGO_TARGET_DIR=str(target), CARGO_BUILD_BUILD_DIR=str(intermediates))
    # A new directory is the ownership token. Existing completed/partial output
    # is immutable and must never be silently replaced by another attempt.
    out.mkdir(parents=True, exist_ok=False)
    command = ["cargo", "build", "--locked", "--release", "--workspace", "--bins", "--timings",
               "--manifest-path", str(workspace / "Cargo.toml"), "--target-dir", str(target),
               "--config", "build.build-dir=" + json.dumps(str(intermediates)),
               "--message-format=json-render-diagnostics", *feature_args]
    report = {"schema_version": 2, "measurement_contract": CONTRACT, "build_complete": False,
              "mode": args.mode, "feature_arguments": feature_args,
              "command": command, "revision": build.capture(["git", "rev-parse", "HEAD"], cwd=root),
              "source_identity": "Per-file content hashes bind product and measurement bytes, including uncommitted files; HEAD alone is not the source identity.",
              "profile": "release; opt-level=3; debug=1; codegen-units=16; no LTO; no incremental; native target",
              "cache_scope": "one absolute identity workspace, mode and fixed release preset; both arms share dependency compilation and Cargo feature unification; registry downloads may be shared between modes",
              "cache_state": "uncontrolled; observed build duration is not a cold build comparison",
              "build_timeout_seconds": args.build_timeout,
              "build_environment": {key: environment.get(key) for key in (*BUILD_ENVIRONMENT_KEYS, "CARGO_INCREMENTAL")},
              "artifact_directories": {"target": str(target), "build": str(intermediates)},
              "artifacts": {}}
    previous_terminate = signal.signal(signal.SIGTERM, interrupted)
    try:
        report["inputs_before"] = source_inputs(root)
        report["toolchain"] = build.toolchain(workspace, environment)
        checkpoint(out / "build-attempt.json", report)
        metadata = json.loads(build.capture([
            "cargo", "metadata", "--locked", "--format-version", "1", "--no-deps",
            "--manifest-path", str(workspace / "Cargo.toml"), *feature_args,
        ], cwd=workspace, env=environment))
        checkpoint(out / "cargo-metadata.json", metadata)
        if Path(metadata["workspace_root"]).resolve() != workspace:
            raise RuntimeError("Cargo resolved a different identity workspace")
        packages = {}
        for package_name, fixture in (("identity-apikit", "apikit-app"), ("identity-axum", "axum-app")):
            candidates = [row for row in metadata["packages"] if row["name"] == package_name
                          and Path(row["manifest_path"]).resolve() == workspace / fixture / "Cargo.toml"]
            if len(candidates) != 1:
                raise RuntimeError("identity Cargo package is missing or ambiguous")
            package = candidates[0]
            packages[package_name] = (package, mode_features(package, args.mode))
        started = time.monotonic()
        with (out / "cargo-artifacts.jsonl").open("x") as stdout, (out / "build.log").open("x") as stderr:
            bounded_build(command, workspace, environment, stdout, stderr, args.build_timeout)
        report["build_seconds"] = time.monotonic() - started
        binaries = out / "binaries"
        binaries.mkdir()
        for arm, package_name, fixture, target_name, source in (
            ("apikit", "identity-apikit", "apikit-app", "identity-apikit", "src/main.rs"),
            ("axum", "identity-axum", "axum-app", "identity-axum", "src/main.rs"),
            ("fixture", "identity-apikit", "apikit-app", "identity-fixture", "src/bin/identity-fixture.rs"),
        ):
            package, features = packages[package_name]
            executable, artifact = build.select_artifact(
                out / "cargo-artifacts.jsonl", workspace, fixture, package, features, target, intermediates,
                target_name=target_name, source_path=workspace / fixture / source,
            )
            expected = sha256(executable)
            destination = binaries / target_name
            shutil.copy2(executable, destination)
            if sha256(destination) != expected or sha256(executable) != expected:
                raise RuntimeError("identity executable changed during preservation")
            report["artifacts"][arm] = {
                "path": str(destination.relative_to(out)), "sha256": expected,
                "bytes": destination.stat().st_size, "package": package_name,
                "target": target_name, "features": features, "cargo_artifact": artifact,
            }
            if arm != "fixture":
                for edges, suffix in (("normal,build", "dependencies"), ("features", "features")):
                    tree = build.capture(["cargo", "tree", "--locked", "--manifest-path", str(workspace / "Cargo.toml"),
                                          "-p", package_name, "--edges", edges, *feature_args], cwd=workspace, env=environment)
                    (out / (arm + "-" + suffix + ".txt")).write_text(tree + "\n")
        shutil.copy2(workspace / "Cargo.lock", out / "Cargo.lock")
        for timing in (target / "cargo-timings/cargo-timing.html", intermediates / "cargo-timings/cargo-timing.html"):
            if timing.is_file():
                shutil.copy2(timing, out / "cargo-timing.html")
                break
        report["inputs_after"] = source_inputs(root)
        if report["inputs_before"] != report["inputs_after"] or build.toolchain(workspace, environment) != report["toolchain"]:
            raise RuntimeError("identity source, measurement inputs or compiler changed during build")
        report["build_complete"] = True
        report["cargo_artifacts_sha256"] = sha256(out / "cargo-artifacts.jsonl")
        report["provenance_sha256"] = {name: sha256(out / name) for name in PROVENANCE_FILES}
        checkpoint(out / "build.json", report)
    except BaseException as error:
        report["failure"] = type(error).__name__ + ": " + str(error)
        raise
    finally:
        try:
            checkpoint(out / "build-attempt.json", report)
        finally:
            signal.signal(signal.SIGTERM, previous_terminate)
    print(json.dumps({"build_complete": True, "report": str(out / "build.json"),
                      "artifacts": {arm: value["sha256"] for arm, value in report["artifacts"].items()}}))


if __name__ == "__main__":
    main()
