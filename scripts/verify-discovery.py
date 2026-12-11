"""Exercise discovery-driven use of the existing quickstart CLI, without Cargo."""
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
    assert completed.returncode == code, (args, completed.returncode, completed.stderr)
    report = json.loads(completed.stdout)
    assert report["report_version"] == 1
    assert report["exit_code"] == code and report["ok"] == (code == 0)
    return report


def pointer(document, location):
    for token in location.lstrip("/").split("/"):
        token = token.replace("~1", "/").replace("~0", "~")
        document = document[int(token)] if isinstance(document, list) else document[token]
    return document


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    args = parser.parse_args()
    binary = args.binary.resolve()
    report = run(binary, "discover")
    assert report["command"] == "discover" and report["inventory_version"] == 1
    assert report["executed"] is False and report["tests"]["executed"] is False
    assert report["resources"] and report["features"] and report["policies"]
    assert report["runtime_configuration"]["isolated_test_environment"] is True
    commands = {entry["name"] for entry in report["cli"]["commands"]}
    assert {"discover", "check", "doctor", "contract", "test"} <= commands
    assert {"auth-jwt", "postgres", "macros", "schema-validation"} <= {
        item["name"] for item in report["features"]
    }
    for schema in report["schemas"]:
        assert pointer(report["openapi"], schema["location"]) == schema["schema"]
    cases = report["tests"]["cases"]
    listed = run(binary, "test", "--list")
    assert {case["id"] for case in cases} == {case["id"] for case in listed["cases"]}
    # Choose a runnable case from metadata, without reading application source.
    selected = next(case for case in cases if not case["disabled"]
                    and not case["write_required"] and not case["negative"])
    executed = run(binary, "test", "--case", selected["id"])
    assert executed["passed"] == 1 and executed["failed"] == executed["skipped"] == 0
    assert run(binary, "check")["diagnostics"] == []
    assert run(binary, "doctor")["diagnostics"] == []
    with tempfile.TemporaryDirectory(prefix="apikit-discovery-") as temporary:
        fixture = Path(temporary) / "invalid.json"
        fixture.write_text(json.dumps({"fixture_version": 0, "cases": []}), encoding="utf-8")
        invalid = run(binary, "check", "--fixtures", fixture, code=2)
        assert invalid["error_code"] == "invalid_or_incomplete_input"
        assert invalid["diagnostics"][0]["code"] == "AK_FIXTURE_INVALID"
        assert invalid["diagnostics"][0]["contract"]
        assert invalid["diagnostics"][0]["remediation"]
        assert run(binary, "discover", "--fixtures", fixture, code=2)["ok"] is False
    print("Verified discovery -> check -> discovered case, schema provenance, safe diagnostics and report v1")


if __name__ == "__main__":
    main()
