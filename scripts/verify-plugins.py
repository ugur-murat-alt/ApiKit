"""Exercise the external plugin application through its already-built CLI.

No Cargo build, remote service, runtime loader or separate plugin executor is
used. The existing runner supplies real router and loopback HTTP assertions.
"""

import argparse
import json
from pathlib import Path
import subprocess


def run(binary, *arguments, code=0):
    completed = subprocess.run(
        [str(binary), *arguments, "--json"],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert completed.returncode == code, (
        arguments,
        completed.returncode,
        completed.stdout,
        completed.stderr,
    )
    report = json.loads(completed.stdout)
    assert report["report_version"] == 1
    assert report["exit_code"] == code and report["ok"] is (code == 0)
    return report


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--cache", action="store_true")
    args = parser.parse_args()
    binary = args.binary.resolve()

    inventory = run(binary, "discover")
    assert inventory["inventory_version"] == 1
    assert inventory["plugin_interface_version"] == 1
    assert inventory["executed"] is False
    assert inventory["tests"]["executed"] is False
    plugins = inventory["plugins"]
    assert len(plugins) == (2 if args.cache else 1)
    assert next(
        feature["compiled"]
        for feature in inventory["features"]
        if feature["name"] == "plugins"
    ) is True
    assert next(
        feature["compiled"]
        for feature in inventory["cli"]["features"]
        if feature["name"] == "plugins"
    ) is True

    paths = {endpoint["path"] for endpoint in inventory["endpoints"]}
    assert "/v1/catalog/{id}" in paths
    assert ("/v1/catalog-cached/{id}" in paths) is args.cache
    checked = run(binary, "check")
    assert checked["plugins"] == plugins
    assert checked["diagnostics"] == []
    assert "plugin_health_basis" not in checked
    # The optional native cache resources have no positive health probe. Keep
    # that existing incomplete outcome instead of inventing plugin health.
    doctor = run(binary, "doctor", code=2 if args.cache else 0)
    assert doctor["plugins"] == plugins
    assert doctor["plugin_health_basis"] == "resource_reports"
    assert doctor["resources"]
    assert doctor["shutdown_failed"] is False
    if args.cache:
        assert doctor["unprobed"] == 2
        assert all(
            diagnostic["code"] == "AK_HEALTH_UNPROBED"
            for diagnostic in doctor["diagnostics"]
        )
        assert len(doctor["diagnostics"]) == 2
    else:
        assert all(resource["status"] == "healthy" for resource in doctor["resources"])
        assert doctor["diagnostics"] == []
        assert doctor["unprobed"] == 0

    # The registered sample suite checks actual successful and missing catalog
    # entries. Exercise the same fixtures through both established transports.
    for transport in [(), ("--local",)]:
        report = run(binary, "test", "--all", *transport)
        assert report["passed"] == report["total"] > 0
        assert report["failed"] == report["skipped"] == 0
        assert report["runtime_errors"] == 0
    print("Verified external plugin discovery, check, resource health and real CLI fixtures")


if __name__ == "__main__":
    main()
