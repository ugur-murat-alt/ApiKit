#!/usr/bin/env python3
"""Frozen common-profile acceptance; no arbitrary HTTP target is accepted."""
from contextlib import contextmanager
import argparse
import json
import os
from pathlib import Path
import signal
import sys
import urllib.parse
import uuid

sys.dont_write_bytecode = True


class TrialTerminated(BaseException):
    """Coordinator cutoff; unwind owned contexts without a success report."""


def terminate_trial(_signal, _frame):
    # A repeated TERM must not interrupt cleanup halfway through. The external
    # coordinator retains its finite graceful deadline and forced cutoff.
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    raise TrialTerminated()


def require(condition, message):
    if not condition:
        raise AssertionError(message)


def availability(server, harness, acceptance):
    checks = []
    route = f"/v1/products/{harness.PRODUCT_1}/availability"
    server.request("GET", route + "?quantity=1", expected=401)
    current = acceptance.stock(server)

    def read(quantity, expected_stock, key=acceptance.READER, headers=None):
        body = server.request("GET", route + f"?quantity={quantity}", key=key,
                              headers=headers, expected=200)[2]
        require(body == {"id": harness.PRODUCT_1, "requested": quantity,
                         "available": expected_stock, "sufficient": expected_stock >= quantity},
                "availability returned incorrect business data")

    read(1, current)
    read(1000, current, acceptance.ADMIN)
    checks.append("availability_permissions")
    read(1, 10, acceptance.OTHER)
    read(1, current, headers={"x-tenant-id": "tenant-b"})
    checks.append("availability_tenant_scope")
    for query in ["", "?quantity=0", "?quantity=1001", "?quantity=no",
                  "?quantity=1&extra=x"]:
        server.request("GET", route + query, key=acceptance.READER, expected=422)
    server.request("GET", "/v1/products/invalid/availability?quantity=1",
                   key=acceptance.READER, expected=422)
    server.request("GET", "/v1/products/00000000-0000-4000-8000-999999999999/availability?quantity=1",
                   key=acceptance.READER, expected=404)
    checks.append("availability_validation")
    return checks, current, read


@contextmanager
def owned_schema(harness, environment, cleanup):
    owner = uuid.uuid4().hex
    name = "orders_exp_" + owner[:20]
    marker = "apikit-productivity-owner:" + owner
    fence = int(owner[16:], 16) - (1 << 63)
    require(environment.get("ORDER_ALLOW_TEST_DATABASE") == "1", "disposable database opt-in missing")
    # pg_env validates loopback and TLS inputs before any mutation.
    harness.pg_env(environment)
    cache = urllib.parse.urlsplit(environment["ORDER_REDIS_URL"])
    require(cache.hostname in ("127.0.0.1", "localhost", "::1"), "cache must be disposable loopback")
    require(not harness.sql(f"SELECT nspname FROM pg_namespace WHERE nspname='{name}'", environment),
            "owned fixture schema already exists")
    parsed = urllib.parse.urlsplit(environment["ORDER_DATABASE_URL"])
    query = [(key, value) for key, value in urllib.parse.parse_qsl(parsed.query) if key != "options"]
    query.append(("options", f"-csearch_path={name}"))
    fixture = dict(environment, ORDER_DATABASE_URL=urllib.parse.urlunsplit(
        parsed._replace(query=urllib.parse.urlencode(query))), ORDER_SCHEMA=name,
        ORDER_CACHE_NAMESPACE=name, ORDER_TEST_ISOLATION="0")
    # Install the cleanup owner before issuing CREATE. Both CREATE+ownership
    # marker and cleanup use one native transaction and the same advisory fence.
    # Names/tokens are generated locally, never accepted from an HTTP caller.
    cleanup["schema_creation"] = "attempted"
    try:
        harness.sql(f"""BEGIN;
            SET LOCAL lock_timeout = '4s';
            SET LOCAL statement_timeout = '5s';
            SELECT pg_advisory_xact_lock({fence});
            CREATE SCHEMA "{name}";
            COMMENT ON SCHEMA "{name}" IS '{marker}';
            COMMIT;""", environment)
        cleanup["schema_creation"] = "confirmed"
        for file in ["migrations/0001_orders.sql", "domain/fixtures/seed.sql"]:
            harness.run(["psql", "--no-psqlrc", "--no-password", "--set=ON_ERROR_STOP=1",
                         "--file", file], env=harness.pg_env(fixture, name), timeout=30)
        yield fixture
    except BaseException as error:
        # Keep the original setup/signal/acceptance failure even if cleanup
        # itself subsequently fails or cannot confirm the creation outcome.
        cleanup["work_failure_type"] = type(error).__name__
        raise
    finally:
        cleanup["schema_cleanup"] = "attempted"
        try:
            # Ownership is rechecked while holding the fence. A collision or
            # a replaced schema is an error, never permission to drop it.
            harness.sql(f"""BEGIN;
                SET LOCAL lock_timeout = '4s';
                SET LOCAL statement_timeout = '5s';
                SELECT pg_advisory_xact_lock({fence});
                DO $cleanup$
                BEGIN
                    IF EXISTS (SELECT 1 FROM pg_namespace WHERE nspname='{name}') THEN
                        IF (SELECT obj_description(oid, 'pg_namespace')
                            FROM pg_namespace WHERE nspname='{name}') IS DISTINCT FROM '{marker}' THEN
                            RAISE EXCEPTION 'fixture schema ownership was not confirmed';
                        END IF;
                        DROP SCHEMA "{name}" CASCADE;
                    END IF;
                    IF EXISTS (SELECT 1 FROM pg_namespace WHERE nspname='{name}') THEN
                        RAISE EXCEPTION 'fixture schema cleanup was not confirmed';
                    END IF;
                END
                $cleanup$;
                COMMIT;""", environment)
            # A CREATE command interrupted before its reply may not yet have
            # reached the fence. Successful cleanup cannot certify that no late
            # server-side creation is possible; retain that uncertainty even if
            # the schema currently looks absent. Dispose the owned DB service.
            require(cleanup["schema_creation"] == "confirmed",
                    "schema creation outcome remains unconfirmed")
            cleanup["schema_cleanup"] = "confirmed"
        except BaseException as error:
            cleanup["schema_cleanup"] = "unconfirmed"
            cleanup["schema_cleanup_failure_type"] = type(error).__name__
            raise


def database_snapshot(harness, env):
    # Only owned fixture state; values stay in memory and are not logged.
    return tuple(harness.sql(f"SELECT to_jsonb(row)::text FROM {table} AS row ORDER BY 1",
                             env, env["ORDER_SCHEMA"])
                 for table in ("products", "orders", "order_lines", "audit_records"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--kind", choices=("apikit", "axum"), required=True)
    parser.add_argument("--reports", type=Path, required=True)
    parser.add_argument("--allow-write", action="store_true", required=True)
    args = parser.parse_args()
    args.reports.mkdir(parents=True, exist_ok=False)
    sys.path.insert(0, str(args.workspace / "scripts"))
    import harness
    import acceptance
    result = {"protocol_version": 1, "task": "enterprise-availability-v1",
              "passed": False, "checks": [],
              "cleanup_scope": "owned servers and PostgreSQL schema; disposable services remain coordinator-owned",
              "cleanup": {"schema_creation": "not_started", "schema_cleanup": "not_started",
                          "server_cleanup": "not_started"}}
    previous_term = signal.signal(signal.SIGTERM, terminate_trial)
    server_owner = None
    try:
        with owned_schema(harness, dict(os.environ), result["cleanup"]) as env:
            server_owner = harness.OwnedServer(args.binary.resolve(), env, args.reports / "server.log",
                                               kind=args.kind)
            with server_owner as server:
                before = database_snapshot(harness, env)
                checks, stock, read = availability(server, harness, acceptance)
                require(database_snapshot(harness, env) == before, "availability read mutated database")
                result["checks"] += [{"name": name, "passed": True} for name in checks]
                server.request("POST", f"/v1/inventory/{harness.PRODUCT_1}/adjust",
                               key=acceptance.ADMIN, body={"delta": 2}, expected=200)
                before = database_snapshot(harness, env)
                read(1, stock + 2)
                read(1, 10, acceptance.OTHER)
                require(database_snapshot(harness, env) == before, "fresh availability read mutated database")
                server.request("POST", f"/v1/inventory/{harness.PRODUCT_1}/adjust",
                               key=acceptance.ADMIN, body={"delta": -2}, expected=200)
                result["checks"].append({"name": "availability_authoritative_read", "passed": True})
                scenarios, _ = acceptance.domain_acceptance(server, env)
                require(len(scenarios) >= 9, "existing domain acceptance was incomplete")
                result["checks"].append({"name": "existing_enterprise_domain_acceptance",
                                         "passed": True, "scenarios": scenarios})
        require(result["cleanup"]["schema_cleanup"] == "confirmed"
                and server_owner.process is not None and server_owner.process.poll() == 0
                and server_owner.log.closed, "owned cleanup was not confirmed")
        result["checks"].append({"name": "owned_cleanup", "passed": True})
        result["passed"] = True
    except (Exception, TrialTerminated, KeyboardInterrupt) as error:
        # Do not serialize native SQL/credential/error details into evidence.
        result["failure_type"] = type(error).__name__
    finally:
        if server_owner is not None:
            process = server_owner.process
            result["cleanup"]["server_cleanup"] = (
                "confirmed" if process is not None and process.poll() == 0 and server_owner.log.closed
                else "unconfirmed")
        # A forced kill may prevent this report entirely. The controller must
        # retain that as a failed attempt with unknown cleanup, never acceptance.
        print(json.dumps(result, sort_keys=True))
        (args.reports / "acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
        signal.signal(signal.SIGTERM, previous_term)
    return 0 if result["passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
