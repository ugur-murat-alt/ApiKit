"""Fail-closed controls for the owned S3 crash/lifecycle acceptance runner."""

import copy
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


SCRIPT = Path(__file__).resolve().parents[1] / "run-object-storage-tests.py"
SPEC = importlib.util.spec_from_file_location("s3_recovery_fixture", SCRIPT)
RUNNER = importlib.util.module_from_spec(SPEC)
with mock.patch.object(sys, "dont_write_bytecode", True):
    SPEC.loader.exec_module(RUNNER)


class StorageRecoveryControls(unittest.TestCase):
    def test_forced_service_cleanup_does_not_erase_graceful_shutdown_failure(self):
        service = mock.Mock()
        service.poll.return_value = None
        service.wait.side_effect = [subprocess.TimeoutExpired("owned-service", 10), -9]
        with self.assertRaisesRegex(RuntimeError, "exceeded graceful shutdown"):
            RUNNER.stop_service(service)
        service.terminate.assert_called_once_with()
        service.kill.assert_called_once_with()
        self.assertEqual(service.wait.call_args_list, [mock.call(timeout=10), mock.call(timeout=5)])

    def test_nonzero_graceful_service_exit_is_not_success(self):
        service = mock.Mock()
        service.poll.return_value = None
        service.wait.return_value = 1
        with self.assertRaisesRegex(RuntimeError, "nonzero"):
            RUNNER.stop_service(service)
        service.kill.assert_not_called()

    def test_lifecycle_requires_the_exact_enabled_multipart_only_rule(self):
        rule = {"ID": "apikit-owned-orphan-cleanup", "Status": "Enabled", "Filter": {"Prefix": ""},
                "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 1}}
        self.assertTrue(RUNNER.lifecycle_rule_covers_orphans({"Rules": [rule]}))
        no_empty_filter = copy.deepcopy(rule)
        no_empty_filter.pop("Filter")
        self.assertTrue(RUNNER.lifecycle_rule_covers_orphans({"Rules": [no_empty_filter]}))
        for action in ({"Expiration": {"Days": 1}},
                       {"Transitions": [{"Days": 1, "StorageClass": "COLD"}]}):
            extra = {"ID": "unrelated", "Status": "Enabled", "Filter": {"Prefix": ""}, **action}
            self.assertFalse(RUNNER.lifecycle_rule_covers_orphans({"Rules": [rule, extra]}))
        for update in ({"Status": "Disabled"}, {"Filter": {"Prefix": "unrelated/"}},
                       {"Filter": {"And": {"Prefix": "", "Tags": [{"Key": "missing", "Value": "tag"}]}}},
                       {"AbortIncompleteMultipartUpload": {"DaysAfterInitiation": True}},
                       {"AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 0}},
                       {"Expiration": {"Days": 1}}, {"Transitions": [{"Days": 1, "StorageClass": "COLD"}]}):
            candidate = copy.deepcopy(rule)
            candidate.update(update)
            self.assertFalse(RUNNER.lifecycle_rule_covers_orphans({"Rules": [candidate]}))
        self.assertFalse(RUNNER.lifecycle_rule_covers_orphans({"Rules": []}))

    def test_native_cleanup_cannot_select_ambiguous_or_unrelated_key(self):
        self.assertEqual(RUNNER.checked_object_key({"key": "fixture/tenant/abandoned.bin"}, "abandoned.bin"),
                         "fixture/tenant/abandoned.bin")
        for key in (None, "../abandoned.bin", "fixture/../abandoned.bin", "/abandoned.bin",
                    "fixture//abandoned.bin", "fixture/committed.bin", "abandoned.bin"):
            with self.subTest(key=key), self.assertRaises(RuntimeError):
                RUNNER.checked_object_key({"key": key}, "abandoned.bin")

    def test_service_gate_refuses_empty_skipped_or_failed_execution(self):
        self.assertEqual(RUNNER.check_native_service_tests("test result: ok. 3 passed; 0 failed; 0 ignored;"), 3)
        for text in ("test result: ok. 0 passed; 0 failed; 0 ignored;",
                     "test result: ok. 3 passed; 0 failed; 1 ignored;",
                     "test result: FAILED. 3 passed; 1 failed; 0 ignored;"):
            with self.assertRaises(RuntimeError):
                RUNNER.check_native_service_tests(text)

    def test_missing_opt_in_optimized_python_and_reused_evidence_fail_before_tools(self):
        with tempfile.TemporaryDirectory(prefix="apikit-s3-gate-") as temporary:
            root = Path(temporary)
            preserved = root / "old"
            preserved.mkdir()
            sentinel = preserved / "evidence"
            sentinel.write_text("unchanged")
            for arguments, environment, expected in (
                (["--output", str(root / "missing-opt-in")], dict(os.environ), "--allow-write is required"),
                (["--allow-write", "--output", str(root / "optimized")], dict(os.environ, PYTHONOPTIMIZE="1"), "assertions must be enabled"),
                (["--allow-write", "--output", str(preserved)], dict(os.environ), "prior evidence is never overwritten"),
            ):
                result = subprocess.run([sys.executable, SCRIPT, *arguments], env=environment,
                                        capture_output=True, text=True, timeout=5)
                self.assertEqual(result.returncode, 2)
                self.assertIn(expected, result.stderr)
            self.assertEqual(sentinel.read_text(), "unchanged")
            self.assertFalse((root / "missing-opt-in").exists())
            self.assertFalse((root / "optimized").exists())


if __name__ == "__main__":
    unittest.main()
