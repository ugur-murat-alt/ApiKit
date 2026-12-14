#!/usr/bin/env python3
"""Frozen E1 maintenance evaluator using the existing identity fixture owners."""
from __future__ import annotations

import argparse
from contextlib import redirect_stdout
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import sys
import tempfile
from types import SimpleNamespace

sys.dont_write_bytecode = True
TASK = "identity-preferences-summary-v1"
ROUTE = "/me/preferences/summary"


class TrialTerminated(BaseException):
    pass


def terminate(signum, frame):
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    raise TrialTerminated()


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def checksum(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def no_store(response):
    directives = {part.strip().lower() for part in response.headers.get("cache-control", "").split(",")}
    require({"private", "no-store"} <= directives, "summary response did not forbid private-data storage")


def read_summary(actor, expected=None, headers=None):
    response = actor.request("GET", ROUTE, headers=headers)
    require(response.status == 200, "authenticated summary did not return 200")
    no_store(response)
    value = response.json()
    require(isinstance(value, dict) and set(value) == {"locale", "email_notifications"},
            "summary response fields differ from its closed contract")
    require(value["locale"] in ("en", "tr") and type(value["email_notifications"]) is bool,
            "summary response types or locale are invalid")
    require("set-cookie" not in response.headers and "x-csrf-token" not in response.headers,
            "summary emitted a cookie or private CSRF value")
    if expected is not None:
        require(value == expected, "summary differs from authoritative current-user preferences")
    return value


def summary_contract(suite):
    anonymous = suite.actor()
    for headers in (None, {"Cookie": "__Host-apikit-session=invalid"}):
        response = anonymous.request("GET", ROUTE, headers=headers)
        require(response.status == 401, "missing or invalid summary credentials were not denied")
        no_store(response)
    reader = suite.actor("a_reader")
    defaults = reader.request("GET", "/me/preferences")
    require(defaults.status == 200, "existing preferences read failed")
    read_summary(reader, {key: defaults.json()[key] for key in ("locale", "email_notifications")})


def save(suite, actor, locale, notifications):
    value = {"theme": "dark", "locale": locale, "email_notifications": notifications}
    response = actor.request("PUT", "/me/preferences", value, suite.csrf(actor))
    require(response.status == 200 and response.json() == value, "existing preference update failed")
    return {"locale": locale, "email_notifications": notifications}


def summary_isolation(suite):
    actors = [(suite.actor("a_admin"), "en", True),
              (suite.actor("a_reader"), "tr", False),
              (suite.actor("b_admin"), "en", False)]
    expected = [save(suite, actor, locale, notifications) for actor, locale, notifications in actors]
    for (actor, _, _), value in zip(actors, expected):
        read_summary(actor, value)
        read_summary(actor, value, {"X-Tenant-ID": "tenant-b", "X-User-ID": suite.users["b_admin"]["user_id"]})


def summary_persistence(suite):
    actor = suite.actor("a_reader")
    read_summary(actor, save(suite, actor, "tr", True))
    expected = save(suite, actor, "en", False)
    read_summary(actor, expected)
    suite.environment.owner.stop(suite.arm)
    suite.environment.start_app(suite.arm, suite.binary, suite.app_env)
    read_summary(actor, expected)


def summary_revoked(suite, sql_literal):
    actor = suite.actor("a_reader")
    revoked_cookie = suite.native_copy(actor)
    suite.actors.append(revoked_cookie)
    response = actor.request("POST", "/auth/logout", csrf=suite.csrf(actor))
    require(response.status == 204, "existing logout did not complete")
    response = revoked_cookie.request("GET", ROUTE)
    require(response.status == 401, "revoked local session retained summary access")
    no_store(response)
    expired = suite.actor("a_reader")
    session = sql_literal(suite.current_session(expired))
    suite.sql(f"UPDATE identity_sessions SET created_at=0,expires_at=1 WHERE id={session}")
    response = expired.request("GET", ROUTE)
    require(response.status == 401, "expired local session retained summary access")
    no_store(response)
    member = suite.actor("a_admin")
    user = sql_literal(suite.users["a_admin"]["user_id"])
    try:
        suite.sql(f"UPDATE identity_memberships SET active=false WHERE user_id={user}")
        response = member.request("GET", ROUTE)
        require(response.status in (401, 403), "revoked membership retained summary access")
        no_store(response)
    finally:
        suite.sql(f"UPDATE identity_memberships SET active=true WHERE user_id={user}")


def summary_read_only(suite):
    actor = suite.actor("a_reader")
    expected = save(suite, actor, "tr", False)
    tables = ("identity_users", "identity_memberships", "identity_preferences", "identity_sessions",
              "apikit_outbox_records_v1", "identity_profile_receipts")

    def snapshot():
        # Values stay in memory; credentials/session rows never enter reports.
        return tuple(suite.sql(f"SELECT to_jsonb(row)::text FROM {table} AS row ORDER BY 1") for table in tables)

    before = snapshot()
    for _ in range(3):
        read_summary(actor, expected)
    require(snapshot() == before, "summary read modified profile, membership, preferences, session or outbox state")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--kind", choices=("apikit", "axum"), required=True)
    parser.add_argument("--reports", type=Path, required=True)
    parser.add_argument("--fixture-manifest", type=Path, required=True)
    parser.add_argument("--allow-write", action="store_true", required=True)
    args = parser.parse_args()
    result = {"protocol_version": 1, "task": TASK, "passed": False, "checks": [],
              "client_mode": "real_https_protocol", "browser_verified": False,
              "full_e1_acceptance": False, "cleanup": "not_started"}
    environment = None
    cleanup_ok = False
    try:
        require(args.fixture_manifest.is_file(), "frozen identity fixture manifest is missing")
        require(__debug__ and os.name == "posix", "POSIX and enabled Python assertions are required")
        require(shutil.which("openssl") is not None, "native OpenSSL is required")
        require(args.binary.is_file(), "selected application binary is missing")
        require(not args.reports.resolve().is_relative_to(args.workspace.resolve()), "private service work must stay outside source")
        args.reports.mkdir(parents=True, exist_ok=False, mode=0o700)
        frozen = json.loads(args.fixture_manifest.read_text())
        require(frozen.get("schema") == "apikit.identity.experiment-fixtures.v1", "identity fixture manifest schema is invalid")
        for name in ("fixture_binary", "keycloak_archive"):
            item = frozen[name]
            require(Path(item["path"]).is_file() and checksum(item["path"]) == item["sha256"],
                    "frozen fixture artifact changed or is unavailable")
        for name, expected in frozen["postgres_binaries"].items():
            path = Path(frozen["postgres_bin"]) / name
            require(path.is_file() and checksum(path) == expected, "frozen PostgreSQL binary changed or is unavailable")
        sys.path.insert(0, str(args.workspace.resolve() / "scripts"))
        from acceptance import Acceptance
        from fixture_support import Environment, PROVIDER, sql_literal
        require(frozen["keycloak_archive"]["sha256"] == PROVIDER["archive_sha256"], "provider archive is not the frozen E1 version")
        settings = SimpleNamespace(postgres_bin=frozen["postgres_bin"], postgres_share=frozen["postgres_share"],
                                   keycloak_archive=frozen["keycloak_archive"]["path"],
                                   sdk_rust_bin=None, sdk_ts_script=None)
        signal.signal(signal.SIGTERM, terminate)
        signal.signal(signal.SIGINT, terminate)
        with tempfile.TemporaryDirectory(prefix="owned-identity-", dir=args.reports) as temporary:
            try:
                environment = Environment(settings, Path(temporary))
                environment.setup_tls()
                environment.setup_postgres()
                environment.setup_provider()
                config, app_env = environment.config(args.kind)
                environment.owner.run("isolated migration", [frozen["fixture_binary"]["path"], "--allow-write"],
                                      env=app_env, timeout=60)
                environment.seed(config["schema"])
                environment.start_app(args.kind, str(args.binary.resolve()), app_env)
                suite = Acceptance(environment, args.kind, str(args.binary.resolve()), app_env, config["schema"])
                cases = [("existing_identity_authentication", suite.anonymous),
                         ("existing_identity_csrf", suite.csrf_denials),
                         ("existing_identity_tenant_scope", suite.permissions),
                         ("summary_authenticated_contract", lambda: summary_contract(suite)),
                         ("summary_user_tenant_isolation", lambda: summary_isolation(suite)),
                         ("summary_persistence_restart", lambda: summary_persistence(suite)),
                         ("summary_revoked_access", lambda: summary_revoked(suite, sql_literal)),
                         ("summary_read_only", lambda: summary_read_only(suite))]
                for name, function in cases:
                    with redirect_stdout(sys.stderr):
                        suite.case(name, function)
                    observed = suite.results[-1]
                    result["checks"].append({"name": name, "passed": observed["status"] == "passed", "observation": observed})
                result["postgres_version"] = environment.pg_version
                result["provider"] = {"version": PROVIDER["version"], "archive_sha256": PROVIDER["archive_sha256"],
                                      "distribution": "native", "container_verified": False}
                result["binary_sha256"] = checksum(args.binary)
            finally:
                if environment is not None:
                    environment.close()
                cleanup_ok = True
    except BaseException as error:
        # Exceptions can contain URLs, passwords or process output. Retain only
        # static assertion messages and categorical failure information.
        result["error_type"] = type(error).__name__
        if isinstance(error, AssertionError):
            result["assertion"] = str(error)[:240]
    finally:
        result["cleanup"] = "confirmed" if cleanup_ok else "failed_or_not_started"
        result["checks"].append({"name": "owned_cleanup", "passed": cleanup_ok})
    result["passed"] = len(result["checks"]) == 9 and all(item["passed"] for item in result["checks"]) and "error_type" not in result
    if args.reports.is_dir():
        with (args.reports / "acceptance.json").open("x") as output:
            json.dump(result, output, indent=2, sort_keys=True)
            output.write("\n")
    print(json.dumps(result, sort_keys=True))
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
