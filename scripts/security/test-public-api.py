#!/usr/bin/env python3
"""Fail-closed parser controls using the recorded native comparison, not a substitute for it."""
import copy
from contextlib import redirect_stdout
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("public_api_gate", Path(__file__).with_name("check-public-api.py"))
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


class NativeDispositionControls(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = M.read_json(M.MANIFEST)
        cls.record = cls.manifest["observed_evidence"]
        cls.raw_path = M.ROOT / cls.record["raw_path"]
        cls.receipt_path = M.ROOT / cls.record["receipt_path"]
        cls.raw = cls.raw_path.read_bytes()
        cls.baseline = cls.manifest["baseline"]

    def evaluate(self, raw=None, code=100, baseline=None, manifest=None):
        return M.disposition(self.raw if raw is None else raw, code, baseline or self.baseline,
                             self.record["source_root"], manifest or self.manifest)

    def test_exact_observed_native_100_and_all_three_crates_are_dispositioned(self):
        self.assertEqual(M.checksum(self.raw_path), self.record["raw_sha256"])
        self.assertEqual(M.checksum(self.receipt_path), self.record["receipt_sha256"])
        result = self.evaluate()
        self.assertEqual(result["status"], "accepted_intentional_unpublished_change")
        self.assertTrue(result["disposition_applied"])
        self.assertEqual(result["crates"]["apikit"]["counts"]["fail"], 2)
        self.assertFalse(result["crates"]["apikit-cli"]["failures"])
        self.assertFalse(result["crates"]["apikit-core"]["failures"])

    def test_other_exits_and_success_exit_with_native_findings_are_rejected(self):
        for code in (0, 1, 2, 101, -9, None, False, "100"):
            with self.subTest(code=code), self.assertRaises(ValueError):
                self.evaluate(code=code)

    def test_unknown_item_lint_source_and_multiplicity_are_rejected(self):
        changed = [
            self.raw.replace(b"Contract.redirect", b"Contract.unreviewed"),
            self.raw.replace(b"enum_variant_added", b"enum_removed"),
            self.raw.replace(b"src/contract.rs", b"src/unreviewed.rs"),
        ]
        line = next(line for line in self.raw.splitlines(keepends=True) if b"field Contract.redirect in " in line)
        changed += [self.raw.replace(line, b"", 1), self.raw.replace(line, line + line, 1)]
        for raw in changed:
            with self.subTest(sha=M.hashlib.sha256(raw).hexdigest()), self.assertRaises(ValueError):
                self.evaluate(raw)

    def test_truncated_empty_malformed_missing_verdict_and_tool_error_fail(self):
        text = self.raw.decode()
        variants = [b"", self.raw[:-1], self.raw[:len(self.raw) // 2], self.raw + b"unexpected trailer\n",
                    self.raw + b"error: native tool failed\n", self.raw + b"warning: native coverage incomplete\n",
                    self.raw.replace(b"235 checks: 233 pass, 2 fail, 0 warn, 44 skip", b"235 checks: 234 pass, 2 fail, 0 warn, 44 skip"),
                    text.replace("     Summary no semver update required\n", "", 1).encode(),
                    re.sub(rb"    Finished \[[^\n]+\] apikit-core\n", b"", self.raw),
                    self.raw.replace(b"(assume patch change)", b"(assume major change)")]
        for raw in variants:
            with self.subTest(length=len(raw)), self.assertRaises(ValueError):
                self.evaluate(raw)

    def test_wrong_actual_base_fails_even_without_optional_clone_progress(self):
        raw = re.sub(rb"^\s*Cloning [a-f0-9]{40}\n", b"", self.raw)
        with self.assertRaisesRegex(ValueError, "actual base"):
            self.evaluate(raw, baseline="f" * 40)

    def test_manifest_versions_counts_and_unreviewed_crate_findings_fail(self):
        for key, value in (("tool", "cargo-semver-checks 0.53.0"), ("compiler", "1.95.0"), ("schema", "unknown")):
            manifest = copy.deepcopy(self.manifest)
            manifest[key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.evaluate(manifest=manifest)
        manifest = copy.deepcopy(self.manifest)
        manifest["crates"]["apikit"]["versions"]["current"] = "0.3.1"
        with self.assertRaises(ValueError):
            self.evaluate(manifest=manifest)
        manifest = copy.deepcopy(self.manifest)
        manifest["crates"]["apikit-cli"]["counts"]["pass"] -= 1
        with self.assertRaises(ValueError):
            self.evaluate(manifest=manifest)

    def test_native_clean_control_needs_no_disposition_but_still_needs_complete_native_zero(self):
        # Synthetic clean control for the native-success branch, never native evidence.
        text = re.sub(r"--- failure constructible_struct_adds_field:.*?Summary semver requires new major version: 2 major and 0 minor checks failed",
                      "Summary no semver update required", self.raw.decode(), count=1, flags=re.DOTALL)
        text = text.replace("235 checks: 233 pass, 2 fail, 0 warn, 44 skip", "235 checks: 235 pass, 44 skip")
        result = self.evaluate(text.encode(), code=0)
        self.assertEqual(result["status"], "native_compatible")
        self.assertFalse(result["disposition_applied"])
        with self.assertRaises(ValueError):
            self.evaluate(text.encode(), code=100)

    def test_recorded_mode_requires_actual_hash_pair_and_is_forbidden_in_ci(self):
        with patch.dict(os.environ, {}, clear=True):
            raw, receipt, _ = M.verify_recorded(self.raw_path, self.receipt_path, self.baseline, self.manifest)
            self.assertEqual(raw, self.raw)
            self.assertEqual(receipt["status"], 100)
        for variable in ("CI", "GITHUB_ACTIONS"):
            with patch.dict(os.environ, {variable: "true"}), self.assertRaisesRegex(ValueError, "forbidden in CI"):
                M.verify_recorded(self.raw_path, self.receipt_path, self.baseline, self.manifest)
        with tempfile.TemporaryDirectory() as temporary, patch.dict(os.environ, {}, clear=True):
            path = Path(temporary) / "changed.log"
            path.write_bytes(self.raw + b"\n")
            with self.assertRaisesRegex(ValueError, "exact recorded"):
                M.verify_recorded(path, self.receipt_path, self.baseline, self.manifest)

    def test_native_command_preserves_actual_base_patch_all_features_and_all_crates(self):
        command = M.native_command(self.baseline)
        self.assertEqual(command, ["cargo", "semver-checks", "--baseline-rev", self.baseline, "--all-features",
                                  "--release-type", "patch", "-p", "apikit-core", "-p", "apikit", "-p", "apikit-cli", "--color", "never"])

    def test_native_mode_retains_current_git_provenance_with_the_original_native_exit(self):
        # Subprocess control only. This never supplies replacement native evidence.
        head = "a" * 40
        answers = [head.encode(), b" M fixture.rs\n", M.TOOL_VERSION.encode(), b"rustc 1.100.1 (fixture compiler metadata)"]
        def native(command, output):
            output.write_bytes(self.raw.replace(self.record["source_root"].encode(), str(M.ROOT).encode()))
            return {"command": command, "status": 100, "failure": None, "duration_seconds": 0.0}
        fixture = Path(__file__).with_name("fixtures") / "unpublished-0.3.0" / "Cargo.toml"
        read_text = Path.read_text
        manifest_reads = []
        def historical_manifest(path, *args, **kwargs):
            if path == M.ROOT / "Cargo.toml":
                manifest_reads.append(path)
                path = fixture
            return read_text(path, *args, **kwargs)
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "native-control"
            argv = ["check-public-api.py", "--baseline-rev", self.baseline, "--evidence-dir", str(output)]
            with patch.object(sys, "argv", argv), patch.object(M.subprocess, "run"), \
                    patch.object(Path, "read_text", historical_manifest), \
                    patch.object(M.subprocess, "check_output", side_effect=answers), \
                    patch.object(M, "execute_native", side_effect=native), redirect_stdout(io.StringIO()):
                self.assertEqual(M.main(), 0)
            self.assertEqual(manifest_reads, [M.ROOT / "Cargo.toml"])
            for file in ("native-receipt.json", "gate.json"):
                value = M.read_json(output / file)
                self.assertEqual(value["source_head"], head)
                self.assertTrue(value["working_tree_dirty"])
            gate = M.read_json(output / "gate.json")
            self.assertEqual(gate["native_exit_code"], 100)
            self.assertTrue(gate["native_rerun"])

    @unittest.skipUnless(os.name == "posix", "native wrapper is a POSIX CI operation")
    def test_process_failure_and_timeout_retain_raw_outputs_and_never_become_verdicts(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            result = M.execute_native([sys.executable, "-c", "print('native tool error'); raise SystemExit(1)"], root / "error.log", 5)
            self.assertEqual(result["status"], 1)
            self.assertEqual((root / "error.log").read_text(), "native tool error\n")
            result = M.execute_native([sys.executable, "-c", "import time; print('started', flush=True); time.sleep(60)"], root / "timeout.log", 0.2)
            self.assertEqual(result["failure"], "ValueError")
            self.assertNotEqual(result["status"], 0)
            self.assertIn("started", (root / "timeout.log").read_text())


if __name__ == "__main__":
    unittest.main()
