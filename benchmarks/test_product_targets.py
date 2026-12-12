"""Target reporting must not turn partial or unequal measurements into success."""
import copy
import contextlib
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest

import product_targets as targets
import run


def evidence(trials=6):
    builds = {}
    for variant, package in (("raw", "apikit-bench-raw"), ("head", "apikit-bench-managed")):
        builds[variant] = {"verified": True, "build": {"package": package, "revision": "a" * 40,
            "measurement_contract": targets.FIXTURE_CONTRACT, "rustc": "same compiler",
            "cargo": "same cargo", "profile": "release", "features": "none",
            "lock_sha256": "b" * 64, "common_source_sha256": "c" * 64}}
    rows, parity = [], []
    for variant in builds:
        parity.extend([{"variant": variant, "resources": 0,
                        "checks": [{"method": method, "path": path, "status": status}
                                   for method, path, status in targets.REQUIRED_PARITY]},
                       {"variant": variant, "capacity_probe": {"capacity": 1, "rejected_while_occupied": True,
                                                               "reusable_after_timeout": True}}])
        for trial in range(trials):
            rows.append({"variant": variant, "path": "/json", "resources": 0, "trial": trial,
                         "successes": 1000, "failures": 0, "success_requests_per_second": 100,
                         "p50_ms": 1, "p99_ms": 2, "server_cpu_us_per_request": 3,
                         "rss_peak_sampled_bytes": 4096})
    report = {"runs": rows, "parity": parity, "variant_provenance": builds,
              "measurement_complete": True, "settings": {"trials": trials, "active_adapters": False}}
    report["comparisons"] = run.comparison_effects(report)
    return report


def statuses(report):
    assessment = targets.runtime_report(report)["comparisons"][0]
    return {metric["metric"]: (metric["primary"]["status"], metric["advanced"]["status"])
            for metric in assessment["metrics"]}


class ProductTargetTests(unittest.TestCase):
    def test_current_inclusive_boundaries_do_not_change_historical_strict_classifier(self):
        def observe(value, interval):
            return targets.assessment("p99_increase_percent", (15, 5), value=value,
                interval=interval, comparable=True, confidence={"level": .95, "paired_trials": 6})
        self.assertEqual(observe(5, [5, 5])["advanced"]["status"], "met")
        self.assertEqual(observe(15, [15, 15])["primary"]["status"], "met")
        self.assertEqual(observe(15, [14, 16])["primary"]["status"], "inconclusive")
        self.assertEqual(observe(16, [15.01, 17])["primary"]["status"], "missed")
        self.assertEqual(run.target_status({"ci_percent": [0, 0]}, {"ci_percent": [5, 5]}), "outside_targets")

    def test_reduction_bounds_are_reversed_and_increases_stay_negative(self):
        def observe(value, interval):
            return targets.assessment("agent_tokens_reduction_percent", (25, 50), direction="minimum",
                value=value, interval=interval, comparable=True, confidence={"level": .95, "paired_trials": 8})
        self.assertEqual(observe(25, [25, 25])["primary"]["status"], "met")
        self.assertEqual(observe(25, [24, 26])["primary"]["status"], "inconclusive")
        self.assertEqual(observe(-10, [-12, -8])["primary"]["status"], "missed")
        self.assertEqual(observe(60, [55, 65])["advanced"]["status"], "met")

    def test_throughput_sign_conversion_preserves_interval_order(self):
        effect = {"median_percent_change": -8, "ci_percent": [-11, -7], "confidence": .95, "paired_trials": 9}
        result = targets.effect_assessment("throughput_loss_percent", effect, {}, comparable=True,
                                          applicable=True, reason=None, exclusions=[])
        self.assertEqual(result["observed_percent"], 8)
        self.assertEqual(result["interval_percent"], [7, 11])
        self.assertEqual(result["primary"]["status"], "inconclusive")
        self.assertEqual(result["advanced"]["status"], "missed")

    def test_complete_matching_evidence_assesses_each_measured_metric(self):
        report = evidence()
        original = copy.deepcopy(report)
        result = statuses(report)
        for metric in targets.RUNTIME_TARGETS:
            expected = ("unverified", "unverified") if metric.startswith("allocation") else ("met", "met")
            self.assertEqual(result[metric], expected)
        self.assertEqual(result["disabled_optional_runtime_work"], ("unverified", "unverified"))
        self.assertEqual(report, original)
        version = targets.runtime_report(report)
        self.assertEqual(version["schema_version"], 1)
        self.assertEqual(version["target_set_version"], targets.TARGET_SET_VERSION)
        self.assertEqual(version["production_acceptance"], "unverified")

    def test_insufficient_trials_and_absent_metric_cannot_pass(self):
        for count in (1, 5):
            self.assertTrue(all(pair == ("unverified", "unverified") for pair in statuses(evidence(count)).values()))
        report = evidence()
        del report["comparisons"][0]["p50"]
        self.assertEqual(statuses(report)["p50_increase_percent"], ("unverified", "unverified"))

    def test_empty_features_are_explicit_data_but_missing_features_are_not(self):
        report = evidence()
        for record in report["variant_provenance"].values():
            record["build"]["features"] = []
        self.assertEqual(statuses(report)["p50_increase_percent"], ("met", "met"))
        del report["variant_provenance"]["head"]["build"]["features"]
        self.assertEqual(statuses(report)["p50_increase_percent"], ("unverified", "unverified"))

    def test_full_summary_retains_original_report_and_strict_target_fields(self):
        report = evidence()
        report["schema_version"] = 2
        for row in report["runs"]:
            row.update(p95_ms=1.5, client_cpu_percent_allocated_workers=10,
                       application_startup_seconds=.001, process_start_to_listen_seconds=.002,
                       startup_rss_bytes=4096, startup_lifetime_peak_rss_bytes=4096)
        historical = copy.deepcopy(report["comparisons"][0]["targets"])
        with tempfile.TemporaryDirectory() as temporary, contextlib.redirect_stdout(io.StringIO()):
            run.summarize(report, Path(temporary))
            saved = json.loads((Path(temporary) / "report.json").read_text())
            summary = (Path(temporary) / "summary.md").read_text()
        self.assertEqual(saved["schema_version"], 2)
        self.assertEqual(saved["comparisons"][0]["targets"], historical)
        self.assertEqual(saved["product_targets"]["target_set_version"], targets.TARGET_SET_VERSION)
        self.assertIn("Current product target observations", summary)

    def test_partial_failed_unequal_and_unproven_comparisons_cannot_pass(self):
        mutations = [lambda r: r.update(measurement_complete=False),
                     lambda r: r["runs"][0].update(failures=1),
                     lambda r: r["runs"][0].update(successes=0),
                     lambda r: r["runs"].pop(),
                     lambda r: r.update(parity=[]),
                     lambda r: r["variant_provenance"].clear(),
                     lambda r: r["variant_provenance"]["head"]["build"].update(lock_sha256="different"),
                     lambda r: r["variant_provenance"]["head"]["build"].update(features="all"),
                     lambda r: r["settings"].update(active_adapters=True)]
        for mutate in mutations:
            report = evidence()
            mutate(report)
            self.assertTrue(all(pair == ("unverified", "unverified") for pair in statuses(report).values()))

    def test_stale_effect_cannot_certify_missing_or_changed_raw_metric(self):
        mutations = [lambda r: r["runs"][0].pop("p50_ms"),
                     lambda r: r["runs"][0].update(p50_ms=0),
                     lambda r: r["runs"][0].update(p50_ms=-1),
                     lambda r: r["runs"][0].update(p50_ms=float("nan")),
                     lambda r: r["runs"][0].update(p50_ms=2),
                     lambda r: r["comparisons"][0]["p50"].update(paired_trials=100),
                     lambda r: r["comparisons"][0]["p50"].pop("trial_percent_changes")]
        for mutate in mutations:
            report = evidence()
            mutate(report)
            self.assertEqual(statuses(report)["p50_increase_percent"], ("unverified", "unverified"))

    def test_wrong_or_empty_parity_transcript_and_missing_active_failure_case_cannot_pass(self):
        report = evidence()
        report["parity"][0]["checks"] = [{}] * 10
        self.assertEqual(statuses(report)["p50_increase_percent"], ("unverified", "unverified"))
        report = evidence()
        report["settings"]["active_adapters"] = True
        for row in report["runs"]:
            row["path"] = "/schema"
        report["comparisons"][0]["path"] = "/schema"
        for variant in ("raw", "head"):
            report["variant_provenance"][variant]["build"]["features"] = "auth-api-key,cache-memory,sqlite,schema-validation"
            report["parity"].append({"variant": variant, "active_checks": [
                {"method": method, "path": path, "status": status}
                for method, path, status in targets.REQUIRED_ACTIVE_PARITY]})
        self.assertEqual(statuses(report)["p50_increase_percent"], ("met", "met"))
        report["parity"][-1]["active_checks"][-1]["status"] = 200
        self.assertEqual(statuses(report)["p50_increase_percent"], ("unverified", "unverified"))

    def test_revision_and_enabled_unused_lanes_are_not_axum_acceptance(self):
        for change, lane in (({"revision": "d" * 40}, "apikit_revision_regression"),
                             ({"features": "all"}, "enabled_unused_features")):
            report = evidence()
            report["variant_provenance"]["raw"]["build"]["package"] = "apikit-bench-managed"
            report["variant_provenance"]["head"]["build"].update(change)
            result = targets.runtime_report(report)["comparisons"][0]
            self.assertEqual(result["lane"], lane)
            self.assertTrue(all(metric["primary"]["status"] == "not_applicable" for metric in result["metrics"]))

    def test_changed_product_bytes_at_same_head_are_a_revision_comparison(self):
        report = evidence()
        before = report["variant_provenance"]["raw"]["build"]
        after = report["variant_provenance"]["head"]["build"]
        before.update(package="apikit-bench-managed", product_source_sha256="1" * 64)
        after.update(product_source_sha256="2" * 64, product_worktree_dirty=True)
        self.assertEqual(before["revision"], after["revision"])
        result = targets.runtime_report(report)["comparisons"][0]
        self.assertEqual(result["lane"], "apikit_revision_regression")
        self.assertEqual(result["comparator"]["product_source_comparison"], "content_sha256")
        self.assertTrue(all(metric["primary"]["status"] == "not_applicable" for metric in result["metrics"]))
        after["product_source_sha256"] = before["product_source_sha256"]
        after["features"] = "all"
        self.assertEqual(targets.runtime_report(report)["comparisons"][0]["lane"], "enabled_unused_features")

    def test_recorded_build_override_mismatch_or_missing_capture_cannot_pass(self):
        report = evidence()
        for record in report["variant_provenance"].values():
            record["build"]["build_environment"] = dict.fromkeys(targets.BUILD_ENVIRONMENT_KEYS)
        comparison = targets.runtime_report(report)["comparisons"][0]
        self.assertEqual(comparison["comparator"]["build_environment_evidence"]["status"], "matched_recorded_variables")
        self.assertEqual(statuses(report)["cpu_per_request_increase_percent"], ("met", "met"))
        mutations = (
            lambda item: item["build_environment"].update(RUSTFLAGS="-C target-cpu=native"),
            lambda item: item["build_environment"].update(CARGO_PROFILE_RELEASE_LTO="fat"),
            lambda item: item["build_environment"].pop("CARGO_PROFILE_RELEASE_DEBUG"),
            lambda item: item.pop("build_environment"),
            lambda item: item.update(build_environment={}),
            lambda item: item.update(build_environment=None),
        )
        for mutate in mutations:
            candidate = copy.deepcopy(report)
            mutate(candidate["variant_provenance"]["head"]["build"])
            result = targets.runtime_report(candidate)["comparisons"][0]
            self.assertEqual(result["comparator"]["build_environment_evidence"]["status"], "missing_or_mismatched")
            self.assertTrue(all(pair == ("unverified", "unverified") for pair in statuses(candidate).values()))

    def test_legacy_build_records_keep_their_explicit_historical_scope(self):
        report = evidence()
        original = copy.deepcopy(report)
        result = targets.runtime_report(report)["comparisons"][0]
        evidence_scope = result["comparator"]["build_environment_evidence"]
        self.assertEqual(evidence_scope["status"], "legacy_unrecorded")
        self.assertIn("not recorded", evidence_scope["scope"])
        self.assertEqual(statuses(report)["p50_increase_percent"], ("met", "met"))
        self.assertEqual(report, original)

    def test_nonfinite_or_invalid_confidence_has_no_success_verdict(self):
        for value, interval, confidence in ((float("nan"), [0, 0], {"level": .95, "paired_trials": 6}),
                                            (0, [0, float("inf")], {"level": .95, "paired_trials": 6}),
                                            (0, [1, 0], {"level": .95, "paired_trials": 6}),
                                            (0, [0, 0], {"level": .90, "paired_trials": 6})):
            result = targets.assessment("test", (10, 3), value=value, interval=interval,
                                        confidence=confidence, comparable=True)
            self.assertEqual(result["primary"]["status"], "unverified")

    def test_binary_provenance_requires_actual_hash_and_known_contract(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            binary = directory / "server"
            binary.write_bytes(b"fixture bytes, never executed")
            self.assertFalse(run.variant_provenance([("raw", binary)])["raw"]["verified"])
            metadata = {"package": "apikit-bench-raw", "revision": "a" * 40,
                        "measurement_contract": targets.FIXTURE_CONTRACT,
                        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
            (directory / "build.json").write_text(json.dumps(metadata))
            self.assertTrue(run.variant_provenance([("raw", binary)])["raw"]["verified"])
            binary.write_bytes(b"different binary")
            self.assertFalse(run.variant_provenance([("raw", binary)])["raw"]["verified"])

    def test_single_allocation_difference_remains_unverified_even_when_lower(self):
        report = evidence()
        report["runs"] = [{"variant": variant, "path": "/resources", "resources": 0,
                           "marginal_allocations_per_request": value} for variant, value in (("raw", 10), ("head", 5))]
        metric = targets.allocation_report(report)["comparisons"][0]["metrics"][0]
        self.assertEqual(metric["observed_percent"], -50)
        self.assertEqual(metric["primary"]["status"], "unverified")
        report["runs"][0]["marginal_allocations_per_request"] = 0
        metric = targets.allocation_report(report)["comparisons"][0]["metrics"][0]
        self.assertIsNone(metric["observed_percent"])
        self.assertEqual(metric["primary"]["status"], "unverified")

    def test_active_allocation_features_keep_the_active_lane(self):
        report = evidence()
        report.pop("settings")
        report["active_adapters"] = True
        report["variant_provenance"]["raw"]["build"]["package"] = "apikit-bench-managed"
        report["variant_provenance"]["head"]["build"]["features"] = "all"
        report["runs"] = [{"variant": variant, "path": "/schema", "resources": 0,
                           "marginal_allocations_per_request": 10} for variant in ("raw", "head")]
        comparison = targets.allocation_report(report)["comparisons"][0]
        self.assertEqual(comparison["lane"], "active_feature_comparison")
        self.assertEqual(comparison["metrics"][0]["primary"]["status"], "not_applicable")

    def test_source_reporting_is_additive_and_unequal_scope_never_passes(self):
        path = Path(__file__).resolve().parents[1] / "examples/orders-inventory/measurements/code-volume.json"
        historical = json.loads(path.read_text())
        before = copy.deepcopy(historical)
        result = targets.code_report(historical)
        self.assertEqual(historical, before)
        self.assertEqual(result["metrics"][0]["primary"]["status"], "unverified")
        historical["comparison"]["apikit_infrastructure_lines"] = 1
        self.assertEqual(targets.code_report(historical)["metrics"][0]["advanced"]["status"], "unverified")
        for metric in result["metrics"][1:]:
            self.assertIsNone(metric["observed_percent"])
            self.assertEqual(metric["primary"]["status"], "unverified")

    def test_current_source_measurement_keeps_legacy_math_and_authored_configuration(self):
        script = Path(__file__).resolve().parents[1] / "examples/orders-inventory/scripts/measure_code.py"
        spec = importlib.util.spec_from_file_location("measure_code", script)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        result = module.measure()
        comparison = result["comparison"]
        ratio = 100 * (1 - comparison["apikit_infrastructure_lines"] / comparison["axum_infrastructure_lines"])
        self.assertEqual(result["measurement_version"], 1)
        self.assertEqual(comparison["arithmetic_80_percent_threshold_met"], ratio >= 80)
        self.assertEqual(comparison["infrastructure_reduction_percent"], round(ratio, 2))
        burden = result["product_targets"]["authored_infrastructure_burden"]["counts"]
        for implementation in ("apikit", "axum"):
            categories = result["categories"]
            expected = categories[f"{implementation}_infrastructure"]["code_lines"] + categories[f"{implementation}_configuration"]["code_lines"]
            self.assertEqual(burden[implementation]["nonblank_noncomment_lines"], expected)


if __name__ == "__main__":
    unittest.main()
