"""Guard the historical pair and the independent E2 cost controls."""
import unittest

import run_byte_streams as e2


class DecompositionTests(unittest.TestCase):
    def test_original_order_and_complete_rotation(self):
        self.assertEqual(e2.variants_for(0, False), ("native", "apikit"))
        self.assertEqual(e2.variants_for(1, False), ("apikit", "native"))
        expected = {"plain", "native", "matched", "apikit"}
        runs = [e2.variants_for(i, True) for i in range(4)]
        for order in runs:
            self.assertEqual(set(order), expected)
        for position in zip(*runs):
            self.assertEqual(set(position), expected)

    def test_ownership_pair_preserves_owned_controls_and_rotates(self):
        for strategy in ("borrowed", "forward"):
            expected = set(e2.variants_for(0, True)) | {f"matched-{strategy}", f"apikit-{strategy}"}
            orders = [e2.variants_for(i, True, strategy) for i in range(6)]
            self.assertEqual(len(orders[0]), 6)
            for position in zip(*orders):
                self.assertEqual(set(position), expected)

    def test_paired_summary_preserves_trials_and_rejects_partial_data(self):
        rows = [{"trial": t, "variant": v, "cost": (t + 1) * x}
                for t in range(6) for v, x in [("a", 2), ("b", 4)]]
        def paired(data):
            return e2.paired_percent(data, "a", "b", lambda r: r["cost"])

        self.assertEqual(paired(rows[::-1]), {"pairs": 6, "median": -50, "ci95": [-50, -50]})
        self.assertIsNone(paired(rows[:4])["ci95"])
        for bad in [rows[:-1], rows + [rows[0]], [dict(rows[0], failures=1), *rows[1:]]]:
            with self.assertRaises(ValueError):
                paired(bad)
        rows[1]["cost"] = 0
        self.assertIsNone(paired(rows))

    def test_changes_keep_denominators_distinct(self):
        medians = {"native": {"cpu": 4, "zero": 0}, "matched": {"cpu": 5, "zero": 1},
                   "apikit": {"cpu": 6, "zero": 1}}
        self.assertEqual(e2.changes(medians, "apikit", "native"), {"cpu": 50, "zero": None})
        self.assertAlmostEqual(e2.changes(medians, "apikit", "matched")["cpu"], 20)

    def test_missing_or_malformed_correlation_fails(self):
        headers = {"x-request-id": "12345678-1234-4234-8234-123456789012",
                   "traceparent": "00-" + "a" * 32 + "-" + "b" * 16 + "-00"}
        e2.check_correlation(headers)
        for key in headers:
            with self.assertRaises(AssertionError):
                e2.check_correlation({**headers, key: "missing"})


if __name__ == "__main__":
    unittest.main()
