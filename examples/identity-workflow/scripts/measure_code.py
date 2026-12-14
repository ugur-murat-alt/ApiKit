#!/usr/bin/env python3
"""Reproduce classified E1 source counts without asserting functional acceptance."""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile

ROOT = Path(__file__).resolve().parents[3]
PROFILE = ROOT / "examples/identity-workflow"


def load_counter():
    spec = importlib.util.spec_from_file_location("existing_productivity_counter", ROOT / "scripts/measure-developer-productivity.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.count


def measure():
    count = load_counter()
    scope_path = PROFILE / "comparison.json"
    scope = json.loads(scope_path.read_text())
    groups = {}
    classified = set()
    for name, patterns in scope["categories"].items():
        paths = set()
        for pattern in patterns:
            matches = {path.resolve() for path in PROFILE.glob(pattern) if path.is_file()}
            if not matches:
                raise ValueError("Missing source classification: " + pattern)
            paths.update(matches)
        files = []
        for path in sorted(paths):
            if not path.is_relative_to(PROFILE):
                raise ValueError("Source escaped the declared reference")
            classified.add(path)
            record = count(path)
            source = path.read_text()
            # Count the actual slices through the same existing counter. The
            # temporary files are disposable source, never application secrets.
            marker = "\n#[cfg(test)]\n"
            if path.suffix == ".rs" and marker in source:
                runtime, tests = source.split(marker, 1)
                with tempfile.TemporaryDirectory(dir=PROFILE) as temporary:
                    runtime_path = Path(temporary) / "runtime.rs"
                    test_path = Path(temporary) / "tests.rs"
                    runtime_path.write_text(runtime)
                    test_path.write_text(marker + tests)
                    record["runtime_code_lines"] = count(runtime_path)["code_lines"]
                    record["test_code_lines"] = count(test_path)["code_lines"]
            else:
                record["runtime_code_lines"] = record["code_lines"]
                record["test_code_lines"] = 0
            files.append(record)
        groups[name] = {"runtime_code_lines": sum(item["runtime_code_lines"] for item in files),
                        "test_code_lines": sum(item["test_code_lines"] for item in files), "files": files}
    sources = {path.resolve() for package in ("apikit-app", "axum-app", "domain", "session", "support")
               for path in (PROFILE / package).rglob("*.rs")}
    if sources - classified:
        raise ValueError("Unclassified sources: " + str(sorted(map(str, sources - classified))))
    common = groups["shared_infrastructure_counted_on_both_sides"]["runtime_code_lines"]
    shared_config = groups["shared_configuration_counted_on_both_sides"]["runtime_code_lines"]
    apikit = groups["apikit_infrastructure"]["runtime_code_lines"] + common
    axum = (groups["axum_infrastructure"]["runtime_code_lines"] + common
            + groups["axum_provider_infrastructure"]["runtime_code_lines"])
    apikit_combined = apikit + groups["apikit_configuration"]["runtime_code_lines"] + shared_config
    axum_combined = axum + groups["axum_configuration"]["runtime_code_lines"] + shared_config
    reduction = round(100 * (axum - apikit) / axum, 2) if axum else None
    reference = scope["historical_native_reference"]
    historical_path = PROFILE / reference["path"]
    if hashlib.sha256(historical_path.read_bytes()).hexdigest() != reference["sha256"]:
        raise ValueError("Historical source evidence changed")
    historical = json.loads(historical_path.read_text())["arithmetic"]
    native = historical["axum_infrastructure_lines"]
    native_combined = historical["axum_combined_authored_lines"]
    conservative = {"reference": reference,
                    "axum_infrastructure_lines": native,
                    "reduction_percent": round(100 * (native - apikit) / native, 2),
                    "primary_20_percent": "met" if 100 * (native - apikit) >= 20 * native else "missed",
                    "axum_combined_authored_lines": native_combined,
                    "combined_reduction_percent": round(100 * (native_combined - apikit_combined) / native_combined, 2),
                    "combined_primary_20_percent": "met" if 100 * (native_combined - apikit_combined) >= 20 * native_combined else "missed"}
    return {"schema": "apikit.identity.source-measurement.v2", "applicable": scope["applicable"],
            "conservative_historical_reference": conservative,
            "scope_sha256": hashlib.sha256(scope_path.read_bytes()).hexdigest(),
            "categories": groups,
            "arithmetic": {"apikit_infrastructure_lines": apikit, "axum_infrastructure_lines": axum,
                           "reduction_percent": reduction,
                           "primary_20_percent": "met" if axum and 100 * (axum - apikit) >= 20 * axum else "missed",
                           "advanced_40_percent": "met" if axum and 100 * (axum - apikit) >= 40 * axum else "missed",
                           "apikit_combined_authored_lines": apikit_combined,
                           "axum_combined_authored_lines": axum_combined,
                           "combined_reduction_percent": round(100 * (axum_combined - apikit_combined) / axum_combined, 2)},
            "functional_acceptance": "reported_separately", "agent_productivity": None}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    output = parser.add_mutually_exclusive_group(required=True)
    output.add_argument("--output", type=Path)
    output.add_argument("--check", type=Path)
    args = parser.parse_args()
    result = measure()
    if args.check:
        if json.loads(args.check.read_text()) != result:
            raise SystemExit("E1 classified source measurement drifted")
        print("E1 classified source measurement is current")
    else:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(result, indent=2) + "\n")


if __name__ == "__main__":
    main()
