"""HTTP build identity, feature/profile isolation and stale-artifact controls."""
import copy
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

import build


def package(workspace):
    return {"name": "apikit-bench-managed", "id": f"path+file://{workspace}/apikit#apikit-bench-managed@0.0.0",
            "manifest_path": str(workspace / "apikit/Cargo.toml"),
            "features": {"default": [], "cache-memory": ["apikit/cache-memory"],
                         "combined": ["cache-memory", "dep:unrelated"]}}


def artifact(workspace, executable):
    selected = package(workspace)
    return {"reason": "compiler-artifact", "package_id": selected["id"],
            "manifest_path": selected["manifest_path"],
            "target": {"name": selected["name"], "kind": ["bin"], "src_path": str(workspace / "apikit/src/main.rs")},
            "profile": {"opt_level": "3", "debuginfo": 1, "debug_assertions": False, "test": False},
            "features": [], "executable": str(executable), "filenames": [str(executable)], "fresh": False}


class HttpBuildTests(unittest.TestCase):
    def test_both_cargo_layouts_are_isolated_by_absolute_source_package_and_feature_selection(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            environment = {"CARGO_TARGET_DIR": str(root / "shared-target"),
                           "CARGO_BUILD_BUILD_DIR": str(root / "unsafe-shared-intermediates")}
            layouts = [build.scoped_layout(root / source / "benchmarks", name, features, environment)
                       for source, name, features in (("base", "apikit-bench-managed", []),
                           ("head", "apikit-bench-managed", []), ("head", "apikit-bench-raw", []),
                           ("head", "apikit-bench-managed", ["cache-memory"]),
                           ("head", "apikit-bench-managed", "all"))]
            self.assertEqual(len({path for layout in layouts for path in layout}), 10)
            self.assertTrue(all(path.is_relative_to(root / "shared-target") for layout in layouts for path in layout))
            self.assertFalse(any(path.is_relative_to(root / "unsafe-shared-intermediates") for layout in layouts for path in layout))
            self.assertEqual(build.feature_selection("cache-memory,auth-api-key,cache-memory"),
                             build.feature_selection("auth-api-key cache-memory"))

    def test_feature_aliases_and_all_features_match_the_compiler_not_just_cli_spelling(self):
        selected = package(Path("/fixture"))
        self.assertEqual(build.resolved_features(selected, []), [])
        self.assertEqual(build.resolved_features(selected, ["combined"]), ["cache-memory", "combined"])
        self.assertEqual(build.resolved_features(selected, "all"), ["cache-memory", "combined", "default"])
        with self.assertRaises(ValueError):
            build.resolved_features(selected, ["missing"])
        with self.assertRaises(ValueError):
            build.feature_selection("apikit/cache-memory")

    def test_wrong_identity_profile_features_location_completion_and_duplicate_artifacts_are_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            workspace, target, intermediate = root / "source/benchmarks", root / "target", root / "build"
            executable = target / "release/apikit-bench-managed"
            executable.parent.mkdir(parents=True)
            executable.write_bytes(b"identified executable")
            outside = root / "unrelated-executable"
            outside.write_bytes(b"wrong source artifact")
            selected, original = package(workspace), artifact(workspace, executable)
            log = root / "cargo-artifacts.jsonl"
            def choose(events):
                log.write_text("\n".join(json.dumps(row) for row in events) + "\n")
                return build.select_artifact(log, workspace, "apikit", selected, [], target, intermediate)
            finished = {"reason": "build-finished", "success": True}
            self.assertEqual(choose([original, finished])[0], executable)
            changes = [lambda row: row.update(package_id="a different checkout"),
                       lambda row: row.update(manifest_path=str(root / "other/Cargo.toml")),
                       lambda row: row["target"].update(src_path=str(root / "other/main.rs")),
                       lambda row: row["target"].update(kind=["example"]),
                       lambda row: row["target"].update(name="runtime_cost_probe"),
                       lambda row: row.update(features=["cache-memory"]),
                       lambda row: row["profile"].update(opt_level="1"),
                       lambda row: row["profile"].update(debuginfo=0),
                       lambda row: row["profile"].update(debug_assertions=True),
                       lambda row: row["profile"].update(test=True),
                       lambda row: row.update(executable=str(outside), filenames=[str(outside)]),
                       lambda row: row.update(filenames=[])]
            for change in changes:
                row = copy.deepcopy(original)
                change(row)
                with self.assertRaises(RuntimeError):
                    choose([row, finished])
            for events in ([original], [original, {"reason": "build-finished", "success": False}],
                           [original, original, finished], [finished]):
                with self.assertRaises(RuntimeError):
                    choose(events)

    def test_partial_artifact_and_failure_records_prevent_output_reuse(self):
        for name in ("cargo-artifacts.jsonl", "cargo-metadata.json", "failure.json"):
            with tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                record = root / name
                record.write_text("retained unsuccessful evidence\n")
                with self.assertRaises(FileExistsError):
                    build.require_fresh_output(root)
                self.assertEqual(record.read_text(), "retained unsuccessful evidence\n")

    def test_builder_uses_identified_artifact_scoped_environment_and_retains_copy_race_failure(self):
        for corrupt_copy in (False, True):
            with self.subTest(corrupt_copy=corrupt_copy), tempfile.TemporaryDirectory() as temporary:
                root, workspace = Path(temporary), Path(temporary) / "source/benchmarks"
                source, out = workspace.parent, root / "output"
                files = {"Cargo.toml": "[workspace]\n", "Cargo.lock": "version = 4\n",
                    "crates/apikit/Cargo.toml": "[features]\ndefault = []\n",
                    "crates/apikit/src/lib.rs": "pub fn source() {}\n",
                    "benchmarks/Cargo.toml": '[workspace]\nmembers = ["apikit"]\n',
                    "benchmarks/Cargo.lock": "version = 4\n", "benchmarks/common.rs": "// shared\n",
                    "benchmarks/apikit/Cargo.toml": "[features]\ndefault = []\n",
                    "benchmarks/apikit/src/main.rs": "fn main() {}\n"}
                for name, content in files.items():
                    path = source / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text(content)
                subprocess.run(["git", "init", "-q", str(source)], check=True)
                subprocess.run(["git", "add", "."], cwd=source, check=True)
                subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                                "commit", "-qm", "source"], cwd=source, check=True)
                inherited = root / "inherited-build-dir"
                calls = []
                native_run, native_capture, native_copy = subprocess.run, build.capture, build.shutil.copy2
                def compile_fixture(command, *args, **kwargs):
                    if command[:2] == ["cargo", "build"]:
                        calls.append((command, kwargs))
                        self.assertEqual(kwargs["cwd"], workspace)
                        self.assertNotEqual(kwargs["env"]["CARGO_BUILD_BUILD_DIR"], str(inherited))
                        target = Path(kwargs["env"]["CARGO_TARGET_DIR"])
                        executable = target / "release/apikit-bench-managed"
                        executable.parent.mkdir(parents=True)
                        executable.write_bytes(b"exact identified compiler artifact")
                        kwargs["stdout"].write(json.dumps(artifact(workspace, executable)) + "\n")
                        kwargs["stdout"].write(json.dumps({"reason": "build-finished", "success": True}) + "\n")
                        return subprocess.CompletedProcess(command, 0)
                    if command[0] == "strip":
                        return subprocess.CompletedProcess(command, 0)
                    return native_run(command, *args, **kwargs)
                def capture_fixture(command, **kwargs):
                    if command[:2] == ["cargo", "metadata"]:
                        return json.dumps({"workspace_root": str(workspace), "packages": [package(workspace)]})
                    if command[:2] == ["cargo", "tree"]:
                        return "apikit-bench-managed v0.0.0"
                    return native_capture(command, **kwargs)
                def copy_fixture(source_path, target_path, *args, **kwargs):
                    result = native_copy(source_path, target_path, *args, **kwargs)
                    if corrupt_copy and Path(target_path) == out / "server":
                        Path(source_path).write_bytes(b"another build replaced the artifact")
                    return result
                arguments = ["build.py", "--workspace", str(workspace), "--out", str(out)]
                with mock.patch("sys.argv", arguments), mock.patch.dict(os.environ,
                        {"CARGO_TARGET_DIR": str(root / "target"), "CARGO_BUILD_BUILD_DIR": str(inherited), "RUSTFLAGS": ""}), \
                        mock.patch.object(build, "toolchain", return_value={"rustc": "fixture", "cargo": "fixture"}), \
                        mock.patch.object(build, "capture", side_effect=capture_fixture), \
                        mock.patch.object(build.subprocess, "run", side_effect=compile_fixture), \
                        mock.patch.object(build.shutil, "copy2", side_effect=copy_fixture), \
                        mock.patch("builtins.print"):
                    if corrupt_copy:
                        with self.assertRaisesRegex(RuntimeError, "changed while preserving"):
                            build.main()
                    else:
                        build.main()
                self.assertEqual(len(calls), 1)
                self.assertTrue((out / "cargo-artifacts.jsonl").is_file())
                if corrupt_copy:
                    self.assertFalse((out / "build.json").exists())
                    self.assertIn("changed while preserving", (out / "failure.json").read_text())
                else:
                    metadata = json.loads((out / "build.json").read_text())
                    self.assertEqual(metadata["binary_sha256"], hashlib.sha256((out / "server").read_bytes()).hexdigest())
                    self.assertEqual(metadata["resolved_fixture_features"], [])
                    self.assertEqual(metadata["cargo_artifact"]["features"], [])
                    self.assertTrue((out / "server.stripped").is_file())


if __name__ == "__main__":
    unittest.main()
