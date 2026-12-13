"""Disabled-module controls must establish reachability and preserve source."""
import copy
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest import mock

import check_disabled_modules as disabled
import profile_feature_idle as idle


class FeatureEvidenceTests(unittest.TestCase):
    def test_only_positive_feature_guarded_module_files_are_selected(self):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            parent = source / "crates/apikit/src/lib.rs"
            parent.parent.mkdir(parents=True)
            parent.write_text('''#[cfg(feature = "jobs")]
pub mod jobs;
#[cfg(any(feature = "websocket", feature = "sse"))]
mod realtime;
#[cfg(not(feature = "jobs"))]
mod default_only;
#[cfg(all(test, feature = "jobs"))]
mod tests;
mod ordinary;
''')
            for name in ("jobs", "realtime", "default_only", "tests", "ordinary"):
                (parent.parent / f"{name}.rs").write_text("// fixture\n")
            with mock.patch.object(disabled, "PARENTS", ("crates/apikit/src/lib.rs",)):
                modules = disabled.selected_modules(source)
            self.assertEqual([Path(row["file"]).stem for row in modules], ["jobs", "realtime"])
            self.assertEqual(modules[1]["features"], ["websocket", "sse"])
            self.assertEqual(len({row["sentinel"] for row in modules}), 2)

    def test_positive_control_rejects_success_unrelated_failure_missing_and_echoed_sentinel(self):
        modules = [{"sentinel": "APIKIT_DISABLED_MODULE_SENTINEL_one"},
                   {"sentinel": "APIKIT_DISABLED_MODULE_SENTINEL_two"}]
        good = "\n".join("error: " + row["sentinel"] for row in modules)
        for code, text in ((0, good), (101, "error: missing crate"),
                           (101, "error: " + modules[0]["sentinel"]),
                           (101, good.replace("error: ", "source: "))):
            with self.assertRaises(ValueError):
                disabled.validate_positive_control({"returncode": code}, text, modules)
        result = disabled.validate_positive_control({"returncode": 101}, good, modules)
        self.assertEqual(result["status"], "expected_failure")
        self.assertTrue(result["every_sentinel_observed"])

    def test_isolated_snapshot_preserves_dirty_new_and_deleted_product_files_without_source_mutation(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, destination = root / "original", root / "copy"
            source.mkdir()
            (source / "benchmarks").mkdir()
            (source / "crates/demo").mkdir(parents=True)
            (source / "Cargo.toml").write_text("[workspace]\n")
            (source / "Cargo.lock").write_text("version = 4\n")
            (source / "crates/demo/source.rs").write_text("old\n")
            (source / "crates/demo/deleted.rs").write_text("delete\n")
            subprocess.run(["git", "init", "-q", str(source)], check=True)
            subprocess.run(["git", "add", "."], cwd=source, check=True)
            subprocess.run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                            "commit", "-qm", "fixture"], cwd=source, check=True)
            (source / "crates/demo/source.rs").write_text("modified\n")
            (source / "crates/demo/new.rs").write_text("new\n")
            (source / "crates/demo/deleted.rs").unlink()
            before = subprocess.check_output(["git", "status", "--porcelain"], cwd=source)
            evidence = disabled.isolated_source(source, destination)
            self.assertTrue(evidence["product_worktree_dirty"])
            self.assertEqual((destination / "crates/demo/source.rs").read_text(), "modified\n")
            self.assertEqual((destination / "crates/demo/new.rs").read_text(), "new\n")
            self.assertFalse((destination / "crates/demo/deleted.rs").exists())
            self.assertEqual(subprocess.check_output(["git", "status", "--porcelain"], cwd=source), before)
            self.assertEqual((source / "crates/demo/source.rs").read_text(), "modified\n")

    def test_outputs_overlapping_source_are_rejected_before_build_or_copy(self):
        with tempfile.TemporaryDirectory() as temporary:
            source = Path(temporary)
            args = ["check_disabled_modules.py", "--source", str(source), "--out", str(source / "output")]
            with mock.patch("sys.argv", args), mock.patch.object(disabled, "isolated_source") as isolate:
                with self.assertRaises(SystemExit):
                    disabled.main()
                isolate.assert_not_called()

    def test_idle_comparison_retains_zero_ticks_without_a_percentage_claim(self):
        report = {"variant_provenance": {"disabled": {}, "unused": {}}, "runs": []}
        for name in report["variant_provenance"]:
            for trial in range(6):
                report["runs"].append({"variant": name, "trial": trial,
                    "process_start_to_listen_seconds": .02, "application_startup_seconds": .01,
                    "startup_rss_bytes": 10000, "idle_peak_sampled_rss_bytes": 12000,
                    "kernel_threads_peak": 3, "file_descriptors_peak": 10,
                    "idle_cpu_ticks": 0, "startup_cpu_ticks": 0})
        original = copy.deepcopy(report)
        row = idle.comparisons(report)[0]
        self.assertIsNone(row["cpu_percent_effect"])
        self.assertEqual(row["effects"]["startup_rss_bytes"]["ci_percent"], [0, 0])
        self.assertTrue(all(value["idle_cpu_ticks_difference"] == 0 for value in row["absolute_cpu_tick_differences"]))
        self.assertEqual(row["direct_axum_target_acceptance"], "not_applicable")
        self.assertEqual(report, original)
        report["runs"].pop()
        with self.assertRaises(ValueError):
            idle.comparisons(report)

    def test_live_owned_snapshot_reports_kernel_counts_and_memory_without_task_inference(self):
        value = idle.snapshot(os.getpid())
        self.assertGreaterEqual(value["kernel_threads"], 1)
        self.assertGreater(value["rss_bytes"], 0)
        self.assertEqual(value["file_descriptors"], sum(value["descriptor_counts"].values()))
        self.assertNotIn("tokio_tasks", value)
        self.assertIsInstance(value["cpu_ticks"], int)


if __name__ == "__main__":
    unittest.main()
