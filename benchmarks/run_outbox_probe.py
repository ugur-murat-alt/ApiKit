#!/usr/bin/env python3
"""Paired PostgreSQL outbox observations in a newly owned disposable cluster.

Requires native PostgreSQL tools and psycopg 3 with a usable libpq (for example
the psycopg[binary] distribution). In the task environment the latter is at
toolchain/pgclient and can be selected with PYTHONPATH. PostgreSQL and both
probe variants run below this one controller; no external database is accepted.

Example:
  python3 benchmarks/run_outbox_probe.py --postgres-bin /owned/postgres/bin \
    --variant base=/owned/base/probe --variant head=/owned/head/probe --out /new/evidence

Each probe binary requires a sibling build.json, using run_module_probes.py's
source/compiler/configuration metadata. Six balanced pairs are descriptive
previous-APIKit comparisons, not direct-Axum or whole-product acceptance.
The probe's CPU/RSS excludes PostgreSQL. Zero CPU ticks remain unresolved.
There are no failed-probe or transaction retries. Startup readiness alone is
polled within its finite deadline. The stopped cluster and all logs are kept.
"""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import secrets
import shutil
import signal
import socket
import subprocess
import time

from run import balanced_order, paired_effect
from run_module_probes import integer, preserve_variants, read_json, require_equal, save_report, stop_process

CONTRACT = "apikit-owned-runtime-probe-v1"
PHASES = ("producer_transaction_and_envelope", "claim_and_envelope_assertion",
          "local_receiver_receipt_transaction", "settlement", "status_readback_and_assertions")
USERNAME = "apikit_probe"


def digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def validate_result(payload, operations, warmup, ticks_per_second, server_settings):
    require_equal(payload, {"schema_version": 1, "measurement_contract": CONTRACT,
                           "scenario": "outbox-postgres", "operations": operations,
                           "warmup_operations": warmup, "postgres_fixture_opt_in": True,
                           "direct_axum_target_acceptance": "not_applicable",
                           "production_acceptance": "unverified"}, "outbox probe contract")
    require_equal(payload.get("feature_scope"), {"outbox_postgres": True}, "outbox feature")
    observed = payload.get("observation")
    require_equal(observed, {"owned_schema_absent_after_shutdown": True,
                            "disposable_loopback_explicitly_authorized": True,
                            "connection_limit": 4, "claim_batch": 1,
                            "maximum_total_records": 10000}, "outbox ownership and bounds")
    schema = observed.get("owned_schema")
    if not isinstance(schema, str) or not re.fullmatch(r"fixture_[0-9a-f]{32}", schema):
        raise ValueError("missing generated fixture schema identity")
    require_equal(observed.get("server"), server_settings, "PostgreSQL version/durability settings")
    total = operations + warmup
    require_equal(observed.get("completed_including_warmup"), {
        "business_rows": total, "verified_receiver_receipts": total,
        "delivered_outbox_rows": total, "retained_outbox_rows": total,
        "nonterminal_or_failed_rows": 0}, "committed business/receiver/outbox outcomes")
    measured = observed.get("measurement")
    require_equal(measured, {"completed_operations": operations}, "completed operations")
    elapsed, per_operation = measured.get("elapsed_ns"), measured.get("ns_per_completed_operation")
    if (not integer(elapsed, 1) or isinstance(per_operation, bool)
            or not isinstance(per_operation, (int, float)) or not math.isfinite(per_operation)
            or not math.isclose(per_operation, elapsed / operations, rel_tol=1e-10, abs_tol=1e-6)):
        raise ValueError("invalid elapsed time or per-operation arithmetic")
    phases = observed.get("measured_phase_wall_ns")
    if (not isinstance(phases, dict) or set(phases) != set(PHASES)
            or any(not integer(value) for value in phases.values()) or sum(phases.values()) > elapsed):
        raise ValueError("invalid bounded wall-time phase observations")
    before, after = measured.get("process_before"), measured.get("process_after")
    if not isinstance(before, dict) or not isinstance(after, dict):
        raise ValueError("missing process observations")
    keys = ("rss_bytes", "lifetime_peak_rss_bytes", "rss_anonymous_bytes", "rss_file_bytes",
            "rss_shared_bytes", "user_cpu_ticks", "system_cpu_ticks")
    for sample in (before, after):
        if any(key not in sample or (sample[key] is not None and not integer(sample[key])) for key in keys):
            raise ValueError("invalid process memory or CPU observation")
    reported_ticks = payload.get("cpu_ticks_per_second")
    if reported_ticks is not None and (not integer(reported_ticks, 1) or reported_ticks != ticks_per_second):
        raise ValueError("probe CPU tick frequency differs from controller host")
    cpu_values = [sample[key] for sample in (before, after) for key in ("user_cpu_ticks", "system_cpu_ticks")]
    delta, cpu_per_operation = None, None
    status = "unresolved_missing_ticks"
    if all(integer(value) for value in cpu_values) and reported_ticks is not None:
        if cpu_values[2] < cpu_values[0] or cpu_values[3] < cpu_values[1]:
            raise ValueError("process CPU counters moved backwards")
        delta = sum(cpu_values[2:]) - sum(cpu_values[:2])
        status = "unresolved_zero_ticks" if delta == 0 else "coarse_positive_ticks"
        if delta > 0:
            cpu_per_operation = delta * 1_000_000 / ticks_per_second / operations
    return {"ns_per_completed_operation": per_operation, "elapsed_ns": elapsed,
            "completed_operations": operations, "process_before": before, "process_after": after,
            "process_cpu_ticks_delta": delta, "cpu_ticks_status": status,
            "process_cpu_us_per_completed_operation": cpu_per_operation,
            "cpu_scope": "probe process only; PostgreSQL server CPU and memory excluded",
            "memory_scope": "process before/after RSS and lifetime VmHWM; not a sampled workload peak",
            "measured_phase_wall_ns": phases, "owned_schema": schema,
            "operation": observed.get("operation"), "timed_loop_scope": payload.get("timed_loop_scope")}


def paired_phase_effects(reference, candidate):
    """Attribute client wall time; phase observations are not server CPU samples."""
    # Validate pair identity even if a phase's timer resolution yields zero.
    paired_effect(reference, candidate, "ns_per_completed_operation")
    result = {}
    for phase in PHASES:
        observations = []
        for rows in (reference, candidate):
            group = []
            for row in rows:
                count = row["completed_operations"]
                elapsed = row["measured_phase_wall_ns"][phase]
                if not integer(count, 1) or not integer(elapsed):
                    raise ValueError("phase effects require valid completed counts and durations")
                group.append({"trial": row["trial"], "ns_per_completed_operation": elapsed / count})
            observations.append(group)
        if any(row["ns_per_completed_operation"] == 0 for group in observations for row in group):
            result[phase] = {"status": "unresolved_zero_duration", "effect": None,
                             "reason": "zero measured phase duration does not establish zero work"}
        else:
            result[phase] = {"status": "measured",
                             "effect": paired_effect(*observations, "ns_per_completed_operation")}
    return result


def namespaces(connection):
    with connection.cursor() as cursor:
        cursor.execute("SELECT nspname FROM pg_catalog.pg_namespace ORDER BY nspname")
        return [row[0] for row in cursor.fetchall()]


def run_command(command, directory, timeout, environment=None, attempt=None):
    directory.mkdir(parents=True, exist_ok=False)
    started = time.monotonic()
    with (directory / "stdout.json").open("w") as stdout, (directory / "stderr.log").open("w") as stderr:
        process = subprocess.Popen(command, stdout=stdout, stderr=stderr, env=environment, start_new_session=True)
        try:
            returncode = process.wait(timeout=timeout)
        finally:
            stop_process(process)
            if attempt is not None:
                attempt.update(process_exit_code=process.returncode,
                               command_wall_seconds=time.monotonic() - started, command=command)
    if returncode != 0:
        raise RuntimeError(f"owned process exited {returncode}; retained {directory / 'stderr.log'}")
    return time.monotonic() - started


def stop_postgres(process):
    result = {"shutdown_signal": "SIGINT", "forced": False}
    if process.poll() is None:
        process.send_signal(signal.SIGINT)
    try:
        result["exit_code"] = process.wait(timeout=15)
    except subprocess.TimeoutExpired:
        result["forced"] = True
        process.send_signal(signal.SIGQUIT)
        try:
            result["exit_code"] = process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            result["exit_code"] = process.wait(timeout=5)
    return result


def start_cluster(postgres_bin, out, report, owner):
    directory = out / "postgres"
    directory.mkdir(exist_ok=False)
    data = directory / "data"
    initdb = (postgres_bin / "initdb").resolve(strict=True)
    postgres = (postgres_bin / "postgres").resolve(strict=True)
    if not all(path.is_file() and os.access(path, os.X_OK) for path in (initdb, postgres)):
        raise ValueError("--postgres-bin must contain executable native initdb and postgres")
    report["postgres"] = {"data_directory": str(data), "new_owned_cluster": True,
                          "initdb_binary_sha256": digest(initdb), "postgres_binary_sha256": digest(postgres),
                          "transport": "TCP literal loopback only; no Unix socket", "authentication": "SCRAM-SHA-256",
                          "cluster_retained_after_shutdown": True}
    password = secrets.token_urlsafe(32)
    password_file = directory / "initdb-password"
    descriptor = os.open(password_file, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    try:
        with os.fdopen(descriptor, "w") as target:
            target.write(password + "\n")
        command = [str(initdb), "-D", str(data), "--encoding=UTF8", "--locale=C",
                   f"--username={USERNAME}", "--auth-local=reject", "--auth-host=scram-sha-256",
                   f"--pwfile={password_file}"]
        run_command(command, directory / "initialization", 60)
    finally:
        password_file.unlink(missing_ok=True)
    with socket.socket() as available:
        available.bind(("127.0.0.1", 0))
        port = available.getsockname()[1]
    command = [str(postgres), "-D", str(data), "-h", "127.0.0.1", "-p", str(port),
               "-c", "unix_socket_directories=", "-c", "fsync=on", "-c", "synchronous_commit=on",
               "-c", "full_page_writes=on", "-c", "max_connections=10"]
    with (directory / "server.stdout.log").open("w") as stdout, (directory / "server.stderr.log").open("w") as stderr:
        owner["process"] = subprocess.Popen(command, stdout=stdout, stderr=stderr, start_new_session=True)
    report["postgres"].update(command=command, port=port)
    # Publish the live owner before any subsequent readiness or query can fail.
    return {"host": "127.0.0.1", "port": port, "user": USERNAME, "password": password,
            "dbname": "postgres", "connect_timeout": 1, "autocommit": True,
            "options": "-c statement_timeout=5000 -c lock_timeout=2000 -c default_transaction_read_only=on"}


def await_ready(owner, connection_options, psycopg, expected_data, report):
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if owner["process"].poll() is not None:
            raise RuntimeError("owned PostgreSQL exited before readiness; inspect retained server logs")
        try:
            owner["connection"] = psycopg.connect(**connection_options)
            break
        except psycopg.OperationalError:
            time.sleep(0.1)
    connection = owner["connection"]
    if connection is None:
        raise TimeoutError("owned PostgreSQL readiness deadline elapsed")
    with connection.cursor() as cursor:
        cursor.execute("SELECT current_setting('server_version'), current_setting('fsync'), current_setting('synchronous_commit'), current_setting('full_page_writes'), current_setting('data_directory'), host(inet_server_addr()), inet_server_port(), version()")
        row = cursor.fetchone()
    report["postgres"]["observed_identity"] = {"data_directory": row[4], "host": row[5], "port": row[6]}
    if (row[1:4] != ("on", "on", "on") or Path(row[4]).resolve() != expected_data
            or row[5] != "127.0.0.1" or row[6] != connection_options["port"]):
        raise ValueError("owned PostgreSQL identity or durability settings mismatch")
    settings = dict(zip(("version", "fsync", "synchronous_commit", "full_page_writes"), row[:4]))
    report["postgres"].update(settings=settings, version_detail=row[7], namespaces_before=namespaces(connection))
    if any(name.startswith("fixture_") for name in report["postgres"]["namespaces_before"]):
        raise ValueError("unexpected fixture schema in new cluster")
    return settings


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--postgres-bin", type=Path, required=True, help="native PostgreSQL installation bin directory")
    parser.add_argument("--variant", action="append", required=True, help="label=runtime_cost_probe; sibling build.json required")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--trials", type=int, default=6)
    parser.add_argument("--operations", type=int, default=100)
    parser.add_argument("--warmup", type=int, default=10)
    parser.add_argument("--deadline-seconds", type=int, default=120)
    parser.add_argument("--process-timeout-seconds", type=int, default=150)
    args = parser.parse_args()
    if (os.name != "posix" or len(args.variant) != 2 or not 6 <= args.trials <= 30 or args.trials % 2
            or not 1 <= args.operations <= 10000 or not 0 <= args.warmup <= 10000
            or args.operations + args.warmup > 10000 or not 1 <= args.deadline_seconds <= 600
            or not args.deadline_seconds + 15 <= args.process_timeout_seconds <= 660):
        parser.error("requires POSIX, two variants, 6–30 even trials, <=10000 total records and finite deadlines")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output directory must be empty; existing clusters/evidence are never overwritten")
    report = {"schema_version": 1, "measurement_contract": "apikit-paired-outbox-probes-v1",
              "measurement_complete": False, "trials": args.trials, "operations": args.operations,
              "warmup_operations": args.warmup, "variants": [], "attempts": [], "runs": [], "comparisons": [],
              "host": {"platform": platform.platform(), "python": platform.python_version(),
                       "cpu_ticks_per_second": os.sysconf("SC_CLK_TCK")},
              "ordering": "serial processes; two variant positions balanced with rotation/reversal across paired trials",
              "comparison_lane": "previous APIKit source; identical probe/configuration and one owned native PostgreSQL cluster",
              "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified",
              "limits": {"initdb_seconds": 60, "postgres_readiness_seconds": 30,
                         "workload_deadline_seconds": args.deadline_seconds,
                         "process_timeout_seconds": args.process_timeout_seconds,
                         "postgres_shutdown_seconds": 25, "maximum_total_records_per_invocation": 10000},
              "limitations": ["wall/op includes SQL server execution, loopback round trips, assertions and probe bookkeeping",
                  "CPU/RSS belong only to the probe process; PostgreSQL server CPU/memory are not sampled",
                  "zero CPU ticks are unresolved, never zero cost; no CPU percentage effect is inferred",
                  "memory is before/after RSS plus lifetime VmHWM, not a sampled workload peak",
                  "local durable receipt ledger; no dispatcher, remote receiver or crash-recovery result",
                  "new schema per invocation; one retained cluster and OS caches evolve across balanced trials",
                  "no independent load generator, maximum capacity or direct-Axum acceptance"]}
    owner, failure = None, None
    cleanup_started = False

    def interrupted(signum, _frame):
        if not cleanup_started:
            raise InterruptedError(f"controller interrupted by signal {signum}")

    previous_term = signal.signal(signal.SIGTERM, interrupted)
    previous_int = signal.signal(signal.SIGINT, interrupted)
    save_report(out, report)
    try:
        import psycopg
        report["host"]["psycopg"] = psycopg.__version__
        report["variants"] = preserve_variants(args.variant, "outbox", out)
        for variant in report["variants"]:
            if variant["build"].get("probe_source_sha256") != variant["probe_source_sha256"]:
                raise ValueError("outbox variants require explicit probe_source_sha256 metadata")
            variant["product_source_sha256"] = variant["build"]["product_source_sha256"]
        runner_dir = out / "provenance" / "runner"
        runner_dir.mkdir(exist_ok=False)
        runner_sources = [Path(__file__).resolve(), Path(__file__).with_name("run_module_probes.py").resolve(),
                          Path(__file__).with_name("run.py").resolve()]
        runner_hashes = {path.name: digest(path) for path in runner_sources}
        for path in runner_sources:
            shutil.copy2(path, runner_dir / path.name)
        report["runner_sha256"] = runner_hashes[Path(__file__).name]
        report["runner_source_sha256"] = runner_hashes
        owner = {"process": None, "connection": None}
        connection_options = start_cluster(args.postgres_bin.resolve(strict=True), out, report, owner)
        settings = await_ready(owner, connection_options, psycopg, out / "postgres" / "data", report)
        save_report(out, report)
        environment = os.environ.copy()
        environment["APIKIT_RUNTIME_COST_PG_URL"] = (
            f"postgresql://{USERNAME}:{connection_options['password']}@127.0.0.1:{connection_options['port']}/postgres")
        seen_schemas = set()
        for trial in range(args.trials):
            ordered = balanced_order(report["variants"], trial)
            for variant in ordered:
                relative = f"trial-{trial}/{variant['label']}"
                directory = out / relative
                attempt = {"trial": trial, "variant": variant["label"], "directory": relative,
                           "variant_order": [item["label"] for item in ordered], "status": "running"}
                report["attempts"].append(attempt)
                save_report(out, report)
                try:
                    command = [variant["binary"], "--scenario", "outbox-postgres", "--operations", str(args.operations),
                               "--warmup", str(args.warmup), "--deadline-seconds", str(args.deadline_seconds),
                               "--allow-disposable-postgres", "true"]
                    run_command(command, directory, args.process_timeout_seconds, environment, attempt)
                    payload = read_json(directory / "stdout.json")
                    row = validate_result(payload, args.operations, args.warmup,
                                          report["host"]["cpu_ticks_per_second"], settings)
                    remaining = namespaces(owner["connection"])
                    attempt["independent_namespaces_after"] = remaining
                    if remaining != report["postgres"]["namespaces_before"] or row["owned_schema"] in seen_schemas:
                        raise ValueError("fixture schema cleanup or unique ownership was not confirmed")
                    seen_schemas.add(row["owned_schema"])
                    row.update(trial=trial, variant=variant["label"], evidence_directory=relative,
                               command_wall_seconds=attempt["command_wall_seconds"], independent_schema_cleanup_verified=True)
                    report["runs"].append(row)
                    attempt["status"] = "passed"
                except BaseException as error:
                    attempt.update(status="failed", error=f"{type(error).__name__}: {error}")
                    raise
                finally:
                    save_report(out, report)
        if {path.name: digest(path) for path in runner_sources} != runner_hashes:
            raise ValueError("runner source changed during measurement")
    except BaseException as error:
        failure = f"{type(error).__name__}: {error}"
    finally:
        cleanup_started = True
        cleanup_errors = []
        if owner is not None:
            connection = owner["connection"]
            if connection is not None:
                try:
                    remaining = namespaces(connection)
                    report["postgres"]["namespaces_after"] = remaining
                    clean = remaining == report["postgres"].get("namespaces_before")
                    report["postgres"]["independent_schema_cleanup_verified"] = clean
                    if not clean:
                        cleanup_errors.append("final independent pg_namespace check found unexpected schemas")
                except BaseException as error:
                    cleanup_errors.append(f"final schema observation failed: {type(error).__name__}")
                finally:
                    try:
                        connection.close()
                    except BaseException as error:
                        cleanup_errors.append(f"observation connection close failed: {type(error).__name__}")
            if owner["process"] is not None:
                try:
                    stopped = stop_postgres(owner["process"])
                    report["postgres"]["shutdown"] = stopped
                    if stopped["forced"] or stopped["exit_code"] != 0:
                        cleanup_errors.append("PostgreSQL did not finish normal finite shutdown")
                except BaseException as error:
                    cleanup_errors.append(f"PostgreSQL shutdown failed: {type(error).__name__}")
        if cleanup_errors:
            report["cleanup_errors"] = cleanup_errors
            failure = failure or "; ".join(cleanup_errors)
        signal.signal(signal.SIGTERM, previous_term)
        signal.signal(signal.SIGINT, previous_int)
    if failure is None:
        before = [row for row in report["runs"] if row["variant"] == report["variants"][0]["label"]]
        after = [row for row in report["runs"] if row["variant"] == report["variants"][1]["label"]]
        if len(before) != args.trials or len(after) != args.trials:
            failure = "incomplete paired trials; no comparative performance result"
        else:
            report["comparisons"] = [{"reference": report["variants"][0]["label"],
                "candidate": report["variants"][1]["label"],
                "wall_ns_per_completed_operation": paired_effect(before, after, "ns_per_completed_operation"),
                "phase_wall_ns_per_completed_operation": paired_phase_effects(before, after),
                "phase_scope": "client wall time including SQL execution, round trips and assertions; not CPU attribution or causal proof",
                "cpu_percentage_effect": None,
                "cpu_reason": "Coarse probe-only CPU ticks; PostgreSQL CPU is excluded and zero ticks are unresolved.",
                "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified"}]
            report["measurement_complete"] = True
    if failure is not None:
        report["failure"] = failure
    save_report(out, report)
    print(json.dumps({"complete": report["measurement_complete"], "runs": len(report["runs"]),
                      "report": str(out / "report.json")}, allow_nan=False))
    if failure is not None:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
