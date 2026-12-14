#!/usr/bin/env python3
"""Failure-oriented tests of the exact-set classifier, not native API evidence."""
import copy
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("api_disposition", Path(__file__).with_name("check-api-disposition.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


def stdout_for(findings):
    output = []
    for finding in findings:
        item_key, member_key = gate.LINT_KINDS[finding["lint"]]
        result = {"path": finding["path"], item_key: finding["item"], member_key: finding["member"],
                  "span_filename": "src/lib.rs", "span_begin_line": 10, "span_end_line": 10}
        label = "field" if item_key == "struct_name" else "variant"
        output.append(f"--- failure {finding['lint']}: fixture rule ---\n\nFailed in:\n"
                      f"  {label} {finding['item']}.{finding['member']} in src/lib.rs:10\n"
                      "\tlint rule output values:\n" + json.dumps(result, indent=4) + "\n")
    return "".join(output)


FIXTURE_LINTS = ["constructible_struct_adds_field", "enum_variant_added", "fixture_pass"]


def stderr_for(findings):
    output = []
    for crate in gate.CRATES:
        failed = {finding["lint"] for finding in findings if finding["path"][0] == crate.replace("-", "_")}
        output.append(f"    Checking {crate} v0.3.0 -> v0.3.0 (assume patch change)\n"
                      "    Starting 3 checks, 7 unnecessary on 2 threads\n")
        for lint in FIXTURE_LINTS:
            outcome = "FAIL" if lint in failed else "PASS"
            output.append(f"        {outcome} [   0.001s]       major        {lint}\n")
        output.append(f"     Checked [   0.010s] 3 checks: {3 - len(failed)} pass, {len(failed)} fail, 0 warn, 7 skip\n"
                      f"    Finished [   0.020s] {crate}\n")
    return "".join(output)


class ExactDisposition(unittest.TestCase):
    def setUp(self):
        self.base = "b" * 40
        self.findings = [
            {"lint": "constructible_struct_adds_field", "path": ["apikit", "Contract"], "item": "Contract", "member": "request_bytes"},
            {"lint": "constructible_struct_adds_field", "path": ["apikit_cli", "RequestSpec"], "item": "RequestSpec", "member": "byte_body"},
        ]
        self.manifest = {"schema_version": 1, "tool_version": gate.TOOL_VERSION,
                         "crates": list(gate.CRATES), "baseline_sha": self.base,
                         "decision": "docs/adr/0035-product-evolution-and-data-flows.md", "findings": self.findings,
                         "native_check_policy": {"selected": 3, "default_skipped": 7,
                                                 "selected_lints_sha256": gate.lint_set_sha256(FIXTURE_LINTS)}}
        self.stdout = stdout_for(self.findings)
        self.stderr = stderr_for(self.findings)

    def evaluate(self, **changes):
        args = {"stdout": self.stdout, "stderr": self.stderr, "native_exit": 100,
                "base_sha": self.base, "manifest": self.manifest}
        args.update(changes)
        return gate.evaluate(**args)

    def test_exact_review_does_not_turn_native_breakage_into_semver_success(self):
        report = self.evaluate()
        self.assertEqual(report["native_exit_code"], 100)
        self.assertFalse(report["native_semver_compatible"])
        self.assertEqual(report["disposition"], "accepted_unpublished_e2_redesign")

    def test_new_or_missing_member_is_not_covered_by_the_same_lint(self):
        extra = copy.deepcopy(self.findings[0]); extra["member"] = "unreviewed"
        for changed in [self.findings + [extra], self.findings[:-1]]:
            with self.subTest(changed=changed), self.assertRaises(gate.DispositionError):
                self.evaluate(stdout=stdout_for(changed))

    def test_new_public_alias_is_not_silently_deduplicated(self):
        extra = copy.deepcopy(self.findings[0]); extra["path"].insert(1, "prelude")
        with self.assertRaises(gate.DispositionError):
            self.evaluate(stdout=stdout_for(self.findings + [extra]))

    def test_duplicate_native_or_reviewed_findings_fail(self):
        with self.assertRaises(gate.DispositionError):
            self.evaluate(stdout=stdout_for(self.findings + self.findings[:1]))
        manifest = copy.deepcopy(self.manifest); manifest["findings"].append(self.findings[0])
        with self.assertRaises(gate.DispositionError): self.evaluate(manifest=manifest)

    def test_tool_build_witness_error_cannot_be_dispositioned(self):
        for status in [1, 101, -9, 124]:
            with self.subTest(status=status), self.assertRaises(gate.DispositionError): self.evaluate(native_exit=status)

    def test_native_status_and_findings_must_agree(self):
        with self.assertRaises(gate.DispositionError): self.evaluate(native_exit=0)
        with self.assertRaises(gate.DispositionError): self.evaluate(stdout="")
        with self.assertRaises(gate.DispositionError): self.evaluate(stdout="", native_exit=0)

    def test_no_exception_can_migrate_to_a_new_git_base(self):
        with self.assertRaises(gate.DispositionError): self.evaluate(base_sha="a" * 40)
        report = self.evaluate(stdout="", stderr=stderr_for([]), native_exit=0, base_sha="a" * 40)
        self.assertTrue(report["native_semver_compatible"])

    def test_every_crate_must_complete_once_with_the_exact_native_default_checks(self):
        for changed in [
            self.stderr.replace("    Finished [   0.020s] apikit-core\n", ""),
            self.stderr + "    Finished [   0.020s] apikit-core\n",
            self.stderr.replace("7 skip", "8 skip", 1),
            self.stderr.replace("3 checks: 3 pass, 0 fail, 0 warn, 7 skip", "0 checks: 0 pass, 7 skip", 1),
            self.stderr.replace("3 checks", "4 checks", 1),
            self.stderr.replace("fixture_pass", "unreviewed_replacement", 1),
            self.stderr.replace("7 unnecessary", "8 unnecessary", 1),
        ]:
            with self.subTest(changed=changed), self.assertRaises(gate.DispositionError): self.evaluate(stderr=changed)

    def test_unknown_rule_warning_or_incomplete_result_output_fails(self):
        for changed in [
            self.stdout.replace("constructible_struct_adds_field", "function_missing", 1),
            self.stdout.replace("--- failure", "--- warning", 1),
            self.stdout.replace("lint rule output values:", "unexpected detail format:", 1),
            self.stdout.replace('"path": [', '"path": broken [', 1),
            self.stdout + "\x1b[0m",
        ]:
            with self.subTest(changed=changed), self.assertRaises(gate.DispositionError): self.evaluate(stdout=changed)

    def test_manifest_cannot_disable_all_findings_or_change_tool_version(self):
        for key, value in [("findings", []), ("tool_version", "0.53.0"), ("crates", ["apikit"])]:
            manifest = copy.deepcopy(self.manifest); manifest[key] = value
            with self.subTest(key=key), self.assertRaises(gate.DispositionError): self.evaluate(manifest=manifest)

    def test_failure_rows_must_match_the_actual_failed_crate_and_rule(self):
        changed = copy.deepcopy(self.findings)
        changed[1]["path"][0] = "apikit_core"
        with self.assertRaises(gate.DispositionError):
            self.evaluate(stdout=stdout_for(changed))

    def test_no_repository_metadata_can_override_the_pinned_native_lint_policy(self):
        gate.reject_lint_overrides(['[package]\nname="safe"\n', '[workspace.metadata.other]\nvalue=1\n'])
        for manifest in [
            '[package.metadata.cargo-semver-checks.lints]\nconstructible_struct_adds_field="allow"\n',
            '[workspace.metadata.cargo-semver-checks.lints]\nenum_variant_added="allow"\n',
            '[workspace.metadata.cargo-semver-checks]\n',
        ]:
            with self.subTest(manifest=manifest), self.assertRaises(gate.DispositionError):
                gate.reject_lint_overrides([manifest])

    def test_absent_invalid_or_changed_rule_policy_is_rejected(self):
        for policy in [None, {}, {"selected": 0, "default_skipped": 7, "selected_lints_sha256": "a" * 64},
                       {"selected": 3, "default_skipped": 7, "selected_lints_sha256": "a" * 64}]:
            manifest = copy.deepcopy(self.manifest); manifest["native_check_policy"] = policy
            with self.subTest(policy=policy), self.assertRaises(gate.DispositionError):
                self.evaluate(manifest=manifest)

    def test_oversized_native_logs_are_rejected_before_parsing(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "oversize.log"
            with path.open("wb") as output: output.truncate(gate.MAX_LOG_BYTES + 1)
            with self.assertRaises(gate.DispositionError): gate.bounded_text(path)


if __name__ == "__main__": unittest.main()
