"""Small parser-only regression: no fixture process or measurement is started."""
import unittest

from collect_memory_diagnostics import parse_smaps, totals

SMAPS = """1000-2000 r-xp 00000000 08:01 42 /tmp/fixture with space
Rss: 4 kB
Pss: 3 kB
Private_Clean: 4 kB
Private_Dirty: 0 kB
Anonymous: 0 kB
VmFlags: rd ex mr mw me
2000-3000 rw-p 00001000 08:01 42 /tmp/fixture with space
Rss: 4 kB
Pss: 4 kB
Private_Clean: 0 kB
Private_Dirty: 4 kB
Anonymous: 4 kB
3000-5000 rw-p 00000000 00:00 0 [heap]
Rss: 8 kB
Pss: 8 kB
Private_Clean: 0 kB
Private_Dirty: 8 kB
Anonymous: 8 kB
5000-6000 rw-p 00000000 00:00 0
Rss: 4 kB
Pss: 4 kB
Private_Clean: 0 kB
Private_Dirty: 4 kB
Anonymous: 4 kB
6000-7000 rw-p 00000000 00:00 0 [stack]
Rss: 4 kB
Pss: 4 kB
Private_Clean: 0 kB
Private_Dirty: 4 kB
Anonymous: 4 kB
7000-8000 r--p 00000000 00:00 0 [vvar]
Rss: 0 kB
Pss: 0 kB
Private_Clean: 0 kB
Private_Dirty: 0 kB
Anonymous: 0 kB
"""


class MappingAccounting(unittest.TestCase):
    def test_file_permissions_spaces_and_anonymous_classes_reconcile(self):
        result = parse_smaps(SMAPS)
        expected = {"Rss": 24576, "Pss": 23552, "Private_Clean": 4096,
                    "Private_Dirty": 20480, "Anonymous": 20480}
        self.assertEqual(result["mapping_count"], 6)
        self.assertEqual(result["totals_bytes"], expected)
        for key in ("mappings", "by_file_permission", "by_file", "by_permission", "by_class"):
            self.assertEqual(totals(result[key]), expected)
        file_row = next(row for row in result["by_file"] if row["name"] == "/tmp/fixture with space")
        self.assertEqual(file_row["mapping_count"], 2)
        self.assertEqual(file_row["bytes"]["Rss"], 8192)
        self.assertEqual(file_row["bytes"]["Anonymous"], 4096)
        self.assertEqual({row["class"]: row["bytes"]["Rss"] for row in result["by_class"]},
                         {"file_executable": 4096, "file_other": 4096, "allocator_heap": 8192,
                          "anonymous": 4096, "named_stack": 4096, "other_special": 0})

    def test_partial_or_duplicated_fields_cannot_report_valid_totals(self):
        for malformed in (SMAPS.replace("Pss: 3 kB\n", "", 1),
                          SMAPS.replace("Rss: 4 kB", "Rss: 4 kB\nRss: 4 kB", 1)):
            with self.assertRaises(ValueError):
                parse_smaps(malformed)


if __name__ == "__main__":
    unittest.main()
