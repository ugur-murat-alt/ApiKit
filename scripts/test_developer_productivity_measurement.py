"""Regression guards for false-positive productivity evidence."""
import copy
import importlib.util
from pathlib import Path
import tempfile
import unittest
import sys

sys.dont_write_bytecode = True

SCRIPT = Path(__file__).with_name("measure-developer-productivity.py")
SPEC = importlib.util.spec_from_file_location("productivity_measurement", SCRIPT)
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class EvidenceIntegrity(unittest.TestCase):
    def test_rounding_never_promotes_a_missed_source_target(self):
        self.assertEqual(MODULE.percentage(10001, 8001), 20.0)
        self.assertEqual(MODULE.arithmetic_verdict(10001, 8001, 20, True), "missed")
        self.assertEqual(MODULE.arithmetic_verdict(100, 80, 20, True), "met")
        self.assertEqual(MODULE.arithmetic_verdict(0, 0, 20, True), "unverified")
        self.assertEqual(MODULE.arithmetic_verdict(100, 50, 20, False), "not_applicable")

    def test_one_existing_file_does_not_hide_a_missing_declared_input(self):
        with tempfile.TemporaryDirectory(dir=MODULE.PORTFOLIO) as directory:
            root = Path(directory)
            (root / "exists.rs").write_text("fn exists() {}\n")
            prefix = root.relative_to(MODULE.PORTFOLIO)
            with self.assertRaisesRegex(ValueError, "Missing declared measurement input"):
                MODULE.category([str(prefix / "exists.rs"), str(prefix / "missing.rs")])

    def test_process_success_requires_a_consistent_cli_report(self):
        report = {"report_version": 1, "command": "check", "ok": True, "exit_code": 0}
        self.assertTrue(MODULE.valid_report(report, "cli-check", 0))
        for invalid in ({}, {**report, "ok": False}, {**report, "exit_code": 2},
                        {**report, "report_version": 2}, {**report, "command": "test"}):
            self.assertFalse(MODULE.valid_report(invalid, "cli-check", 0))
        self.assertFalse(MODULE.valid_report(report, "cli-check", 1))

    def test_skipped_or_unexecuted_test_is_not_a_warm_feedback_success(self):
        report = {"report_version": 1, "command": "test", "ok": True, "exit_code": 0,
                  "passed": 1, "total": 1, "failed": 0, "skipped": 0,
                  "runtime_errors": 0, "assertion_failed": 0,
                  "cases": [{"id": "products.missing", "result": "passed",
                             "failures": [], "lifecycle_errors": []}]}
        self.assertTrue(MODULE.valid_report(report, "cli-local-case", 0))
        for change in ({"skipped": 1}, {"passed": 0}, {"cases": []}, {"runtime_errors": 1}):
            self.assertFalse(MODULE.valid_report({**report, **change}, "cli-local-case", 0))

    def test_acceptance_requires_both_variants_of_each_profile(self):
        report = {"report_version": 1, "kind": "scoped_reference_acceptance", "passed": True,
                  "results": [{"profile": profile, "variant": variant, "passed": True,
                               "accepted_cases": 4 if profile == "minimal" else 163}
                              for profile in ("minimal", "sqlite_crud") for variant in ("axum", "apikit")]}
        self.assertTrue(MODULE.valid_report(report, "paired-reference-acceptance", 0))
        for change in ({"results": []}, {"passed": False}, {"results": report["results"][:2]}):
            self.assertFalse(MODULE.valid_report({**report, **change}, "paired-reference-acceptance", 0))
        unequal = copy.deepcopy(report)
        unequal["results"][-1]["accepted_cases"] -= 1
        self.assertFalse(MODULE.valid_report(unequal, "paired-reference-acceptance", 0))
        malformed = copy.deepcopy(report)
        malformed["results"][0]["profile"] = []
        self.assertFalse(MODULE.valid_report(malformed, "paired-reference-acceptance", 0))


if __name__ == "__main__":
    unittest.main()
