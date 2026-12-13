#!/usr/bin/env python3
"""Run PostgreSQL/outbox recovery acceptance against one owned disposable cluster.

Requires preinstalled native PostgreSQL tools and explicit write opt-in. This
fixture never accepts a database URL or an existing data directory, downloads
tools, publishes packages, or dispatches CI. Logs survive failed checks.
"""

import argparse
import datetime
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
PROCESS_DEATH_CASES = (
    "process_recovery::postgres_application_death_keeps_business_and_outbox_atomic",
    "process_recovery::postgres_worker_death_reconciles_receiver_inbox_before_fenced_settlement",
    "process_recovery::postgres_worker_death_without_retry_preserves_unknown_and_receiver_evidence",
)


def stop_owned_group(process):
    """Stop this command's POSIX group, including children after its leader exits."""
    def exists():
        try:
            os.killpg(process.pid, 0)
        except ProcessLookupError:
            return False
        return True

    def send(sig):
        try:
            os.killpg(process.pid, sig)
        except ProcessLookupError:
            pass

    send(signal.SIGTERM)
    # Reaping the leader alone does not prove that its grandchildren have exited.
    for sig, timeout in [(None, 1.0), (signal.SIGKILL, 2.0)]:
        if sig is not None:
            send(sig)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            process.poll()
            if not exists():
                process.wait(timeout=1)
                return
            time.sleep(0.025)
    process.wait(timeout=1)
    if exists():
        raise RuntimeError("owned command group did not disappear within the cleanup bound")


def append_failure(previous, message):
    return f"{previous}; {message}" if previous else message


def run(command, name, environment, output, report, timeout):
    started = time.monotonic()
    entry = {
        "command": list(map(str, command)), "log": name,
        "exit_code": None,
    }
    report["checks"].append(entry)
    process = None
    try:
        with (output / name).open("w", encoding="utf-8") as log:
            process = subprocess.Popen(
                list(map(str, command)), cwd=ROOT, env=environment,
                stdout=log, stderr=subprocess.STDOUT, start_new_session=True,
            )
            entry["exit_code"] = process.wait(timeout=timeout)
        if entry["exit_code"]:
            raise RuntimeError(f"{name}: command exited {entry['exit_code']}; inspect retained log")
    except BaseException as error:
        entry["error"] = f"{type(error).__name__}: {error}"
        if process is not None:
            try:
                stop_owned_group(process)
            except Exception as cleanup:
                entry["cleanup_error"] = f"{type(cleanup).__name__}: {cleanup}"
        raise
    finally:
        if process is not None:
            entry["exit_code"] = process.poll()
        entry["elapsed_seconds"] = round(time.monotonic() - started, 3)


def cleanup_database(fixture, pg_ctl, environment, output, report, failure):
    data = fixture / "data"
    try:
        if (data / "postmaster.pid").exists():
            try:
                run([pg_ctl, "-D", data, "-m", "fast", "-w", "-t", "10", "stop"],
                    "final-stop.log", environment, output, report, 15)
            except Exception as error:
                failure = append_failure(failure, f"graceful database shutdown failed: {error}")
                run([pg_ctl, "-D", data, "-m", "immediate", "-w", "-t", "10", "stop"],
                    "final-force-stop.log", environment, output, report, 15)
        report["cluster_stopped"] = not (data / "postmaster.pid").exists()
        service_log = fixture / "postgres.log"
        if service_log.exists():
            shutil.copyfile(service_log, output / "postgres.log")
        if report["cluster_stopped"]:
            shutil.rmtree(fixture)
            report["temporary_data_removed"] = True
    except Exception as error:
        failure = append_failure(failure, f"database cleanup failed: {error}")
        report["retained_private_fixture"] = str(fixture)
    return failure


def artifact(log, target):
    for line in log.read_text(encoding="utf-8").splitlines():
        try:
            item = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (item.get("reason") == "compiler-artifact"
                and item.get("target", {}).get("name") == target and item.get("executable")):
            path = Path(item["executable"])
            if path.is_file():
                return path.resolve()
    raise RuntimeError(f"Cargo did not report the required {target} executable")


def require_tests(log, minimum):
    match = re.search(r"test result: ok\. (\d+) passed; 0 failed; 0 ignored;", log.read_text(encoding="utf-8"))
    if not match or int(match[1]) < minimum:
        raise RuntimeError(f"{log.name}: required service tests were missing, skipped or failed")
    return int(match[1])


def require_process_death_cases(log):
    text = log.read_text(encoding="utf-8")
    for name in PROCESS_DEATH_CASES:
        if not re.search(r"^test " + re.escape(name) + r" \.\.\. ok$", text, re.MULTILINE):
            raise RuntimeError(f"{log.name}: required process-death case did not pass: {name}")
    return list(PROCESS_DEATH_CASES)


def interrupt(signum, _frame):
    raise InterruptedError(f"fixture interrupted by signal {signum}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-write", action="store_true", help="approve writes to a new owned cluster")
    parser.add_argument("--pg-bin", required=True, type=Path, help="directory containing installed native PostgreSQL tools")
    parser.add_argument("--cargo", default="cargo", help="Cargo executable; inherits the selected toolchain/environment")
    parser.add_argument("--output", type=Path, default=ROOT / "target/postgres-recovery", help="new or empty report/log directory")
    args = parser.parse_args()
    if not args.allow_write:
        parser.error("--allow-write is required for isolated service writes")
    if sys.flags.optimize or "PYTHONOPTIMIZE" in os.environ:
        parser.error("Python assertions must be enabled: remove PYTHONOPTIMIZE and do not use -O/-OO")
    if os.name != "posix":
        parser.error("this fixture requires POSIX process-group cleanup; native Windows is not supported")
    pg = {name: args.pg_bin.resolve() / name for name in ("initdb", "pg_ctl", "psql", "postgres")}
    if any(not path.is_file() or not os.access(path, os.X_OK) for path in pg.values()):
        parser.error("--pg-bin must contain executable initdb, pg_ctl, psql and postgres; no tools are downloaded")
    cargo = shutil.which(args.cargo)
    if not cargo:
        parser.error("the selected Cargo executable is unavailable")
    output = args.output.resolve()
    if output.exists() and (not output.is_dir() or any(output.iterdir())):
        parser.error("--output must be new or empty; existing evidence is never overwritten")
    output.mkdir(parents=True, exist_ok=True)
    report_path = output / "report.json"
    # Reserve this output directory before any tool or service is started.
    with report_path.open("x", encoding="utf-8") as file:
        file.write('{"ok": false, "status": "running"}\n')
    environment = dict(os.environ)
    for key in list(environment):
        if key.startswith(("PG", "APIKIT_OUTBOX_DEATH_")) or key in {
            "APIKIT_TEST_POSTGRES_URL", "APIKIT_TEST_POSTGRES_RESTART",
            "APIKIT_TEST_POSTGRES_RESTART_CONTROL",
        }:
            environment.pop(key)
    environment["CARGO_TERM_COLOR"] = "never"
    environment.pop("PYTHONOPTIMIZE", None)
    report = {"ok": False, "started_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
              "checks": [], "process_restart_verified": False, "cluster_stopped": True,
              "temporary_data_removed": True}
    started = time.monotonic()
    fixture = None
    active_test = None
    active_entry = None
    failure = None
    checks_complete = False
    signal.signal(signal.SIGTERM, interrupt)
    signal.signal(signal.SIGINT, interrupt)
    try:
        run([cargo, "test", "--locked", "-p", "apikit", "--all-features", "--test", "outbox_postgres",
             "--test", "sql_fixtures", "--no-run", "--message-format=json"],
            "build-tests.log", environment, output, report, 900)
        outbox = artifact(output / "build-tests.log", "outbox_postgres")
        sql_fixtures = artifact(output / "build-tests.log", "sql_fixtures")
        run([cargo, "build", "--locked", "-p", "quickstart", "--all-features", "--example",
             "transactional_outbox", "--message-format=json"],
            "build-example.log", environment, output, report, 900)
        example = artifact(output / "build-example.log", "transactional_outbox")
        run([pg["pg_ctl"], "--version"], "postgres-version.log", environment, output, report, 10)
        report["postgres_version"] = (output / "postgres-version.log").read_text().strip()

        fixture = Path(tempfile.mkdtemp(prefix="apikit-pg-recovery-"))
        report["temporary_data_removed"] = False
        data = fixture / "data"
        service_log = fixture / "postgres.log"
        control = fixture / "restart-control"
        control.mkdir()
        password = secrets.token_urlsafe(32)
        password_file = fixture / "password"
        password_file.write_text(password + "\n")
        password_file.chmod(0o600)
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]
        run([pg["initdb"], "-D", data, "-U", "apikit_fixture", "--auth-host=scram-sha-256",
             "--auth-local=trust", "--pwfile=" + str(password_file), "--locale=C", "--encoding=UTF8"],
            "initdb.log", environment, output, report, 120)
        with (data / "postgresql.conf").open("a") as config:
            config.write(f"\nlisten_addresses = '127.0.0.1'\nport = {port}\n"
                         "unix_socket_directories = ''\nmax_connections = 32\n"
                         "shared_buffers = '16MB'\nwork_mem = '1MB'\n"
                         "max_wal_size = '64MB'\nmin_wal_size = '32MB'\n"
                         "fsync = on\nsynchronous_commit = on\nfull_page_writes = on\n")
        environment.update({
            "PGPASSWORD": password, "PGCONNECT_TIMEOUT": "5", "PGSSLMODE": "disable",
            "APIKIT_TEST_POSTGRES_URL": f"postgresql://apikit_fixture:{password}@127.0.0.1:{port}/postgres?sslmode=disable",
            "APIKIT_TEST_POSTGRES_RESTART": "1", "APIKIT_TEST_POSTGRES_RESTART_CONTROL": str(control),
        })

        observations = 0

        def observe(query):
            nonlocal observations
            observations += 1
            name = f"observation-{observations:02}.log"
            run(
                [str(pg["psql"]), "-X", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1",
                 "-p", str(port), "-U", "apikit_fixture", "-d", "postgres", "-c", query],
                name, environment, output, report, 15,
            )
            return (output / name).read_text(encoding="utf-8").strip()

        durability_query = ("SELECT current_setting('fsync'), current_setting('synchronous_commit'), "
                            "current_setting('full_page_writes'), pg_postmaster_start_time()")
        report["cluster_stopped"] = False
        run([pg["pg_ctl"], "-D", data, "-l", service_log, "-w", "-t", "20", "start"],
            "start.log", environment, output, report, 30)
        report["durability_before"] = observe(durability_query)
        if report["durability_before"].split("|")[:3] != ["on", "on", "on"]:
            raise RuntimeError("required database durability settings are not enabled")
        report["postmaster_pid_before"] = int((data / "postmaster.pid").read_text().splitlines()[0])
        command = [str(outbox), "--ignored", "--test-threads=1", "--nocapture"]
        test_started = time.monotonic()
        active_entry = {"command": command, "log": "outbox.log", "exit_code": None}
        report["checks"].append(active_entry)
        with (output / "outbox.log").open("w") as log:
            active_test = subprocess.Popen(command, cwd=ROOT, env=environment, stdout=log,
                                           stderr=subprocess.STDOUT, start_new_session=True)
            while active_test.poll() is None:
                if time.monotonic() - test_started > 120:
                    raise TimeoutError("outbox tests exceeded their 120-second execution bound")
                if (control / "ready").exists() and not report["process_restart_verified"]:
                    report["test_observed_server_start_before"] = (control / "ready").read_text()
                    run([pg["pg_ctl"], "-D", data, "-m", "immediate", "-w", "-t", "10", "stop"],
                        "immediate-stop.log", environment, output, report, 15)
                    run([pg["pg_ctl"], "-D", data, "-l", service_log, "-w", "-t", "20", "start"],
                        "restart.log", environment, output, report, 25)
                    report["postmaster_pid_after"] = int((data / "postmaster.pid").read_text().splitlines()[0])
                    report["durability_after"] = observe(durability_query)
                    if (report["durability_after"].split("|")[:3] != ["on", "on", "on"]
                            or report["durability_after"] == report["durability_before"]):
                        raise RuntimeError("a durable database process restart was not observed")
                    (control / "restarted").write_text("restarted\n")
                    report["process_restart_verified"] = True
                time.sleep(0.05)
            code = active_test.returncode
        active_entry.update(exit_code=code, elapsed_seconds=round(time.monotonic() - test_started, 3))
        if code or not report["process_restart_verified"]:
            raise RuntimeError("required outbox tests or process restart did not complete successfully")
        active_test = None
        report["outbox_tests_passed"] = require_tests(output / "outbox.log", 16)
        report["application_worker_death_cases"] = require_process_death_cases(output / "outbox.log")
        report["receiver_reconciliation"] = "native_transactional_inbox; same_database; not_external_receiver_or_ha"
        environment.pop("APIKIT_TEST_POSTGRES_RESTART")
        environment.pop("APIKIT_TEST_POSTGRES_RESTART_CONTROL")
        run([sql_fixtures, "--ignored", "--test-threads=1"], "sql-fixtures.log", environment, output, report, 120)
        report["sql_fixture_tests_passed"] = require_tests(output / "sql-fixtures.log", 5)
        run([sys.executable, "-E", ROOT / "scripts/verify-outbox.py", "--binary", example],
            "outbox-cli.log", environment, output, report, 180)
        report["remaining_fixture_schemas"] = int(observe(
            "SELECT COUNT(*) FROM pg_namespace WHERE nspname NOT IN ('pg_catalog', 'information_schema', 'public') "
            "AND nspname NOT LIKE 'pg_toast%' AND nspname NOT LIKE 'pg_temp%'"))
        if report["remaining_fixture_schemas"]:
            raise RuntimeError("service tests left owned schemas behind")
        checks_complete = True
    except Exception as error:
        failure = f"{type(error).__name__}: {error}"
    finally:
        # A second interrupt must not skip the bounded database teardown/report.
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        try:
            if active_test is not None:
                try:
                    stop_owned_group(active_test)
                finally:
                    active_entry.update(exit_code=active_test.poll(),
                                        elapsed_seconds=round(time.monotonic() - test_started, 3))
        except Exception as error:
            failure = append_failure(failure, f"test-process cleanup failed: {error}")
        if fixture is not None:
            failure = cleanup_database(fixture, pg["pg_ctl"], environment, output, report, failure)
        report.update(ok=checks_complete and failure is None and report["cluster_stopped"] and report["temporary_data_removed"],
                      error=failure, finished_utc=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                      elapsed_seconds=round(time.monotonic() - started, 3))
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
