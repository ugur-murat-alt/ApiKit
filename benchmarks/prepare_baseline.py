#!/usr/bin/env python3
"""Reconcile path-package edges with Cargo; forbid registry version/checksum drift."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tomllib


def registry_solution(path):
    lock = tomllib.loads(Path(path).read_text())
    return sorted((p["name"], p["version"], p.get("source", ""), p.get("checksum", ""))
                  for p in lock["package"] if p.get("source"))


def path_packages(path):
    lock = tomllib.loads(Path(path).read_text())
    return {p["name"]: p for p in lock["package"] if not p.get("source")}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    base_lock, head_lock = args.baseline / "Cargo.lock", args.candidate / "Cargo.lock"
    # Candidate lock was checked unchanged by benchmark-source. Cargo may adjust
    # the old product's path dependency rows; existing registry pins must survive.
    subprocess.run(["cargo", "update", "--workspace", "--manifest-path", str(args.baseline / "Cargo.toml")], check=True)
    if registry_solution(base_lock) != registry_solution(head_lock):
        raise SystemExit("baseline registry solution differs from candidate; review dependency changes before comparison")
    baseline_packages, candidate_packages = path_packages(base_lock), path_packages(head_lock)
    changed = [name for name in sorted(set(baseline_packages) | set(candidate_packages))
               if baseline_packages.get(name) != candidate_packages.get(name)]
    shutil.copy2(base_lock, args.out / "Cargo.lock")
    record = {"schema_version": 1, "registry_solution_identical": True,
              "baseline_lock_sha256": hashlib.sha256(base_lock.read_bytes()).hexdigest(),
              "candidate_lock_sha256": hashlib.sha256(head_lock.read_bytes()).hexdigest(),
              "changed_path_packages": changed,
              "baseline_path_packages": baseline_packages, "candidate_path_packages": candidate_packages}
    (args.out / "audit.json").write_text(json.dumps(record, indent=2) + "\n")
    print(json.dumps(record, indent=2))


if __name__ == "__main__":
    main()
