"""Source inventory and failure controls; full restoration is a separate local check."""
import copy
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("historical_evidence", Path(__file__).with_name("restore.py"))
evidence = importlib.util.module_from_spec(spec)
spec.loader.exec_module(evidence)


class HistoricalEvidence(unittest.TestCase):
    def test_archived_raw_files_are_not_reintroduced_into_the_source_tree(self):
        record = evidence.load_manifest()
        restored = [row["path"] for row in record["files"] if (evidence.ROOT / row["path"]).exists()]
        self.assertEqual(restored, [], "use the external restore directory, not the repository")

    def test_manifest_rejects_path_escape_duplicate_paths_and_unsafe_modes(self):
        original = evidence.load_manifest()
        changes = [{"path": path} for path in ("../outside", "/outside", "a/../b", "a//b", "./a", "C:\\outside")]
        changes += [{"mode": "120000"}, {"bytes": -1}, {"sha256": "invalid"},
                    {"path": original["files"][1]["path"]}]
        with tempfile.TemporaryDirectory() as temporary:
            path = Path(temporary) / "manifest.json"
            for change in changes:
                with self.subTest(change=change):
                    record = copy.deepcopy(original)
                    record["files"][0].update(change)
                    path.write_text(json.dumps(record))
                    with self.assertRaises(ValueError):
                        evidence.load_manifest(path)

    def test_repository_and_existing_output_are_refused_without_overwrite(self):
        with self.assertRaises(ValueError):
            evidence.destination(evidence.ROOT / "restored-evidence")
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / "existing"
            output.mkdir()
            sentinel = output / "keep"
            sentinel.write_bytes(b"unchanged")
            with self.assertRaises(ValueError):
                evidence.restore(evidence.load_manifest(), output)
            self.assertEqual(sentinel.read_bytes(), b"unchanged")
            self.assertEqual(list(output.iterdir()), [sentinel])

    def test_bad_archive_is_rejected_before_creating_output(self):
        with tempfile.TemporaryDirectory() as temporary:
            archive = Path(temporary) / "wrong.tar.gz"
            archive.write_bytes(b"not the retained archive")
            output = Path(temporary) / "restored"
            with self.assertRaises(ValueError):
                evidence.restore(evidence.load_manifest(), output, archive)
            record = evidence.load_manifest()
            record["archive"]["bytes"] = archive.stat().st_size
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                evidence.restore(record, output, archive)
            self.assertFalse(output.exists())

    def test_cli_reports_malformed_manifest_as_nonzero_without_success(self):
        with tempfile.TemporaryDirectory() as temporary:
            manifest = Path(temporary) / "invalid.json"
            manifest.write_text('{"schema_version":1,"schema_version":2}')
            output = Path(temporary) / "restored"
            process = subprocess.run([sys.executable, "-B", str(Path(evidence.__file__)),
                                      "--manifest", str(manifest), "--output", str(output)],
                                     capture_output=True, text=True, timeout=30)
            self.assertNotEqual(process.returncode, 0)
            self.assertIn("Evidence restore failed", process.stderr)
            self.assertNotIn('"status": "restored"', process.stdout)
            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
