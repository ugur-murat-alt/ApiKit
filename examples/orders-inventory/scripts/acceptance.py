"""Run real domain/parity/failure acceptance against owned loopback processes.

Only the SQL fixtures and compose services created for this example are mutated.
APIKit's CLI remains the fixture/live/migration runner. This harness adds the
cross-request business invariants that status/schema tests cannot establish.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import select
import signal
import subprocess
import sys
import time
import urllib.parse

from harness import EXAMPLE, PRODUCT_1, PRODUCT_2, PRODUCT_3, OwnedServer, cli, database_fixture, held_transaction, pg_env, run, sql

ADMIN = "ORDER_TENANT_A_ADMIN_KEY"
READER = "ORDER_TENANT_A_READER_KEY"
OTHER = "ORDER_TENANT_B_ADMIN_KEY"
TRACE_ID = "4bf92f3577b34da6a3ce929d0e0e4736"
TRACEPARENT = f"00-{TRACE_ID}-00f067aa0ba902b7-01"


def order(product=PRODUCT_1, quantity=1):
    return {"items": [{"product_id": product, "quantity": quantity}]}


def stock(server, product=PRODUCT_1, key=ADMIN):
    return server.request("GET", f"/v1/products/{product}", key=key, expected=200)[2]["available"]


def create(server, key, body, expected=None, principal=ADMIN, extra_headers=None):
    return server.request("POST", "/v1/orders", key=principal, body=body,
                          headers={"idempotency-key": key, **(extra_headers or {})}, expected=expected)


def counts(env):
    return tuple(int(value) for value in sql(
        "SELECT (SELECT COUNT(*) FROM orders WHERE tenant_id='tenant-a'), "
        "(SELECT COUNT(*) FROM audit_records WHERE tenant_id='tenant-a')",
        env, env["ORDER_SCHEMA"]).split("|"))


def domain_acceptance(server, env):
    evidence = []
    server.request("GET", "/v1/products", expected=401)
    server.request("GET", "/v1/products", key=READER, expected=200)
    create(server, "reader-denied", order(), expected=403, principal=READER)
    server.request("POST", f"/v1/inventory/{PRODUCT_1}/adjust", key=READER, body={"delta": 1}, expected=403)
    server.request("GET", "/v1/audit", key=READER, expected=403)
    other = server.request("GET", f"/v1/products/{PRODUCT_1}", key=OTHER, expected=200)[2]
    assert other["name"] == "B Widget" and other["available"] == 10
    # An untrusted header cannot replace the credential's verified tenant.
    same = server.request("GET", f"/v1/products/{PRODUCT_1}", key=ADMIN,
                          headers={"x-tenant-id": "tenant-b"}, expected=200)[2]
    assert same["name"] == "Widget"
    evidence.append("verified_principal_role_permission_and_tenant")

    page = server.request("GET", "/v1/products?limit=1&sort=asc", key=ADMIN, expected=200)[2]
    seen = []
    while True:
        assert len(page["items"]) == 1
        seen.extend(item["id"] for item in page["items"])
        cursor = page["next_cursor"]
        if cursor is None:
            break
        assert len(seen) < 4, "pagination failed to make bounded progress"
        page = server.request("GET", "/v1/products?limit=1&sort=asc&cursor=" + urllib.parse.quote(cursor, safe=""),
                              key=ADMIN, expected=200)[2]
    assert len(seen) == len(set(seen)) == 3
    assert seen == [PRODUCT_1, PRODUCT_3, PRODUCT_2], "price order must use unique id tie-breaker"
    filtered = server.request("GET", "/v1/products?min_price=150&sort=desc&limit=10", key=ADMIN, expected=200)[2]
    assert [item["id"] for item in filtered["items"]] == [PRODUCT_2]
    first = server.request("GET", "/v1/products?limit=1&sort=asc", key=ADMIN, expected=200)[2]
    cursor = urllib.parse.quote(first["next_cursor"], safe="")
    server.request("GET", f"/v1/products?limit=1&sort=asc&cursor={cursor}", key=OTHER, expected=422)
    server.request("GET", f"/v1/products?limit=1&sort=desc&cursor={cursor}", key=ADMIN, expected=422)
    server.request("GET", "/v1/products?limit=201", key=ADMIN, expected=422)
    evidence.append("bounded_filter_sort_cursor_scope_and_progress")

    before = stock(server)
    before_counts = counts(env)
    status, headers, created = create(server, "stable-order", order(quantity=2), expected=201,
                                       extra_headers={"traceparent": TRACEPARENT})
    assert created["total_minor"] == 200 and created["status"] == "confirmed"
    assert headers["traceparent"].split("-")[1] == TRACE_ID
    assert headers.get("x-request-id")
    replay = create(server, "stable-order", order(quantity=2), expected=201)[2]
    assert replay == created
    assert stock(server) == before - 2
    assert counts(env) == (before_counts[0] + 1, before_counts[1] + 1)
    create(server, "stable-order", order(quantity=3), expected=409)
    server.request("GET", f"/v1/orders/{created['id']}", key=OTHER, expected=404)
    assert stock(server, key=OTHER) == 10
    evidence.append("idempotent_replay_fingerprint_conflict_tenant_read_isolation")

    row = json.loads(sql("SELECT record::text FROM audit_records WHERE tenant_id='tenant-a' "
                         "AND resource_id='" + created["id"] + "'", env, env["ORDER_SCHEMA"]))
    assert row["actor_id"] == "[REDACTED]" and row["tenant_id"] == "[REDACTED]"
    assert row["action"] == "order.created" and row["outcome"] == "succeeded"
    assert TRACE_ID in json.dumps(row), "audit and request must preserve distributed trace correlation"
    for key in (ADMIN, READER, OTHER):
        assert env[key] not in json.dumps(row)
    evidence.append("typed_redacted_audit_committed_with_order_and_trace")

    rollback_before = (stock(server), stock(server, PRODUCT_2), counts(env))
    invalid = {"items": [{"product_id": PRODUCT_1, "quantity": 1}, {"product_id": PRODUCT_2, "quantity": 6}]}
    create(server, "rollback-whole-order", invalid, expected=409)
    assert (stock(server), stock(server, PRODUCT_2), counts(env)) == rollback_before
    create(server, "invalid-quantity", order(quantity=0), expected=422)
    create(server, "invalid-duplicate-line", {"items": order()["items"] * 2}, expected=422)
    evidence.append("multi_line_stock_failure_rolls_back_stock_order_key_and_audit")

    # A real database constraint rejects mandatory audit persistence AFTER the
    # order lines and stock mutation. The entire business transaction must undo
    # those effects, not merely catch invalid input before writing anything.
    persistence_before = (stock(server), counts(env))
    sql("ALTER TABLE audit_records ADD CONSTRAINT fixture_reject_audit CHECK (false) NOT VALID",
        env, env["ORDER_SCHEMA"])
    try:
        status, _, _ = create(server, "audit-persistence-failure", order())
        assert status in (500, 503)
        assert (stock(server), counts(env)) == persistence_before
        assert sql("SELECT COUNT(*) FROM orders WHERE request_key='audit-persistence-failure'",
                   env, env["ORDER_SCHEMA"]) == "0"
    finally:
        sql("ALTER TABLE audit_records DROP CONSTRAINT fixture_reject_audit", env, env["ORDER_SCHEMA"])
    evidence.append("audit_persistence_failure_rolls_back_already_mutated_stock_lines_order")

    duplicate_before = (stock(server), counts(env))
    with ThreadPoolExecutor(max_workers=6) as pool:
        attempts = list(pool.map(lambda _: create(server, "concurrent-same-key", order()), range(6)))
    assert all(result[0] in (201, 409) for result in attempts)
    replay = create(server, "concurrent-same-key", order(), expected=201)[2]
    assert all(result[2]["id"] == replay["id"] for result in attempts if result[0] == 201)
    assert stock(server) == duplicate_before[0] - 1
    assert counts(env) == (duplicate_before[1][0] + 1, duplicate_before[1][1] + 1)
    evidence.append("concurrent_same_key_one_business_effect")

    competition_before = counts(env)
    with ThreadPoolExecutor(max_workers=8) as pool:
        attempts = list(pool.map(lambda index: create(server, f"competing-stock-{index}", order(PRODUCT_2)), range(8)))
    assert sum(result[0] == 201 for result in attempts) == 5
    assert sum(result[0] == 409 for result in attempts) == 3
    assert stock(server, PRODUCT_2) == 0
    assert counts(env) == (competition_before[0] + 5, competition_before[1] + 5)
    evidence.append("distinct_keys_cannot_oversell_five_units_under_eight_concurrent_orders")

    catalog = server.request("GET", f"/v1/catalog/{PRODUCT_1}", key=ADMIN, expected=200)[2]
    cached = server.request("GET", f"/v1/catalog/{PRODUCT_1}", key=ADMIN, expected=200)[2]
    assert catalog == cached and "available" not in cached
    with held_transaction("LOCK TABLE products IN ACCESS EXCLUSIVE MODE", env):
        assert server.request("GET", f"/v1/catalog/{PRODUCT_1}", key=ADMIN, expected=200)[2] == catalog
        # Both implementations configure local TTL=2s and Redis TTL=30s. Once
        # local state expires, a successful response while SQL is locked proves
        # the distributed cache supplies the metadata (without test hooks).
        time.sleep(2.2)
        assert server.request("GET", f"/v1/catalog/{PRODUCT_1}", key=ADMIN, expected=200)[2] == catalog
    evidence.append("catalog_reads_while_sql_locked_including_l2_after_local_ttl")
    prior = stock(server)
    adjusted = server.request("POST", f"/v1/inventory/{PRODUCT_1}/adjust", key=ADMIN,
                              body={"delta": 3}, expected=200)[2]
    assert adjusted["available"] == prior + 3 and stock(server) == prior + 3
    assert server.request("GET", f"/v1/catalog/{PRODUCT_1}", key=ADMIN, expected=200)[2] == catalog
    metrics = server.request("GET", "/v1/metrics", key=ADMIN, expected=200)[2]
    assert isinstance(metrics, str) and "# TYPE" in metrics
    assert re.search(r"^[A-Za-z_:][^\n]*_total(?:\{[^\n]*\})? [1-9][0-9]*(?:\.0+)?$", metrics, re.MULTILINE)
    evidence.append("immutable_catalog_cache_authoritative_inventory_and_real_metrics")
    return evidence, created


def cli_acceptance(binary, env, reports):
    factory_env = dict(env, ORDER_TEST_ISOLATION="1")
    query = "SELECT nspname FROM pg_namespace WHERE nspname ~ '^fixture_[0-9a-f]{32}$' ORDER BY nspname"
    before = sql(query, env)
    cases = json.loads((EXAMPLE / "fixtures/suite.json").read_text())["cases"]
    primary_failed = False
    try:
        inprocess = cli(binary, ["test", "--all", "--allow-write"], reports / "fixtures-inprocess.json",
                        env=factory_env, timeout=180)
        assert inprocess["skipped"] == inprocess["failed"] == inprocess["runtime_errors"] == 0
        assert inprocess["passed"] == len(cases)
        loopback = cli(binary, ["test", "--all", "--local", "--allow-write"], reports / "fixtures-loopback.json",
                       env=factory_env, timeout=180)
        assert loopback["skipped"] == loopback["failed"] == loopback["runtime_errors"] == 0
        assert loopback["passed"] == len(cases) and loopback["filtered"] == 0
        replay = next(case for case in loopback["cases"] if case["id"] == "orders.replay")
        assert replay["result"] == "passed" and replay["expected"] == replay["actual"] == 201
        assert replay["setup"][0]["result"] == "passed" and replay["setup"][0]["actual"] == 201
        assert replay["teardown"][0]["result"] == "passed"
        capabilities = {
            "version": 1,
            "inprocess": {"passed": inprocess["passed"], "failed": 0, "includes_201_replay": True},
            "loopback": {"passed": loopback["passed"], "filtered": 0, "skipped": 0,
                         "includes_201_replay": True},
            "all_cli_capabilities_passed": True,
            "known_limitations": [],
        }
        (reports / "cli-capabilities.json").write_text(json.dumps(capabilities, indent=2) + "\n")
        print(
            f"CLI fixtures passed: in-process {inprocess['passed']}/{len(cases)}, "
            f"local {loopback['passed']}/{len(cases)}; zero skips/failures/runtime errors; "
            "local replay 201 and single stock effect verified"
        )
    except Exception:
        primary_failed = True
        raise
    finally:
        # Keep primary process/test failure and cleanup evidence independently.
        # Unknown schemas are never dropped to manufacture a successful result.
        cleanup_error = None
        try:
            clean = sql(query, env) == before
        except Exception as error:
            clean = False
            cleanup_error = type(error).__name__
        cleanup = {"ok": clean, "primary_failed": primary_failed,
                   "inventory_check_error": cleanup_error}
        (reports / "fixtures-cleanup.json").write_text(json.dumps(cleanup, indent=2) + "\n")
        if not clean:
            message = "CLI factory leaked disposable PostgreSQL schemas or cleanup could not be verified"
            if primary_failed:
                print(message, file=sys.stderr)
            else:
                raise AssertionError(message)
    return ["cli_factory_inprocess_all_fixtures_including_201_replay",
            "cli_factory_loopback_all_fixtures_including_201_replay_and_single_stock_effect"]


def live_acceptance(binary, server, env, reports):
    targets = reports / "live-target.json"
    targets.write_text(json.dumps({"target_version": 1, "targets": {"owned": {
        "base_url": server.base, "authorized": True, "environment": "test"}}}))
    report = cli(binary, ["test", "GET", f"/v1/products/{PRODUCT_1}", "--live", "owned", "--targets", targets,
                          "--header-secret", f"x-api-key=env:{ADMIN}", "--assert-json", f"/id={json.dumps(PRODUCT_1)}"],
                 reports / "live-read.json", env=env)
    assert report["ok"] is True
    cli(binary, ["test", "POST", "/v1/orders", "--live", "owned", "--targets", targets, "--allow-write"],
        reports / "live-write-rejected.json", env=env, expected=2)
    return ["cli_named_live_readonly_real_credentials_and_write_rejection"]


def compose(env, project, *arguments):
    assert re.fullmatch(r"orders-ref-[a-z0-9-]{1,64}", project)
    return run(["docker", "compose", "-f", EXAMPLE / "compose.yaml", "--project-name", project, *arguments],
               env=env, timeout=60)


def failure_acceptance(server, env, project):
    evidence = []
    for service in ("cache", "postgres"):
        # Bind fault injection to the exact service container of this fixture.
        identifier = compose(env, project, "ps", "--quiet", service).stdout.strip()
        assert re.fullmatch(r"[a-f0-9]{12,64}", identifier)
        labels = json.loads(run(["docker", "inspect", "--format", "{{json .Config.Labels}}", identifier], env=env).stdout)
        assert labels["com.docker.compose.project"] == project
        assert labels["com.docker.compose.service"] == service
        before = counts(env)
        compose(env, project, "stop", "--timeout", "2", service)
        try:
            started = time.monotonic()
            status, _, _ = server.request("GET", f"/v1/products/{PRODUCT_1}", key=ADMIN)
            assert status in (503, 504), "dependency outage cannot become success or an unrelated policy error"
            assert time.monotonic() - started < 8
            ready = server.request("GET", "/health/ready")[0]
            assert ready == 503
        finally:
            compose(env, project, "start", "--wait", service)
        server.wait_ready(timeout=30)
        assert stock(server) >= 0
        assert counts(env) == before
        evidence.append(f"{service}_real_outage_fail_closed_bounded_recovery")
    return evidence


def rate_acceptance(binary, env, reports, kind):
    limited = dict(env, ORDER_RATE_LIMIT="3", ORDER_RATE_WINDOW_SECONDS="2",
                   ORDER_CACHE_NAMESPACE=env["ORDER_CACHE_NAMESPACE"] + "_quota")
    with OwnedServer(binary, limited, reports / f"{kind}-quota.log", kind=kind) as server:
        responses = [server.request("GET", f"/v1/products/{PRODUCT_1}", key=ADMIN) for _ in range(4)]
        assert [item[0] for item in responses] == [200, 200, 200, 429]
        assert int(responses[-1][1]["retry-after"]) >= 1
        assert "no-store" in responses[-1][1]["cache-control"]
        # An independent verified principal has its own quota.
        server.request("GET", f"/v1/products/{PRODUCT_1}", key=OTHER, expected=200)
        recovery_started = time.monotonic()
        deadline = recovery_started + 4
        while True:
            time.sleep(0.15)
            response = server.request("GET", f"/v1/products/{PRODUCT_1}", key=ADMIN)
            if response[0] == 200:
                break
            assert response[0] == 429 and time.monotonic() < deadline, (
                f"{kind} quota recovery returned HTTP {response[0]} after "
                f"{time.monotonic() - recovery_started:.3f}s; expected 429 until 200 within 4s"
            )
    return ["scoped_quota_429_retry_after_and_window_recovery"]


def graceful_acceptance(binary, env, reports, kind):
    # Hold a real stock row so the accepted write remains in its SQL transaction
    # while SIGTERM closes admission. Release it and require a committed response
    # before the process exits; no sleep endpoint or fake resource is involved.
    drain_env = dict(env, ORDER_CACHE_NAMESPACE=env["ORDER_CACHE_NAMESPACE"] + "_drain")
    with OwnedServer(binary, drain_env, reports / f"{kind}-drain.log", kind=kind) as server:
        before = stock(server, PRODUCT_3)
        locker = subprocess.Popen(["psql", "--no-psqlrc", "--no-password", "--quiet", "--tuples-only",
                                   "--no-align", "--set=ON_ERROR_STOP=1"], env=pg_env(env, env["ORDER_SCHEMA"]),
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                  text=True, bufsize=1)
        try:
            locker.stdin.write("BEGIN;\nDO $$ BEGIN PERFORM id FROM products WHERE tenant_id='tenant-a' AND id='" + PRODUCT_3 + "' FOR UPDATE; END $$;\n\\echo LOCKED\n")
            locker.stdin.flush()
            deadline = time.monotonic() + 5
            while True:
                ready, _, _ = select.select([locker.stdout], [], [], max(0, deadline - time.monotonic()))
                assert ready, "test row lock acquisition deadline exceeded"
                if locker.stdout.readline().strip() == "LOCKED":
                    break
            with ThreadPoolExecutor(max_workers=1) as pool:
                future = pool.submit(create, server, "draining-order", order(PRODUCT_3), 201)
                deadline = time.monotonic() + 3
                while sql("SELECT COUNT(*) FROM pg_stat_activity WHERE datname=current_database() "
                          "AND wait_event_type='Lock' AND pid<>pg_backend_pid()", env) == "0":
                    assert time.monotonic() < deadline, "write never reached owned database row lock"
                    time.sleep(0.03)
                os.killpg(server.process.pid, signal.SIGTERM)
                locker.stdin.write("COMMIT;\n\\quit\n")
                locker.stdin.flush()
                locker.stdin.close()
                assert locker.wait(timeout=5) == 0
                assert future.result(timeout=8)[0] == 201
            server.process.wait(timeout=30)
            assert server.process.returncode == 0
            remaining = int(sql(f"SELECT available FROM products WHERE tenant_id='tenant-a' AND id='{PRODUCT_3}'",
                                env, env["ORDER_SCHEMA"]))
            assert remaining == before - 1
        finally:
            if locker.poll() is None:
                locker.kill()
                locker.wait(timeout=5)
    return ["graceful_shutdown_drains_inflight_sql_write_before_resource_cleanup"]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--apikit", type=Path, required=True)
    parser.add_argument("--axum", type=Path, required=True)
    parser.add_argument("--reports", type=Path, required=True)
    parser.add_argument("--compose-project", required=True)
    parser.add_argument("--allow-write", action="store_true", required=True)
    args = parser.parse_args()
    env = dict(os.environ)
    assert env.get("ORDER_ALLOW_TEST_DATABASE") == "1"
    reports = args.reports.resolve()
    reports.mkdir(parents=True, exist_ok=True)
    result = {"version": 1, "checks": [], "ok": False}
    try:
        result["checks"] += cli_acceptance(args.apikit.resolve(), env, reports)
        result["cli_capabilities"] = json.loads((reports / "cli-capabilities.json").read_text())
        for kind, binary in [("apikit", args.apikit.resolve()), ("axum", args.axum.resolve())]:
            with database_fixture(args.apikit.resolve(), env, reports, kind) as fixture:
                with OwnedServer(binary, fixture, reports / f"{kind}-server.log", kind=kind) as server:
                    checks, durable = domain_acceptance(server, fixture)
                    result["checks"] += [f"{kind}:{check}" for check in checks]
                    if kind == "apikit":
                        result["checks"] += live_acceptance(binary, server, fixture, reports)
                    result["checks"] += [f"{kind}:{check}" for check in failure_acceptance(server, fixture, args.compose_project)]
                before = counts(fixture)
                fresh = dict(fixture, ORDER_CACHE_NAMESPACE=fixture["ORDER_CACHE_NAMESPACE"] + "_fresh")
                with OwnedServer(binary, fresh, reports / f"{kind}-restarted.log", kind=kind) as restarted:
                    replay = create(restarted, "stable-order", order(quantity=2), expected=201)[2]
                    assert replay == durable and counts(fixture) == before
                result["checks"].append(f"{kind}:postgres_ledger_prevents_duplicate_after_process_restart_and_empty_cache_namespace")
                result["checks"] += [f"{kind}:{check}" for check in rate_acceptance(binary, fixture, reports, kind)]
                result["checks"] += [f"{kind}:{check}" for check in graceful_acceptance(binary, fixture, reports, kind)]
        result["ok"] = True
    except Exception as error:
        result["failure"] = {"type": type(error).__name__, "detail": str(error)}
        raise
    finally:
        (reports / "acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
    print(f"Reference acceptance passed {len(result['checks'])} explicit scenario groups")


if __name__ == "__main__":
    main()
