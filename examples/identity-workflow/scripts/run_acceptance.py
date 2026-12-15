#!/usr/bin/env python3
"""Run E1 with isolated native services and one shared observable test suite.

Default browser mode requires real Chromium. Explicit protocol mode is useful
in restricted execution environments but returns incomplete (2), even when
all protocol checks pass. It never substitutes for browser acceptance.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import time
import traceback

from acceptance import Acceptance
from fixture_support import Blocked, Environment, HERE, ProcessFailure, PROVIDER, REPO

OPERATIONS = {
    "/auth/login": ["get"], "/auth/callback": ["get"],
    "/auth/refresh": ["post"], "/auth/logout": ["post"],
    "/me": ["get", "patch"], "/me/preferences": ["get", "put"],
    "/me/sessions": ["get", "delete"], "/me/sessions/{session_id}": ["delete"],
    "/users": ["get"], "/users/{user_id}": ["get"], "/me/permissions": ["get"],
}


def find_openapi(value):
    if isinstance(value, dict):
        if isinstance(value.get("openapi"), str) and "paths" in value:
            return value
        for child in value.values():
            found = find_openapi(child)
            if found is not None:
                return found
    return None


def binary_sha256(path):
    with Path(path).open("rb") as binary:
        return hashlib.file_digest(binary, "sha256").hexdigest()


def snapshot_test_inputs(destination, sdk):
    inputs = [HERE / name for name in (
        "run_acceptance.py", "acceptance.py", "clients.py", "fixture_support.py", "response_gate.py",
    )]
    inputs.extend(sorted((HERE.parent / "fixtures").glob("*.json")))
    inputs.extend(REPO / "scripts" / name for name in ("transport_tls_fixture.py", "run-transport-tests.py"))
    if sdk:
        inputs.extend(HERE.parent / "sdk" / name for name in ("rust/src/main.rs", "typescript/acceptance.ts"))
    destination.mkdir(parents=True, exist_ok=False)
    hashes = {}
    for source in inputs:
        relative = source.relative_to(REPO)
        content = source.read_bytes()
        target = destination / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(content)
        hashes[str(relative)] = hashlib.sha256(content).hexdigest()
    (destination / "manifest.json").write_text(json.dumps(hashes, indent=2) + "\n")
    return hashes


def offline_contracts(environment, binary):
    outputs = {}
    env = dict(os.environ)
    env.pop("E1_CONFIG_FILE", None)
    for command in ("discover", "check", "openapi"):
        options = ["--pretty"] if command == "openapi" else ["--json"]
        raw = environment.owner.run("offline " + command, [binary, command, *options], env=env)
        outputs[command] = json.loads(raw)
    document = find_openapi(outputs["openapi"])
    assert document is not None, "canonical CLI did not emit an OpenAPI document"
    for path, methods in OPERATIONS.items():
        assert path in document["paths"], "required E1 route missing from canonical registry"
        for method in methods:
            assert method in document["paths"][path], "required E1 method missing from canonical registry"
    assert "303" in document["paths"]["/auth/callback"]["get"]["responses"]
    assert {"302", "303"}.intersection(document["paths"]["/auth/login"]["get"]["responses"])
    schemes = document.get("components", {}).get("securitySchemes", {}).values()
    assert any(scheme.get("type") == "apiKey" and scheme.get("in") == "cookie"
               and scheme.get("name") == "__Host-apikit-session" for scheme in schemes), "canonical cookie security scheme missing"
    for path, methods in OPERATIONS.items():
        for method in methods:
            if method not in ("post", "put", "patch", "delete"):
                continue
            parameters = document["paths"][path][method].get("parameters", [])
            assert any(parameter.get("in") == "header" and parameter.get("name", "").lower() == "x-csrf-token"
                       and parameter.get("required") is True for parameter in parameters), "unsafe cookie route lost its CSRF contract"
    return {"status": "passed", "operations": sum(map(len, OPERATIONS.values())),
            "offline_without_credentials": True, "redirect_cookie_csrf_contracts": True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-write", action="store_true", help="acknowledge disposable provider/database mutations")
    parser.add_argument("--client", choices=("protocol", "browser"), default="browser")
    parser.add_argument("--apikit-bin")
    parser.add_argument("--apikit-tooling-bin", help="CLI executable for discovery/check/OpenAPI/doctor; defaults to --apikit-bin")
    parser.add_argument("--axum-bin")
    parser.add_argument("--fixture-bin")
    parser.add_argument("--sdk-rust-bin")
    parser.add_argument("--sdk-ts-script")
    parser.add_argument("--postgres-bin", required=True)
    parser.add_argument("--postgres-share")
    parser.add_argument("--keycloak-archive", required=True)
    parser.add_argument("--chromium-executable")
    parser.add_argument("--report", required=True)
    parser.add_argument("--work-dir", help="parent for a generated private temporary directory")
    parser.add_argument("--preflight", action="store_true", help="service/browser capability check only; never E1 acceptance")
    parser.add_argument("--keep-private-workdir", action="store_true", help="retain 0700 fixture for local debugging; contains generated credentials")
    args = parser.parse_args()
    report = {
        "schema": "apikit.identity.environment.v1" if args.preflight else "apikit.identity.acceptance.v1",
        "status": "blocked", "client_mode": args.client,
        "browser_verified": False, "full_e1_acceptance": False,
        "provider": {"name": "Keycloak", "version": PROVIDER["version"],
                     "distribution": "native", "archive_sha256": PROVIDER["archive_sha256"],
                     "container_verified": False},
        "trust": {"native_https": "CA_and_hostname_verification",
                  "browser": "ephemeral_certificate_SPKI_pin" if args.client == "browser" else "not_executed"},
        "telemetry": {"developer_trials": None, "model_tokens": None,
                      "agent_tool_calls": None, "matched_runtime": None},
        "arms": {}, "cleanup": {"status": "not_started"},
    }
    report_path = Path(args.report).resolve()
    if report_path.exists():
        parser.error("report path already exists; choose a fresh attempt name to preserve previous evidence")
    input_hashes = {}
    started = time.monotonic()
    environment = None
    browser = None
    playwright = None
    original_node_ca = os.environ.get("NODE_EXTRA_CA_CERTS")
    exit_code = 2
    try:
        if not args.allow_write:
            raise Blocked("explicit --allow-write is required")
        if not __debug__ or os.name != "posix":
            raise Blocked("POSIX with Python assertions enabled is required")
        if shutil.which("openssl") is None:
            raise Blocked("native OpenSSL is required")
        if not args.preflight:
            args.apikit_tooling_bin = args.apikit_tooling_bin or args.apikit_bin
            for field in ("apikit_bin", "apikit_tooling_bin", "axum_bin", "fixture_bin"):
                value = getattr(args, field)
                if not value or not Path(value).is_file():
                    raise Blocked("required built binary missing: " + field)
                setattr(args, field, str(Path(value).resolve()))
            report["binary_sha256"] = {
                field: binary_sha256(getattr(args, field))
                for field in ("apikit_bin", "apikit_tooling_bin", "axum_bin", "fixture_bin")
            }
            if bool(args.sdk_rust_bin) != bool(args.sdk_ts_script):
                raise Blocked("both generated SDK consumer arguments are required together")
            for field in ("sdk_rust_bin", "sdk_ts_script"):
                value = getattr(args, field)
                if value:
                    if not Path(value).is_file():
                        raise Blocked("generated SDK consumer is missing: " + field)
                    setattr(args, field, str(Path(value).resolve()))
            if args.sdk_rust_bin:
                report["sdk_artifacts_sha256"] = {
                    "rust_binary": binary_sha256(args.sdk_rust_bin),
                    "typescript_entrypoint": binary_sha256(args.sdk_ts_script),
                }
        if args.keep_private_workdir and args.work_dir and Path(args.work_dir).resolve().is_relative_to(Path(__file__).resolve().parents[3]):
            raise Blocked("private runtime fixtures must remain outside the source repository")
        input_directory = report_path.parent / (report_path.stem + "_inputs")
        input_hashes = snapshot_test_inputs(input_directory, not args.preflight and bool(args.sdk_rust_bin))
        report["test_inputs"] = {"sha256": input_hashes, "public_snapshot_directory": str(input_directory)}
        with tempfile.TemporaryDirectory(prefix="apikit-e1-", dir=args.work_dir,
                                         delete=not args.keep_private_workdir) as temporary:
            if args.keep_private_workdir:
                report["private_fixture_directory"] = temporary
            if not args.preflight:
                binaries = Path(temporary) / "binaries"
                binaries.mkdir(mode=0o700)
                for field in ("apikit_bin", "apikit_tooling_bin", "axum_bin", "fixture_bin"):
                    snapshot = binaries / field
                    shutil.copyfile(getattr(args, field), snapshot)
                    snapshot.chmod(0o700)
                    if binary_sha256(snapshot) != report["binary_sha256"][field]:
                        raise Blocked("a built binary changed while making its isolated snapshot")
                    setattr(args, field, str(snapshot))
                if args.sdk_rust_bin:
                    snapshot = binaries / "sdk_rust_bin"
                    shutil.copyfile(args.sdk_rust_bin, snapshot)
                    snapshot.chmod(0o700)
                    if binary_sha256(snapshot) != report["sdk_artifacts_sha256"]["rust_binary"]:
                        raise Blocked("the SDK binary changed while making its isolated snapshot")
                    args.sdk_rust_bin = str(snapshot)
            environment = Environment(args, Path(temporary))
            try:
                report["phase"] = "tls_fixture"
                environment.setup_tls()
                if not args.preflight:
                    report["phase"] = "offline_canonical_contracts"
                    report["canonical_cli"] = offline_contracts(environment, args.apikit_tooling_bin)
                    report["canonical_cli"]["binary_sha256"] = report["binary_sha256"]["apikit_tooling_bin"]
                if args.client == "browser":
                    report["phase"] = "browser_preflight"
                    try:
                        from playwright.sync_api import sync_playwright
                    except ImportError as error:
                        raise Blocked("Playwright is unavailable") from error
                    os.environ["NODE_EXTRA_CA_CERTS"] = str(environment.ca)
                    playwright = sync_playwright().start()
                    try:
                        browser = playwright.chromium.launch(
                            executable_path=args.chromium_executable, headless=True,
                            chromium_sandbox=True, timeout=30000,
                            args=["--disable-dev-shm-usage", "--ignore-certificate-errors-spki-list=" + environment.spki_pin],
                        )
                        page = browser.new_page()
                        page.set_content("<button id='run'>Run</button><output id='state'>waiting</output>"
                                         "<script>document.getElementById('run').onclick=()=>document.getElementById('state').textContent='passed'</script>")
                        page.click("#run")
                        assert page.text_content("#state") == "passed"
                        page.close()
                    except Exception as error:
                        # This probe precedes provider/database setup and all
                        # credentials. Preserve bounded launcher diagnostics so
                        # a missing sandbox is distinguishable from a missing
                        # executable; never print later authenticated traffic.
                        report["browser_preflight_failure"] = {
                            "type": type(error).__name__,
                            "detail": str(error)[-4096:],
                            "sandbox_required": True,
                        }
                        raise Blocked("real Chromium execution unavailable") from error
                    report["browser_verified"] = True
                    report["browser_version"] = browser.version
                    if args.chromium_executable:
                        report["browser_executable_sha256"] = binary_sha256(args.chromium_executable)
                report["phase"] = "postgres"
                environment.setup_postgres()
                report["phase"] = "keycloak"
                environment.setup_provider()
                report["postgres_version"] = environment.pg_version
                report["provider"].update(discovery_verified=True, jwks_verified=True, pkce_s256_configured=True,
                                          refresh_rotation_configured=True, refresh_max_reuse_configured=0)
                if args.preflight:
                    report["status"] = "passed"
                    report["scope"] = "environment_only"
                    exit_code = 0
                else:
                    for arm, binary in (("apikit", args.apikit_bin), ("axum", args.axum_bin)):
                        report["phase"] = arm
                        config, app_env = environment.config(arm)
                        environment.owner.run("isolated migration", [args.fixture_bin, "--allow-write"], env=app_env, timeout=60)
                        environment.seed(config["schema"])
                        if arm == "apikit":
                            environment.owner.run("real resource doctor", [args.apikit_tooling_bin, "doctor", "--json"], env=app_env, timeout=45)
                            report["canonical_cli"]["real_doctor"] = True
                        environment.start_app(arm, binary, app_env)
                        suite = Acceptance(environment, arm, binary, app_env, config["schema"], browser)
                        report["arms"][arm] = suite.run()
                        environment.owner.stop(arm)
                    all_cases = [case for cases in report["arms"].values() for case in cases]
                    passed = bool(all_cases) and all(case["status"] == "passed" for case in all_cases)
                    report["passed_cases"] = sum(case["status"] == "passed" for case in all_cases)
                    report["total_cases"] = len(all_cases)
                    report["matched_functional_acceptance"] = passed
                    report["browser_identity_workflow_verified"] = passed and args.client == "browser"
                    # SDK, measured runtime and independent productivity cohorts
                    # have separate evidence; this runner never accepts all E1.
                    report["unverified_lanes"] = ["matched_runtime", "independent_productivity_trials"]
                    if not args.sdk_rust_bin:
                        report["unverified_lanes"].append("generated_sdk_clients")
                    if passed and args.client == "browser":
                        report["status"] = "passed"
                        report["scope"] = "identity_browser_and_service_acceptance"
                        exit_code = 0
                    elif passed:
                        report["status"] = "incomplete"
                        report["unverified_lanes"].append("browser_cookie_and_redirect_enforcement")
                        exit_code = 2
                    else:
                        report["status"] = "failed"
                        exit_code = 1
            finally:
                cleanup_errors = []
                if browser is not None:
                    try:
                        browser.close()
                    except Exception:
                        cleanup_errors.append("browser_cleanup")
                    browser = None
                if playwright is not None:
                    try:
                        playwright.stop()
                    except Exception:
                        cleanup_errors.append("browser_driver_cleanup")
                    playwright = None
                try:
                    environment.close()
                except Exception:
                    cleanup_errors.append("service_cleanup")
                report["cleanup"] = {"status": "failed" if cleanup_errors else "passed",
                                     "errors": cleanup_errors, "processes": environment.owner.stops,
                                     "app_tls_relay": getattr(environment, "relay_report", None),
                                     "provider_tls_relay": getattr(environment, "provider_relay_report", None)}
                report["runtime_observations"] = {
                    "scope": "acceptance_process_snapshots_not_a_matched_runtime_benchmark",
                    "samples": environment.owner.observations,
                }
                if cleanup_errors:
                    raise RuntimeError("isolated acceptance cleanup failed")
    except Blocked as error:
        report["status"] = "blocked"
        report["error"] = str(error)
        exit_code = 2
    except Exception as error:
        report["status"] = "failed"
        report["error_type"] = type(error).__name__
        report["failure_frames"] = [
            {"file": Path(frame.filename).name, "line": frame.lineno, "function": frame.name}
            for frame in traceback.extract_tb(error.__traceback__)[-6:]
        ]
        if isinstance(error, ProcessFailure):
            report["process_failure"] = {"operation": error.operation, "exit": error.returncode}
        if isinstance(error, AssertionError):
            report["assertion"] = str(error)[:240]
        exit_code = 3
    finally:
        if input_hashes:
            changed = []
            for name, expected in input_hashes.items():
                path = REPO / name
                if not path.is_file() or binary_sha256(path) != expected:
                    changed.append(name)
            if report.get("sdk_artifacts_sha256") and (not Path(args.sdk_ts_script).is_file()
                    or binary_sha256(args.sdk_ts_script) != report["sdk_artifacts_sha256"]["typescript_entrypoint"]):
                changed.append("generated_typescript_entrypoint")
            report["test_inputs"]["changed_during_run"] = changed
            if changed:
                report["status"] = "failed"
                report["input_drift"] = True
                exit_code = 3
        if original_node_ca is None:
            os.environ.pop("NODE_EXTRA_CA_CERTS", None)
        else:
            os.environ["NODE_EXTRA_CA_CERTS"] = original_node_ca
        report["elapsed_ms"] = round((time.monotonic() - started) * 1000, 3)
        report_path.parent.mkdir(parents=True, exist_ok=True)
        report_path.write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps({"status": report["status"], "report": str(report_path),
                          "full_e1_acceptance": False}), flush=True)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
