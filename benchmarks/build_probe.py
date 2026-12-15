#!/usr/bin/env python3
"""Build one locked release module/gRPC probe with retained source identity.

--workspace is the repository root, unlike build.py's benchmark-workspace input.
Use a new or empty output directory. Target and intermediate build directories
are scoped to this repository and probe kind. This does not run a probe or produce a cold
build measurement. Features and the debug=1 release preset are fixed by kind.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time
import tomllib

import build
from product_targets import BUILD_ENVIRONMENT_KEYS

MODULE_FEATURES = "jobs,events,plugins,object-storage,webhooks,outbox-postgres"
PROFILE = "release; opt-level=3; debug=1; no LTO or target-cpu override"


def digest_paths(source, paths, *, module_features=None):
    """The original evidence helper's exact path/NUL/bytes/NUL contract."""
    value = hashlib.sha256()
    for path in sorted(paths):
        data = path.read_bytes()
        if module_features is not None and path == source / "benchmarks/apikit/Cargo.toml":
            data = selected_manifest(data, module_features)
        value.update(str(path.relative_to(source)).encode() + b"\0" + data + b"\0")
    return value.hexdigest()


def selected_manifest(data, selected):
    """Ignore only unselected, one-to-one forwarding lines. Keep all other bytes."""
    manifest = tomllib.loads(data.decode())
    features = manifest["features"]
    for name, values in list(features.items()):
        if name not in selected and values == [f"apikit/{name}"]:
            line = f'{name} = ["apikit/{name}"]'.encode()
            if data.splitlines().count(line) == 1:
                data = b"".join(row for row in data.splitlines(True) if row.rstrip(b"\r\n") != line)
                del features[name]
    if tomllib.loads(data.decode()) != manifest:
        raise ValueError("forwarding comparison changed other manifest inputs")
    return data


def probe_paths(source, kind):
    if kind == "module":
        return list((source / "benchmarks/apikit/src").rglob("*.rs")) + [
            source / "benchmarks/common.rs", source / "benchmarks/apikit/Cargo.toml"]
    if kind == "grpc":
        paths = [source / "examples/quickstart/examples/runtime_cost_grpc.rs",
                 source / "examples/quickstart/Cargo.toml"]
        paths += list((source / "examples/quickstart/src").rglob("*.rs"))
        paths += list((source / "examples/quickstart/proto").rglob("*"))
        paths += [source / "examples/quickstart/build.rs"]
        return [path for path in paths if path.is_file()]
    raise ValueError("probe kind must be module or grpc")


def validate_workspace(source, kind):
    required = ["Cargo.toml", "Cargo.lock", "crates/apikit/Cargo.toml"]
    if kind == "module":
        required += ["benchmarks/Cargo.toml", "benchmarks/Cargo.lock", "benchmarks/common.rs",
                     "benchmarks/apikit/Cargo.toml", "benchmarks/apikit/src/bin/runtime_cost_probe.rs"]
    elif kind == "grpc":
        required += ["examples/quickstart/Cargo.toml", "examples/quickstart/build.rs",
                     "examples/quickstart/examples/runtime_cost_grpc.rs"]
    else:
        raise ValueError("probe kind must be module or grpc")
    missing = [name for name in required if not (source / name).is_file()]
    if missing:
        raise ValueError("--workspace must be a complete repository root; missing " + ", ".join(missing))
    if kind == "module":
        build.validate_forwarded_features(source / "benchmarks")


def effective_environment():
    environment = dict(os.environ)
    environment["CARGO_PROFILE_RELEASE_DEBUG"] = "1"
    return environment


def snapshot(source, kind):
    lock = source / ("benchmarks/Cargo.lock" if kind == "module" else "Cargo.lock")
    # Keep these guards separate from probe_source_sha256 so the original
    # probe hash stays byte-for-byte comparable with the existing evidence.
    guarded = ["Cargo.toml", "rust-toolchain.toml", "rust-toolchain", ".cargo/config", ".cargo/config.toml"]
    guarded += ["benchmarks/Cargo.toml"] if kind == "module" else []
    return {
        **build.product_provenance(source / "benchmarks"),
        "probe_source_sha256": digest_paths(source, probe_paths(source, kind)),
        "selected_module_sha256": digest_paths(source, probe_paths(source, kind),
                                               module_features=MODULE_FEATURES.split(","))
        if kind == "module" else None,
        "lock_sha256": hashlib.sha256(lock.read_bytes()).hexdigest(),
        "guarded_inputs_sha256": {name: hashlib.sha256((source / name).read_bytes()).hexdigest()
                                 if (source / name).is_file() else None for name in guarded},
        "build_environment": {key: effective_environment().get(key) for key in BUILD_ENVIRONMENT_KEYS},
        "target_directory_input": os.environ.get("CARGO_TARGET_DIR"),
        "intermediate_directory_input": os.environ.get("CARGO_BUILD_BUILD_DIR"),
        "build_target_input": os.environ.get("CARGO_BUILD_TARGET"),
    }


def build_spec(source, kind, environment):
    target = Path(environment.get("CARGO_TARGET_DIR", source / ("benchmarks/target" if kind == "module" else "target")))
    if not target.is_absolute():
        target = source / target
    if kind == "module":
        command = ["cargo", "build", "--locked", "--release", "--manifest-path",
                   str(source / "benchmarks/Cargo.toml"), "-p", "apikit-bench-managed",
                   "--bin", "runtime_cost_probe", "--no-default-features", "--features", MODULE_FEATURES]
        return command, target / "release/runtime_cost_probe", source / "benchmarks/Cargo.lock", MODULE_FEATURES
    command = ["cargo", "build", "--locked", "--release", "--manifest-path", str(source / "Cargo.toml"), "-p", "quickstart",
               "--example", "runtime_cost_grpc", "--features", "grpc"]
    return command, target / "release/examples/runtime_cost_grpc", source / "Cargo.lock", "grpc"


def scoped_layout(source, kind, environment):
    root = Path(environment.get("CARGO_TARGET_DIR", source / "target"))
    if not root.is_absolute():
        root = source / root
    # Cargo 1.100 can reuse workspace-relative units across checkouts in a
    # shared build-dir. JSON package IDs alone do not validate cached bytes.
    identity = hashlib.sha256(str(source.resolve()).encode()).hexdigest()[:20]
    scope = root.resolve() / "apikit-probes" / f"{identity}-{kind}"
    return scope / "target", scope / "build"


def selected_package(source, kind, environment, out):
    workspace = source / ("benchmarks" if kind == "module" else "")
    manifest = workspace / "Cargo.toml"
    package_manifest = source / ("benchmarks/apikit/Cargo.toml" if kind == "module"
                                 else "examples/quickstart/Cargo.toml")
    name = "apikit-bench-managed" if kind == "module" else "quickstart"
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--no-deps",
               "--manifest-path", str(manifest)]
    metadata = json.loads(build.capture(command, cwd=source, env=environment))
    (out / "cargo-metadata.json").write_text(json.dumps(metadata, indent=2) + "\n")
    if Path(metadata["workspace_root"]).resolve() != workspace:
        raise RuntimeError("Cargo resolved an unexpected workspace")
    packages = [item for item in metadata["packages"] if item["name"] == name
                and Path(item["manifest_path"]).resolve() == package_manifest]
    if len(packages) != 1:
        raise RuntimeError("Cargo package identity is missing or ambiguous")
    return packages[0]


def select_artifact(path, source, kind, package, features, target_dir, build_dir):
    target_name = "runtime_cost_probe" if kind == "module" else "runtime_cost_grpc"
    target_kind = "bin" if kind == "module" else "example"
    source_file = source / ("benchmarks/apikit/src/bin/runtime_cost_probe.rs" if kind == "module"
                            else "examples/quickstart/examples/runtime_cost_grpc.rs")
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
                    or event["target"].get("kind") != [target_kind]
                    or Path(event["target"]["src_path"]).resolve() != source_file
                    or sorted(event.get("features", [])) != sorted(features.split(","))):
                raise RuntimeError("Cargo artifact target, manifest, source or features differ from the requested probe")
            profile = event.get("profile", {})
            if (profile.get("opt_level") != "3" or profile.get("debuginfo") != 1
                    or profile.get("test") is not False or profile.get("debug_assertions") is not False):
                raise RuntimeError("Cargo artifact does not use the declared debug=1 release preset")
            executable = Path(event.get("executable") or "").resolve(strict=True)
            generated = [Path(name).resolve() for name in event.get("filenames", [])]
            if (not executable.is_file() or executable not in generated
                    or not any(executable.is_relative_to(root) for root in (target_dir, build_dir))):
                raise RuntimeError("Cargo executable is outside the owned artifact directories")
            matches.append((executable, event))
    if not finished or len(matches) != 1:
        raise RuntimeError("expected exactly one identified executable and successful Cargo build-finished record")
    return matches[0]


def toolchain(source, environment):
    return {"rustc": build.capture(["rustc", "-Vv"], cwd=source, env=environment),
            "cargo": build.capture(["cargo", "-V"], cwd=source, env=environment)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", type=Path, required=True, help="repository root")
    parser.add_argument("--out", type=Path, required=True, help="new or empty artifact directory")
    parser.add_argument("--kind", choices=("module", "grpc"), required=True)
    args = parser.parse_args()
    source, out = args.workspace.resolve(), args.out.resolve()
    try:
        validate_workspace(source, args.kind)
    except ValueError as error:
        parser.error(str(error))
    environment = effective_environment()
    # The preset's metadata describes a native default-opt-level build. Refuse
    # conflicting explicit overrides rather than attaching that label to them.
    if (environment.get("CARGO_BUILD_TARGET") or environment.get("RUSTFLAGS")
            or environment.get("CARGO_ENCODED_RUSTFLAGS")
            or environment.get("CARGO_PROFILE_RELEASE_OPT_LEVEL") not in (None, "3")
            or environment.get("CARGO_PROFILE_RELEASE_LTO") not in (None, "false", "off")):
        parser.error("fixed native release preset requires no Rust flags/build-target override, opt-level=3 and no LTO")
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output directory must be empty; existing evidence is never overwritten")
    command, _, lock, features = build_spec(source, args.kind, environment)
    target_dir, build_dir = scoped_layout(source, args.kind, environment)
    child_environment = dict(environment)
    child_environment["CARGO_TARGET_DIR"] = str(target_dir)
    child_environment["CARGO_BUILD_BUILD_DIR"] = str(build_dir)
    command += ["--target-dir", str(target_dir), "--config", "build.build-dir=" + json.dumps(str(build_dir)),
                "--message-format=json-render-diagnostics"]
    try:
        if shutil.which("strip", path=environment.get("PATH")) is None:
            raise RuntimeError("native strip tool is required to retain the stripped binary size")
        inputs = snapshot(source, args.kind)
        validate_workspace(source, args.kind)
        versions = toolchain(source, child_environment)
        revision = build.capture(["git", "rev-parse", "HEAD"], cwd=source)
        package = selected_package(source, args.kind, child_environment, out)
        started = time.monotonic()
        artifact_log = out / "cargo-artifacts.jsonl"
        with (out / "build.log").open("w") as log, artifact_log.open("w") as artifacts:
            subprocess.run(command, cwd=source, env=child_environment, check=True,
                           stdout=artifacts, stderr=log)
        elapsed = time.monotonic() - started
        # Re-enumeration catches added/deleted Rust/proto inputs as well as
        # changed bytes; explicit manifest/lock/environment drift also fails.
        if snapshot(source, args.kind) != inputs or toolchain(source, effective_environment()) != versions:
            raise RuntimeError("probe build inputs or toolchain changed during compilation")
        executable, artifact = select_artifact(artifact_log, source, args.kind, package, features,
                                               target_dir, build_dir)
        executable_hash = hashlib.sha256(executable.read_bytes()).hexdigest()
        binary, stripped = out / "probe", out / "probe.stripped"
        shutil.copy2(executable, binary)
        if (hashlib.sha256(binary.read_bytes()).hexdigest() != executable_hash
                or hashlib.sha256(executable.read_bytes()).hexdigest() != executable_hash):
            raise RuntimeError("identified Cargo executable changed while preserving it")
        shutil.copy2(binary, stripped)
        with (out / "build.log").open("a") as log:
            subprocess.run(["strip", "--strip-all", str(stripped)], check=True,
                           stdout=log, stderr=subprocess.STDOUT)
        shutil.copy2(lock, out / "Cargo.lock")
        if snapshot(source, args.kind) != inputs:
            raise RuntimeError("probe build inputs changed while preserving artifacts")
        provenance = {key: inputs[key] for key in ("product_source_sha256", "product_source_files",
                                                   "product_worktree_dirty", "source_identity")}
        metadata = {"schema_version": 1, "kind": args.kind, **provenance,
                    "probe_source_sha256": inputs["probe_source_sha256"], "revision": revision,
                    "selected_module_sha256": inputs["selected_module_sha256"],
                    "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                    "binary_bytes": binary.stat().st_size, "stripped_binary_bytes": stripped.stat().st_size,
                    **versions, "features": features, "profile": PROFILE,
                    "build_environment": inputs["build_environment"], "lock_sha256": inputs["lock_sha256"],
                    "command": command, "build_seconds": elapsed,
                    "build_cache_caveat": "observed cached build; not controlled cold build",
                    "guarded_inputs_sha256": inputs["guarded_inputs_sha256"],
                    "builder_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
                    "cargo_artifact": artifact,
                    "artifact_directories": {"target": str(target_dir), "build": str(build_dir),
                        "scope": "separate absolute repository identity and probe kind; no cross-worktree intermediate cache"},
                    "build_environment_scope": "fixed debug=1 plus recorded compiler/profile overrides; directory isolation changes cache ownership, not optimization settings"}
        temporary = out / "build.json.tmp"
        temporary.write_text(json.dumps(metadata, indent=2, allow_nan=False) + "\n")
        temporary.replace(out / "build.json")
    except BaseException as error:
        (out / "failure.json").write_text(json.dumps({"build_complete": False, "kind": args.kind,
            "command": command, "error": f"{type(error).__name__}: {error}"}, indent=2) + "\n")
        raise
    print(json.dumps({"build_complete": True, "kind": args.kind, "metadata": str(out / "build.json"),
                      "binary_sha256": metadata["binary_sha256"],
                      "probe_source_sha256": metadata["probe_source_sha256"]}))


if __name__ == "__main__":
    main()
