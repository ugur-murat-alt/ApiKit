"""Outbox evidence rejection and owned-child timeout checks; no PostgreSQL or Cargo."""
import copy
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import run_outbox_probe as probe


def evidence():
    process = dict.fromkeys(("rss_bytes", "lifetime_peak_rss_bytes", "rss_anonymous_bytes",
                             "rss_file_bytes", "rss_shared_bytes", "user_cpu_ticks", "system_cpu_ticks"), 0)
    server = {"version": "16.4", "fsync": "on", "synchronous_commit": "on", "full_page_writes": "on"}
    payload = {"schema_version": 1, "measurement_contract": probe.CONTRACT, "scenario": "outbox-postgres",
               "operations": 3, "warmup_operations": 1, "postgres_fixture_opt_in": True,
               "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified",
               "feature_scope": {"outbox_postgres": True}, "cpu_ticks_per_second": 100,
               "observation": {"owned_schema_absent_after_shutdown": True,
                   "disposable_loopback_explicitly_authorized": True, "connection_limit": 4,
                   "claim_batch": 1, "maximum_total_records": 10000,
                   "owned_schema": "fixture_" + "a" * 32, "server": server.copy(),
                   "completed_including_warmup": {"business_rows": 4, "verified_receiver_receipts": 4,
                       "delivered_outbox_rows": 4, "retained_outbox_rows": 4, "nonterminal_or_failed_rows": 0},
                   "measured_phase_wall_ns": dict.fromkeys(probe.PHASES, 1),
                   "measurement": {"completed_operations": 3, "elapsed_ns": 3000,
                       "ns_per_completed_operation": 1000, "process_before": process.copy(),
                       "process_after": process.copy()}}}
    return payload, server


class OutboxProbeTests(unittest.TestCase):
    def test_admissions_cannot_replace_committed_outcomes_or_cleanup(self):
        original, server = evidence()
        for field in ("business_rows", "verified_receiver_receipts", "delivered_outbox_rows",
                      "retained_outbox_rows", "nonterminal_or_failed_rows"):
            with self.subTest(field=field):
                payload = copy.deepcopy(original)
                payload["observation"]["completed_including_warmup"][field] += 1
                with self.assertRaises(ValueError):
                    probe.validate_result(payload, 3, 1, 100, server)
        for field, value in (("owned_schema_absent_after_shutdown", False),
                             ("disposable_loopback_explicitly_authorized", False),
                             ("owned_schema", "public")):
            payload = copy.deepcopy(original)
            payload["observation"][field] = value
            with self.assertRaises(ValueError):
                probe.validate_result(payload, 3, 1, 100, server)
        original["observation"]["server"]["fsync"] = "off"
        with self.assertRaises(ValueError):
            probe.validate_result(original, 3, 1, 100, server)

    def test_zero_cpu_is_unresolved_and_backwards_counters_are_rejected(self):
        payload, server = evidence()
        result = probe.validate_result(payload, 3, 1, 100, server)
        self.assertEqual(result["cpu_ticks_status"], "unresolved_zero_ticks")
        self.assertIsNone(result["process_cpu_us_per_completed_operation"])
        payload["observation"]["measurement"]["process_before"]["user_cpu_ticks"] = 1
        with self.assertRaises(ValueError):
            probe.validate_result(payload, 3, 1, 100, server)

    def test_measurement_arithmetic_and_json_boolean_counts_fail_closed(self):
        payload, server = evidence()
        payload["observation"]["measurement"]["ns_per_completed_operation"] = 999
        with self.assertRaises(ValueError):
            probe.validate_result(payload, 3, 1, 100, server)
        payload, server = evidence()
        payload["observation"]["completed_including_warmup"]["nonterminal_or_failed_rows"] = False
        with self.assertRaises(ValueError):
            probe.validate_result(payload, 3, 1, 100, server)

    def test_timeout_joins_the_owned_child_and_keeps_its_logs(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "attempt"
            attempt = {}
            with self.assertRaises(subprocess.TimeoutExpired):
                probe.run_command([sys.executable, "-c", "import time; time.sleep(30)"],
                                  directory, 0.05, attempt=attempt)
            self.assertIsInstance(attempt["process_exit_code"], int)
            self.assertNotEqual(attempt["process_exit_code"], 0)
            self.assertTrue((directory / "stdout.json").exists())
            self.assertTrue((directory / "stderr.log").exists())


if __name__ == "__main__":
    unittest.main()
