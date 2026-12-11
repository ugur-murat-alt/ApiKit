"""Exercise one built outbox example against explicitly owned PostgreSQL.

No compilation, remote URL argument, implicit migration or skipped-success path.
The example owns a fresh schema per approved fixture and tears it down itself.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess


def run(binary, *args, code=0, environment=None):
    completed = subprocess.run(
        [str(binary), *map(str, args), "--json"],
        capture_output=True, text=True, timeout=60, env=environment,
    )
    assert completed.returncode == code, (
        args, completed.returncode, completed.stdout, completed.stderr,
    )
    report = json.loads(completed.stdout)
    assert report["report_version"] == 1
    assert report["exit_code"] == code and report["ok"] == (code == 0)
    return report


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True, type=Path)
    binary = parser.parse_args().binary.resolve()
    if not os.environ.get("APIKIT_TEST_POSTGRES_URL"):
        raise SystemExit("APIKIT_TEST_POSTGRES_URL must select an owned disposable loopback database")

    # Static commands and denied mutation need no credentials or database.
    offline = dict(os.environ)
    offline.pop("APIKIT_TEST_POSTGRES_URL", None)
    listed = run(binary, "outbox", "list", environment=offline)
    assert listed["command"] == "outbox.list"
    assert listed["runtime_started"] is False and listed["delivery_started"] is False
    assert listed["outbox"]["storage_resource"] == "orders-outbox"
    assert listed["outbox"]["activation"] == "explicit"
    assert listed["outbox"]["queue_admission_is_delivery"] is False
    assert listed["outbox"]["exactly_once"] is False
    discovered = run(binary, "discover", environment=offline)
    assert discovered["outbox"] == listed["outbox"]
    assert any(feature["name"] == "outbox-postgres" and feature["compiled"]
               for feature in discovered["features"])
    assert run(binary, "check", environment=offline)["diagnostics"] == []
    invalid = run(binary, "outbox", "status", "--limit", "0", code=2, environment=offline)
    assert invalid["ok"] is False
    unavailable = run(binary, "outbox", "status", code=3, environment=offline)
    assert unavailable["ok"] is False and unavailable["diagnostics"]
    denied = run(binary, "test", "--all", "--local", code=2, environment=offline)
    assert denied["passed"] == denied["failed"] == denied["runtime_errors"] == 0
    assert denied["skipped"] == 2
    assert all(case["error_code"] == "write_not_enabled" for case in denied["cases"])

    denied_demo = subprocess.run(
        [str(binary), "demo"], capture_output=True, text=True, timeout=10, env=offline,
    )
    assert denied_demo.returncode == 2

    # The existing CLI runner performs actual router/fixture requests, including
    # PostgreSQL business data + outbox commit and the completed consumer effect.
    actual = run(binary, "test", "--all", "--local", "--allow-write")
    assert actual["passed"] == 2
    assert actual["failed"] == actual["skipped"] == actual["runtime_errors"] == 0
    assert all(not case["lifecycle_errors"] for case in actual["cases"])
    assert {case["id"] for case in actual["cases"]} == {
        "outbox.atomic-storage", "outbox.completed-handler",
    }

    demo = subprocess.run(
        [str(binary), "demo", "--allow-write"],
        capture_output=True, text=True, timeout=60,
    )
    assert demo.returncode == 0, (demo.stdout, demo.stderr)
    report = json.loads(demo.stdout)
    assert report["ok"] is True and report["storage"] == "postgresql"
    assert report["queue_admission_is_delivery"] is report["exactly_once"] is False
    assert report["receipt"] == {
        "orders": 1, "received": 1, "delivered": 1,
        "acknowledgement": "handler_completed", "exactly_once": False,
    }
    assert len(report["persisted_status"]) == 1
    status = report["persisted_status"][0]
    assert status["state"] == "delivered" and status["attempts"] == 1
    assert status["last_outcome"] == {
        "kind": "acknowledged", "evidence": "handler_completed",
    }
    assert "envelope" not in status and "payload" not in status
    print("Verified PostgreSQL atomic staging, completed local delivery, persisted status, explicit opt-in, isolated CLI fixtures and cleanup")


if __name__ == "__main__":
    main()
