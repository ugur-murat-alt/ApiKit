#!/usr/bin/env python3
"""Bind a named CI toolchain to the compiler and Cargo actually used."""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess


def verify(expected: str, selected: str | None, active: str, rustc: str, cargo: str) -> dict:
    if expected != "stable" and not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", expected):
        raise ValueError("expected toolchain must be stable or an exact release")
    if selected != expected or not active.split() or not active.split()[0].startswith(expected + "-"):
        raise ValueError("RUSTUP_TOOLCHAIN and the active toolchain must match the declared job")
    releases = []
    for name, output in (("rustc", rustc), ("cargo", cargo)):
        match = re.search(r"^release: ([0-9]+\.[0-9]+\.[0-9]+)$", output, re.MULTILINE)
        if match is None or not output.startswith(name + " " + match[1] + " "):
            raise ValueError("missing or inconsistent actual " + name + " release")
        releases.append(match[1])
    if releases[0] != releases[1] or expected != "stable" and releases[0] != expected:
        raise ValueError("actual Rust/Cargo versions differ from the declared toolchain")
    return {"status": "passed", "expected": expected, "active_toolchain": active,
            "rustc": rustc, "cargo": cargo}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--expected", required=True)
    args = parser.parse_args()
    try:
        def capture(*command):
            return subprocess.check_output(command, text=True, timeout=30).strip()
        result = verify(args.expected, os.environ.get("RUSTUP_TOOLCHAIN"),
                        capture("rustup", "show", "active-toolchain"),
                        capture("rustc", "--version", "--verbose"),
                        capture("cargo", "--version", "--verbose"))
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        result = {"status": "failed", "expected": args.expected, "reason": str(error)}
    print(json.dumps(result, indent=2))
    return 0 if result["status"] == "passed" else 1


if __name__ == "__main__":
    raise SystemExit(main())
