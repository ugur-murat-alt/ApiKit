"""Measurement math/parser regressions; no external server or Cargo invocation."""
import asyncio
import json
from pathlib import Path
import tempfile
import time
import multiprocessing
from types import SimpleNamespace
import unittest
import run
import prepare_baseline
import build


class MeasurementTests(unittest.TestCase):
    def test_rotation_balances_every_variant_position(self):
        for values in (("raw", "base", "head"), ("default", "optional")):
            orders = [run.balanced_order(values, trial) for trial in range(2 * len(values))]
            for position in range(len(values)):
                self.assertEqual(sorted(order[position] for order in orders), sorted(values * 2))
        self.assertEqual(len({tuple(run.balanced_order(["raw", "base", "head"], trial)) for trial in range(6)}), 6)

    def test_paired_effect_uses_pairs_not_ratio_of_unpaired_medians(self):
        reference = [{"trial": index, "rate": value} for index, value in enumerate([1, 10, 100, 1, 10, 100])]
        candidate = [{"trial": index, "rate": value} for index, value in enumerate([2, 30, 100, 2, 30, 100])]
        effect = run.paired_effect(reference, candidate, "rate", resamples=2000)
        self.assertEqual(effect["median_percent_change"], 100)
        self.assertEqual(effect["paired_trials"], 6)
        self.assertEqual(effect, run.paired_effect(reference, list(reversed(candidate)), "rate", resamples=2000))
        self.assertLessEqual(effect["ci_percent"][0], effect["median_percent_change"])
        self.assertGreaterEqual(effect["ci_percent"][1], effect["median_percent_change"])

    def test_bootstrap_does_not_manufacture_precision_from_fewer_than_six_trials(self):
        rows = [{"trial": index, "rate": 42} for index in range(5)]
        effect = run.paired_effect(rows, rows, "rate")
        self.assertIsNone(effect["ci_percent"])
        self.assertEqual(run.target_status(effect, effect), "insufficient_trials")
        rows.append({"trial": 5, "rate": 42})
        effect = run.paired_effect(rows, rows, "rate", resamples=1000)
        self.assertEqual(effect["ci_percent"], [0, 0])
        self.assertEqual(run.target_status(effect, effect), "within_targets")

    def test_target_status_requires_both_intervals_within_budget(self):
        effect = lambda lower, upper: {"ci_percent": [lower, upper]}
        self.assertEqual(run.target_status(effect(-2.99, 0), effect(0, 4.99)), "within_targets")
        self.assertEqual(run.target_status(effect(-3, 0), effect(0, 5)), "inconclusive")
        self.assertEqual(run.target_status(effect(-3, -3), effect(0, 4)), "outside_targets")
        self.assertEqual(run.target_status(effect(0, 0), effect(5, 5)), "outside_targets")
        self.assertEqual(run.target_status(effect(-4, -3.1), effect(0, 5)), "outside_targets")
        self.assertEqual(run.target_status(effect(0, 1), effect(5.1, 8)), "outside_targets")
        self.assertEqual(run.target_status(effect(-4, 0), effect(0, 6)), "inconclusive")

    def test_pairs_reject_missing_duplicate_nonpositive_and_nonfinite_values(self):
        rows = [{"trial": 0, "rate": 10}, {"trial": 1, "rate": 20}]
        for candidate in (rows[:1], [rows[0], rows[0]], [{"trial": 0, "rate": 0}, rows[1]],
                          [{"trial": 0, "rate": float("nan")}, rows[1]]):
            with self.assertRaises(ValueError):
                run.paired_effect(rows, candidate, "rate")

    def test_active_wire_requests_and_scenario_bounds(self):
        self.assertIn(run.FIXTURE_KEY.encode(), run.request_bytes("/auth"))
        self.assertTrue(run.request_bytes("/schema").startswith(b"POST /schema HTTP/1.1"))
        self.assertEqual(run.expected_body("/sql", 0), b'{"value":42}')
        self.assertEqual(run.profile_scenarios(SimpleNamespace(active=True, quick=False)), [(path, 0) for path in run.ACTIVE_PATHS])
        self.assertEqual(run.profile_scenarios(SimpleNamespace(active=True, quick=False), instructions=True), [("/schema", 0)])

    def test_callgrind_event_columns_are_respected_and_empty_profiles_rejected(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "callgrind.out"
            path.write_text("events: Dr Ir Dw\nsummary: 13 1234 12\n")
            self.assertEqual(run.callgrind_instructions(path), 1234)
            for contents in ("events: Ir\nsummary: 0\n", "events: Ir Dr\nsummary: 123\n", "events: Dr\nsummary: 123\n"):
                path.write_text(contents)
                with self.assertRaises(ValueError):
                    run.callgrind_instructions(path)

    def test_dhat_stack_differences_remove_addresses_and_keep_negative_noise(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "dhat.json"
            path.write_text(json.dumps({"ftbl": ["0xABC: clone (src/state.rs:42)"],
                                        "pps": [{"fs": [0], "tbk": 10, "tb": 100}]}))
            before = run.allocation_attribution(path)
            path.write_text(json.dumps({"ftbl": ["0xDEF: clone (src/state.rs:42)"],
                                        "pps": [{"fs": [0], "tbk": 8, "tb": 80}]}))
            after = run.allocation_attribution(path)
        result = run.marginal_allocation_stacks(before, after, 2)
        self.assertEqual(result, [{"stack": "clone (src/state.rs:42)", "allocations_per_request": -1, "bytes_per_request": -10}])

    def test_harness_digest_includes_new_rust_modules(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "apikit/src"
            source.mkdir(parents=True)
            (root / "common.rs").write_text("shared")
            (source / "main.rs").write_text("main")
            before = build.harness_digest(root, "apikit")
            (source / "active.rs").write_text("active workloads")
            self.assertNotEqual(before, build.harness_digest(root, "apikit"))
            current = build.harness_digest(root, "apikit")
            (root / "README.md").write_text("not executable")
            self.assertEqual(current, build.harness_digest(root, "apikit"))

    def test_exact_nearest_rank_percentiles_and_empty_rejection(self):
        values = [index * 1_000_000 for index in range(1, 101)]
        self.assertEqual(run.percentile(values, .50), 50)
        self.assertEqual(run.percentile(values, .95), 95)
        self.assertEqual(run.percentile(values, .99), 99)
        with self.assertRaises(ValueError):
            run.percentile([], .5)

    def test_owned_variant_labels_are_bounded(self):
        with self.assertRaises(ValueError):
            run.variants(["../../bad=/tmp/binary"])
        with self.assertRaises(ValueError):
            run.variants(["same=/tmp/a", "same=/tmp/b"])

    def test_dhat_global_peak_is_not_sum_of_individual_peaks(self):
        points = [dict(tb=100, tbk=5, gb=30, gbk=2, eb=10, ebk=1, mb=90),
                  dict(tb=200, tbk=8, gb=20, gbk=1, eb=0, ebk=0, mb=190)]
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "dhat.json"
            path.write_text(json.dumps({"dhatFileVersion": 2, "mode": "heap", "pps": points}))
            result = run.dhat_totals(path)
        self.assertEqual(result["peak_live_bytes"], 50)
        self.assertEqual(result["allocation_blocks"], 13)
        self.assertEqual(result["allocated_bytes"], 300)
        self.assertEqual(result["exit_live_bytes"], 10)

    def test_registry_audit_includes_checksum_and_ignores_path_edges(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "Cargo.lock"
            path.write_text('[[package]]\nname="local"\nversion="0.1.0"\n\n[[package]]\nname="remote"\nversion="1.0.0"\nsource="registry+test"\nchecksum="abc"\n')
            self.assertEqual(prepare_baseline.registry_solution(path), [("remote", "1.0.0", "registry+test", "abc")])
            self.assertEqual(set(prepare_baseline.path_packages(path)), {"local"})

    def test_benchmark_all_features_covers_combined_product(self):
        build.validate_forwarded_features(Path(__file__).resolve().parent)

    def test_baseline_audit_only_prunes_candidate_inactive_pins(self):
        common = ("common", "1.0.0", "registry+test", "abc")
        schema = ("schema", "2.0.0", "registry+test", "def")
        self.assertEqual(prepare_baseline.audit_registry_pins([common], [common, schema], [common], [common]), ([schema], []))
        with self.assertRaises(ValueError):
            prepare_baseline.audit_registry_pins([common], [common, schema], [common], [common, schema])
        for changed in (("common", "1.0.1", "registry+test", "abc"),
                        ("common", "1.0.0", "registry+test", "changed"),
                        ("common", "1.0.0", "registry+other", "abc")):
            with self.assertRaises(ValueError):
                prepare_baseline.audit_registry_pins([changed], [common, schema], [changed], [common])

    def test_inactive_driver_upgrade_keeps_both_measured_graphs_pinned(self):
        common = ("runtime", "1.0.0", "registry+test", "abc")
        old_driver = ("driver", "0.8.6", "registry+test", "old")
        new_driver = ("driver", "0.9.1", "registry+test", "new")
        baseline, candidate = [common, old_driver], [common, new_driver]
        self.assertEqual(prepare_baseline.audit_registry_pins(baseline, candidate, [common], [common]),
                         ([new_driver], [old_driver]))
        active_other_major = ("driver", "1.0.0", "registry+test", "active")
        active = [common, active_other_major]
        self.assertEqual(prepare_baseline.audit_registry_pins(baseline + [active_other_major],
                         candidate + [active_other_major], active, active), ([new_driver], [old_driver]))
        for baseline_active, candidate_active in ((baseline, [common]), ([common], candidate)):
            with self.assertRaises(ValueError):
                prepare_baseline.audit_registry_pins(baseline, candidate, baseline_active, candidate_active)

    def test_inactive_reconciliation_still_rejects_integrity_or_source_drift(self):
        common = ("runtime", "1.0.0", "registry+test", "abc")
        driver = ("driver", "0.9.1", "registry+test", "original")
        for changed in (("driver", "0.9.1", "registry+test", "changed"),
                        ("driver", "0.8.6", "registry+other", "older")):
            with self.assertRaises(ValueError):
                prepare_baseline.audit_registry_pins([common, changed], [common, driver], [common], [common])
        with self.assertRaises(ValueError):
            prepare_baseline.audit_registry_pins([common], [common], [common, driver], [common])

    def test_baseline_workspace_drops_only_unmeasured_raw_member(self):
        with tempfile.TemporaryDirectory() as temporary:
            workspace = Path(temporary)
            (workspace / "apikit").mkdir()
            manifest = workspace / "Cargo.toml"
            source = '[workspace]\nmembers = ["raw", "apikit"]\nresolver = "2"\n'
            manifest.write_text(source)
            (workspace / "apikit/Cargo.toml").write_text('[dependencies]\napikit = { path = "../../crates/apikit" }\n')
            result = prepare_baseline.reconcile_baseline_workspace(workspace)
            self.assertEqual(result["original_workspace_manifest"], source)
            self.assertEqual(result["removed_unmeasured_members"], ["raw"])
            self.assertEqual(manifest.read_text(), source.replace('["raw", "apikit"]', '["apikit"]'))
            manifest.write_text(source.replace('["raw", "apikit"]', '["raw", "apikit", "unknown"]'))
            with self.assertRaises(ValueError):
                prepare_baseline.reconcile_baseline_workspace(workspace)
            manifest.write_text(source)
            (workspace / "apikit/Cargo.toml").write_text('[dependencies]\nraw = { package = "apikit-bench-raw", path = "../raw" }\n')
            with self.assertRaises(ValueError):
                prepare_baseline.reconcile_baseline_workspace(workspace)
            self.assertEqual(manifest.read_text(), source)

    def test_baseline_reconciles_only_unavailable_feature_forwarding(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            product = root / "crates/apikit/Cargo.toml"
            fixture = root / "benchmarks/apikit/Cargo.toml"
            product.parent.mkdir(parents=True)
            fixture.parent.mkdir(parents=True)
            product_source = '[features]\ndefault = []\nmacros = ["dep:macros"]\n'
            product.write_text(product_source)
            fixture.write_text('[features]\ndefault = []\nmacros = ["apikit/macros"]\nschema-validation = ["apikit/schema-validation"]\n')
            removed = prepare_baseline.reconcile_forwarded_features(root / "benchmarks")
            self.assertEqual(removed, {"schema-validation": ["apikit/schema-validation"]})
            self.assertEqual(product.read_text(), product_source)
            build.validate_forwarded_features(root / "benchmarks")
            fixture.write_text('[features]\ndefault = ["schema-validation"]\nmacros = ["apikit/macros"]\nschema-validation = ["apikit/schema-validation"]\n')
            with self.assertRaises(ValueError):
                prepare_baseline.reconcile_forwarded_features(root / "benchmarks")

    def test_problem_equivalence_requires_exact_static_fields(self):
        headers = {"x-request-id": "fixture", "content-type": "application/problem+json"}
        body = {"type": "about:blank", "title": "Method Not Allowed", "status": 405,
                "code": "method_not_allowed", "detail": "Method is not allowed for this route.",
                "instance": "urn:uuid:fixture", "request_id": "fixture"}
        run.assert_problem(405, headers, json.dumps(body).encode())
        body["detail"] = "Different detail"
        with self.assertRaises(AssertionError):
            run.assert_problem(405, headers, json.dumps(body).encode())

    def test_active_problem_parity_requires_exact_contract_and_fresh_correlation(self):
        request_id = "12345678-1234-4234-8234-123456789abc"
        headers = {"x-request-id": request_id, "content-type": "application/problem+json",
                   "traceparent": "00-" + "a" * 32 + "-" + "b" * 16 + "-00"}
        body = {"type": "about:blank", "title": "Unauthorized", "status": 401,
                "code": "authentication_required", "detail": "Valid authentication credentials are required.",
                "instance": "urn:uuid:" + request_id, "request_id": request_id}
        run.assert_correlation(headers)
        run.assert_problem(401, headers, json.dumps(body).encode(), "authentication_required")
        for field, value in (("code", "unauthorized"), ("request_id", "untrusted-input"), ("extra", "handler secret")):
            with self.assertRaises(AssertionError):
                run.assert_problem(401, headers, json.dumps(dict(body, **{field: value})).encode(), "authentication_required")
        with self.assertRaises(AssertionError):
            run.assert_correlation(dict(headers, traceparent="untrusted-input"))

    def test_worker_failure_cleanup_does_not_wait_for_worker_body(self):
        process = multiprocessing.get_context("spawn").Process(target=time.sleep, args=(60,))
        process.start()
        started = time.monotonic()
        run.stop_workers([process])
        self.assertLess(time.monotonic() - started, 5)
        with self.assertRaises(ValueError):
            process.is_alive()

    def test_response_parser_supports_bounded_exact_and_chunked_bodies(self):
        async def parse(raw):
            reader = asyncio.StreamReader()
            reader.feed_data(raw)
            reader.feed_eof()
            return await run.read_response(reader)
        self.assertEqual(asyncio.run(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc")), (200, b"abc"))
        self.assertEqual(asyncio.run(parse(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\n2\r\nbc\r\n0\r\n\r\n")), (200, b"abc"))
        with self.assertRaises(ValueError):
            asyncio.run(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n"))
        with self.assertRaises(asyncio.IncompleteReadError):
            asyncio.run(parse(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\na"))


if __name__ == "__main__":
    unittest.main()
