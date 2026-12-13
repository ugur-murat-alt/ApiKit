#!/usr/bin/env python3
"""Build one locked release fixture and retain its exact dependency/cost inputs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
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
        "guarded_inputs_sha256": {
            name: hashlib.sha256((workspace.parent / name).read_bytes()).hexdigest()
            if (workspace.parent / name).is_file() else None
            for name in ("Cargo.toml", "rust-toolchain", "rust-toolchain.toml", ".cargo/config",
                         ".cargo/config.toml", "benchmarks/.cargo/config", "benchmarks/.cargo/config.toml")},
        "build_layout_inputs": {key: os.environ.get(key) for key in
                                ("CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR", "CARGO_BUILD_TARGET")},
    }


def require_fresh_output(out):
    """Keep completed and partial build evidence; controller.log is external."""
    generated = ("server", "server.stripped", "build.json", "build.log", "Cargo.lock",
                 "dependencies.txt", "features.txt", "cargo-timing.html", "cargo-artifacts.jsonl",
                 "cargo-metadata.json", "failure.json")
    if out.exists():
        existing = sorted(path.name for path in out.iterdir()
                          if any(path.name == name or path.name.startswith(name + ".") for name in generated))
        if existing:
            raise FileExistsError("output contains generated build artifacts; use a fresh directory; preserved: "
                                  + ", ".join(existing))


def feature_selection(value):
    if value == "all":
        return "all"
    features = sorted(set(filter(None, re.split(r"[,\s]+", value))))
    if any(re.fullmatch(r"[a-zA-Z0-9_-]+", feature) is None for feature in features):
        raise ValueError("select declared fixture features by name, or all")
    return features


def scoped_layout(workspace, package, selection, environment):
    """Prevent workspace-relative Cargo cache reuse across checkouts/profiles."""
    root = Path(environment.get("CARGO_TARGET_DIR", workspace / "target"))
    if not root.is_absolute():
        root = workspace / root
    identity = hashlib.sha256(str(workspace.resolve()).encode()).hexdigest()[:20]
    profile = hashlib.sha256(json.dumps(selection, sort_keys=True).encode()).hexdigest()[:12]
    scope = root.resolve() / "apikit-http" / f"{identity}-{package}-{profile}"
    return scope / "target", scope / "build"


def selected_package(workspace, fixture, package, environment, out):
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps",
               "--manifest-path", str(workspace / "Cargo.toml")]
    metadata = json.loads(capture(command, cwd=workspace, env=environment))
    (out / "cargo-metadata.json").write_text(json.dumps(metadata, indent=2) + "\n")
    if Path(metadata["workspace_root"]).resolve() != workspace:
        raise RuntimeError("Cargo resolved an unexpected HTTP fixture workspace")
    candidates = [row for row in metadata["packages"] if row["name"] == package
                  and Path(row["manifest_path"]).resolve() == workspace / fixture / "Cargo.toml"]
    if len(candidates) != 1:
        raise RuntimeError("HTTP fixture Cargo package identity is missing or ambiguous")
    return candidates[0]


def resolved_features(package, selection):
    """Resolve local feature aliases; dependency forwarding is not a local feature."""
    definitions = package["features"]
    requested = list(definitions) if selection == "all" else list(selection)
    if any(name not in definitions for name in requested):
        raise ValueError("requested feature is absent from the selected fixture")
    result, pending = set(), requested[:]
    while pending:
        name = pending.pop()
        if name in result:
            continue
        result.add(name)
        pending.extend(value for value in definitions[name] if value in definitions)
    return sorted(result)


def select_artifact(path, workspace, fixture, package, features, target_dir, build_dir,
                    *, target_name=None, source_path=None):
    target_name = target_name or package["name"]
    source_path = source_path or workspace / fixture / "src/main.rs"
    matches, finished = [], False
    with path.open() as records:
        for line in records:
            if not line.startswith("{"):
                continue
            event = json.loads(line)
            if event.get("reason") == "build-finished":
                finished = event.get("success") is True
            if (event.get("reason") != "compiler-artifact" or event.get("package_id") != package["id"]
                    or event.get("target", {}).get("name") != target_name):
                continue
            if (Path(event["manifest_path"]).resolve() != Path(package["manifest_path"]).resolve()
                    or event["target"].get("kind") != ["bin"]
                    or Path(event["target"]["src_path"]).resolve() != source_path.resolve()
                    or sorted(event.get("features", [])) != features):
                raise RuntimeError("HTTP artifact manifest, source, target or features differ from the request")
            profile = event.get("profile", {})
            if (profile.get("opt_level") != "3" or profile.get("debuginfo") != 1
                    or profile.get("test") is not False or profile.get("debug_assertions") is not False):
                raise RuntimeError("HTTP artifact does not use the declared debug=1 release preset")
            executable = Path(event.get("executable") or "").resolve(strict=True)
            generated = [Path(name).resolve() for name in event.get("filenames", [])]
            if (not executable.is_file() or executable not in generated
                    or not any(executable.is_relative_to(root) for root in (target_dir, build_dir))):
                raise RuntimeError("HTTP executable is outside the owned artifact directories")
            matches.append((executable, event))
    if not finished or len(matches) != 1:
        raise RuntimeError("expected exactly one HTTP executable and successful Cargo build-finished record")
    return matches[0]


def toolchain(workspace, environment):
    return {"rustc": capture(["rustc", "-Vv"], cwd=workspace, env=environment),
            "cargo": capture(["cargo", "-V"], cwd=workspace, env=environment)}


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
    try:
        selection = feature_selection(args.features)
    except ValueError as error:
        parser.error(str(error))
    environment = dict(os.environ)
    if (environment.get("CARGO_BUILD_TARGET") or environment.get("RUSTFLAGS")
            or environment.get("CARGO_ENCODED_RUSTFLAGS")
            or environment.get("CARGO_PROFILE_RELEASE_OPT_LEVEL") not in (None, "3")
            or environment.get("CARGO_PROFILE_RELEASE_DEBUG") not in (None, "1")
            or environment.get("CARGO_PROFILE_RELEASE_LTO") not in (None, "false", "off")):
        parser.error("fixed native debug=1 release preset requires no Rust flags/build-target override, opt-level=3 and no LTO")
    out.mkdir(parents=True, exist_ok=True)
    package = "apikit-bench-raw" if args.raw else "apikit-bench-managed"
    feature_args = ["--all-features"] if selection == "all" else (["--features", ",".join(selection)] if selection else [])
    common = ["--locked", "--manifest-path", str(workspace / "Cargo.toml"), "-p", package, "--no-default-features"] + feature_args
    command = ["cargo", "build", "--release", "--timings", "--bin", package] + common
    fixture = "raw" if args.raw else "apikit"
    target, build_dir = scoped_layout(workspace, package, selection, environment)
    child_environment = dict(environment)
    child_environment["CARGO_TARGET_DIR"] = str(target)
    child_environment["CARGO_BUILD_BUILD_DIR"] = str(build_dir)
    command += ["--target-dir", str(target), "--config", "build.build-dir=" + json.dumps(str(build_dir)),
                "--message-format=json-render-diagnostics"]
    # Claim output before metadata, compiler or failure writes. A simultaneous
    # invocation cannot change another owner's logs even after its initial guard.
    with (out / "build.log").open("x") as log:
        try:
            inputs = build_inputs(workspace, fixture)
            versions = toolchain(workspace, child_environment)
            child_before = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
            started = time.monotonic()
            artifacts = out / "cargo-artifacts.jsonl"
            with artifacts.open("x") as artifact_log:
                subprocess.run(command, cwd=workspace, env=child_environment, check=True,
                               stdout=artifact_log, stderr=log)
            duration = time.monotonic() - started
            if build_inputs(workspace, fixture) != inputs:
                raise RuntimeError("build inputs changed during build; binary provenance is invalid")
            child_after = resource.getrusage(resource.RUSAGE_CHILDREN) if resource else None
            selected = selected_package(workspace, fixture, package, child_environment, out)
            actual_features = resolved_features(selected, selection)
            executable, artifact = select_artifact(artifacts, workspace, fixture, selected,
                                                   actual_features, target, build_dir)
            executable_hash = hashlib.sha256(executable.read_bytes()).hexdigest()
            for timing in (target / "cargo-timings/cargo-timing.html", build_dir / "cargo-timings/cargo-timing.html"):
                if timing.exists():
                    shutil.copy2(timing, out / "cargo-timing.html")
                    break
            binary = out / "server"
            shutil.copy2(executable, binary)
            if (hashlib.sha256(binary.read_bytes()).hexdigest() != executable_hash
                    or hashlib.sha256(executable.read_bytes()).hexdigest() != executable_hash):
                raise RuntimeError("identified HTTP executable changed while preserving it")
            stripped = out / "server.stripped"
            shutil.copy2(binary, stripped)
            subprocess.run(["strip", "--strip-all", str(stripped)], check=True, stdout=log, stderr=log)
            tree = capture(["cargo", "tree"] + common + ["--edges", "normal,build", "--prefix", "none", "--format", "{p}"],
                           cwd=workspace, env=child_environment)
            (out / "dependencies.txt").write_text(tree + "\n")
            unique = sorted(set(line.removesuffix(" (*)") for line in tree.splitlines() if line))
            features = capture(["cargo", "tree"] + common + ["--edges", "features"], cwd=workspace, env=child_environment)
            (out / "features.txt").write_text(features + "\n")
            shutil.copy2(workspace / "Cargo.lock", out / "Cargo.lock")
            if build_inputs(workspace, fixture) != inputs or toolchain(workspace, child_environment) != versions:
                raise RuntimeError("build inputs or toolchain changed while preserving HTTP artifacts")
            metadata = {
                "schema_version": 2, "package": package, "features": args.features or "none",
                "revision": capture(["git", "rev-parse", "HEAD"], cwd=workspace),
                **inputs,
                "measurement_contract": FIXTURE_CONTRACT,
                **versions,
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
                "command": command, "resolved_fixture_features": actual_features, "cargo_artifact": artifact,
                "builder_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                "cargo_artifacts_sha256": hashlib.sha256(artifacts.read_bytes()).hexdigest(),
                "artifact_directories": {"target": str(target), "build": str(build_dir),
                    "scope": "absolute source workspace, fixture package and requested feature selection; no cross-checkout or cross-feature intermediate reuse"},
            }
            temporary = out / "build.json.tmp"
            temporary.write_text(json.dumps(metadata, indent=2, allow_nan=False) + "\n")
            temporary.replace(out / "build.json")
        except BaseException as error:
            (out / "failure.json").write_text(json.dumps({"build_complete": False, "command": command,
                "error": f"{type(error).__name__}: {error}"}, indent=2) + "\n")
            raise
    print(json.dumps(metadata, indent=2))


if __name__ == "__main__":
    main()
