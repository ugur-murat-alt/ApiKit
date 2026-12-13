#!/usr/bin/env python3
"""Negative controls for the finite independent-load acceptance contract."""
import importlib.util
from pathlib import Path
import unittest
from unittest import mock
import time

SPEC = importlib.util.spec_from_file_location("transport_acceptance", Path(__file__).parents[1] / "run-transport-tests.py")
transport = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(transport)


class Clock:
    """Deterministic scheduler clock; these controls do not claim a real soak."""
    def __init__(self):
        self.now = 0.0
    def monotonic(self):
        return self.now
    def sleep(self, seconds):
        self.now += seconds
    def process_time(self):
        return time.process_time()


class AcceptanceIntegrity(unittest.TestCase):
    def report(self):
        return {"requested_seconds": 600, "elapsed_seconds": 600.1,
                "expected_arrivals": 6000, "completed_valid_full_bodies": 6000,
                "failed": 0, "capacity_rejected_arrivals": 0, "late_arrivals": 0}

    def test_complete_fixed_arrivals_pass(self):
        transport.assert_complete_load(self.report())

    def test_shortened_duration_is_not_acceptance(self):
        report = self.report()
        report["elapsed_seconds"] = 599.9
        with self.assertRaisesRegex(AssertionError, "shortened"):
            transport.assert_complete_load(report)

    def test_omitted_arrival_is_not_acceptance(self):
        report = self.report()
        report["completed_valid_full_bodies"] -= 1
        with self.assertRaisesRegex(AssertionError, "not every"):
            transport.assert_complete_load(report)

    def test_each_failure_channel_remains_failed(self):
        for field in ("failed", "capacity_rejected_arrivals", "late_arrivals"):
            with self.subTest(field=field):
                report = self.report()
                report[field] = 1
                with self.assertRaises(AssertionError):
                    transport.assert_complete_load(report)

    def test_scheduler_consumes_all_successful_futures(self):
        with mock.patch.object(transport, "time", Clock()):
            result = transport.scheduled_load(lambda: None, 0.2, 10, 2, lambda: {"sample": True})
        transport.assert_complete_load(result)
        self.assertEqual(result["expected_arrivals"], 2)
        self.assertEqual(result["completed_valid_full_bodies"], 2)
        self.assertTrue(result["server_samples"])

    def test_body_assertion_failure_is_counted(self):
        def invalid_body():
            raise AssertionError("wrong business payload")
        with mock.patch.object(transport, "time", Clock()):
            result = transport.scheduled_load(invalid_body, 0.2, 10, 2, lambda: {})
        self.assertEqual(result["failed"], 2)
        self.assertEqual(result["completed_valid_full_bodies"], 0)
        with self.assertRaises(AssertionError):
            transport.assert_complete_load(result)


if __name__ == "__main__":
    unittest.main()
