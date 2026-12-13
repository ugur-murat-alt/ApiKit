"""Repeated-allocation acceptance rejects failed/partial/unequal/stale evidence."""
import copy
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

import profile_http_allocations as allocations
import product_targets
import run


def point(count, blocks=40):
    return {"requests": count, "completed_requests": count, "warmup_requests": 100,
            "failures": 0, "allocation_blocks": 10000 + blocks * count,
            "allocated_bytes": 100000 + blocks * 300 * count,
            "peak_live_bytes": 50000, "peak_live_blocks": 100,
            "exit_live_bytes": 5000, "exit_live_blocks": 10}


def evidence(trials=6):
    provenance, rows, parity = {}, [], []
    for variant, package, blocks in (("raw", "apikit-bench-raw", 40), ("base", "apikit-bench-managed", 46),
                                    ("head", "apikit-bench-managed", 42)):
        provenance[variant] = {"verified": True, "build": {"package": package,
            "revision": ("b" if variant == "base" else "a") * 40,
            "measurement_contract": product_targets.FIXTURE_CONTRACT,
            "rustc": "compiler", "cargo": "cargo", "profile": "release", "features": "none",
            "lock_sha256": "c" * 64, "common_source_sha256": "d" * 64}}
        parity.extend([{"variant": variant, "resources": 0,
            "checks": [{"method": method, "path": path, "status": status}
                       for method, path, status in product_targets.REQUIRED_PARITY]},
            {"variant": variant, "capacity_probe": {"capacity": 1, "rejected_while_occupied": True,
                                                      "reusable_after_timeout": True}}])
        for trial in range(trials):
            samples = [point(100, blocks), point(200, blocks)]
            rows.append({"variant": variant, "path": "/json", "resources": 0, "trial": trial,
                         "samples": samples, **allocations.marginal_result(samples, None, 100)})
    return {"variant_provenance": provenance, "runs": rows, "parity": parity,
            "settings": {"trials": trials, "requests": 100, "active_adapters": False},
            "measurement_complete": True, "scenarios": [["/json", 0]], "allocation_limitations": []}


def head_comparison(report):
    return next(row for row in allocations.allocation_assessments(report)["comparisons"]
                if row["comparator"]["reference"] == "raw" and row["comparator"]["candidate"] == "head")


class HttpAllocationTests(unittest.TestCase):
    def test_all_nine_profiles_are_covered_without_crossing_feature_scope(self):
        self.assertEqual(len(allocations.scenarios(False)), 5)
        self.assertEqual(len(allocations.scenarios(True)), 4)
        self.assertEqual(allocations.scenarios(False, ["/resources"]), [("/resources", 0), ("/resources", 32)])
        with self.assertRaisesRegex(ValueError, "fixture"):
            allocations.scenarios(False, ["/auth"])

    def test_instrumented_echo_posts_and_validates_the_complete_payload(self):
        server = SimpleNamespace(port=12345, resources=0)
        connection, response = mock.Mock(), mock.Mock()
        response.status = 200
        response.read.return_value = run.PAYLOAD_BYTES
        connection.getresponse.return_value = response
        with mock.patch.object(run.http.client, "HTTPConnection", return_value=connection):
            run.instrument_requests(server, "/echo", 2)
        self.assertEqual(connection.request.call_count, 102)
        connection.request.assert_called_with("POST", "/echo", body=run.PAYLOAD_BYTES,
                                               headers={"Content-Type": "application/json"})
        response.read.assert_called_with(run.MAX_BODY + 1)
        connection.close.assert_called_once()

    def test_instrumented_invalid_echo_is_a_failure_and_releases_the_connection(self):
        connection, response = mock.Mock(), mock.Mock()
        response.status = 405
        response.read.return_value = b"wrong method"
        connection.getresponse.return_value = response
        with mock.patch.object(run.http.client, "HTTPConnection", return_value=connection):
            with self.assertRaisesRegex(ValueError, "405"):
                run.instrument_requests(SimpleNamespace(port=12345, resources=0), "/echo", 2)
        connection.close.assert_called_once()

    def test_repeated_raw_and_previous_revision_comparisons_stay_separate(self):
        report = evidence()
        original = copy.deepcopy(report)
        result = allocations.allocation_assessments(report)
        head = head_comparison(report)
        self.assertEqual(head["metrics"][0]["primary"]["status"], "met")
        self.assertEqual(head["effects"]["allocations"]["paired_trials"], 6)
        prior = next(row for row in result["comparisons"] if row["lane"] == "apikit_revision_regression")
        self.assertLess(prior["effects"]["allocations"]["ci_percent"][1], 0)
        self.assertEqual(prior["metrics"][0]["primary"]["status"], "not_applicable")
        self.assertEqual(result["target_set_version"], product_targets.TARGET_SET_VERSION)
        self.assertEqual(report, original)

    def test_one_or_five_pairs_remain_unverified(self):
        for trials in (1, 5):
            head = head_comparison(evidence(trials))
            self.assertIsNone(head["effects"]["allocations"]["ci_percent"])
            self.assertEqual(head["metrics"][0]["primary"]["status"], "unverified")

    def test_partial_duplicate_failed_unequal_stale_and_missing_parity_cannot_pass(self):
        mutations = [lambda r: r.update(measurement_complete=False),
                     lambda r: r["runs"].pop(),
                     lambda r: r["runs"][-1].update(trial=0),
                     lambda r: r["runs"][-1].update(failures=1),
                     lambda r: r["runs"][-1]["samples"][0].update(completed_requests=99),
                     lambda r: r["runs"][-1]["samples"][0].update(warmup_requests=101),
                     lambda r: r["runs"][-1]["samples"][0].update(allocation_blocks=-1),
                     lambda r: r["runs"][-1].update(marginal_allocations_per_request=1),
                     lambda r: r["runs"][-1].pop("samples"),
                     lambda r: r.update(parity=[]),
                     lambda r: r["variant_provenance"]["head"]["build"].update(features="all")]
        for mutate in mutations:
            report = evidence()
            mutate(report)
            self.assertEqual(head_comparison(report)["metrics"][0]["primary"]["status"], "unverified")

    def test_nonpositive_total_slope_fails_without_erasing_raw_points(self):
        points = [point(100), point(200)]
        points[1]["allocation_blocks"] = points[0]["allocation_blocks"] - 1
        original = copy.deepcopy(points)
        with self.assertRaisesRegex(ValueError, "nonpositive"):
            allocations.marginal_result(points, None, 100)
        self.assertEqual(points, original)

    def test_negative_stack_noise_is_retained_and_reconciles(self):
        points = [point(100), point(200)]
        before = {"noise": (10, 100), "request": (0, 0)}
        after = {"noise": (9, 90), "request": (4001, 1200010)}
        result = allocations.marginal_result(points, [before, after], 100)
        negative = next(row for row in result["marginal_stacks"] if row["stack"] == "noise")
        self.assertLess(negative["allocations_per_request"], 0)
        self.assertEqual(sum(row["bytes_per_request"] for row in result["marginal_stacks"]), 12000)
        with self.assertRaisesRegex(ValueError, "reconcile"):
            allocations.marginal_result(points, [before, before], 100)

    def test_existing_output_is_preserved_before_any_profiling(self):
        with tempfile.TemporaryDirectory() as temporary:
            out = Path(temporary)
            marker = out / "failed-attempt.json"
            marker.write_text('{"failed":true}\n')
            args = ["profile_http_allocations.py", "--variant", "raw=/missing", "--variant", "head=/missing",
                    "--out", str(out)]
            with mock.patch("sys.argv", args), mock.patch.object(allocations, "preserve_variants") as preserve:
                with self.assertRaises(SystemExit):
                    allocations.main()
                preserve.assert_not_called()
            self.assertEqual(marker.read_text(), '{"failed":true}\n')

    def test_missing_instrument_records_failure_with_no_allocation_acceptance(self):
        with tempfile.TemporaryDirectory() as temporary:
            args = ["profile_http_allocations.py", "--variant", "raw=/missing", "--variant", "head=/missing",
                    "--out", temporary]
            with mock.patch("sys.argv", args), mock.patch.object(allocations.shutil, "which", return_value=None):
                with self.assertRaisesRegex(FileNotFoundError, "DHAT"):
                    allocations.main()
            report = json.loads((Path(temporary) / "allocations.json").read_text())
            self.assertFalse(report["measurement_complete"])
            self.assertIn("FileNotFoundError", report["failure"])
            self.assertEqual(report["runs"], [])
            self.assertEqual(report["product_targets"]["comparisons"], [])


if __name__ == "__main__":
    unittest.main()
