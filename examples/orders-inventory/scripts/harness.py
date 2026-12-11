"""Bounded utilities for the owned reference acceptance processes.

This is application acceptance code, not a replacement APIKit CLI runner. It
starts its own loopback server and never accepts an arbitrary HTTP target.
"""

from contextlib import contextmanager
import http.client
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import subprocess
import sys
import time
import urllib.parse

EXAMPLE = Path(__file__).resolve().parents[1]
REPO = EXAMPLE.parents[1]
PRODUCT_1 = "00000000-0000-4000-8000-000000000001"
PRODUCT_2 = "00000000-0000-4000-8000-000000000002"
PRODUCT_3 = "00000000-0000-4000-8000-000000000003"
SEED_ORDER = "00000000-0000-4000-8000-000000000100"


def run(command, *, env=None, cwd=EXAMPLE, timeout=60, expected=0):
    process = subprocess.Popen([str(value) for value in command], env=env, cwd=cwd,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                               start_new_session=True)
    try:
        output, errors = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        # Cargo/CLI tools can own a child process. Reap the owned process group
        # as well as the direct child; a timeout must not leave test servers alive.
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        try:
            process.communicate(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            process.communicate(timeout=5)
        raise TimeoutError(f"{Path(str(command[0])).name} exceeded its acceptance deadline") from None
    result = subprocess.CompletedProcess(command, process.returncode, output, errors)
    if expected is not None and result.returncode != expected:
        # Native tools may include DSNs or SQL data in diagnostics. Keep failure
        # evidence to an exit code; server logs have the same app redaction rules.
        raise AssertionError(f"{Path(str(command[0])).name} returned {result.returncode}, expected {expected}")
    return result


def cli(binary, arguments, report_path, *, env, expected=0, timeout=60):
    # Cached build directories can contain evidence from an older invocation.
    # A success or abort below must only publish this invocation's own reports.
    failure_path = report_path.with_suffix(".process-failure.json")
    report_path.unlink(missing_ok=True)
    failure_path.unlink(missing_ok=True)
    result = run([binary, *arguments, "--json"], env=env, timeout=timeout, expected=None)
    try:
        report = json.loads(result.stdout)
    except json.JSONDecodeError:
        # Native panic diagnostics may also contain DSNs or SQL. Publish only
        # known failure markers and source basenames, never arbitrary stderr.
        errors = result.stderr[:65536]
        locations = [
            {"thread": match[0], "file": Path(match[1]).name,
             "line": int(match[2]), "column": int(match[3])}
            for match in re.findall(
                r"thread '(main|tokio-runtime-worker)'(?: \(\d+\))? panicked at ([A-Za-z0-9_./:\\-]+):(\d+):(\d+)",
                errors
            )[:4]
        ]
        markers = []
        if "overflowed its stack" in errors or "fatal runtime error: stack overflow" in errors:
            markers.append("stack_overflow")
        if "CryptoProvider" in errors and "Could not automatically determine" in errors:
            markers.append("rustls_crypto_provider_selection")
        diagnostic = {
            "process_exit_code": result.returncode,
            "stdout_bytes": len(result.stdout.encode()),
            "stderr_bytes": len(result.stderr.encode()),
            "stderr_markers": markers,
            "panic_locations": locations,
        }
        failure_path.write_text(json.dumps(diagnostic, indent=2) + "\n")
        print(json.dumps(diagnostic, sort_keys=True), file=sys.stderr)
        raise AssertionError(
            f"CLI exited {result.returncode} without valid JSON; see {failure_path.name}"
        ) from None
    report_path.write_text(json.dumps(report, indent=2) + "\n")
    accepted = (expected,) if isinstance(expected, int) else expected
    assert result.returncode in accepted, f"CLI returned {result.returncode}, expected {accepted}; see {report_path.name}"
    assert report["report_version"] == 1
    assert report["exit_code"] == result.returncode
    assert report["ok"] is (result.returncode == 0)
    return report


def pg_env(env, schema=None):
    parsed = urllib.parse.urlsplit(env["ORDER_DATABASE_URL"])
    assert parsed.hostname in ("127.0.0.1", "localhost"), "only owned loopback database permitted"
    assert parsed.scheme in ("postgres", "postgresql")
    query = urllib.parse.parse_qs(parsed.query)
    result = dict(env, PGHOST=parsed.hostname, PGPORT=str(parsed.port or 5432),
                  PGUSER=urllib.parse.unquote(parsed.username or ""),
                  PGPASSWORD=urllib.parse.unquote(parsed.password or ""),
                  PGDATABASE=parsed.path.lstrip("/"), PGSSLMODE="verify-full",
                  PGSSLROOTCERT=query["sslrootcert"][0], PGCONNECT_TIMEOUT="5", PGOPTIONS="")
    if schema:
        assert re.fullmatch(r"orders_[a-z0-9_]{1,48}", schema)
        result["PGOPTIONS"] = f"-csearch_path={schema}"
    return result


def sql(statement, env, schema=None):
    return run(["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
                "--no-align", "--set=ON_ERROR_STOP=1", "--command", statement],
               env=pg_env(env, schema), timeout=15).stdout.strip()


@contextmanager
def held_transaction(statement, env):
    """Hold a real isolated DB transaction; caller statement must emit no rows."""
    process = subprocess.Popen(["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
                                "--no-align", "--set=ON_ERROR_STOP=1"], env=pg_env(env, env["ORDER_SCHEMA"]),
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                               text=True, bufsize=1)
    try:
        process.stdin.write(f"BEGIN;\n{statement};\n\\echo HELD\n")
        process.stdin.flush()
        readable, _, _ = select.select([process.stdout], [], [], 5)
        assert readable and process.stdout.readline().strip() == "HELD", "isolated SQL lock was not acquired"
        yield
    finally:
        if process.poll() is None:
            process.stdin.write("ROLLBACK;\n\\quit\n")
            process.stdin.flush()
            process.stdin.close()
            try:
                assert process.wait(timeout=5) == 0
            except BaseException:
                process.kill()
                process.wait(timeout=5)
                raise


@contextmanager
def database_fixture(binary, env, report_dir, label):
    assert env.get("ORDER_ALLOW_TEST_DATABASE") == "1"
    assert re.fullmatch(r"[a-z0-9_]{1,24}", label)
    schema = f"orders_{label}_{os.getpid()}"
    assert not sql(f"SELECT nspname FROM pg_namespace WHERE nspname='{schema}'", env)
    sql(f'CREATE SCHEMA "{schema}"', env)
    parsed = urllib.parse.urlsplit(env["ORDER_DATABASE_URL"])
    query = urllib.parse.parse_qsl(parsed.query)
    query = [(key, value) for key, value in query if key != "options"]
    query.append(("options", f"-csearch_path={schema}"))
    dsn = urllib.parse.urlunsplit(parsed._replace(query=urllib.parse.urlencode(query)))
    fixture_env = dict(env, ORDER_DATABASE_URL=dsn, ORDER_SCHEMA=schema,
                       ORDER_CACHE_NAMESPACE=schema, ORDER_TEST_ISOLATION="0")
    try:
        plan = cli(binary, ["migrate", "--config", "apikit.migrations.json", "--target", "local"],
                   report_dir / f"{label}-migration-plan.json", env=fixture_env)
        assert plan["connected"] is False and plan["executed"] is False
        assert sql("SELECT to_regclass('_sqlx_migrations') IS NULL", env, schema) == "t"
        denied = cli(binary, ["migrate", "--config", "apikit.migrations.json", "--target", "local", "--apply"],
                     report_dir / f"{label}-migration-denied.json", env=fixture_env, expected=2)
        assert denied["ok"] is False
        applied = cli(binary, ["migrate", "--config", "apikit.migrations.json", "--target", "local",
                               "--apply", "--allow-write", "--confirm-target", "local"],
                      report_dir / f"{label}-migration-apply.json", env=fixture_env)
        assert applied["migrations"] and all(item["state"] == "applied" for item in applied["migrations"])
        status = cli(binary, ["migrate", "--config", "apikit.migrations.json", "--target", "local", "--status"],
                     report_dir / f"{label}-migration-status.json", env=fixture_env)
        assert status["connected"] is True and status["executed"] is False
        run(["psql", "--no-psqlrc", "--no-password", "--set=ON_ERROR_STOP=1", "--file", "domain/fixtures/seed.sql"],
            env=pg_env(env, schema))
        yield fixture_env
    finally:
        sql(f'DROP SCHEMA IF EXISTS "{schema}" CASCADE', env)


class OwnedServer:
    def __init__(self, binary, env, log_path, *, kind="apikit"):
        self.env = env
        self.kind = kind
        self.process = None
        self.log = log_path.open("w")
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            self.port = listener.getsockname()[1]
        self.base = f"http://127.0.0.1:{self.port}"
        self.command = [str(binary), "serve", "--addr", f"127.0.0.1:{self.port}"]

    def __enter__(self):
        self.process = subprocess.Popen(self.command, env=self.env, cwd=EXAMPLE,
                                        stdout=self.log, stderr=self.log, start_new_session=True)
        try:
            self.wait_ready()
        except BaseException:
            self.stop()
            raise
        return self

    def request(self, method, path, *, key=None, body=None, headers=None, expected=None, timeout=8):
        assert path.startswith("/") and not path.startswith("//")
        request_headers = {"accept": "application/json", **(headers or {})}
        if key is not None:
            request_headers["x-api-key"] = self.env[key]
        data = None if body is None else json.dumps(body, separators=(",", ":"), sort_keys=True).encode()
        if data is not None:
            request_headers["content-type"] = "application/json"
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        try:
            connection.request(method, path, data, request_headers)
            response = connection.getresponse()
            raw = response.read(1_048_577)
            assert len(raw) <= 1_048_576, "acceptance response exceeded bound"
            headers = {name.lower(): value for name, value in response.getheaders()}
            payload = json.loads(raw) if "json" in headers.get("content-type", "") and raw else raw.decode()
            if expected is not None:
                assert response.status == expected, f"{method} {path.split('?')[0]} returned {response.status}, expected {expected}"
            return response.status, headers, payload
        finally:
            connection.close()

    def wait_ready(self, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise AssertionError(f"owned {self.kind} server exited before readiness")
            try:
                status, _, _ = self.request("GET", "/health/ready", timeout=1)
                if status == 200:
                    return
            except (OSError, http.client.HTTPException, TimeoutError):
                pass
            time.sleep(0.1)
        raise AssertionError("owned reference server readiness deadline exceeded")

    def stop(self):
        if self.process is not None:
            if self.process.poll() is None:
                os.killpg(self.process.pid, signal.SIGTERM)
                try:
                    self.process.wait(timeout=30)
                except subprocess.TimeoutExpired:
                    os.killpg(self.process.pid, signal.SIGKILL)
                    self.process.wait(timeout=5)
                    raise AssertionError("owned reference server exceeded bounded shutdown")
            assert self.process.returncode == 0, f"owned server shutdown returned {self.process.returncode}"
        self.log.close()

    def __exit__(self, exc_type, exc, tb):
        self.stop()
