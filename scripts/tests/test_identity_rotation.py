"""Failure controls for the owned identity acceptance runner (no remote I/O)."""

import importlib.util
from pathlib import Path
import unittest


SOURCE = Path(__file__).resolve().parents[1] / "run-identity-rotation-tests.py"
SPEC = importlib.util.spec_from_file_location("identity_fixture", SOURCE)
RUNNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RUNNER)


class IdentityAcceptanceControls(unittest.TestCase):
    def result(self):
        return {"marker": RUNNER.MARKER, "checks": sorted(RUNNER.REQUIRED_CHECKS)}

    def test_complete_exact_test_is_accepted(self):
        RUNNER.validate_result(0, "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out", self.result())

    def test_empty_or_ignored_test_is_not_success(self):
        for output in ["test result: ok. 0 passed; 0 failed; 0 ignored;", "test result: ok. 0 passed; 0 failed; 1 ignored;"]:
            with self.subTest(output=output), self.assertRaises(AssertionError):
                RUNNER.validate_result(0, output, self.result())

    def test_failed_test_stays_failed_with_complete_evidence(self):
        with self.assertRaises(AssertionError):
            RUNNER.validate_result(101, "test result: ok. 1 passed; 0 failed; 0 ignored;", self.result())

    def test_missing_rotation_check_is_not_success(self):
        result = self.result()
        result["checks"].remove("retired_signing_key_rejected_after_ttl")
        with self.assertRaises(AssertionError):
            RUNNER.validate_result(0, "test result: ok. 1 passed; 0 failed; 0 ignored;", result)

    def test_repeated_or_unrelated_check_cannot_replace_missing_evidence(self):
        for name in ["default_private_egress_still_rejected", "unrelated_success"]:
            result = self.result()
            result["checks"][-1] = name
            with self.subTest(name=name), self.assertRaises(AssertionError):
                RUNNER.validate_result(0, "test result: ok. 1 passed; 0 failed; 0 ignored;", result)

    def test_foreign_fixture_marker_is_rejected(self):
        result = self.result()
        result["marker"] = "unrelated-fixture"
        with self.assertRaises(AssertionError):
            RUNNER.validate_result(0, "test result: ok. 1 passed; 0 failed; 0 ignored;", result)


if __name__ == "__main__":
    unittest.main()
