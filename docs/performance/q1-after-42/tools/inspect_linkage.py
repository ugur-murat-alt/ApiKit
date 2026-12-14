#!/usr/bin/env python3
"""Inspect preserved binaries; ELF/symbol sizes are not runtime RSS or CPU evidence."""
import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="append", required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=False)
    report = {
        "scope": "Preserved ELF sections and defined symbol mentions only; not resident memory, live allocations, CPU time or performance acceptance",
        "method": "GNU readelf --wide --sections/--segments, size --format=sysv, and nm --print-size --defined-only --demangle",
        "symbol_group_caveat": "Groups overlap and name substrings can describe generic parameter/drop glue; group byte sums are not independent code-source attribution",
        "builds": {},
    }
    for specification in args.build:
        label, value = specification.split("=", 1)
        if not re.fullmatch(r"[a-zA-Z0-9_-]+", label) or label in report["builds"]:
            raise ValueError("unique simple labels required")
        directory = Path(value).resolve(strict=True)
        binary = directory / "server"
        metadata = json.loads((directory / "build.json").read_text())
        if sha256(binary) != metadata["binary_sha256"]:
            raise ValueError(f"binary hash mismatch: {label}")
        if sha256(directory / "cargo-artifacts.jsonl") != metadata["cargo_artifacts_sha256"]:
            raise ValueError(f"Cargo event stream hash mismatch: {label}")
        out = args.out / label
        out.mkdir()
        commands = {
            "readelf-sections.txt": ["readelf", "--wide", "--sections", str(binary)],
            "readelf-segments.txt": ["readelf", "--wide", "--segments", str(binary)],
            "size-sections.txt": ["size", "--format=sysv", str(binary)],
            "nm-symbols.txt": ["nm", "--print-size", "--defined-only", "--demangle", str(binary)],
        }
        captured = {}
        for filename, command in commands.items():
            result = subprocess.run(command, check=True, text=True, capture_output=True)
            captured[filename] = result.stdout
            (out / filename).write_text(result.stdout)
            if result.stderr:
                (out / (filename + ".stderr")).write_text(result.stderr)
        sections = {}
        for line in captured["size-sections.txt"].splitlines():
            columns = line.split()
            if len(columns) == 3 and columns[0].startswith("."):
                sections[columns[0]] = int(columns[1])
        symbols = []
        for line in captured["nm-symbols.txt"].splitlines():
            match = re.fullmatch(r"([0-9a-fA-F]+)\s+([0-9a-fA-F]+)\s+([A-Za-z])\s+(.*)", line)
            if match:
                address, size, kind, name = match.groups()
                symbols.append({"address": address, "size_bytes": int(size, 16), "type": kind, "name": name})
        groups = {}
        for term in ("outbox", "traffic", "sqlx", "apikit::auth", "rustls", "storage", "opentelemetry"):
            matches = [symbol for symbol in symbols if term in symbol["name"]]
            text = {(symbol["address"], symbol["size_bytes"]) for symbol in matches if symbol["type"] in ("t", "T", "w", "W")}
            groups[term] = {
                "defined_symbols_mentioning_term": len(matches),
                "unique_text_symbol_address_size_pairs": len(text),
                "sum_unique_text_symbol_bytes": sum(size for _, size in text),
                "largest_mentions": sorted(matches, key=lambda symbol: symbol["size_bytes"], reverse=True)[:12],
            }
        report["builds"][label] = {
            "build_directory": str(directory), "revision": metadata["revision"],
            "features": metadata["features"], "product_source_sha256": metadata["product_source_sha256"],
            "harness_sha256": metadata["harness_sha256"], "binary_sha256": metadata["binary_sha256"],
            "binary_bytes": metadata["binary_bytes"], "stripped_binary_bytes": metadata["stripped_binary_bytes"],
            "build_environment": metadata["build_environment"],
            "sections_bytes": sections, "symbol_mentions": groups,
        }
    (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps({"report": str(args.out / "report.json"), "builds": list(report["builds"])}, indent=2))


if __name__ == "__main__":
    main()
