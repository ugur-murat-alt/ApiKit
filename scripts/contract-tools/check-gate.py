"""Exercise the real pinned diff adapter; no fixture is a second API inventory."""
import argparse
import copy
import json
import pathlib
import subprocess
import tempfile


def main():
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
    print("oasdiff gate: unchanged and additive pass; removed route fails")


if __name__ == "__main__":
    main()
