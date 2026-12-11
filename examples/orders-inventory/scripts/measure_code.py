#!/usr/bin/env python3
"""Reproduce application-source counts without compiling or counting dependencies."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import sys


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT.parents[1] / "benchmarks"))
from product_targets import code_report


def source_count(path: Path) -> dict:
    """Physical lines, not syntax complexity; preserve SQL/Lua inside Rust strings.

    Whole-line comments and whitespace do not count. A trailing Rust test module
    beginning at #[cfg(test)] is excluded separately. Comment text after a code
    token does not remove that line. This deliberately does not pretend to be an
    AST metric, function-point estimate, reliability score or performance test.
    """
    text = path.read_text(encoding="utf-8")
    lines = text.splitlines()
    production = lines
    excluded_tests = 0
    if path.suffix == ".rs":
        markers = [i for i, line in enumerate(lines) if line.strip() == "#[cfg(test)]"]
        if markers:
            # This repository's example keeps all unit tests in one trailing module.
            index = markers[0]
            if not any(line.strip().startswith("mod tests") for line in lines[index + 1:index + 4]):
                raise ValueError(f"Unrecognised cfg(test) layout: {path.relative_to(ROOT)}")
            production = lines[:index]
            excluded_tests = len(lines) - index
    count = 0
    in_block = False
    for line in production:
        value = line.strip()
        if not value:
            continue
        if in_block:
            if "*/" in value:
                value = value.split("*/", 1)[1].strip()
                in_block = False
            else:
                continue
        if value.startswith("/*"):
            if "*/" in value:
                value = value.split("*/", 1)[1].strip()
            else:
                in_block = True
                continue
        if not value:
            continue
        if path.suffix == ".rs" and value.startswith("//"):
            continue
        if path.suffix == ".sql" and value.startswith("--"):
            continue
        if path.suffix in {".py", ".toml"} and value.startswith("#"):
            continue
        count += 1
    return {
        "path": str(path.relative_to(ROOT)),
        "sha256": hashlib.sha256(text.encode()).hexdigest(),
        "physical_lines": len(lines),
        "code_lines": count,
        "excluded_trailing_test_lines": excluded_tests,
    }


def measure() -> dict:
    manifest = json.loads((ROOT / "comparison.json").read_text())
    categories = {}
    seen = set()
    for category, patterns in manifest["categories"].items():
        paths = sorted({path for pattern in patterns for path in ROOT.glob(pattern) if path.is_file()})
        if not paths and category != "verification_and_fixtures":
            raise ValueError(f"Missing measurement source category: {category}")
        for path in paths:
            if path in seen:
                raise ValueError(f"Double-counted measurement input: {path}")
            seen.add(path)
        files = [source_count(path) for path in paths]
        categories[category] = {"code_lines": sum(item["code_lines"] for item in files), "files": files}
    production = {path for package in ("domain", "apikit-app", "axum-app") for path in (ROOT / package / "src").rglob("*.rs")}
    missing = sorted(str(path.relative_to(ROOT)) for path in production - seen)
    if missing:
        raise ValueError(f"Unclassified application Rust sources: {missing}")
    apikit = categories["apikit_infrastructure"]["code_lines"]
    axum = categories["axum_infrastructure"]["code_lines"]
    business = categories["shared_business"]["code_lines"]
    if not axum:
        raise ValueError("Axum infrastructure denominator is zero")
    reduction = 100 * (1 - apikit / axum)
    total_reduction = 100 * (1 - (apikit + business) / (axum + business))
    result = {
        "measurement_version": 1,
        "metric": manifest["metric"],
        "categories": categories,
        "comparison": {
            "apikit_infrastructure_lines": apikit,
            "axum_infrastructure_lines": axum,
            "shared_business_lines_counted_for_each": business,
            "infrastructure_reduction_percent": round(reduction, 2),
            "total_runtime_reduction_percent": round(total_reduction, 2),
            "arithmetic_80_percent_threshold_met": reduction >= 80,
            "whole_product_target_verdict": manifest["whole_product_target_verdict"],
            "verdict_reason": manifest["verdict_reason"],
        },
        "equivalent_profile": manifest["equivalent_profile"],
        "non_equivalent_capabilities": manifest["non_equivalent_capabilities"],
        "excluded_from_runtime_count": manifest["excluded_from_runtime_count"],
    }
    result["product_targets"] = code_report(result)
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--check", type=Path, help="Fail if a committed measurement is stale")
    args = parser.parse_args()
    result = measure()
    encoded = json.dumps(result, indent=2, sort_keys=True) + "\n"
    if args.check and json.loads(args.check.read_text()) != result:
        raise SystemExit("Committed code measurement differs from current source; regenerate it.")
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(encoded)
    print(json.dumps(result["comparison"], indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
