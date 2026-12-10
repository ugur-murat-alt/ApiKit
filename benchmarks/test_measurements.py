"""Measurement math/parser regressions; no external server or Cargo invocation."""
import asyncio
import json
from pathlib import Path
import tempfile
import time
import multiprocessing
import unittest
import run
import prepare_baseline
import build


class MeasurementTests(unittest.TestCase):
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
