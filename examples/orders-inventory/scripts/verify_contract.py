"""Compare the real registry to an actual base snapshot when one exists."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess

from harness import REPO, cli

SNAPSHOT = "examples/orders-inventory/contracts/orders.openapi.json"
MANIFEST = "examples/orders-inventory/Cargo.toml"

# One reviewed metadata correction, tied to the actual pre-change snapshot.
# The base application already rejects absent/invalid Idempotency-Key before
# create_order. Its generated SDK previously needed a global header workaround.
# Keep the raw oasdiff result incompatible; do not suppress the rule in the CLI
# or alter the baseline. Any additional finding still fails this reference gate.
PRE_HEADER_SNAPSHOT = "183a9d7218f4120ee0863cabf23985b93f63e00bcb36283c507a19360d0cbd2b"
REVIEWED_BASE_COMMIT = "c59de8cda0474919a5ea8191118689716cd62321"
HEADER_FINDING = {
    "fingerprint": "8804bc99f8c1", "id": "new-required-request-parameter",
    "level": 3, "operation": "POST", "operationId": "createOrder",
    "path": "/v1/orders", "section": "paths",
    "text": "added the new required `header` request parameter `idempotency-key`",
}
HEADER_PARAMETER = {
    "explode": False, "in": "header", "name": "idempotency-key", "required": True,
    "schema": {"maxLength": 128, "minLength": 1, "pattern": "^[!-~]+$", "type": "string"},
    "style": "simple", "x-apikit-single-value": True,
}


def review_existing_header(base_sha, base_bytes, document, report):
    """Adjudicate only the exact known omission; never claim tool compatibility."""
    assert base_sha == REVIEWED_BASE_COMMIT, "base runtime changed; review its existing requirement again"
    assert hashlib.sha256(base_bytes).hexdigest() == PRE_HEADER_SNAPSHOT, "unreviewed base snapshot"
    assert report["command"] == "contract.breaking" and report["report_version"] == 1
    assert report["tool"] == "oasdiff" and report["tool_version"] == "1.42.0"
    assert report["exit_code"] == 1 and report["ok"] is False and report["compatible"] is False
    assert report["fail_on"] == "ERR"
    findings = report["findings"]
    assert len(findings) == 1, "additional compatibility findings require separate review"
    assert all(findings[0].get(key) == value for key, value in HEADER_FINDING.items()), "unreviewed compatibility finding"
    parameters = document["paths"]["/v1/orders"]["post"].get("parameters", [])
    assert parameters == [HEADER_PARAMETER], "reviewed header contract changed"
    return {
        "version": 1, "status": "reviewed_existing_runtime_requirement",
        "compatibility_comparison_performed": True, "tool_compatible": False,
        "base_sha": base_sha,
        "base_snapshot_sha256": PRE_HEADER_SNAPSHOT,
        "finding_fingerprints": [HEADER_FINDING["fingerprint"]],
        "reason": "Document the already-required Idempotency-Key as a typed SDK argument; runtime requirement and error code are preserved.",
        "contract": "docs/adr/0021-developer-agent-discovery.md",
    }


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
        review_path = reports / "reviewed-contract-corrections.json"
        review_path.unlink(missing_ok=True)
        report = cli(args.binary.resolve(), ["contract", "breaking", "--baseline", base],
                     reports / "base-breaking.json", env=dict(os.environ), timeout=90, expected=(0, 1))
        if report["exit_code"]:
            review = review_existing_header(args.base_sha, output, document, report)
            review_path.write_text(json.dumps(review, indent=2) + "\n")
            print("Base diff remains incompatible: reviewed existing Idempotency-Key metadata correction only")
        else:
            assert report["compatible"] is True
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
