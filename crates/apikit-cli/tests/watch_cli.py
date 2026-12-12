"""Exercise the real generated app, Cargo launcher and existing changed selector.

Called by ci_workflows.py after its minimal project has already been built.
The only modified sources belong to that disposable generated project.
"""
import json
from pathlib import Path
import queue
import subprocess
import threading
import time


def replace_once(source, anchor, replacement):
    matches = source.count(anchor)
    assert matches == 1, ("generated source anchor must occur exactly once", anchor, matches)
    return source.replace(anchor, replacement, 1)


def exercise(launcher, project, binary, env):
    main = project / "src/main.rs"
    hello_module = project / "src/modules/hello/mod.rs"
    hello = project / "src/modules/hello/watch_endpoint.rs"
    orders = project / "src/modules/orders/list.rs"
    manifest = project / "Cargo.toml"
    originals = {path: path.read_text() for path in (main, hello_module, orders, manifest)}
    assert not hello.exists(), hello
    # The generated hello handler lives in mod.rs, whose edits intentionally
    # select the full suite. Give this disposable acceptance fixture a real leaf
    # module so narrowing is checked without weakening that shared-file fallback.
    hello_source = originals[hello_module]
    hello.write_text(hello_source)
    hello_module.write_text("mod watch_endpoint;\npub use watch_endpoint::register;\n")
    marker = project / "watch-input.txt"
    marker.write_text("owned fixture input\n")
    fixture_body = '''fn fixtures() -> TestSuite {
    let hello = TestFixture::new("hello.read", RequestSpec::new("GET", "/v1/hello"), 200)
        .assert_json("/message", serde_json::json!("Hello from APIKit"))
        .depends_on("src/modules/hello/watch_endpoint.rs")
        .depends_on("watch-input.txt");
    let orders = TestFixture::new("orders.read", RequestSpec::new("GET", "/v1/orders"), 200)
        .assert_json("/orders", serde_json::json!([]))
        .depends_on("src/modules/orders/list.rs");
    let mut suite = TestSuite::new().case(hello).case(orders);
    suite.dependency_map_complete = true;
    suite
}
'''
    # Locate the complete generated fixture function, not its old local-variable
    # spelling. Keep both business assertions and the exact dependency map while
    # allowing the template to construct its hello fixture fluently.
    fixture_start = "fn fixtures() -> TestSuite {\n"
    entrypoint = "\n#[tokio::main]\n"
    source = originals[main]
    assert source.count(fixture_start) == source.count(entrypoint) == 1
    start, end = source.index(fixture_start), source.index(entrypoint)
    assert start < end
    original_fixture = source[start:end]
    assert original_fixture.count('TestFixture::new("hello.read",') == 1
    assert original_fixture.count('.assert_json("/message", serde_json::json!("Hello from APIKit"))') == 1
    main.write_text(replace_once(source, original_fixture, fixture_body))
    # This is a test-only, genuinely implemented read handler. The scaffold's
    # deliberate 501 behavior was independently asserted immediately beforehand.
    handler_start = "async fn handle()"
    assert originals[orders].count(handler_start) == 1
    orders.write_text(originals[orders].split(handler_start, 1)[0] + '''
async fn handle() -> ApiResult<Json<serde_json::Value>> {
    Ok(Json(serde_json::json!({"orders": []})))
}
''')
    reports = queue.Queue()
    observed = []
    with subprocess.Popen(
        [str(launcher), "--bin", binary, "watch", "--poll-ms", "50", "--debounce-ms", "100",
         "--", "test", "--all", "--json"],
        cwd=project, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    ) as process:
        errors = []

        def collect():
            try:
                for line in process.stdout:
                    reports.put(json.loads(line))
            finally:
                reports.put(None)

        def collect_errors():
            for line in process.stderr:
                errors.append(line)
                if len(errors) > 100:
                    del errors[0]

        threads = [threading.Thread(target=target, daemon=True) for target in (collect, collect_errors)]
        for thread in threads:
            thread.start()

        def result(expected=0):
            end = time.monotonic() + 180
            while True:
                try:
                    event = reports.get(timeout=max(0.01, end - time.monotonic()))
                except queue.Empty as error:
                    raise AssertionError("watch did not report a completed cycle: " + "".join(errors)) from error
                assert event is not None, ("watch exited before a completed cycle", errors)
                assert event["report_version"] == 1, event
                if event.get("event") == "pending":
                    assert not event["ok"], event
                    continue
                assert event["command"] == "test" and event["exit_code"] == expected, (event, errors)
                assert event["ok"] == (expected == 0), event
                assert event["skipped"] == event["runtime_errors"] == 0, event
                assert event["failed"] == (1 if expected else 0), event
                observed.append(event)
                return event

        try:
            initial = result()
            assert initial["selection"]["strategy"] == "all" and initial["total"] == 2, initial
            hello.write_text(hello_source + "\n// observed source edit\n")
            changed = result()
            assert changed["selection"]["strategy"] == "changed", changed
            assert changed["selection"]["selected"] == ["hello.read"], changed
            assert changed["total"] == 1 and changed["filtered"] == 1, changed
            assert changed["watch"]["changed_path_count"] == 1, changed
            # A byte-identical save must not trigger another Cargo build/event.
            hello.write_text(hello.read_text())
            try:
                unexpected = reports.get(timeout=0.75)
            except queue.Empty:
                pass
            else:
                raise AssertionError(("unchanged save scheduled a new cycle", unexpected))
            hello.write_text(replace_once(hello_source, "Hello from APIKit", "Changed response"))
            failed = result(expected=1)
            assert failed["selection"]["selected"] == ["hello.read"], failed
            orders.write_text(orders.read_text() + "\n// independent source edit\n")
            retained = result(expected=1)
            assert retained["selection"]["selected"] == ["hello.read", "orders.read"], retained
            assert retained["total"] == 2, retained
            hello.write_text(hello_source + "\n// corrected response\n")
            recovered = result()
            assert recovered["total"] == 2, recovered
            marker.unlink()
            deleted = result()
            assert deleted["selection"]["strategy"] == "all" and deleted["total"] == 2, deleted
            assert deleted["selection"]["reason"] == "missing_or_non_regular_changed_path", deleted
            manifest.write_text(manifest.read_text() + "\n# shared watch input\n")
            shared = result()
            assert shared["selection"]["reason"] == "shared_dependency_changed", shared
            assert shared["total"] == 2, shared
        finally:
            process.terminate()
            try:
                process.wait(timeout=70)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
                raise AssertionError("watch launcher did not stop within its cleanup deadline")
            for path, content in originals.items():
                path.write_text(content)
            hello.unlink(missing_ok=True)
            marker.unlink(missing_ok=True)
            for thread in threads:
                thread.join(timeout=2)
    return {"cycles": len(observed), "full_inventory": 2, "narrowed_cases": 1,
            "unchanged_save_ignored": True, "failed_changes_retained_until_pass": True,
            "deleted_and_shared_fallback": True}
