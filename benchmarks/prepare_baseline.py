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


def reconcile_baseline_workspace(baseline):
    """Only the managed baseline is built. Drop the copied, unmeasured raw
    package before resolution so its current optional SQLite driver cannot
    force a conflicting native links version onto the immutable old product.
    The raw reference is built separately from the candidate workspace.
    """
    manifest = baseline / "Cargo.toml"
    source = manifest.read_text()
    workspace = tomllib.loads(source)["workspace"]
    if workspace.get("members") != ["raw", "apikit"]:
        raise ValueError("unexpected benchmark members; refusing baseline reconciliation")
    managed = tomllib.loads((baseline / "apikit/Cargo.toml").read_text())
    for section in ("dependencies", "dev-dependencies", "build-dependencies"):
        for name, dependency in managed.get(section, {}).items():
            package = dependency.get("package", name) if isinstance(dependency, dict) else name
            if package == "apikit-bench-raw":
                raise ValueError("managed fixture must not depend on the raw fixture")
    updated, count = re.subn(r'(?m)^members = \["raw", "apikit"\]$', 'members = ["apikit"]', source)
    if count != 1:
        raise ValueError("cannot safely reconcile copied baseline workspace")
    manifest.write_text(updated)
    return {"removed_unmeasured_members": ["raw"], "original_workspace_manifest": source}


def active_registry_solution(workspace, features=""):
    command = ["cargo", "tree", "--locked", "--manifest-path", str(workspace / "Cargo.toml"),
               "-p", "apikit-bench-managed", "--no-default-features", "--edges", "normal,build",
               "--prefix", "none", "--format", "{p}"]
    if features:
        command += ["--all-features"] if features == "all" else ["--features", features]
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
    parser.add_argument("--features", default="", help="same measured feature set used for both revisions")
    parser.add_argument("--requested-baseline-ref", default="", help="original PR base or explicit dispatch ref")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    base_lock, head_lock = args.baseline / "Cargo.lock", args.candidate / "Cargo.lock"
    validate_forwarded_features(args.candidate)
    removed_features = reconcile_forwarded_features(args.baseline)
    workspace_reconciliation = reconcile_baseline_workspace(args.baseline)
    # Candidate lock was checked unchanged by benchmark-source. Cargo may adjust
    # the old product's path and inactive optional dependency rows. Pins used by
    # either measured binary must survive, as must every shared release checksum.
    subprocess.run(["cargo", "update", "--workspace", "--manifest-path", str(args.baseline / "Cargo.toml")], check=True)
    baseline_registry, candidate_registry = registry_solution(base_lock), registry_solution(head_lock)
    baseline_active = active_registry_solution(args.baseline, args.features)
    candidate_active = active_registry_solution(args.candidate, args.features)
    pruned, restored = audit_registry_pins(baseline_registry, candidate_registry,
                                         baseline_active, candidate_active)
    baseline_packages, candidate_packages = path_packages(base_lock), path_packages(head_lock)
    changed = [name for name in sorted(set(baseline_packages) | set(candidate_packages))
               if baseline_packages.get(name) != candidate_packages.get(name)]
    baseline_revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=args.baseline, text=True).strip()
    candidate_revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=args.candidate, text=True).strip()
    security_control = baseline_revision == "f56a625a609195d864c7de05d15f1adadcfacfe2" and args.requested_baseline_ref == "c001c292b458a05eda96ca9e6a4959d29339b39d"
    shutil.copy2(base_lock, args.out / "Cargo.lock")
    shutil.copy2(args.baseline / "Cargo.toml", args.out / "baseline-workspace.toml")
    shutil.copy2(args.candidate / "Cargo.toml", args.out / "candidate-workspace.toml")
    shutil.copy2(args.baseline / "apikit/Cargo.toml", args.out / "baseline-fixture.toml")
    shutil.copy2(args.candidate / "apikit/Cargo.toml", args.out / "candidate-fixture.toml")
    record = {"schema_version": 4, "features": args.features or "none",
              "requested_baseline_ref": args.requested_baseline_ref,
              "baseline_product_revision": baseline_revision,
              "candidate_product_revision": candidate_revision,
              "comparison_basis": "security-only PR17 control; not unchanged main" if security_control else "requested baseline",
              "baseline_workspace_reconciliation": workspace_reconciliation,
              "registry_solution_identical": not pruned and not restored,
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
