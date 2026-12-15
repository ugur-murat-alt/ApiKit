"""Reject incomplete/failed advanced probes without executing Cargo or services."""
import copy
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest

import build_probe
import run_module_probes as probes


def completed_registry():
    spec = probes.scenarios()[0]
    sample = {"rss_bytes": 8192, "lifetime_peak_rss_bytes": 12288,
              "rss_anonymous_bytes": 4096, "rss_file_bytes": 4096, "rss_shared_bytes": 0,
              "user_cpu_ticks": 4, "system_cpu_ticks": 2}
    payload = {"schema_version": 1, "measurement_contract": probes.MODULE_CONTRACT,
               "scenario": spec["scenario"], "operations": spec["operations"], "warmup_operations": spec["warmup"],
               "payload_bytes_requested": spec["payload_bytes"], "postgres_fixture_opt_in": False,
               "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified",
               "runtime": "fixture", "cpu_scope": "probe process, including sampling overhead",
               "timed_loop_scope": "includes checks", "comparison_lane": "previous APIKit",
               "cpu_ticks_per_second": 100,
               "observation": {"registered_resources": 0, "resources_started_and_stopped": 0,
                   "cleanup_elapsed_ns": 5, "measurement": {"completed_operations": spec["operations"],
                   "elapsed_ns": 1_000_000, "ns_per_completed_operation": 10.0,
                   "process_before": sample, "process_after": copy.deepcopy(sample)}}}
    return spec, payload


class ModuleProbeTests(unittest.TestCase):
    def test_selected_probe_still_binds_rust_dependencies_and_active_features(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            folder = root / "benchmarks/apikit"
            folder.mkdir(parents=True)
            manifest, code = folder / "Cargo.toml", folder / "probe.rs"
            code.write_text("fn main() {}")
            base = b'[dependencies]\na="1"\n[features]\nused = ["apikit/used"]\n'
            unused = b'other = ["apikit/other"]\n'

            def digest(data, selected=None):
                manifest.write_bytes(data)
                return build_probe.digest_paths(root, [manifest, code], module_features=selected)

            original = digest(base, ["used"])
            self.assertNotEqual(digest(base), digest(base + unused))
            self.assertEqual(original, digest(base + unused, ["used"]))
            for changed in (base.replace(b'"1"', b'"2"'), base.replace(b'apikit/used', b'apikit/other'),
                            base + unused.replace(b'apikit/other', b'apikit/used')):
                self.assertNotEqual(original, digest(changed, ["used"]))
            code.write_text("fn main() { panic!() }")
            self.assertNotEqual(original, digest(base, ["used"]))

    def test_forwarding_exception_requires_verified_matching_module_inputs(self):
        def variant(letter):
            source = letter * 64
            return {"probe_source_sha256": source, "build": {
                "kind": "module", "probe_source_sha256": source, "builder_sha256": "a" * 64,
                "selected_module_sha256": "b" * 64, "features": "jobs",
                "cargo_artifact": {"features": ["jobs"]},
                "guarded_inputs_sha256": {"benchmarks/Cargo.toml": "f" * 64}}}

        variants = [variant("c"), variant("d")]
        probes.check_probe_sources(variants, "outbox")
        self.assertIn("source_comparison", variants[0])
        with self.assertRaises(ValueError):
            probes.check_probe_sources(variants, "grpc")
        for key, value in (("selected_module_sha256", "e" * 64), ("builder_sha256", "e" * 64),
                           ("guarded_inputs_sha256", {}), ("cargo_artifact", {"features": ["other"]}),
                           ("selected_module_sha256", None)):
            changed = copy.deepcopy(variants)
            changed[1]["build"][key] = value
            with self.subTest(key=key), self.assertRaises(ValueError):
                probes.check_probe_sources(changed, "outbox")

    def test_zero_cpu_ticks_remain_unresolved_and_positive_ticks_are_process_cost(self):
        spec, payload = completed_registry()
        row = probes.validate_result(payload, spec, 100)
        self.assertEqual(row["process_cpu_ticks_delta"], 0)
        self.assertEqual(row["cpu_ticks_status"], "unresolved_zero_ticks")
        self.assertIsNone(row["process_cpu_us_per_completed_operation"])
        payload["observation"]["measurement"]["process_after"]["user_cpu_ticks"] += 2
        row = probes.validate_result(payload, spec, 100)
        self.assertEqual(row["process_cpu_ticks_delta"], 2)
        self.assertEqual(row["process_cpu_us_per_completed_operation"], .2)
        self.assertIn("probe process", row["cpu_scope"])

    def test_wrong_counts_scope_cleanup_cpu_and_arithmetic_are_rejected(self):
        spec, original = completed_registry()
        mutations = [lambda p: p.update(scenario="jobs"),
                     lambda p: p.update(operations=True),
                     lambda p: p.update(postgres_fixture_opt_in=True),
                     lambda p: p.update(cpu_ticks_per_second=1000),
                     lambda p: p.pop("cpu_scope"),
                     lambda p: p["observation"].pop("cleanup_elapsed_ns"),
                     lambda p: p["observation"].update(resources_started_and_stopped=1),
                     lambda p: p["observation"]["measurement"].update(completed_operations=999),
                     lambda p: p["observation"]["measurement"].update(ns_per_completed_operation=float("nan")),
                     lambda p: p["observation"]["measurement"].update(ns_per_completed_operation=9),
                     lambda p: p["observation"]["measurement"]["process_after"].update(user_cpu_ticks=1)]
        for mutate in mutations:
            payload = copy.deepcopy(original)
            mutate(payload)
            with self.assertRaises(ValueError):
                probes.validate_result(payload, spec, 100)

    def test_duplicate_or_nonfinite_json_cannot_certify_a_probe(self):
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "stdout.json"
            for data in ('{"operations":1,"operations":2}', '{"elapsed_ns":NaN}', "prefix {}"):
                path.write_text(data)
                with self.assertRaises(ValueError):
                    probes.read_json(path)

    @unittest.skipUnless(os.name == "posix", "runner owns POSIX process groups")
    def test_nonzero_exit_preserves_output_and_never_accepts_success_json(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            binary = root / "fixture"
            binary.write_text('#!/usr/bin/env python3\nimport sys\nprint("{}")\nprint("fixture failed", file=sys.stderr)\nraise SystemExit(7)\n')
            binary.chmod(0o700)
            output = root / "attempt"
            with self.assertRaisesRegex(RuntimeError, "exited 7"):
                probes.execute(str(binary), probes.scenarios()[0], output, 1, 2)
            self.assertEqual(json.loads((output / "stdout.json").read_text()), {})
            self.assertIn("fixture failed", (output / "stderr.log").read_text())

    @unittest.skipUnless(os.name == "posix", "runner owns POSIX process groups")
    def test_timeout_terminates_and_joins_owned_process(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            binary = root / "fixture"
            binary.write_text('#!/usr/bin/env python3\nimport os,time\nprint(os.getpid(), flush=True)\ntime.sleep(30)\n')
            binary.chmod(0o700)
            output = root / "attempt"
            started = time.monotonic()
            with self.assertRaises(subprocess.TimeoutExpired):
                probes.execute(str(binary), probes.scenarios()[0], output, 1, .2)
            self.assertLess(time.monotonic() - started, 3)
            pid = int((output / "stdout.json").read_text())
            with self.assertRaises(ProcessLookupError):
                os.kill(pid, 0)

    def test_partial_trials_cannot_produce_a_paired_effect_and_cpu_has_no_percentage(self):
        spec = probes.scenarios()[0]
        report = {"scenarios": [spec], "trials": 6,
                  "variants": {"module": [{"label": "base"}, {"label": "head"}]}, "runs": []}
        for trial in range(6):
            for label, value in (("base", 10), ("head", 8)):
                report["runs"].append({"scenario_id": spec["id"], "trial": trial,
                                       "variant": label, "ns_per_completed_operation": value})
        result = probes.comparisons(report)[0]
        self.assertAlmostEqual(result["wall_ns_per_completed_operation"]["median_percent_change"], -20)
        self.assertIsNone(result["cpu_percentage_effect"])
        report["runs"].pop()
        with self.assertRaises(ValueError):
            probes.comparisons(report)


if __name__ == "__main__":
    unittest.main()
