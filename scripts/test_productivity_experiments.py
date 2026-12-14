#!/usr/bin/env python3
"""Controller integrity controls. These are not human/agent productivity trials."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
SPEC = importlib.util.spec_from_file_location("experiments", Path(__file__).with_name("productivity_experiments.py"))
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


def actor():
    return {"kind": "harness_control", "environment": "temporary unit-test fixture",
            "hardware": "not a productivity observation", "permissions": "temporary files only",
            "tool_budget": {"calls": 100}, "documentation_policy": "unit-test fixtures",
            "initial_context_sha256": "0" * 64, "task_timeout_seconds": 60}


def accepted_report(task_id="sqlite-rename-v1"):
    return {"protocol_version": 1, "task": task_id, "passed": True, "checks": [
        {"name": "existing_sqlite_acceptance", "passed": True, "accepted_cases": 161, "cleanup": True},
        {"name": "conditional_rename_acceptance", "passed": True, "accepted_cases": 20, "cleanup": True},
    ]}


class ExperimentControls(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.repo = self.root / "repository"
        self.repo.mkdir()
        content = {
            "examples/developer-productivity/acceptance.rs": "//! Frozen common assertions\nasync fn run() -> Value {\n}\n",
            "examples/orders-inventory/scripts/acceptance.py": "# frozen original acceptance\n",
            "examples/orders-inventory/scripts/harness.py": "# frozen process ownership\n",
            "examples/orders-inventory/migrations/0001_orders.sql": "-- frozen schema\n",
            "crates/apikit/src/lib.rs": "// frozen framework\n",
        }
        for workspace in ("examples/developer-productivity", "examples/orders-inventory"):
            content[workspace + "/domain/src/lib.rs"] = "// frozen starting domain\n"
            content[workspace + "/Cargo.toml"] = "# frozen manifest\n"
            for implementation in ("apikit", "axum"):
                content[workspace + f"/{implementation}-app/src/lib.rs"] = "// peer solution must not leak\n"
                content[workspace + f"/{implementation}-app/Cargo.toml"] = "# package\n"
        for name, value in content.items():
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(value)
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        subprocess.run(["git", "-C", str(self.repo), "add", "."], check=True)
        subprocess.run(["git", "-C", str(self.repo), "-c", "user.name=Controller Test",
                        "-c", "user.email=test@example.invalid", "commit", "-qm", "fixture"], check=True)
        self.plan_dir = self.root / "plan"
        self.plan = M.create_plan(self.repo, "HEAD", "HEAD", self.plan_dir, actor(), 3, "cold")
        self.plan_path = self.plan_dir / "plan.json"

    def tearDown(self):
        self.temporary.cleanup()

    def prepare(self, arm="baseline", task="sqlite-rename-v1", trial=1):
        return M.prepare(self.plan_path, f"{task}-{trial:02}-{arm}")

    def start(self, run, session="independent-session"):
        M.start(run, session)

    def fake_check(self, run, report=None, build_pass=True):
        def fake(command, run, metadata, label, timeout):
            directory = run / "attempts" / label
            directory.mkdir()
            (directory / "stdout").write_text(json.dumps(report or {}) if label.endswith("acceptance") else "")
            (directory / "stderr").write_text("")
            at = M.clock()
            passed = build_pass or label.endswith("acceptance")
            return {"label": label, "passed": passed, "returncode": 0 if passed else 1,
                    "started": at, "completed": at, "elapsed_ms": 0,
                    "outputs": {name: {"sha256": M.file_hash(directory / name), "bytes": (directory / name).stat().st_size}
                                for name in ("stdout", "stderr")}}
        with patch.object(M, "execute", fake):
            return M.check(run, True)

    def coverage(self, run, **kwargs):
        data = {"kind": "coverage", "id": "complete-trace", "evidence_sha256": "1" * 64,
                "model_calls": 0, "tool_calls": 0, "configuration_operations": 0,
                "tokens_complete": False, "tools_complete": True, "configuration_complete": True,
                "wait_complete": True, **kwargs}
        M.record(run, data)

    def identity_inputs(self):
        """Only controller integrity fixtures; these are never native-service evidence."""
        files = {
            "domain/src/lib.rs": "// frozen identity domain\n",
            "session/src/lib.rs": "// frozen session service\n",
            "support/settings.rs": "// frozen configuration\n",
            "fixtures/keycloak.json": "{}\n",
            "scripts/acceptance.py": "# frozen shared assertions\n",
            "scripts/fixture_support.py": "# frozen native owners\n",
            "scripts/clients.py": "# frozen protocol client\n",
            "scripts/response_gate.py": "# frozen response observation\n",
            "apikit-app/src/bin/identity-fixture.rs": "// frozen migration utility\n",
        }
        for implementation in ("apikit", "axum"):
            files[implementation + "-app/src/lib.rs"] = "// peer identity solution must not leak\n"
            files[implementation + "-app/src/main.rs"] = "fn main() {}\n"
        for name, content in files.items():
            path = self.repo / "examples/identity-workflow" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
        relay = self.repo / "scripts/transport_tls_fixture.py"
        relay.parent.mkdir(parents=True, exist_ok=True)
        relay.write_text("# frozen existing TLS owner\n")
        subprocess.run(["git", "-C", str(self.repo), "add", "."], check=True)
        subprocess.run(["git", "-C", str(self.repo), "-c", "user.name=Controller Test",
                        "-c", "user.email=test@example.invalid", "commit", "-qm", "identity integrity fixture"], check=True)
        artifacts = self.root / "public-artifacts"
        artifacts.mkdir()
        pg_bin = artifacts / "postgres-bin"
        pg_bin.mkdir()
        for name in ("postgres", "initdb", "pg_ctl", "psql"):
            path = pg_bin / name
            path.write_text("unit-test bytes, not an executable service\n")
            path.chmod(0o700)
        share = artifacts / "postgres-share"
        share.mkdir()
        (share / "fixture.txt").write_text("public share fixture\n")
        utility = artifacts / "identity-fixture"
        utility.write_text("unit-test bytes, not an executable migration utility\n")
        utility.chmod(0o700)
        archive = artifacts / "provider.tar.gz"
        archive.write_text("unit-test bytes, not a provider archive\n")
        return {"source_revision": M.git(self.repo, "rev-parse", "HEAD"),
                "fixture_binary": {"path": str(utility), "sha256": M.file_hash(utility)},
                "postgres_bin": str(pg_bin), "postgres_share": str(share),
                "keycloak_archive": {"path": str(archive), "sha256": M.file_hash(archive)}}

    def identity_plan(self, descriptor, participant=None):
        directory = self.root / "identity-plan"
        plan = M.create_plan(self.repo, "HEAD", "HEAD", directory, participant or actor(), 3, "cold",
                             task_ids=[M.IDENTITY_TASK], identity_fixtures=descriptor)
        return directory / "plan.json", plan

    def test_task_selection_keeps_historical_defaults_and_rejects_invalid_ids(self):
        self.assertEqual(list(self.plan["tasks"]), ["sqlite-rename-v1", "enterprise-availability-v1"])
        for selected in ([], ["unknown-task"], ["sqlite-rename-v1", "sqlite-rename-v1"]):
            with self.assertRaisesRegex(ValueError, "task selection"):
                M.create_plan(self.repo, "HEAD", "HEAD", self.root / "invalid-selection", actor(), 3, "cold", task_ids=selected)
        with self.assertRaisesRegex(ValueError, "fixture descriptor"):
            M.create_plan(self.repo, "HEAD", "HEAD", self.root / "missing-identity-fixture", actor(), 3, "cold",
                          task_ids=[M.IDENTITY_TASK])

    def test_identity_projection_freezes_session_utility_and_artifacts_without_peer_solution(self):
        descriptor = self.identity_inputs()
        plan_path, plan = self.identity_plan(descriptor)
        self.assertEqual(len(plan["runs"]), 6)
        self.assertEqual(plan["identity_fixtures"]["source_revision"], descriptor["source_revision"])
        baseline = M.prepare(plan_path, M.IDENTITY_TASK + "-01-baseline")
        candidate = M.prepare(plan_path, M.IDENTITY_TASK + "-01-candidate")
        peer = baseline / "source/examples/identity-workflow/apikit-app/src/lib.rs"
        self.assertNotIn("peer identity solution", peer.read_text())
        self.assertFalse((baseline / "source/examples/identity-workflow/apikit-app/src/bin/identity-fixture.rs").exists())
        metadata, _, _ = M.run_data(candidate)
        utility = "examples/identity-workflow/apikit-app/src/bin/identity-fixture.rs"
        self.assertIn(utility, metadata["protected"])
        self.assertIn("examples/identity-workflow/session/src/lib.rs", metadata["protected"])
        self.assertEqual(M.build_command(metadata, plan["tasks"][M.IDENTITY_TASK])[-4:],
                         ["-p", "identity-apikit", "--bin", "identity-apikit"])
        self.assertEqual(M.read_json(candidate / "evaluator/identity-fixtures.json"), plan["identity_fixtures"])
        (candidate / "source" / utility).write_text("// attempted migration replacement\n")
        with self.assertRaisesRegex(ValueError, "protected"):
            M.source_state(candidate, metadata)

    def test_identity_fixture_source_digest_and_changed_services_fail_before_execution(self):
        descriptor = self.identity_inputs()
        invalid = {**descriptor, "source_revision": "f" * 40}
        with self.assertRaisesRegex(ValueError, "exact planned revision"):
            self.identity_plan(invalid)
        invalid = {**descriptor, "fixture_binary": {**descriptor["fixture_binary"], "sha256": "0" * 64}}
        with self.assertRaisesRegex(ValueError, "checksum"):
            self.identity_plan(invalid)
        plan_path, plan = self.identity_plan(descriptor)
        run = M.prepare(plan_path, M.IDENTITY_TASK + "-01-baseline")
        M.start(run, "identity-integrity-fixture")
        (Path(descriptor["postgres_bin"]) / "postgres").write_text("changed service bytes\n")
        with patch.object(M, "execute") as execute:
            self.assertFalse(M.check(run, True))
            execute.assert_not_called()
        self.assertEqual(M.events(run)[-1]["data"]["controller_failure"], "ValueError")
        accepted = {"protocol_version": 1, "task": M.IDENTITY_TASK, "passed": True,
                    "client_mode": "real_https_protocol", "browser_verified": False, "full_e1_acceptance": False,
                    "cleanup": "confirmed", "checks": [{"name": name, "passed": True}
                    for name in plan["tasks"][M.IDENTITY_TASK]["required_checks"]]}
        with patch.object(M, "check_identity_fixtures", side_effect=[None, ValueError("artifact changed during check")]):
            self.assertFalse(self.fake_check(run, accepted))
        self.assertEqual(M.events(run)[-1]["data"]["controller_failure"], "ValueError")

    def test_observational_actor_requires_explicit_unknowns_without_weakening_other_kinds(self):
        participant = {**actor(), "kind": "observational_agent", "model": "synthetic controller test label",
                       "model_version": None, "effort": None, "collector": None,
                       "unavailable_reasons": {key: "unit-test unavailable fixture" for key in ("model_version", "effort", "collector")}}
        M.validate_actor(participant)
        with self.assertRaisesRegex(ValueError, "agent requires model_version"):
            M.validate_actor({**participant, "kind": "agent"})
        with self.assertRaisesRegex(ValueError, "participant allocation"):
            M.validate_actor({**actor(), "kind": "human"})
        with self.assertRaisesRegex(ValueError, "unavailable"):
            M.validate_actor({**participant, "unavailable_reasons": {}})
        missing = dict(participant)
        missing.pop("effort")
        with self.assertRaisesRegex(ValueError, "explicit effort"):
            M.validate_actor(missing)
        descriptor = self.identity_inputs()
        plan_path, plan = self.identity_plan(descriptor, participant)
        run = M.prepare(plan_path, M.IDENTITY_TASK + "-01-baseline")
        M.start(run, "observational-controller-control")
        accepted = {"protocol_version": 1, "task": M.IDENTITY_TASK, "passed": True,
                    "client_mode": "real_https_protocol", "browser_verified": False, "full_e1_acceptance": False,
                    "cleanup": "confirmed", "checks": [{"name": name, "passed": True}
                    for name in plan["tasks"][M.IDENTITY_TASK]["required_checks"]]}
        self.assertTrue(self.fake_check(run, accepted))
        self.assertTrue(M.finish(run, "accepted"))
        report = M.report(plan_path)
        self.assertEqual(report["evidence_qualification"], "observational_nonqualifying")
        self.assertFalse(report["qualifying_productivity_evidence"])
        self.assertEqual(report["productivity_target_verdict"], "unverified")
        result = next(value for value in report["results"] if value["id"] == M.IDENTITY_TASK + "-01-baseline")
        for name in ("total_tokens", "tool_calls", "configuration_operations", "correction_cycles"):
            self.assertIsNone(result["metrics"][name])
        for field, value in (("cleanup", "unknown"), ("browser_verified", True), ("full_e1_acceptance", True)):
            self.assertFalse(M.valid_acceptance({**accepted, field: value}, M.IDENTITY_TASK, plan["tasks"][M.IDENTITY_TASK]))

    def test_identity_evaluator_missing_fixture_fails_without_service_or_successful_skip(self):
        binary = self.root / "unexecuted-application"
        binary.write_text("not executed by this negative control\n")
        result = subprocess.run([sys.executable, "-B", str(M.ASSETS / "identity-preferences-summary.py"),
                                 "--workspace", str(self.repo), "--binary", str(binary), "--kind", "axum",
                                 "--reports", str(self.root / "missing-service-reports"),
                                 "--fixture-manifest", str(self.root / "missing-fixtures.json"), "--allow-write"],
                                capture_output=True, text=True, timeout=20, check=False)
        self.assertNotEqual(result.returncode, 0)
        observed = json.loads(result.stdout)
        self.assertFalse(observed["passed"])
        self.assertEqual(observed["error_type"], "AssertionError")
        self.assertEqual(observed["assertion"], "frozen identity fixture manifest is missing")
        self.assertFalse(observed["checks"][-1]["passed"])
        self.assertFalse(observed.get("skipped", False))

    def test_plan_predeclares_all_attempts_and_counterbalances_order(self):
        self.assertEqual(len(self.plan["runs"]), 12)
        self.assertEqual([run["arm"] for run in self.plan["runs"][:4]], ["baseline", "candidate", "candidate", "baseline"])
        value = M.report(self.plan_path)
        self.assertFalse(value["complete"])
        self.assertEqual(value["accepted_attempts"], 0)
        self.assertEqual(value["productivity_target_verdict"], "unverified")
        self.assertTrue(all(result["outcome"] == "not_prepared" for result in value["results"]))

    def test_archive_removes_peer_solution_and_keeps_independent_editable_copies(self):
        a, b = self.prepare(), self.prepare("candidate")
        self.assertFalse((a / "source/.git").exists())
        peer = a / "source/examples/developer-productivity/apikit-app/src/lib.rs"
        self.assertNotIn("peer solution", peer.read_text())
        evaluator = (a / "source/examples/developer-productivity/acceptance.rs").read_text()
        self.assertTrue(evaluator.startswith("//! Frozen common assertions\n"))
        self.assertGreater(evaluator.index("use productivity_axum as subject_app;"), evaluator.index("//!"))
        selected = a / "source/examples/developer-productivity/axum-app/src/lib.rs"
        selected.write_text("// independent edit\n")
        self.assertNotEqual(selected.read_text(), (b / "source/examples/developer-productivity/axum-app/src/lib.rs").read_text())
        with self.assertRaises(FileExistsError):
            self.prepare()

    def test_changed_shared_domain_rejects_a_mismatched_plan(self):
        before = M.git(self.repo, "rev-parse", "HEAD")
        (self.repo / "examples/developer-productivity/domain/src/lib.rs").write_text("// changed requirements\n")
        subprocess.run(["git", "-C", str(self.repo), "add", "."], check=True)
        subprocess.run(["git", "-C", str(self.repo), "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                        "commit", "-qm", "different domain"], check=True)
        with self.assertRaisesRegex(ValueError, "task/domain"):
            M.create_plan(self.repo, before, "HEAD", self.root / "mismatched", actor(), 3, "cold")

    def test_nested_output_cannot_discover_parent_git_history(self):
        nested = self.repo / "target/ignored-experiment"
        with self.assertRaisesRegex(ValueError, "outside every Git"):
            M.create_plan(self.repo, "HEAD", "HEAD", nested, actor(), 3, "cold")
        run = self.prepare()
        detected = subprocess.run(["git", "-C", str(run / "source"), "rev-parse", "--show-toplevel"],
                                  capture_output=True, check=False)
        self.assertNotEqual(detected.returncode, 0)
        # A plan's parent can become a repository after preparation; recheck.
        subprocess.run(["git", "init", "-q", str(self.plan_dir)], check=True)
        with self.assertRaisesRegex(ValueError, "outside every Git"):
            self.prepare("candidate")

    def test_start_rejects_prework_dirty_cold_cache_and_reused_sessions(self):
        a, b = self.prepare(), self.prepare("candidate")
        self.start(a)
        with self.assertRaisesRegex(ValueError, "independent session"):
            self.start(b)
        (b / "cache/prior").write_text("warm")
        with self.assertRaisesRegex(ValueError, "cold trial"):
            self.start(b, "different-session")
        (b / "cache/prior").unlink()
        (b / "source/examples/developer-productivity/apikit-app/src/lib.rs").write_text("// answer before timer\n")
        with self.assertRaisesRegex(ValueError, "before the timer"):
            self.start(b, "different-session")

    def test_frozen_acceptance_framework_and_new_outside_files_are_rejected(self):
        run = self.prepare()
        metadata, _, _ = M.run_data(run)
        file = run / "source/crates/apikit/src/lib.rs"
        original = file.read_text()
        file.write_text("// bypass\n")
        with self.assertRaisesRegex(ValueError, "protected"):
            M.source_state(run, metadata)
        file.write_text(original)
        (run / "source/bypass.py").write_text("pass")
        with self.assertRaisesRegex(ValueError, "outside task"):
            M.source_state(run, metadata)

    def test_ledger_tampering_and_removed_events_fail(self):
        run = self.prepare()
        self.start(run)
        event = run / "events/000002.json"
        value = M.read_json(event)
        value["data"]["session"] = "rewritten"
        event.write_text(json.dumps(value))
        with self.assertRaisesRegex(ValueError, "ledger integrity"):
            M.events(run)
        event.unlink()
        M.append(run, "started", {"session": "third"})
        M.append(run, "extra", {})
        (run / "events/000002.json").unlink()
        with self.assertRaisesRegex(ValueError, "missing"):
            M.events(run)

    def test_empty_partial_skipped_wrong_task_or_cleanup_report_never_pass(self):
        task = self.plan["tasks"]["sqlite-rename-v1"]
        self.assertTrue(M.valid_acceptance(accepted_report(), "sqlite-rename-v1", task))
        for mutate in [lambda value: value.update(checks=[]), lambda value: value["checks"].pop(),
                       lambda value: value.update(skipped=1), lambda value: value.update(task="different"),
                       lambda value: value["checks"][0].update(cleanup=False),
                       lambda value: value["checks"][0].update(accepted_cases=0),
                       lambda value: value["checks"][0].update(passed=False)]:
            value = accepted_report()
            mutate(value)
            self.assertFalse(M.valid_acceptance(value, "sqlite-rename-v1", task))

    def test_zero_exit_with_empty_acceptance_stays_failed_and_retained(self):
        run = self.prepare()
        self.start(run)
        self.assertFalse(self.fake_check(run))
        self.assertFalse(M.finish(run, "accepted"))
        value = M.summarize_run(run)
        self.assertEqual(value["outcome"], "incomplete")
        self.assertEqual(value["failed_checks"], 1)
        self.assertIsNone(value["metrics"]["task_to_acceptance_seconds"])

    def test_post_execution_integrity_failure_is_retained_and_retry_has_new_paths(self):
        run = self.prepare()
        self.start(run)
        metadata, _, _ = M.run_data(run)
        original = M.source_state(run, metadata)
        with patch.object(M, "source_state", side_effect=[original, ValueError("unexpected evaluator output")]):
            self.assertFalse(self.fake_check(run, accepted_report()))
        ledger = M.events(run)
        self.assertEqual(ledger[-1]["kind"], "required_check")
        self.assertEqual(ledger[-1]["data"]["controller_failure"], "ValueError")
        first_paths = set((run / "attempts").iterdir())
        self.assertTrue(self.fake_check(run, accepted_report()))
        self.assertEqual(len(set((run / "attempts").iterdir()) - first_paths), 2)
        self.assertIsNone(M.events(run)[-1]["data"]["correction_cycle"])
        self.coverage(run)
        metrics = M.summarize_run(run)["metrics"]
        self.assertEqual(metrics["observed_required_correction_cycles"], 0)
        self.assertIsNone(metrics["correction_cycles"])

    def test_configuration_correction_remains_known_after_unknown_source_fingerprint(self):
        run = self.prepare()
        self.start(run)
        metadata, _, _ = M.run_data(run)
        original = M.source_state(run, metadata)
        with patch.object(M, "source_state", side_effect=[original, ValueError("post-check integrity")]):
            self.assertFalse(self.fake_check(run, accepted_report()))
        M.record(run, {"kind": "configuration", "id": "service-repaired", "category": "service", "evidence_sha256": "6" * 64})
        self.assertTrue(self.fake_check(run, accepted_report()))
        self.coverage(run, configuration_operations=1)
        self.assertEqual(M.summarize_run(run)["metrics"]["correction_cycles"], 1)

    def test_interrupted_later_check_cannot_reuse_older_success(self):
        run = self.prepare()
        self.start(run)
        self.assertTrue(self.fake_check(run, accepted_report()))
        M.append(run, "check_started", {})  # controller was killed before result
        self.assertFalse(M.finish(run, "accepted"))
        value = M.summarize_run(run)
        self.assertFalse(value["accepted"])
        self.assertEqual(value["interrupted_checks"], 1)
        self.assertEqual(value["check_attempts"], 2)

    def test_new_work_after_collector_seal_invalidates_telemetry_coverage(self):
        run = self.prepare()
        self.start(run)
        self.coverage(run)
        self.assertTrue(self.fake_check(run, accepted_report()))
        value = M.summarize_run(run)
        self.assertIsNone(value["metrics"]["tool_calls"])
        self.assertIsNone(value["metrics"]["configuration_operations"])

    def test_failed_attempt_can_close_with_a_damaged_protected_input(self):
        run = self.prepare()
        self.start(run)
        (run / "source/crates/apikit/src/lib.rs").write_text("// invalid trial input\n")
        self.assertFalse(self.fake_check(run, accepted_report()))
        self.assertFalse(M.finish(run, "failed"))
        self.assertEqual(M.summarize_run(run)["outcome"], "failed")

    def test_environment_fix_is_a_correction_but_identical_retry_is_not(self):
        run = self.prepare()
        self.start(run)
        self.fake_check(run, build_pass=False)
        self.fake_check(run, build_pass=False)
        M.record(run, {"kind": "configuration", "id": "service-fixed", "category": "service", "evidence_sha256": "5" * 64})
        self.assertTrue(self.fake_check(run, accepted_report()))
        self.coverage(run, configuration_operations=1)
        value = M.summarize_run(run)
        self.assertEqual(value["metrics"]["correction_cycles"], 1)
        self.assertEqual(value["failed_checks"], 2)

    def test_inconsistent_tool_coverage_leaves_correction_total_unknown(self):
        run = self.prepare()
        self.start(run)
        self.fake_check(run, build_pass=False)
        (run / "source/examples/developer-productivity/axum-app/src/lib.rs").write_text("// repair\n")
        self.assertTrue(self.fake_check(run, accepted_report()))
        self.coverage(run, tool_calls=1)
        value = M.summarize_run(run)
        self.assertEqual(value["metrics"]["observed_required_correction_cycles"], 1)
        self.assertIsNone(value["metrics"]["correction_cycles"])

    def test_failure_repair_success_records_a_cycle_without_inventing_usage(self):
        run = self.prepare()
        self.start(run)
        self.assertFalse(self.fake_check(run, build_pass=False))
        file = run / "source/examples/developer-productivity/axum-app/src/lib.rs"
        file.write_text("// corrective attempt\n")
        self.assertTrue(self.fake_check(run, accepted_report()))
        self.assertTrue(M.finish(run, "accepted"))
        value = M.summarize_run(run)
        self.assertEqual(value["failed_checks"], 1)
        self.assertEqual(value["check_attempts"], 2)
        self.assertEqual(value["evidence_kind"], "harness_control")
        self.assertIsNotNone(value["metrics"]["task_to_acceptance_seconds"])
        for metric in ("total_tokens", "tool_calls", "configuration_operations", "correction_cycles"):
            self.assertIsNone(value["metrics"][metric])

    def test_actual_counter_events_are_distinct_and_missing_breakdown_is_unknown(self):
        run = self.prepare()
        self.start(run)
        usage = {"kind": "model_usage", "id": "provider-call-1", "evidence_sha256": "2" * 64,
                 "input_tokens": 100, "output_tokens": 25, "cache_read_tokens": 40,
                 "cache_write_tokens": None, "reasoning_tokens": None, "billed_cost_usd": None}
        M.record(run, usage)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            M.record(run, usage)
        M.record(run, {"kind": "tool_call", "id": "tool-1", "tool": "compile", "outcome": "failure", "evidence_sha256": "3" * 64})
        self.coverage(run, model_calls=1, tool_calls=1, tokens_complete=True)
        value = M.summarize_run(run)
        self.assertEqual(value["metrics"]["total_tokens"], 125)
        self.assertEqual(value["metrics"]["cache_read_tokens"], 40)
        self.assertIsNone(value["metrics"]["reasoning_tokens"])
        self.assertEqual(value["failed_tool_calls"], 1)
        self.assertEqual(value["metrics"]["tool_calls"], 1)
        self.assertEqual(value["metrics"]["configuration_operations"], 0)

    def test_bad_counts_secrets_and_unsealed_coverage_do_not_become_metrics(self):
        run = self.prepare()
        self.start(run)
        for invalid in [
            {"kind": "model_usage", "input_tokens": True},
            {"kind": "model_usage", "output_tokens": -1},
            {"kind": "tool_call", "tool": "read", "outcome": "success", "arguments": "sensitive"},
        ]:
            with self.assertRaises(ValueError):
                M.record(run, {"id": "bad", "evidence_sha256": "1" * 64, **invalid})
        self.coverage(run, tool_calls=1)
        self.assertIsNone(M.summarize_run(run)["metrics"]["tool_calls"])
        with self.assertRaisesRegex(ValueError, "sealed"):
            M.record(run, {"kind": "configuration", "id": "late", "category": "resource", "evidence_sha256": "1" * 64})

    def test_source_edit_after_acceptance_is_not_reported_as_accepted(self):
        run = self.prepare()
        self.start(run)
        self.assertTrue(self.fake_check(run, accepted_report()))
        self.assertTrue(M.finish(run, "accepted"))
        (run / "source/examples/developer-productivity/axum-app/src/lib.rs").write_text("// changed after acceptance\n")
        with self.assertRaisesRegex(ValueError, "source changed"):
            M.summarize_run(run)

    def test_raw_failure_evidence_and_frozen_assets_cannot_be_overwritten(self):
        run = self.prepare()
        self.start(run)
        self.fake_check(run, build_pass=False)
        output = next((run / "attempts").glob("*/stdout"))
        output.write_text("rewritten")
        with self.assertRaisesRegex(ValueError, "evidence changed"):
            M.summarize_run(run)
        (self.plan_dir / "assets/sqlite-rename.md").write_text("different task")
        with self.assertRaisesRegex(ValueError, "asset changed"):
            M.plan_data(self.plan_path)

    def test_wait_union_does_not_double_count_overlapping_machine_wait(self):
        self.assertEqual(M.union_ns([(0, 10), (5, 15), (20, 25), (21, 23)]), 20)

    @unittest.skipUnless(os.name == "posix", "POSIX process-group ownership")
    def test_real_timeout_and_output_limits_are_retained(self):
        run = self.prepare()
        metadata, _, _ = M.run_data(run)
        value = M.execute([sys.executable, "-c", "import time; time.sleep(10)"], run, metadata, "timeout", 0.1)
        self.assertEqual(value["failure"], "timeout")
        self.assertFalse(value["passed"])
        with patch.object(M, "MAX_LOG", 1024):
            value = M.execute([sys.executable, "-c", "print('x' * 2048)"], run, metadata, "limit", 2)
        self.assertEqual(value["failure"], "output_limit")
        self.assertFalse(value["passed"])
        self.assertEqual(value["outputs"]["stdout"]["bytes"], 1024)
        self.assertTrue(value["outputs"]["stdout"]["truncated"])

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux descendant identity ownership")
    def test_timeout_stops_a_child_with_its_own_process_session(self):
        run = self.prepare()
        metadata, _, _ = M.run_data(run)
        child = None
        try:
            command = [sys.executable, "-c", "import subprocess,sys,time; "
                       "p=subprocess.Popen([sys.executable,'-c','import time; time.sleep(30)'],start_new_session=True); "
                       "print(p.pid,flush=True); time.sleep(30)"]
            value = M.execute(command, run, metadata, "detached-child", 0.3)
            child = int((run / "attempts/detached-child/stdout").read_text())
            info = M.process_identity(child)
            self.assertTrue(info is None or info[0] == "Z")
            self.assertEqual(value["failure"], "timeout")
            self.assertGreaterEqual(value["descendant_cleanup"]["observed"], 1)
            self.assertEqual(value["descendant_cleanup"]["still_running"], 0)
        finally:
            if child is not None:
                try:
                    os.kill(child, 9)
                except ProcessLookupError:
                    pass

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux owned subprocess execution")
    def test_actual_child_import_does_not_create_forbidden_bytecode(self):
        run = self.prepare()
        metadata, _, _ = M.run_data(run)
        module = run / "source/examples/orders-inventory/scripts"
        value = M.execute([sys.executable, "-c", f"import sys; sys.path.insert(0, {str(module)!r}); import harness,acceptance"],
                          run, metadata, "python-import", 3)
        self.assertTrue(value["passed"])
        self.assertFalse(list(module.rglob("*.pyc")))
        self.assertEqual(M.source_state(run, metadata), metadata["initial_source_sha256"])


if __name__ == "__main__":
    unittest.main()
