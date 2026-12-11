"""Execute the actual jobs example and CLI reports, using one built binary."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def run(binary, *args, code=0):
    completed = subprocess.run(
        [str(binary), *map(str, args), "--json"],
        capture_output=True, text=True, timeout=60,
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
    parser.add_argument("--binary", type=Path, required=True)
    binary = parser.parse_args().binary.resolve()

    listed = run(binary, "jobs", "list")
    assert listed["command"] == "jobs.list"
    assert listed["executed"] is False and listed["runtime_started"] is False
    assert [job["name"] for job in listed["jobs"]] == ["rebuild-summary"]
    discovered = run(binary, "discover")
    assert discovered["executed"] is False
    assert [job["name"] for job in discovered["jobs"]] == ["rebuild-summary"]
    assert any(feature["name"] == "jobs" and feature["compiled"]
               for feature in discovered["features"])
    assert run(binary, "check")["diagnostics"] == []
    assert run(binary, "doctor")["diagnostics"] == []

    with tempfile.TemporaryDirectory(prefix="apikit-jobs-") as temporary:
        directory = Path(temporary)
        payload = directory / "input.json"
        payload.write_text(json.dumps({"values": [2, 3, 5]}), encoding="utf-8")
        command = ("jobs", "test", "rebuild-summary", "--input", payload)
        denied = run(binary, *command, code=2)
        assert denied["diagnostics"][0]["code"] == "AK_JOB_TEST_ISOLATION"
        report = run(binary, *command, "--allow-write",
                     "--assert-json", "/count=3", "--assert-json", "/total=10")
        assert report["command"] == "jobs.test" and report["executed"] is True
        assert report["job_snapshot"]["state"] == "succeeded"
        assert report["job_snapshot"]["attempts"] == 1
        assert report["passed"] == 1 and report["failed"] == report["skipped"] == 0
        assert report["input_included"] is False and report["output_included"] is False
        assert report["assertions"] == [{"index": 1, "passed": True},
                                        {"index": 2, "passed": True}]

        saved = directory / "run.json"
        # The status command decodes metadata only; saved arbitrary content is
        # not forwarded into its report.
        saved.write_text(json.dumps({**report, "hidden_result": "do-not-reflect"}),
                         encoding="utf-8")
        status = run(binary, "jobs", "status", "--report", saved)
        assert status["source"] == "saved_report" and status["live"] is False
        assert status["executed"] is False
        assert status["job_snapshot"] == report["job_snapshot"]
        assert "do-not-reflect" not in json.dumps(status)
        assert run(binary, "jobs", "status", code=2)["ok"] is False

        mismatch = run(binary, *command, "--allow-write", "--assert-json", "/total=11", code=1)
        assert mismatch["job_snapshot"]["state"] == "succeeded"
        assert mismatch["failed"] == 1 and mismatch["shutdown_failed"] is False
        assert run(binary, "jobs", "test", "unregistered", "--input", payload,
                   "--allow-write", code=2)["ok"] is False
        payload.write_text("{", encoding="utf-8")
        assert run(binary, *command, "--allow-write", code=2)["ok"] is False
        payload.write_text(json.dumps({"values": []}), encoding="utf-8")
        failed = run(binary, *command, "--allow-write", code=1)
        assert failed["job_snapshot"]["state"] == "failed"
        expected = run(binary, *command, "--allow-write", "--expect-state", "failed")
        assert expected["job_snapshot"]["attempts"] == 1
        assert expected["passed"] == 1 and expected["shutdown_failed"] is False

    demo = subprocess.run([str(binary), "demo"], capture_output=True, text=True, timeout=30)
    assert demo.returncode == 0, (demo.stdout, demo.stderr)
    result = json.loads(demo.stdout)
    assert result["immediate"] == {"count": 3, "total": 10}
    assert result["delayed"] == {"count": 2, "total": 18}
    assert result["periodic_latest"] == {"count": 2, "total": 30}
    assert result["periodic_completed_runs"] >= 2
    assert result["periodic_final_state"] == "cancelled"
    print("Verified actual resource-backed jobs, delayed/periodic execution, isolation, assertions and saved status")


if __name__ == "__main__":
    main()
