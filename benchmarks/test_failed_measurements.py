"""A failed trial retains its observations and can never become a valid run."""
import gzip
import json
from pathlib import Path
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest import mock

import run


class FailedMeasurementTests(unittest.TestCase):
    def test_failed_response_retains_latency_cpu_errors_and_process_samples(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            parent, child, process = mock.Mock(), mock.Mock(), mock.Mock()
            context = mock.Mock()
            context.Pipe.return_value = (parent, child)
            context.Process.return_value = process
            result = {"samples_ns": [1000, 2000], "failures": 1, "errors": ["status/body mismatch: 500"],
                      "clients": 1, "max_start_lag_seconds": 0, "finished_at": time.monotonic() + 2,
                      "client_cpu_seconds": .01}
            parent.recv.side_effect = [{"kind": "ready"}, {"kind": "result", "result": result}]
            samples = [{"cpu_seconds": 1, "rss_bytes": 4096, "lifetime_peak_rss_bytes": 4096},
                       {"cpu_seconds": 2, "rss_bytes": 8192, "lifetime_peak_rss_bytes": 8192}]
            with mock.patch.object(run.multiprocessing, "get_context", return_value=context), \
                    mock.patch.object(run, "wait_connections", side_effect=lambda pending, timeout: list(pending)), \
                    mock.patch.object(run, "process_usage", side_effect=samples), \
                    mock.patch.object(run, "process_memory", return_value={"scope": "test memory snapshot"}), \
                    mock.patch.object(run, "stop_workers") as stop:
                with self.assertRaisesRegex(RuntimeError, "2 successes, 1 failures"):
                    run.measure(SimpleNamespace(port=12345, resources=0, process=SimpleNamespace(pid=123)),
                                "/json", 1, 1, 1, output)
                stop.assert_called_once_with([process])
            with gzip.open(output / "latencies-ns.json.gz", "rt") as source:
                self.assertEqual(json.load(source), [1000, 2000])
            attempt = json.loads((output / "attempt.json").read_text())
            self.assertEqual(attempt["status"], "failed")
            self.assertEqual(attempt["recorded_response_failures"], 1)
            self.assertEqual(attempt["worker_results"][0]["errors"], result["errors"])
            self.assertEqual(attempt["process_snapshots"]["after"]["cpu_seconds"], 2)
            self.assertTrue((output / "process-samples.json").is_file())
            self.assertFalse((output / "result.json").exists())

    def test_readiness_failure_is_recorded_before_any_response_and_workers_are_stopped(self):
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary)
            parent, child, process = mock.Mock(), mock.Mock(), mock.Mock()
            context = mock.Mock()
            context.Pipe.return_value = (parent, child)
            context.Process.return_value = process
            parent.recv.return_value = {"kind": "error", "reason": "fixture connection refused"}
            with mock.patch.object(run.multiprocessing, "get_context", return_value=context), \
                    mock.patch.object(run, "wait_connections", side_effect=lambda pending, timeout: list(pending)), \
                    mock.patch.object(run, "stop_workers") as stop:
                with self.assertRaisesRegex(RuntimeError, "failed before start"):
                    run.measure(SimpleNamespace(port=12345, resources=0), "/json", 1, 1, 1, output)
                stop.assert_called_once_with([process])
            attempt = json.loads((output / "attempt.json").read_text())
            self.assertEqual(attempt["status"], "failed")
            self.assertEqual(attempt["successful_response_samples"], 0)
            self.assertIn("fixture connection refused", attempt["failure"])
            self.assertIsNone(attempt["process_snapshots"]["before"])

    def test_startup_and_shutdown_failures_keep_an_attempt_without_promoting_or_retrying_it(self):
        for phase in ("startup", "shutdown"):
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as temporary:
                output = Path(temporary)
                args = SimpleNamespace(out=output, variant=["raw=/unused"], trials=1, seconds=1,
                    warmup=1, concurrency=1, client_workers=1, active=False, quick=True)
                class Fixture:
                    def __init__(self, binary, directory, **options):
                        self.capacity = options.get("capacity")
                        self.port = 12345
                        self.startup_seconds = self.application_startup_seconds = .01
                        self.startup_usage = {"rss_bytes": 4096, "lifetime_peak_rss_bytes": 4096}
                        self.startup_memory = {}
                    def __enter__(self):
                        if phase == "startup":
                            raise RuntimeError("owned fixture startup failed")
                        return self
                    def __exit__(self, *exception):
                        if self.capacity != 1:
                            raise RuntimeError("owned fixture shutdown failed")
                with mock.patch.object(run, "Server", side_effect=Fixture) as server, \
                        mock.patch.object(run, "variant_provenance", return_value={}), \
                        mock.patch.object(run, "capacity_parity", return_value={"capacity": 1}), \
                        mock.patch.object(run, "parity", return_value=[]), \
                        mock.patch.object(run, "measure", side_effect=[{}, {"successes": 100, "failures": 0}]):
                    with self.assertRaisesRegex(RuntimeError, phase + " failed"):
                        run.comparison(args)
                report = json.loads((output / "report.json").read_text())
                self.assertFalse(report["measurement_complete"])
                self.assertEqual(report["runs"], [])
                self.assertEqual(report["attempts"][-1]["status"], "failed")
                self.assertIn(phase + " failed", report["failure"])
                self.assertEqual(server.call_count, 1 if phase == "startup" else 2)


if __name__ == "__main__":
    unittest.main()
