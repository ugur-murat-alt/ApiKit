"""CI acceptance of emitted projects through the existing APIKit CLI.

This script owns only temporary projects/processes. Requests and assertions are
executed by apikit-cli, including the real live and loopback HTTP transports.
No installed service, external API or production database is used.
"""

import json
import os
from contextlib import closing
from pathlib import Path
import queue
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import tomllib
import watch_cli


REPO = Path(__file__).resolve().parents[3]
SUFFIX = ".exe" if os.name == "nt" else ""
LAUNCHER = REPO / "target" / "debug" / ("apikit" + SUFFIX)
ENV = dict(os.environ)
# Share a cache outside watch roots; honor Cargo's explicit local/CI override.
ENV["CARGO_TARGET_DIR"] = str(Path(ENV.get("CARGO_TARGET_DIR", REPO / "target")).resolve())
ENV["APIKIT_API_KEY"] = "apikit-ci-disposable-key-for-generated-projects"
ENV.pop("DATABASE_URL", None)


def cli(argv, cwd, expected=0, env=None, timeout=600):
    result = subprocess.run(
        [str(arg) for arg in argv], cwd=cwd, env=env or ENV,
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        timeout=timeout, check=False,
    )
    if result.returncode != expected:
        raise AssertionError(
            f"CLI exit {result.returncode}, expected {expected}: {argv}\n"
            f"stdout: {result.stdout[-16000:]}\nstderr: {result.stderr[-16000:]}"
        )
    report = json.loads(result.stdout)
    assert report["report_version"] == 1, report
    assert report["exit_code"] == expected, report
    assert report["ok"] == (expected == 0), report
    return report


def migration_acceptance(app, project):
    # Offline plan must succeed without resolving DATABASE_URL or opening a DB.
    args = [app, "migrate", "--target", "local", "--json"]
    plan = cli(args, project)
    assert plan["mode"] == "plan" and not plan["connected"], plan
    assert not plan["executed"] and plan["outcome"] == "not_applied", plan
    database = project / "disposable.db"
    env = dict(ENV, DATABASE_URL="sqlite://" + database.as_posix())
    cli(args + ["--status"], project, expected=3, env=env)
    assert not database.exists(), "read-only status created a database"
    cli(args + ["--apply"], project, expected=2, env=env)
    assert not database.exists(), "unapproved apply created a database"
    cli(args + ["--apply", "--allow-write", "--confirm-target", "wrong"], project, expected=2, env=env)
    assert not database.exists(), "wrong target confirmation caused I/O"

    config = json.loads((project / "apikit.migrations.json").read_text())
    config["targets"]["local"]["environment"] = "production"
    production = project / "production-denied.json"
    production.write_text(json.dumps(config))
    blocked = cli(
        [app, "migrate", "--config", production, "--target", "local", "--apply",
         "--allow-write", "--confirm-target", "local", "--json"],
        project, expected=2, env=env,
    )
    assert blocked["reason"] == "migration_write_blocked", blocked
    assert not database.exists(), "production apply caused I/O"

    applied = cli(args + ["--apply", "--allow-write", "--confirm-target", "local"], project, env=env)
    assert applied["executed"] and applied["outcome"] == "applied", applied
    status = cli(args + ["--status"], project, env=env)
    assert all(row["state"] == "applied" for row in status["migrations"]), status
    with closing(sqlite3.connect(database)) as connection:
        assert connection.execute("SELECT COUNT(*) FROM _sqlx_migrations WHERE success").fetchone()[0] == 1
        assert connection.execute("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='items'").fetchone()[0] == 1

    # Native SQLx reapplication is idempotent and does not duplicate the ledger.
    cli(args + ["--apply", "--allow-write", "--confirm-target", "local"], project, env=env)
    with closing(sqlite3.connect(database)) as connection:
        assert connection.execute("SELECT COUNT(*) FROM _sqlx_migrations").fetchone()[0] == 1


def dev_and_live_acceptance(app, project):
    with socket.socket() as reserve:
        reserve.bind(("127.0.0.1", 0))
        port = reserve.getsockname()[1]
    targets = project / "ci-targets.json"
    targets.write_text(json.dumps({
        "target_version": 1,
        "targets": {"owned": {
            "base_url": f"http://127.0.0.1:{port}/",
            "authorized": True, "environment": "test",
        }},
    }))
    # A bounded dev child gives a portable cleanup assertion on both platforms.
    process = subprocess.Popen(
        [str(LAUNCHER), "dev", "--run-timeout-ms", "30000", "--json",
         "--", "--addr", f"127.0.0.1:{port}"],
        cwd=project, env=ENV, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        text=True, start_new_session=os.name != "nt",
    )
    lines = queue.Queue()

    def collect():
        for line in process.stdout:
            lines.put(line)

    collector = threading.Thread(target=collect, daemon=True)
    collector.start()

    def wait_started():
        while True:
            event = json.loads(lines.get(timeout=120))
            assert event["command"] == "dev", event
            if event.get("event") == "started":
                return event
            assert event.get("event") in ("building", "restarting", "superseded"), event
            if event.get("event") == "restarting":
                assert event["cleanup"] == ("forced" if os.name == "nt" else "graceful"), event
                assert not event["ok"], event

    def wait_bound():
        expires = time.monotonic() + 5
        while True:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                    return
            except OSError:
                assert process.poll() is None, "dev server exited before binding"
                assert time.monotonic() < expires, "dev server did not bind"
                time.sleep(0.05)

    try:
        started = wait_started()
        wait_bound()
        report = cli(
            [app, "test", "GET", "/v1/hello", "--live", "owned", "--targets", targets,
             "--assert-json", '/message="Hello from APIKit"', "--json"],
            project, timeout=5,
        )
        assert report["mode"] == "live_http", report
        assert report["isolation"] == "remote_unverified", report
        denied = cli(
            [app, "test", "POST", "/v1/hello", "--expect", "405", "--live", "owned",
             "--targets", targets, "--allow-write", "--json"],
            project, expected=2, timeout=5,
        )
        assert not denied["ok"], denied
        # A source edit must produce a new process serving the new code on the
        # same port; this proves old-child cleanup and real watcher integration.
        hello = project / "src" / "modules" / "hello" / "mod.rs"
        original = hello.read_text()
        assert "Hello from APIKit" in original
        hello.write_text(original.replace("Hello from APIKit", "Reloaded by APIKit"))
        restarted = wait_started()
        assert restarted["cycle"] > started["cycle"], restarted
        assert restarted["pid"] != started["pid"], restarted
        wait_bound()
        cli([app, "test", "GET", "/v1/hello", "--live", "owned", "--targets", targets,
             "--assert-json", '/message="Reloaded by APIKit"', "--json"], project, timeout=5)
        # Per-server runtime (30s) plus the launcher's 60s graceful cleanup and
        # final bounded reap; an outer harness must not preempt valid cleanup.
        assert process.wait(timeout=100) == 3, "dev deadline must remain a failed/incomplete outcome"
        collector.join(timeout=2)
        completed = []
        while not lines.empty():
            completed.append(json.loads(lines.get_nowait()))
        assert completed and completed[-1]["exit_code"] == 3, completed
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.3):
                raise AssertionError("dev left its server child listening after timeout")
        except OSError:
            pass
    finally:
        if process.poll() is None:
            # Own the CI process group/tree too, including on assertion failure.
            if os.name == "nt":
                subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                               timeout=10, check=False)
            else:
                os.killpg(process.pid, signal.SIGTERM)
            try:
                process.wait(timeout=70)
            except subprocess.TimeoutExpired:
                if os.name != "nt":
                    os.killpg(process.pid, signal.SIGKILL)
                else:
                    process.kill()
                process.wait(timeout=5)


def main():
    assert LAUNCHER.is_file(), "build the current checkout's apikit launcher first"
    with tempfile.TemporaryDirectory(prefix="apikit-generated-") as temporary:
        base = Path(temporary)
        results = []
        for profile in ("minimal", "sql", "enterprise"):
            name = "ci-" + profile
            project = base / name
            cli([LAUNCHER, "new", name, "--template", profile, "--apikit-path", REPO, "--json"], base)
            manifest = tomllib.loads((project / "Cargo.toml").read_text())
            assert manifest["package"]["rust-version"] == "1.95.0"
            agent_guide = (project / "AGENTS.md").read_text()
            assert name in agent_guide and "{{project_name}}" not in agent_guide
            cli([LAUNCHER, "add", "module", "orders", "--json"], project)
            cli([LAUNCHER, "generate", "endpoint", "list", "--module", "orders",
                 "--method", "GET", "--route", "/v1/orders", "--access", "public", "--json"], project)
            built = cli([LAUNCHER, "build", "--json"], project)
            app = Path(built["executable"])
            assert app.is_file(), built
            cli([app, "check", "--json"], project)
            inventory = cli([app, "discover", "--section", "endpoints,tests", "--json"], project)
            assert inventory["executed"] is False
            assert inventory["selection"]["validation"] == "full_application_and_fixtures"
            assert any(row["path"] == "/v1/orders" for row in inventory["endpoints"])
            guide_inventory = cli([app, "discover", "--section", "guides,features", "--json"], project)
            assert {"outbox", "plugins", "object_storage", "grpc"} <= {
                guide["capability"] for guide in guide_inventory["guides"]
            }
            # The combined launcher must forward the embedded contract command
            # into each actual generated application, retaining its report.
            snapshot = project / "ci-contract.openapi.json"
            exported = cli([LAUNCHER, "--bin", name, "contract", "snapshot",
                            "--output", snapshot, "--json"], project)
            assert exported["command"] == "contract.snapshot", exported
            checked = cli([app, "contract", "snapshot", "--output", snapshot,
                           "--check", "--json"], project)
            assert checked["unchanged"], checked
            document = json.loads(snapshot.read_text())
            assert "/v1/orders" in document["paths"], document
            assert "/v1/hello" in document["paths"], document
            routes = cli([app, "routes", "--json"], project)
            assert any(row["path"] == "/v1/orders" for row in routes["routes"]), routes

            cases = ["hello.read"]
            if profile != "minimal":
                cases.append("database.read")
            if profile == "enterprise":
                cases.extend(["private.unauthenticated", "private.authorized"])
            arguments = [app, "test", "--local", "--json"]
            for case in cases:
                arguments.extend(["--case", case])
            report = cli(arguments, project)
            assert report["passed"] == len(cases) and not report["skipped"], report

            # A generated domain handler is visibly unimplemented, never green.
            stub = cli([app, "test", "GET", "/v1/orders", "--expect", "501",
                        "--assert-json", '/code="not_implemented"', "--local", "--json"], project)
            assert stub["passed"] == 1, stub
            incomplete = cli([app, "test", "--all", "--json"], project, expected=1)
            assert incomplete["failed"] == 1 and incomplete["skipped"] == 0, incomplete
            if profile != "minimal":
                migration_acceptance(app, project)
            if profile == "minimal":
                watched = cli(
                    [LAUNCHER, "--bin", name, "watch", "--once", "--", "test", "--all", "--json"],
                    project, expected=1,
                )
                assert watched["watch"]["selection"] == "all", watched
                assert watched["watch"]["cycle"] == 1 and watched["failed"] == 1, watched
                watch_evidence = watch_cli.exercise(LAUNCHER, project, name, ENV)
                assert watch_evidence["narrowed_cases"] < watch_evidence["full_inventory"], watch_evidence
                dev_and_live_acceptance(app, project)
                # Build failure must never report a previous executable as usable.
                source = project / "src" / "main.rs"
                source.write_text(source.read_text() + "\nthis cannot compile\n")
                failed = cli([LAUNCHER, "build", "--locked", "--json"], project, expected=3)
                assert failed["reason"] == "build_failed", failed
            results.append({"template": profile, "compiled": True, "cases": len(cases), "generated_route": True, "contract_snapshot": True})
        print(json.dumps({"generated_projects": results, "platform": sys.platform}))


if __name__ == "__main__":
    main()
