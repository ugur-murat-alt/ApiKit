"""Compare the real registry to an actual base snapshot when one exists."""

import argparse
import json
import os
from pathlib import Path
import subprocess

from harness import REPO, cli

SNAPSHOT = "examples/orders-inventory/contracts/orders.openapi.json"
MANIFEST = "examples/orders-inventory/Cargo.toml"


def exists(base, path):
    return subprocess.run(["git", "cat-file", "-e", f"{base}:{path}"], cwd=REPO,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10).returncode == 0


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--snapshot", type=Path, required=True)
    parser.add_argument("--reports", type=Path, required=True)
    parser.add_argument("--base-sha", required=True)
    args = parser.parse_args()
    reports = args.reports.resolve()
    reports.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "cat-file", "-e", f"{args.base_sha}^{{commit}}"], cwd=REPO, check=True, timeout=10)
    document = json.loads(args.snapshot.read_text())
    assert document["openapi"].startswith("3.1")
    assert document["paths"]["/v1/orders"]["post"]["operationId"] == "createOrder"
    assert document["paths"]["/v1/products/{id}"]["get"]["operationId"] == "getProduct"
    if exists(args.base_sha, SNAPSHOT):
        base = reports / "base.openapi.json"
        output = subprocess.check_output(["git", "show", f"{args.base_sha}:{SNAPSHOT}"], cwd=REPO, timeout=10)
        base.write_bytes(output)
        cli(args.binary.resolve(), ["contract", "breaking", "--baseline", base],
            reports / "base-breaking.json", env=dict(os.environ), timeout=90)
    else:
        assert not exists(args.base_sha, MANIFEST), "existing reference app has no auditable base snapshot"
        # New application adoption has no previous API to compare. This is
        # explicitly distinct from a passed compatibility comparison.
        (reports / "base-adoption.json").write_text(json.dumps({
            "version": 1, "base_sha": args.base_sha, "status": "new_application_no_previous_contract",
            "compatibility_comparison_performed": False,
        }, indent=2) + "\n")
    print("Verified registry provenance and available base contract")


if __name__ == "__main__":
    main()
