#!/usr/bin/env python3
"""Combined parser/process failure controls; synthetic controls are not native acceptance."""
import copy
from contextlib import redirect_stdout
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("integrated_public_api", Path(__file__).with_name("check-integrated-api.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)
HISTORICAL_ROOT = "/workspace/scratch/32ffbd4ecf61/ApiKit"


def synthetic_stdout(findings, source_root=HISTORICAL_ROOT):
    """Format only parser controls; no process or current-source proof is implied."""
    output = []
    for crate in gate.E1.CRATES:
        items = [item for item in findings if item["path"][0] == crate.replace("-", "_")]
        for lint in sorted({item["lint"] for item in items}):
            output.append(f"--- failure {lint}: synthetic combined parser control ---\n\nDescription:\n"
                          "Synthetic output is never a native comparison receipt.\n"
                          "ref: https://example.invalid/parser-control\n"
                          f"impl: https://github.com/obi1kenobi/cargo-semver-checks/tree/v0.52.0/src/lints/{lint}.ron\n\nFailed in:\n")
            item_key, member_key = gate.E2.LINT_KINDS[lint]
            label, separator = ("field", ".") if lint == "constructible_struct_adds_field" else ("variant", ":")
            for finding in items:
                if finding["lint"] != lint:
                    continue
                source = source_root + "/" + finding["source"]
                detail = {"path": finding["path"], item_key: finding["item"], member_key: finding["member"],
                          "span_filename": source, "span_begin_line": 10, "span_end_line": 10}
                output.append(f"  {label} {finding['item']}{separator}{finding['member']} in {source}:10\n"
                              "\tlint rule output values:\n" + json.dumps(detail, indent=4) + "\n")
    return "".join(output).encode()


class IntegratedDisposition(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest = gate.E1.read_json(gate.MANIFEST)
        cls.base = cls.manifest["baseline"]
        evidence = gate.ROOT / "docs/verification/e2/api-disposition"
        cls.recorded_stdout = (evidence / "native.stdout.log").read_bytes()
        cls.recorded_stderr = (evidence / "native.stderr.log").read_bytes()
        receipt = gate.E1.read_json(evidence / "disposition.json")
        for filename in ("native.stdout.log", "native.stderr.log"):
            assert gate.E1.checksum(evidence / filename) == receipt["evidence_sha256"][filename]
        # The E1 additions introduce the second failing apikit rule. This is a
        # synthetic fixture based on a real earlier formatter, never a run log.
        cls.stderr = re.sub(rb"PASS(\s+\[[^\]]+\]\s+major\s+enum_variant_added)", rb"FAIL\1", cls.recorded_stderr, count=1)
        cls.stderr = cls.stderr.replace(b"235 checks: 234 pass, 1 fail, 0 warn, 44 skip", b"235 checks: 233 pass, 2 fail, 0 warn, 44 skip", 1)
        cls.stderr = cls.stderr.replace(b"new major version: 1 major and 0 minor", b"new major version: 2 major and 0 minor", 1)
        cls.stdout = synthetic_stdout(cls.manifest["findings"])

    def evaluate(self, **changes):
        values = {"stdout_raw": self.stdout, "stderr_raw": self.stderr, "native_exit": 100,
                  "baseline": self.base, "source_root": HISTORICAL_ROOT, "manifest": self.manifest}
        values.update(changes)
        return gate.evaluate(**values)

    def test_exact_combined_control_keeps_native_incompatibility_and_both_scopes(self):
        result = self.evaluate()
        self.assertEqual(result["status"], "accepted_intentional_unpublished_change")
        self.assertFalse(result["native_semver_compatible"])
        self.assertEqual(result["native_exit_code"], 100)
        self.assertEqual(len(result["findings"]), 35)
        self.assertEqual(result["crates"]["apikit"]["counts"]["fail"], 2)
        self.assertEqual(result["crates"]["apikit-cli"]["counts"]["fail"], 2)
        self.assertEqual(result["crates"]["apikit-core"]["counts"]["fail"], 0)

    def test_real_historical_verbose_output_preserves_full_source_verdict_but_cannot_certify_integration(self):
        stdout = gate.checked_text(self.recorded_stdout)
        stderr = gate.checked_text(self.recorded_stderr)
        findings, groups = gate.detailed_findings(stdout, HISTORICAL_ROOT)
        parsed = gate.E1.parse_native(gate.project_verdict(stderr, groups), self.base, HISTORICAL_ROOT)
        self.assertEqual(len(findings), 19)
        self.assertEqual(parsed["apikit"]["counts"]["fail"], 1)
        with self.assertRaises(ValueError):
            self.evaluate(stdout_raw=self.recorded_stdout, stderr_raw=self.recorded_stderr)

    def test_actual_cold_build_progress_does_not_hide_native_checking_or_unexpected_output(self):
        fixture = gate.E1.read_json(Path(__file__).with_name("fixtures") / "native-cargo-progress-77d7adf.json")
        self.assertEqual(fixture["source_head"], "77d7adffae4bce2a1b8dccda66ac0982c54301b4")
        self.assertEqual(fixture["native_stderr_sha256"], "c0dd1279dbb2b8570cdd6f377b5f160b6d99a1c0a11dafacc5f426b7974c1c0a")
        progress = "".join(item["text"] for item in fixture["lines"]).encode()
        before = b"    Building apikit v0.3.0 (current)\n"
        result = self.evaluate(stderr_raw=self.stderr.replace(before, before + progress, 1))
        self.assertEqual(len(result["findings"]), 35)
        self.assertEqual(len(result["checks_per_crate"]), 3)
        for extra in (
            b"    Checking apikit v0.3.0 -> v0.3.0 (assume major change)\n",
            b"    Checking malformed progress\n",
            b"    Checking cfg-if v1.0.5 unexpected suffix\n",
        ):
            with self.subTest(extra=extra), self.assertRaises(ValueError):
                self.evaluate(stderr_raw=self.stderr.replace(before, before + extra, 1))
        inside = b"    Starting 235 checks, 44 unnecessary on "
        with self.assertRaises(ValueError):
            self.evaluate(stderr_raw=self.stderr.replace(inside, progress + inside, 1))
        with self.assertRaises(ValueError):
            self.evaluate(stderr_raw=self.stderr + progress)

    def test_missing_or_extra_e1_e2_findings_and_aliases_fail(self):
        for member in ("csrf_header", "Cookie", "byte_body", "WebSocketBinary"):
            selected = [finding for finding in self.manifest["findings"] if finding["member"] != member]
            with self.subTest(member=member), self.assertRaises(ValueError):
                self.evaluate(stdout_raw=synthetic_stdout(selected))
        for change in ("unreviewed_member", "unreviewed_alias", "duplicate"):
            findings = copy.deepcopy(self.manifest["findings"])
            extra = copy.deepcopy(findings[0])
            if change == "unreviewed_member":
                extra["member"] = "unknown"
            elif change == "unreviewed_alias":
                extra["path"].insert(1, "unknown")
            findings.append(extra)
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.evaluate(stdout_raw=synthetic_stdout(findings))

    def test_source_path_multiplicity_span_and_row_identity_are_independent_checks(self):
        findings = copy.deepcopy(self.manifest["findings"])
        findings[0]["source"] = "crates/apikit/src/unreviewed.rs"
        with self.assertRaises(ValueError):
            self.evaluate(stdout_raw=synthetic_stdout(findings))
        for raw in (
            self.stdout.replace(b'"span_begin_line": 10', b'"span_begin_line": 11', 1),
            self.stdout.replace(b'"span_end_line": 10', b'"span_end_line": 9', 1),
            self.stdout.replace(b"field ConnectionContract.capacity in", b"field ConnectionContract.unknown in", 1),
            self.stdout.replace(HISTORICAL_ROOT.encode(), b"/outside/source", 2),
            self.stdout.replace(b"crates/apikit/src/app.rs", b"../outside/app.rs", 2),
            self.stdout.replace(b'"span_begin_line": 10,', b'"span_begin_line": 10, "span_begin_line": 10,', 1),
        ):
            with self.subTest(length=len(raw)), self.assertRaises(ValueError):
                self.evaluate(stdout_raw=raw)

    def test_unexpected_truncated_or_warning_output_never_projects_into_success(self):
        for changes in (
            {"stdout_raw": self.stdout[:-1]}, {"stderr_raw": self.stderr[:-1]},
            {"stdout_raw": self.stdout + b"unexpected trailer\n"},
            {"stderr_raw": self.stderr + b"unexpected trailer\n"},
            {"stderr_raw": self.stderr + b"    Compiling hidden v0.1.0\n"},
            {"stderr_raw": self.stderr + b"error: native tool failed\n"},
            {"stderr_raw": self.stderr + b"warning: incomplete checks\n"},
            {"stdout_raw": self.stdout.replace(b"--- failure", b"--- warning", 1)},
            {"stdout_raw": self.stdout + b"\x1b[0m\n"},
            {"stderr_raw": self.stderr.replace(b"(assume patch change)", b"(assume major change)")},
        ):
            with self.subTest(changes=list(changes)), self.assertRaises(ValueError):
                self.evaluate(**changes)

    def test_actual_base_and_native_exit_must_agree_with_complete_findings(self):
        for code in (None, False, "100", 0, 1, 101, -9, 124):
            with self.subTest(code=code), self.assertRaises(ValueError):
                self.evaluate(native_exit=code)
        with self.assertRaises(ValueError):
            self.evaluate(baseline="f" * 40)
        with self.assertRaises(ValueError):
            self.evaluate(stderr_raw=self.stderr.replace(self.base.encode(), b"f" * 40))

    def test_every_crate_version_and_summary_remains_required(self):
        for raw in (
            re.sub(rb"^\s*Finished \[[^\n]+\] apikit-core\n", b"", self.stderr, flags=re.MULTILINE),
            self.stderr.replace(b"v0.3.0", b"v0.3.1"),
            self.stderr.replace(b"Summary no semver update required\n", b""),
            self.stderr.replace(b"new major version: 2 major", b"new major version: 1 major", 1),
            self.stderr.replace(b"235 checks: 233 pass, 2 fail", b"235 checks: 234 pass, 2 fail", 1),
        ):
            with self.subTest(length=len(raw)), self.assertRaises(ValueError):
                self.evaluate(stderr_raw=raw)

    def test_selected_rule_hash_counts_and_warnings_are_preserved(self):
        for raw in (
            self.stderr.replace(b"auto_trait_impl_removed", b"unreviewed_replacement", 1),
            self.stderr.replace(b"44 unnecessary", b"45 unnecessary", 1),
            self.stderr.replace(b"44 skip", b"45 skip", 1),
            self.stderr.replace(b"PASS", b"WARN", 1),
        ):
            with self.subTest(length=len(raw)), self.assertRaises(ValueError):
                self.evaluate(stderr_raw=raw)

    def test_manifest_cannot_widen_scope_change_versions_or_discard_original_hashes(self):
        changes = [("tool", "cargo-semver-checks 0.53.0"), ("compiler", "1.95.0"),
                   ("findings", []), ("source_manifests", []), ("schema", "unknown")]
        for key, value in changes:
            manifest = copy.deepcopy(self.manifest); manifest[key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                self.evaluate(manifest=manifest)
        manifest = copy.deepcopy(self.manifest)
        manifest["source_manifests"][0]["sha256"] = "0" * 64
        with self.assertRaises(ValueError):
            self.evaluate(manifest=manifest)
        manifest = copy.deepcopy(self.manifest)
        manifest["crates"]["apikit"]["counts"]["pass"] += 1
        with self.assertRaises(ValueError):
            self.evaluate(manifest=manifest)

    def test_complete_native_zero_on_a_new_base_needs_no_disposition_but_exact_rule_coverage(self):
        new_base = "a" * 40
        stderr = self.stderr.replace(self.base.encode(), new_base.encode()).replace(b"FAIL", b"PASS")
        stderr = stderr.replace(b"235 checks: 233 pass, 2 fail, 0 warn, 44 skip", b"235 checks: 235 pass, 44 skip")
        stderr = stderr.replace(b"Summary semver requires new major version: 2 major and 0 minor checks failed", b"Summary no semver update required")
        result = self.evaluate(stdout_raw=b"", stderr_raw=stderr, native_exit=0, baseline=new_base)
        self.assertEqual(result["status"], "native_compatible")
        self.assertFalse(result["disposition_applied"])
        self.assertTrue(result["native_semver_compatible"])

    def test_command_runs_native_patch_all_features_all_crates_once(self):
        self.assertEqual(gate.native_command(self.base), ["cargo", "semver-checks", "--baseline-rev", self.base,
                         "--all-features", "--release-type", "patch", "--color", "never", "-vv",
                         "-p", "apikit-core", "-p", "apikit", "-p", "apikit-cli"])

    def test_current_entry_point_retains_raw_exit_source_and_hashes_without_recorded_shortcuts(self):
        source = {"source_head": "c" * 40, "source_tree": "d" * 40, "working_tree_dirty": False,
                  "source_status_sha256": "e" * 64, "source_diff_sha256": "f" * 64}
        def capture(*command):
            if command[:3] == ("git", "rev-parse", "--verify"):
                return self.base
            if command[:2] == ("git", "show"):
                return "[package]\nname='fixture'\n"
            if command == ("cargo", "semver-checks", "--version"):
                return gate.TOOL_VERSION
            if command == ("rustc", "--version"):
                return "rustc 1.100.1 (synthetic version receipt)"
            raise AssertionError(command)
        def native(command, stdout, stderr):
            stdout.write_bytes(synthetic_stdout(self.manifest["findings"], str(gate.ROOT)))
            stderr.write_bytes(self.stderr)
            return {"command": command, "status": 100, "failure": None, "duration_seconds": 0.0}
        fixture = Path(__file__).with_name("fixtures") / "unpublished-0.3.0" / "Cargo.toml"
        read_text = Path.read_text
        manifest_reads = []
        def historical_manifest(path, *args, **kwargs):
            if path == gate.ROOT / "Cargo.toml":
                manifest_reads.append(path)
                path = fixture
            return read_text(path, *args, **kwargs)
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "synthetic-process-control"
            argv = ["check-integrated-api.py", "--baseline-rev", self.base, "--evidence-dir", str(output)]
            with patch.object(sys, "argv", argv), patch.object(gate, "capture", side_effect=capture), \
                    patch.object(Path, "read_text", historical_manifest), \
                    patch.object(gate, "source_receipt", return_value=source), \
                    patch.object(gate, "execute_native", side_effect=native) as run, redirect_stdout(io.StringIO()):
                self.assertEqual(gate.main(), 0)
                run.assert_called_once()
                self.assertEqual(gate.main(), 1)  # Never overwrite the original evidence.
                run.assert_called_once()
            self.assertEqual(manifest_reads, [gate.ROOT / "Cargo.toml"] * 4)
            result = gate.E1.read_json(output / "gate.json")
            self.assertEqual(result["native_exit_code"], 100)
            self.assertTrue(result["native_rerun"])
            self.assertEqual(result["source_head"], source["source_head"])
            for name, digest in result["evidence_sha256"].items():
                self.assertEqual(gate.E1.checksum(output / name), digest)

    def test_release_rename_rejects_wrong_base_mapping_source_and_native_failure(self):
        release = gate.load_parser("release_rename_test", "release_rename_gate.py")
        patch_bytes = Path(__file__).with_name("release-rename.patch").read_bytes()
        release.validate_patch(patch_bytes, release.BASE, release.MAPPING)
        with self.assertRaises(ValueError):
            release.validate_patch(patch_bytes, "a" * 40, release.MAPPING)
        with self.assertRaises(ValueError):
            release.validate_patch(patch_bytes, release.BASE, dict(release.MAPPING, extra=("x", "x", "x")))
        with self.assertRaises(ValueError):
            release.validate_patch(patch_bytes + b"diff --git a/src/lib.rs b/src/lib.rs\n", release.BASE, release.MAPPING)
        with self.assertRaises(ValueError):
            release.evaluate(gate, b"", b"", 100, release.BASE, self.manifest, True)
        self.assertIn("--baseline-root", release.command(release.BASE, "/tmp/reviewed-base"))
        self.assertIn("--baseline-rev", release.command("a" * 40))

    @unittest.skipUnless(os.name == "posix", "native wrapper is a POSIX CI operation")
    def test_native_error_timeout_and_output_overflow_retain_both_streams(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            result = gate.execute_native([sys.executable, "-c", "import sys; print('out'); print('err', file=sys.stderr); raise SystemExit(1)"],
                                         root / "error.out", root / "error.err", 5)
            self.assertEqual(result["status"], 1)
            self.assertEqual((root / "error.out").read_text(), "out\n")
            self.assertEqual((root / "error.err").read_text(), "err\n")
            result = gate.execute_native([sys.executable, "-c", "import time; print('started', flush=True); time.sleep(60)"],
                                         root / "timeout.out", root / "timeout.err", 0.2)
            self.assertEqual(result["failure"], "ValueError")
            self.assertNotEqual(result["status"], 0)
            self.assertIn("started", (root / "timeout.out").read_text())
            with patch.object(gate, "MAX_OUTPUT", 32):
                result = gate.execute_native([sys.executable, "-c", "print('x' * 64)"], root / "overflow.out", root / "overflow.err", 5)
            self.assertEqual(result["failure"], "ValueError")


if __name__ == "__main__":
    unittest.main()
