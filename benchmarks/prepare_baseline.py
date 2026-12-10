#!/usr/bin/env python3
"""Reconcile inactive features and versions; forbid active dependency pin drift."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tomllib

from build import validate_forwarded_features


def registry_solution(path):
    lock = tomllib.loads(Path(path).read_text())
    return sorted((p["name"], p["version"], p.get("source", ""), p.get("checksum", ""))
                  for p in lock["package"] if p.get("source"))


def path_packages(path):
    lock = tomllib.loads(Path(path).read_text())
    return {p["name"]: p for p in lock["package"] if not p.get("source")}


def reconcile_forwarded_features(baseline):
    """The old product is immutable. Only unavailable, unused forwarding rows
    in the copied benchmark manifest are removed; executable sources stay equal.
    """
    product = tomllib.loads((baseline.parent / "crates/apikit/Cargo.toml").read_text())["features"]
    manifest = baseline / "apikit/Cargo.toml"
    source = manifest.read_text()
    fixture = tomllib.loads(source)["features"]
    if fixture.get("default") != []:
        raise ValueError("paired benchmark must have no default feature activation")
    removed = {}
    for name, forwarding in fixture.items():
        if name in product:
            continue
        if forwarding != [f"apikit/{name}"]:
            raise ValueError("refusing to alter a non-forwarding benchmark feature")
        # Keep this intentionally narrow: the checked-in facade uses one simple
        # forwarding row per product feature. Ambiguous input fails closed.
        pattern = rf'(?m)^{re.escape(name)} = \["apikit/{re.escape(name)}"\]\n'
        source, count = re.subn(pattern, "", source)
        if count != 1:
            raise ValueError("cannot safely remove unavailable feature forwarding")
        removed[name] = forwarding
    manifest.write_text(source)
    validate_forwarded_features(baseline)
    return removed


def active_registry_solution(workspace):
    command = ["cargo", "tree", "--locked", "--manifest-path", str(workspace / "Cargo.toml"),
               "-p", "apikit-bench-managed", "--no-default-features", "--edges", "normal,build",
               "--prefix", "none", "--format", "{p}"]
    tree = subprocess.check_output(command, text=True)
    packages = set()
    for line in tree.splitlines():
        match = re.match(r"^([A-Za-z0-9_-]+) v([^ ]+)(?: |$)", line)
        if not match:
            raise ValueError(f"unrecognized cargo tree package row: {line!r}")
        packages.add((match[1], match[2]))
    registry = registry_solution(workspace / "Cargo.lock")
    return [entry for entry in registry if entry[:2] in packages]


def audit_registry_pins(baseline, candidate, baseline_active, candidate_active):
    """Retain exact pins for both measured graphs. An optional driver upgrade
    can require different inactive releases on the unchanged old product.
    Shared releases still require equal source/checksum, even when inactive.
    Default graph differences are product cost, retained in separate evidence.
    """
    baseline, candidate = set(baseline), set(candidate)
    baseline_active, candidate_active = set(baseline_active), set(candidate_active)
    if not baseline_active.issubset(baseline) or not candidate_active.issubset(candidate):
        raise ValueError("active dependency evidence is inconsistent with its lockfile")
    for left, right in ((baseline, candidate), (candidate, baseline)):
        for name, version, source, checksum in left:
            same_name = [p for p in right if p[0] == name]
            if same_name and source not in {p[2] for p in same_name}:
                raise ValueError("shared registry package source differs from candidate")
            same_release = {p for p in same_name if p[1] == version}
            if same_release and (name, version, source, checksum) not in same_release:
                raise ValueError("shared registry release source/checksum differs from candidate")
    pruned, restored = candidate - baseline, baseline - candidate
    if (pruned | restored).intersection(baseline_active | candidate_active):
        raise ValueError("active registry pins differ; explicit new baseline required")
    return sorted(pruned), sorted(restored)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    base_lock, head_lock = args.baseline / "Cargo.lock", args.candidate / "Cargo.lock"
    validate_forwarded_features(args.candidate)
    removed_features = reconcile_forwarded_features(args.baseline)
    # Candidate lock was checked unchanged by benchmark-source. Cargo may adjust
    # the old product's path and inactive optional dependency rows. Pins used by
    # either measured binary must survive, as must every shared release checksum.
    subprocess.run(["cargo", "update", "--workspace", "--manifest-path", str(args.baseline / "Cargo.toml")], check=True)
    baseline_registry, candidate_registry = registry_solution(base_lock), registry_solution(head_lock)
    baseline_active = active_registry_solution(args.baseline)
    candidate_active = active_registry_solution(args.candidate)
    pruned, restored = audit_registry_pins(baseline_registry, candidate_registry,
                                         baseline_active, candidate_active)
    baseline_packages, candidate_packages = path_packages(base_lock), path_packages(head_lock)
    changed = [name for name in sorted(set(baseline_packages) | set(candidate_packages))
               if baseline_packages.get(name) != candidate_packages.get(name)]
    shutil.copy2(base_lock, args.out / "Cargo.lock")
    shutil.copy2(args.baseline / "apikit/Cargo.toml", args.out / "baseline-fixture.toml")
    shutil.copy2(args.candidate / "apikit/Cargo.toml", args.out / "candidate-fixture.toml")
    record = {"schema_version": 3, "registry_solution_identical": not pruned and not restored,
              "active_registry_pin_drift": False,
              "shared_registry_release_integrity_identical": True,
              "active_registry_graph_identical": baseline_active == candidate_active,
              "pruned_candidate_inactive_registry_packages": pruned,
              "restored_baseline_inactive_registry_packages": restored,
              "removed_unavailable_baseline_feature_forwarding": removed_features,
              "baseline_active_registry_packages": baseline_active,
              "candidate_active_registry_packages": candidate_active,
              "candidate_active_graph_additions": sorted(set(candidate_active) - set(baseline_active)),
              "candidate_active_graph_removals": sorted(set(baseline_active) - set(candidate_active)),
              "baseline_lock_sha256": hashlib.sha256(base_lock.read_bytes()).hexdigest(),
              "candidate_lock_sha256": hashlib.sha256(head_lock.read_bytes()).hexdigest(),
              "changed_path_packages": changed,
              "baseline_path_packages": baseline_packages, "candidate_path_packages": candidate_packages}
    (args.out / "audit.json").write_text(json.dumps(record, indent=2) + "\n")
    print(json.dumps(record, indent=2))


if __name__ == "__main__":
    main()
