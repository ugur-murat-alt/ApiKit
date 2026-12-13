#!/usr/bin/env python3
"""Build one locked release fixture and retain its exact dependency/cost inputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time
import tomllib
from product_targets import BUILD_ENVIRONMENT_KEYS, FIXTURE_CONTRACT
try:
    import resource
except ImportError:
    resource = None


def capture(command, **kwargs):
    return subprocess.check_output(command, text=True, **kwargs).strip()


def validate_forwarded_features(workspace):
    product = tomllib.loads((workspace.parent / "crates/apikit/Cargo.toml").read_text())["features"]
    fixture = tomllib.loads((workspace / "apikit/Cargo.toml").read_text())["features"]
    expected = {name: [f"apikit/{name}"] for name in product if name != "default"}
    expected["default"] = []
    if fixture != expected:
        raise ValueError("benchmark facade must forward every product feature exactly; review missing or changed features")


def harness_digest(workspace, package):
    paths = sorted(set(workspace.glob("*.rs")) | set((workspace / package / "src").rglob("*.rs")))
    digest = hashlib.sha256()
    for path in paths:
        digest.update(str(path.relative_to(workspace)).encode() + b"\0")
        digest.update(path.read_bytes() + b"\0")
    return digest.hexdigest()


def product_provenance(workspace):
    """Bind an uncommitted candidate to actual product bytes, not just HEAD."""
    root = workspace.parent
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "--",
         "Cargo.toml", "Cargo.lock", "crates"], cwd=root).decode().split("\0")
    files = {}
    digest = hashlib.sha256()
    for name in sorted(set(filter(None, paths))):
        path = root / name
        if not path.is_file():
            continue
        data = path.read_bytes()
        files[name] = hashlib.sha256(data).hexdigest()
        digest.update(name.encode() + b"\0" + data + b"\0")
    status = capture(["git", "status", "--porcelain", "--untracked-files=all", "--",
                      "Cargo.toml", "Cargo.lock", "crates"], cwd=root)
    return {"product_source_sha256": digest.hexdigest(), "product_source_files": files,
            "product_worktree_dirty": bool(status),
            "source_identity": "working tree with per-file hashes" if status else "clean product paths at revision"}


def build_inputs(workspace, package):
    """Snapshot the sources and explicit overrides before invoking Cargo."""
    return {
        **product_provenance(workspace),
        "harness_sha256": harness_digest(workspace, package),
        "common_source_sha256": hashlib.sha256((workspace / "common.rs").read_bytes()).hexdigest(),
        "fixture_manifest_sha256": hashlib.sha256((workspace / package / "Cargo.toml").read_bytes()).hexdigest(),
        "workspace_manifest_sha256": hashlib.sha256((workspace / "Cargo.toml").read_bytes()).hexdigest(),
        "lock_sha256": hashlib.sha256((workspace / "Cargo.lock").read_bytes()).hexdigest(),
        "build_environment": {key: os.environ.get(key) for key in BUILD_ENVIRONMENT_KEYS},
    }


def require_fresh_output(out):
    """Keep completed and partial build evidence; controller.log is external."""
    generated = ("server", "server.stripped", "build.json", "build.log", "Cargo.lock",
                 "dependencies.txt", "features.txt", "cargo-timing.html")
    if out.exists():
        existing = sorted(path.name for path in out.iterdir()
                          if any(path.name == name or path.name.startswith(name + ".") for name in generated))
        if existing:
            raise FileExistsError("output contains generated build artifacts; use a fresh directory; preserved: "
                                  + ", ".join(existing))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--workspace", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--raw", action="store_true")
    parser.add_argument("--features", default="")
    args = parser.parse_args()
    workspace, out = args.workspace.resolve(), args.out.resolve()
    require_fresh_output(out)
    validate_forwarded_features(workspace)
    out.mkdir(parents=True, exist_ok=True)
    package = "apikit-bench-raw" if args.raw else "apikit-bench-managed"
    feature_args = ["--all-features"] if args.features == "all" else (["--features", args.features] if args.features else [])
    common = ["--locked", "--manifest-path", str(workspace / "Cargo.toml"), "-p", package, "--no-default-features"] + feature_args
    command = ["cargo", "build", "--release", "--timings", "--bin", package] + common
    fixture = "raw" if args.raw else "apikit"
    inputs = build_inputs(workspace, fixture)
    child_before = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
    started = time.monotonic()
    # Claim the build output exclusively, including against another invocation
    # that passed the initial guard at the same time. Failed logs stay visible.
    with (out / "build.log").open("x") as log:
        subprocess.run(command, check=True, stdout=log, stderr=subprocess.STDOUT)
    duration = time.monotonic() - started
    if build_inputs(workspace, fixture) != inputs:
        raise RuntimeError("build inputs changed during build; binary provenance is invalid")
    child_after = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
    target = Path(os.environ.get("CARGO_TARGET_DIR", workspace / "target"))
    timing = target / "cargo-timings" / "cargo-timing.html"
    if timing.exists():
        shutil.copy2(timing, out / "cargo-timing.html")
    binary = out / "server"
    shutil.copy2(target / "release" / package, binary)
    stripped = out / "server.stripped"
    shutil.copy2(binary, stripped)
    subprocess.run(["strip", "--strip-all", str(stripped)], check=True)
    tree = capture(["cargo", "tree"] + common + ["--edges", "normal,build", "--prefix", "none", "--format", "{p}"])
    (out / "dependencies.txt").write_text(tree + "\n")
    unique = sorted(set(line.removesuffix(" (*)") for line in tree.splitlines() if line))
    features = capture(["cargo", "tree"] + common + ["--edges", "features"])
    (out / "features.txt").write_text(features + "\n")
    shutil.copy2(workspace / "Cargo.lock", out / "Cargo.lock")
    metadata = {
        "schema_version": 2, "package": package, "features": args.features or "none",
        "revision": capture(["git", "rev-parse", "HEAD"], cwd=workspace),
        **inputs,
        "measurement_contract": FIXTURE_CONTRACT,
        "rustc": capture(["rustc", "-Vv"]), "cargo": capture(["cargo", "-V"]),
        "profile": "release; debug=1; default opt-level=3; no target-cpu override; no LTO override",
        "build_environment_scope": "recorded explicit compiler/profile overrides; absent variables use Cargo configuration and manifest defaults",
        "build_seconds": duration,
        "build_cache_caveat": "observed cached build duration, not a controlled cold-build comparison",
        "build_child_user_cpu_seconds": child_after.ru_utime - child_before.ru_utime if child_after else None,
        "build_child_system_cpu_seconds": child_after.ru_stime - child_before.ru_stime if child_after else None,
        "build_peak_child_rss_bytes": child_after.ru_maxrss * 1024 if child_after and os.uname().sysname == "Linux" else None,
        "build_resource_scope": "completed Cargo/compiler descendants; CPU is aggregate child time; Linux peak child RSS is the largest child, not concurrent process-tree memory; cache state is uncontrolled",
        "binary_bytes": binary.stat().st_size, "stripped_binary_bytes": stripped.stat().st_size,
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "resolved_normal_build_package_count": len(unique),
        "dependency_scope": "unique cargo-tree normal+build packages; includes the fixture; excludes dev dependencies",
        "command": command,
    }
    (out / "build.json").write_text(json.dumps(metadata, indent=2) + "\n")
    print(json.dumps(metadata, indent=2))


if __name__ == "__main__":
    main()
