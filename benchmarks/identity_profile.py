#!/usr/bin/env python3
"""Paired release GET /me trials with actual Keycloak, TLS and PostgreSQL.

This is one active identity profile. It does not run or certify the browser,
disabled/unused features, allocation counts or the complete E1 acceptance suite.
Services, clients and apps are children of this single bounded supervisor.
"""
import argparse
import contextlib
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import sys
import tempfile
import time
from types import SimpleNamespace
import urllib.request

import identity_build
import product_targets
import run

REPO = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(REPO / "examples/identity-workflow/scripts"))
from clients import ProtocolActor  # noqa: E402
from fixture_support import Environment, PROVIDER, USERS  # noqa: E402

METRICS = {
    "throughput_loss_percent": "success_requests_per_second",
    "p50_increase_percent": "p50_ms",
    "p99_increase_percent": "p99_ms",
    "cpu_per_request_increase_percent": "server_cpu_us_per_request",
    "peak_rss_increase_percent": "rss_peak_sampled_bytes",
}
LIMITATIONS = [
    "Shared host: clients, native TLS relay, apps, PostgreSQL and Keycloak compete for CPU; external host activity is not isolated.",
    "Closed-loop requests have coordinated-omission bias; these are observed rates, not a maximum throughput or overload SLO.",
    "App CPU/RSS excludes client, relay, PostgreSQL and Keycloak processes; TLS/SQL response time is included in latency.",
    "Login/callback and TLS handshakes are genuine preparation outside timed work; steady GET /me does not call the provider.",
    "Fresh app process and schema per arm/trial; shared provider/PostgreSQL processes and OS caches remain warm across trials.",
    "Both release applications use one locked workspace build and its Cargo feature unification; this is not feature isolation.",
    "Only GET /me steady session/profile authorization is timed; refresh, logout, SQL mutation/outbox and browser enforcement are separate acceptance lanes.",
    "Bootstrap resamples paired trial effects, not correlated requests; exploratory intervals are not adjusted for multiple comparisons.",
    "Allocation counts, whole-service CPU/RSS, HTTP/2, browser load and production network behavior are unmeasured.",
    "No hard performance gate is introduced on this shared host; existing product thresholds are unchanged.",
]


def validate_build(path, root):
    value = json.loads(path.read_text())
    if value.get("build_complete") is not True or value.get("measurement_contract") != identity_build.CONTRACT:
        raise ValueError("identity release build provenance is incomplete or has a different contract")
    version = value.get("schema_version", 1)
    if version not in (1, 2) or version == 1 and "mode" in value:
        raise ValueError("unsupported identity build provenance version")
    if value.get("inputs_before") != value.get("inputs_after") or value.get("inputs_after") != identity_build.source_inputs(root):
        raise ValueError("current product or measurement bytes differ from the preserved identity release build")
    if version == 2:
        feature_args = identity_build.mode_arguments(value.get("mode"))
        if (value.get("feature_arguments") != feature_args
                or ("--no-default-features" in value.get("command", [])) != bool(feature_args)):
            raise ValueError("identity build command differs from its declared mode")
        fingerprints = value.get("provenance_sha256", {})
        if set(fingerprints) != set(identity_build.PROVENANCE_FILES):
            raise ValueError("identity mode build provenance is incomplete")
        for name, expected in fingerprints.items():
            source = (path.parent / name).resolve(strict=True)
            if not source.is_relative_to(path.parent) or identity_build.sha256(source) != expected:
                raise ValueError("preserved identity build provenance checksum differs: " + name)
        metadata = json.loads((path.parent / "cargo-metadata.json").read_text())
        with (path.parent / "cargo-artifacts.jsonl").open() as records:
            events = [json.loads(line) for line in records if line.startswith("{")]
        if not any(event.get("reason") == "build-finished" and event.get("success") is True for event in events):
            raise ValueError("identity mode build has no successful Cargo completion")
        workspace = root / "examples/identity-workflow"
        if Path(metadata["workspace_root"]).resolve() != workspace.resolve():
            raise ValueError("identity build metadata belongs to a different workspace")
        for arm, fixture in (("apikit", "apikit-app"), ("axum", "axum-app"), ("fixture", "apikit-app")):
            artifact = value["artifacts"][arm]
            packages = [row for row in metadata["packages"] if row["name"] == artifact["package"]
                        and Path(row["manifest_path"]).resolve() == workspace / fixture / "Cargo.toml"]
            if (len(packages) != 1
                    or artifact["features"] != identity_build.mode_features(packages[0], value["mode"])
                    or sorted(artifact["cargo_artifact"]["features"]) != artifact["features"]
                    or artifact["cargo_artifact"]["package_id"] != packages[0]["id"]
                    or artifact["cargo_artifact"] not in events):
                raise ValueError("identity artifact package or features differ from the declared mode")
    binaries = {}
    for arm, target in (("apikit", "identity-apikit"), ("axum", "identity-axum"), ("fixture", "identity-fixture")):
        artifact = value["artifacts"][arm]
        binary = (path.parent / artifact["path"]).resolve(strict=True)
        if (not binary.is_relative_to(path.parent) or artifact["target"] != target
                or artifact["package"] != ("identity-axum" if arm == "axum" else "identity-apikit")
                or identity_build.sha256(binary) != artifact["sha256"]):
            raise ValueError("preserved identity artifact identity or checksum differs")
        binaries[arm] = binary
    return value, binaries


def request_for_actor(environment, actor, response):
    """Build private cookie bytes using the real cookie jar's origin rules."""
    request = urllib.request.Request(environment.app_origin + "/me")
    actor.jar.add_cookie_header(request)
    cookie = request.get_header("Cookie")
    csrf = response.headers.get("x-csrf-token", "")
    if (not cookie or "__Host-apikit-session=" not in cookie or not csrf
            or any(character in cookie + csrf for character in "\r\n")
            or len(cookie) > 8192 or len(csrf) > 128):
        raise AssertionError("valid bounded opaque session cookie and CSRF response are required")
    host = environment.app_origin.removeprefix("https://")
    payload = (f"GET /me HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\n"
               f"Cookie: {cookie}\r\n\r\n").encode("ascii")
    return run.OwnedTlsRequest(
        payload, response.body, str(environment.ca),
        expected_headers=((b"content-type", b"application/json"), (b"x-csrf-token", csrf.encode("ascii"))),
        header_tokens=((b"cache-control", b"no-store"),),
    )


def prepare_actor(environment):
    actor = ProtocolActor(environment)
    try:
        anonymous = actor.request("GET", "/me")
        if anonymous.status != 401:
            raise AssertionError("anonymous GET /me must be rejected before measured work")
        user = next(row for row in USERS if row["name"] == "a_admin")
        response = actor.login(user)
        expected = {key: user[key] for key in ("tenant_id", "display_name", "email")}
        expected["id"] = user["user_id"]
        if response.status != 200 or response.json() != expected:
            raise AssertionError("real login did not produce the exact seeded tenant/profile")
        denied = actor.request("PATCH", "/me", {"display_name": "must not be committed"}, csrf="controlled-negative-csrf")
        if denied.status != 403:
            raise AssertionError("invalid CSRF must be rejected before measured work")
        foreign = next(row for row in USERS if row["name"] == "b_admin")
        if actor.request("GET", "/users/" + foreign["user_id"]).status != 404:
            raise AssertionError("cross-tenant user lookup must conceal the foreign object")
        response = actor.request("GET", "/me")
        if response.status != 200 or response.json() != expected:
            raise AssertionError("denied mutation changed the measured profile")
        request = request_for_actor(environment, actor, response)
        headers = {name.encode(): value.encode() for name, value in response.headers.items()}
        if not request.accepts(response.status, response.body, headers):
            raise AssertionError("profile response cookie/CSRF/cache/representation contract is incomplete")
        evidence = {"real_oidc_pkce_s256_login": True, "anonymous_status": 401,
                    "invalid_csrf_status": 403, "foreign_tenant_object_status": 404,
                    "profile_exact": True, "no_store": True, "csrf_response_header": True,
                    "response_body_sha256": hashlib.sha256(response.body).hexdigest(),
                    "response_body_bytes": len(response.body),
                    "profile_value_sha256": hashlib.sha256(json.dumps(expected, sort_keys=True, separators=(",", ":")).encode()).hexdigest(),
                    "browser_verified": False}
        return actor, request, evidence
    except BaseException:
        actor.close()
        raise


@contextlib.contextmanager
def owned_server(environment, name, binary, application_environment):
    started = time.monotonic()
    try:
        environment.start_app(name, binary, application_environment)
        server = SimpleNamespace(port=environment.relay.port, resources=0,
                                 process=environment.owner.processes[name],
                                 startup_seconds=time.monotonic() - started)
        yield server
    finally:
        environment.owner.stop(name)
        stops = [item for item in environment.owner.stops if item["process"] == name]
        if stops and (stops[-1]["exit"] != 0 or stops[-1]["forced"]):
            raise RuntimeError("identity app did not complete its graceful shutdown")


def evaluate(report):
    comparable = (report["measurement_complete"] and len(report["runs"]) == 2 * report["parameters"]["trials"]
                  and all(row["failures"] == 0 for row in report["runs"])
                  and len({row["parity"]["profile_value_sha256"] for row in report["runs"]}) == 1)
    reference = [row for row in report["runs"] if row["variant"] == "axum"]
    candidate = [row for row in report["runs"] if row["variant"] == "apikit"]
    effects, metrics = {}, []
    for metric, key in METRICS.items():
        effect = None
        if comparable:
            try:
                effect = run.paired_effect(reference, candidate, key)
            except ValueError:
                # CPU clock quantization can legitimately produce zero ticks.
                # Keep the raw observations and leave that target unverified.
                pass
        effects[metric] = effect
        metrics.append(product_targets.effect_assessment(
            metric, effect, {"reference": [{"trial": row["trial"], "value": row[key]} for row in reference],
                             "candidate": [{"trial": row["trial"], "value": row[key]} for row in candidate]},
            comparable=comparable, applicable=True,
            reason=None if comparable and effect else "Complete matched positive observations are unavailable for this metric.",
            exclusions=LIMITATIONS,
        ))
    metrics.append(product_targets.assessment(
        "allocation_count_per_request_increase_percent",
        product_targets.RUNTIME_TARGETS["allocation_count_per_request_increase_percent"],
        comparable=comparable, reason="This release timing profile does not measure allocations.",
    ))
    return {"paired_effects": effects, "product_targets": product_targets.target_set(
        comparison_kind="runtime_overhead", reference="identity-axum", candidate="identity-apikit",
        scenario={"method": "GET", "path": "/me", "measurement_contract": identity_build.CONTRACT},
        metrics=metrics,
    )}


def save_report(out, report):
    report.update(evaluate(report))
    identity_build.checkpoint(out / "report.json", report)


def interrupted(_signum, _frame):
    raise KeyboardInterrupt("identity runtime profile interrupted; partial observations are retained")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-write", action="store_true", help="acknowledge isolated provider/database mutations")
    parser.add_argument("--build", type=Path, required=True, help="identity_build.py build.json")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--postgres-bin", required=True)
    parser.add_argument("--postgres-share")
    parser.add_argument("--keycloak-archive", required=True)
    parser.add_argument("--work-dir", type=Path)
    parser.add_argument("--trials", type=int, default=6)
    parser.add_argument("--seconds", type=float, default=3)
    parser.add_argument("--warmup", type=float, default=1)
    parser.add_argument("--concurrency", type=int, default=4)
    parser.add_argument("--client-workers", type=int, default=2)
    parser.add_argument("--keep-private-workdir", action="store_true")
    args = parser.parse_args()
    if not args.allow_write:
        parser.error("explicit --allow-write is required")
    if (not __debug__ or os.name != "posix" or not 1 <= args.trials <= 30
            or not .5 <= args.seconds <= 30 or not .1 <= args.warmup <= 10
            or not 1 <= args.client_workers <= args.concurrency <= 8):
        parser.error("POSIX/assertions and bounded trials 1..30, seconds .5..30, warmup .1..10, clients 1..8 are required")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=False)
    report = {
        "schema_version": 1, "measurement_contract": identity_build.CONTRACT,
        "measurement_complete": False, "full_e1_acceptance": False, "browser_verified": False,
        "parameters": {name: getattr(args, name) for name in ("trials", "seconds", "warmup", "concurrency", "client_workers")},
        "host": {"platform": platform.platform(), "machine": platform.machine(),
                 "cpu_count": os.cpu_count(), "cpuinfo": Path("/proc/cpuinfo").read_text(),
                 "python": platform.python_version(), "load_average_before": list(os.getloadavg())},
        "provider": {"name": "Keycloak", "version": PROVIDER["version"],
                     "distribution": "native", "archive_sha256": PROVIDER["archive_sha256"],
                     "container_verified": False},
        "trust": {"client_https": "CA_and_hostname_verification", "postgres": "verify-full",
                  "backend": "owned_loopback_only_behind_existing_bounded_TLS_fixture"},
        "matched_limits": {"tokio_worker_threads": 2, "request_capacity": 64, "request_timeout_seconds": 10,
                           "request_body_bytes": 16384, "database_max_connections": 8,
                           "relay_capacity": 16, "relay_buffer_bytes": 16384},
        "limitations": LIMITATIONS, "runs": [], "attempts": [],
        "cleanup": {"status": "not_started"}, "unmeasured": {"allocation_counts": None, "whole_service_cpu_rss": None},
    }
    environment = None
    private = None
    started = time.monotonic()
    exit_code = 1
    previous_terminate = signal.signal(signal.SIGTERM, interrupted)
    try:
        manifest = args.build.resolve(strict=True)
        build_record, binaries = validate_build(manifest, REPO)
        report["build_manifest_sha256"] = identity_build.sha256(manifest)
        report["revision"] = build_record["revision"]
        report["build_mode"] = build_record.get("mode", "legacy-default-workspace")
        report["source_inputs"] = build_record["inputs_after"]
        report["binary_sha256"] = {arm: row["sha256"] for arm, row in build_record["artifacts"].items()}
        shutil.copy2(manifest, out / "build.json")
        public_inputs = out / "inputs"
        for name in identity_build.MEASUREMENT_PATHS:
            destination = public_inputs / name
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO / name, destination)
            if identity_build.sha256(destination) != report["source_inputs"]["measurement"]["files"][name]:
                raise RuntimeError("measurement source changed while preserving input snapshots")
        private = Path(tempfile.mkdtemp(prefix="apikit-identity-bench-", dir=args.work_dir))
        private.chmod(0o700)
        snapshots = private / "binaries"
        snapshots.mkdir(mode=0o700)
        for arm, binary in list(binaries.items()):
            destination = snapshots / binary.name
            shutil.copy2(binary, destination)
            if identity_build.sha256(destination) != report["binary_sha256"][arm]:
                raise RuntimeError("identity executable changed during runtime snapshot")
            binaries[arm] = destination
        environment = Environment(args, private)
        for phase in ("setup_tls", "setup_postgres", "setup_provider"):
            report["phase"] = phase
            save_report(out, report)
            getattr(environment, phase)()
        report["trust"]["fixture_ca_sha256"] = identity_build.sha256(environment.ca)
        report["postgres"] = {"version": environment.pg_version,
                              "executable_sha256": {name: identity_build.sha256(Path(args.postgres_bin) / name)
                                                    for name in ("postgres", "initdb", "psql")}}
        for trial in range(args.trials):
            for arm in run.balanced_order(("axum", "apikit"), trial):
                name = f"{arm}_t{trial}"
                directory = out / name
                directory.mkdir()
                attempt = {"trial": trial, "variant": arm, "directory": name, "status": "running"}
                report["attempts"].append(attempt)
                report["phase"] = name
                save_report(out, report)
                try:
                    config, application_environment = environment.config(name)
                    application_environment["TOKIO_WORKER_THREADS"] = "2"
                    environment.owner.run("identity migration " + name, [binaries["fixture"], "--allow-write"],
                                          env=application_environment, timeout=45)
                    environment.seed(config["schema"])
                    with owned_server(environment, name, binaries[arm], application_environment) as server:
                        actor, request, parity = prepare_actor(environment)
                        try:
                            run.measure(server, "/me", args.warmup, args.concurrency, args.client_workers,
                                        directory / "warmup", owned_request=request)
                            row = run.measure(server, "/me", args.seconds, args.concurrency, args.client_workers,
                                              directory / "timed", owned_request=request)
                            row.update(variant=arm, trial=trial, path="/me", parity=parity,
                                       startup_to_anonymous_https_denial_seconds=server.startup_seconds)
                        finally:
                            actor.close()
                    # Shutdown is part of validity; a row is promoted only after
                    # its owner exits successfully. Partial raw data is retained.
                    report["runs"].append(row)
                    attempt["status"] = "passed"
                except BaseException as error:
                    attempt.update(status="failed", failure=type(error).__name__ + ": " + str(error))
                    raise
                finally:
                    save_report(out, report)
                print(json.dumps({"phase": name, "status": "passed", "successes": row["successes"],
                                  "failures": row["failures"]}), flush=True)
        report["inputs_after"] = identity_build.source_inputs(REPO)
        if report["inputs_after"] != report["source_inputs"]:
            raise RuntimeError("product or measurement input changed during identity trials")
        report["measurement_complete"] = True
        exit_code = 0
    except BaseException as error:
        report["failure"] = type(error).__name__ + ": " + str(error)
    finally:
        if environment is not None:
            try:
                environment.close()
                report["cleanup"] = {"status": "passed", "processes": environment.owner.stops,
                                     "app_tls_relay": getattr(environment, "relay_report", None),
                                     "provider_tls_relay": getattr(environment, "provider_relay_report", None)}
            except BaseException as error:
                report["cleanup"] = {"status": "failed", "error": type(error).__name__ + ": " + str(error)}
                report["measurement_complete"] = False
                exit_code = 1
        report["elapsed_seconds"] = time.monotonic() - started
        report["host"]["load_average_after"] = list(os.getloadavg())
        if private is not None and not args.keep_private_workdir:
            try:
                shutil.rmtree(private)
            except OSError as error:
                report["cleanup"].update(status="failed", private_tree_error=type(error).__name__)
                report["measurement_complete"] = False
                exit_code = 1
        report["private_fixture_retained"] = private is not None and private.exists()
        try:
            save_report(out, report)
        finally:
            signal.signal(signal.SIGTERM, previous_terminate)
    print(json.dumps({"measurement_complete": report["measurement_complete"], "report": str(out / "report.json"),
                      "runs": len(report["runs"]), "failure": report.get("failure"),
                      "full_e1_acceptance": False}), flush=True)
    return exit_code


if __name__ == "__main__":
    raise SystemExit(main())
