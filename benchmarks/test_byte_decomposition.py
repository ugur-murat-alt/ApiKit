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
