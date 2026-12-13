"""Exercise the real pinned diff adapter; no fixture is a second API inventory."""
import argparse
import copy
import json
import os
import pathlib
import subprocess
import sys
import tempfile


def main():
    if not __debug__:
        raise SystemExit("contract acceptance requires active Python assertions")
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=pathlib.Path, required=True)
    parser.add_argument("--snapshot", type=pathlib.Path, required=True)
    args = parser.parse_args()
    binary = args.binary.resolve()
    document = json.loads(args.snapshot.read_text())
    with tempfile.TemporaryDirectory(prefix="apikit-diff-gate-") as temporary:
        root = pathlib.Path(temporary)

        def check(name, baseline, expected):
            path = root / f"{name}.json"
            path.write_text(json.dumps(baseline))
            result = subprocess.run(
                [str(binary), "contract", "breaking", "--baseline", str(path), "--json"],
                capture_output=True, text=True, timeout=70, check=False,
            )
            report = json.loads(result.stdout)
            assert result.returncode == expected, (name, result.returncode, report)
            assert report["report_version"] == 1
            assert report["command"] == "contract.breaking"
            assert report["exit_code"] == expected
            assert report["ok"] is (expected == 0)
            assert report["compatible"] is (expected == 0)
            if expected:
                assert report["findings"], name

        check("unchanged", document, 0)
        # The current registry adds the removed baseline operation: compatible.
        additive = copy.deepcopy(document)
        del additive["paths"]["/v1/products/{id}"]
        check("additive", additive, 0)
        # A formerly available route is absent from the current registry: break.
        removed = copy.deepcopy(document)
        removed["paths"]["/v1/retired"] = copy.deepcopy(document["paths"]["/v1/products/{id}"])
        retired = removed["paths"]["/v1/retired"]["get"]
        retired["operationId"] = "retiredProduct"
        retired.pop("parameters", None)
        check("removed_route", removed, 1)

        # Keep actual CLI/process/artifact plumbing for semantic error cases.
        # Use the existing production command budget (no timeout override),
        # while deterministic Rust tests cover the exact output classifiers and
        # separate real-child tests enforce the short deadline/output bounds.
        # These isolated shims test failure reports, not oasdiff compatibility.
        if os.name != "posix":
            raise RuntimeError("native contract failure fixtures require POSIX")
        for name, version, payload, tool_exit, expected_exit, expected_error in [
            ("empty_findings_failure", "1.42.0", "[]", 1, 3, "oasdiff_failed_without_findings"),
            ("native_tool_failure", "1.42.0", "[]", 2, 3, "oasdiff_failed"),
            ("malformed_report", "1.42.0", "not json", 0, 3, "invalid_oasdiff_report"),
            ("wrong_version", "0.0.1", "[]", 0, 2, "tool_version_mismatch"),
        ]:
            invocation_log = root / f"{name}.calls"
            shim = root / name
            shim.write_text(
                f"#!{sys.executable}\n"
                "import json, pathlib, sys\n"
                f"with pathlib.Path({str(invocation_log)!r}).open('a') as calls:\n"
                "    calls.write(sys.argv[1] + '\\n')\n"
                "if sys.argv[1:] == ['--version']:\n"
                f"    print('oasdiff version {version}')\n"
                "    raise SystemExit(0)\n"
                "assert sys.argv[1:7] == ['breaking', '--fail-on', 'ERR', '--format', 'json', '--allow-external-refs=false']\n"
                "assert len(sys.argv) == 9\n"
                "for path in sys.argv[7:]:\n"
                "    assert json.loads(pathlib.Path(path).read_text())['openapi'].startswith('3.')\n"
                f"with pathlib.Path({str(invocation_log)!r}).open('a') as calls:\n"
                "    calls.write('validated\\n')\n"
                f"print({payload!r})\n"
                f"raise SystemExit({tool_exit})\n",
                encoding="utf-8",
            )
            shim.chmod(0o700)
            result = subprocess.run(
                [str(binary), "contract", "breaking", "--baseline", str(root / "unchanged.json"),
                 "--tool", str(shim), "--json"],
                capture_output=True, text=True, timeout=70, check=False,
            )
            report = json.loads(result.stdout)
            assert result.returncode == expected_exit, (name, result.returncode, report)
            assert report["report_version"] == 1
            assert report["command"] == "contract.breaking"
            assert report["exit_code"] == expected_exit
            assert report["ok"] is False
            assert report["error"] == expected_error, (name, report)
            expected_calls = ["--version"] if name == "wrong_version" else ["--version", "breaking", "validated"]
            assert invocation_log.read_text().splitlines() == expected_calls
    print("oasdiff gate: 3 real compatibility cases and 4 exact CLI failure cases passed")


if __name__ == "__main__":
    main()
