"""Source integrity and refusal regressions; only disposable local Git repositories."""

import hashlib
import importlib.util
import io
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest


SPEC = importlib.util.spec_from_file_location("prepare_source", Path(__file__).with_name("prepare-source.py"))
PREPARE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PREPARE)


class SourceCandidateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.base = Path(self.temp.name)
        self.root = self.base / "repo"
        self.root.mkdir()
        self.git("init", "--quiet")
        self.git("config", "user.name", "Isolated fixture")
        self.git("config", "user.email", "fixture@example.invalid")
        self.git("config", "core.autocrlf", "false")
        self.git("config", "commit.gpgsign", "false")
        self.git("config", "core.hooksPath", str(self.root / ".git" / "empty-fixture-hooks"))
        self.write("Cargo.toml", '''[workspace]
members = ["crates/example"]
[workspace.package]
version = "0.3.0"
rust-version = "1.95.0"
license = "MIT OR Apache-2.0"
publish = false
''')
        self.write("crates/example/Cargo.toml", '''[package]
name = "fixture"
version.workspace = true
publish.workspace = true
''')
        for name in ("Cargo.lock", "LICENSE-MIT", "LICENSE-APACHE", "CHANGELOG.md"):
            self.write(name, f"isolated {name}\n")
        self.write(".gitignore", "target/\n.env\n")
        self.write("crates/example/src/lib.rs", "pub fn fixture() {}\n")
        self.write("scripts/fixture.sh", "#!/bin/sh\nexit 0\n")
        self.revision = self.commit()
        # Use Git's index to represent executable mode consistently on Windows.
        self.git("update-index", "--chmod=+x", "scripts/fixture.sh")
        if os.name != "nt":
            (self.root / "scripts/fixture.sh").chmod(0o755)
        self.git("commit", "--quiet", "-m", "Executable fixture")
        self.revision = self.git("rev-parse", "HEAD").decode().strip()

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.root), *args], check=True, capture_output=True, timeout=30).stdout

    def write(self, path, value):
        target = self.root / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(value, encoding="utf-8")

    def commit(self):
        self.git("add", "--all")
        self.git("commit", "--quiet", "-m", "Source fixture")
        return self.git("rev-parse", "HEAD").decode().strip()

    def prepare(self, folder="candidate"):
        return PREPARE.prepare(self.root, self.revision, self.base / folder)

    def test_repeatable_archive_checksums_modes_and_committed_scope(self):
        self.write(".env", "secret-only-in-ignored-local-fixture\n")
        first = self.prepare("first")
        second = self.prepare("second")
        self.assertEqual(first, second)
        self.assertFalse(first["production_accepted"])
        self.assertFalse(first["publication_authorized"])
        for path in (self.base / "first").iterdir():
            self.assertEqual(path.read_bytes(), (self.base / "second" / path.name).read_bytes())
        archive_bytes = (self.base / "first" / first["archive"]["name"]).read_bytes()
        self.assertEqual(hashlib.sha256(archive_bytes).hexdigest(), first["archive"]["sha256"])
        with tarfile.open(fileobj=io.BytesIO(archive_bytes), mode="r:gz") as archive:
            prefix = f"apikit-source-{self.revision}/"
            self.assertNotIn(prefix + ".env", archive.getnames())
            self.assertEqual(archive.getmember(prefix + "scripts/fixture.sh").mode, 0o755)
            self.assertEqual(archive.getmember(prefix + "Cargo.toml").mode, 0o644)
            for item in first["files"]:
                member = archive.getmember(prefix + item["path"])
                self.assertEqual(member.mtime, first["source_date_epoch"])
                self.assertEqual((member.uid, member.gid), (0, 0))
                self.assertEqual(hashlib.sha256(archive.extractfile(member).read()).hexdigest(), item["sha256"])
        for line in (self.base / "first" / "SHA256SUMS").read_text().splitlines():
            checksum, name = line.split("  ")
            self.assertEqual(hashlib.sha256((self.base / "first" / name).read_bytes()).hexdigest(), checksum)

    def test_tracked_worktree_and_index_changes_are_rejected(self):
        self.write("CHANGELOG.md", "uncommitted change\n")
        with self.assertRaisesRegex(ValueError, "tracked changes"):
            self.prepare()
        self.git("add", "CHANGELOG.md")
        with self.assertRaisesRegex(ValueError, "tracked changes"):
            self.prepare()
        self.assertFalse((self.base / "candidate").exists())

    def test_untracked_file_is_not_silently_omitted(self):
        self.write("untracked.txt", "not committed\n")
        with self.assertRaisesRegex(ValueError, "untracked files"):
            self.prepare()

    def test_full_current_revision_is_required(self):
        for revision in ("HEAD", self.revision[:8], "0" * 40):
            with self.subTest(revision=revision), self.assertRaises(ValueError):
                PREPARE.prepare(self.root, revision, self.base / "candidate")
        self.assertFalse((self.base / "candidate").exists())

    def test_root_or_member_publication_enablement_is_rejected(self):
        for name in ("Cargo.toml", "crates/example/Cargo.toml"):
            with self.subTest(manifest=name):
                original = (self.root / name).read_text()
                self.write(name, original.replace("publish = false", "publish = true").replace("publish.workspace = true", "publish = true"))
                self.revision = self.commit()
                with self.assertRaisesRegex(ValueError, "publish|publication"):
                    self.prepare()
                self.write(name, original)
                self.revision = self.commit()

    def test_missing_license_is_rejected(self):
        (self.root / "LICENSE-MIT").unlink()
        self.revision = self.commit()
        with self.assertRaisesRegex(ValueError, "LICENSE-MIT"):
            self.prepare()

    def test_export_ignore_and_export_substitution_are_rejected(self):
        self.write(".gitattributes", "CHANGELOG.md export-ignore\n")
        self.revision = self.commit()
        with self.assertRaisesRegex(ValueError, "omitted committed"):
            self.prepare()
        self.write(".gitattributes", "CHANGELOG.md export-subst\n")
        self.write("CHANGELOG.md", "$Format:%H$\n")
        self.revision = self.commit()
        with self.assertRaisesRegex(ValueError, "differ from the committed"):
            self.prepare()

    def test_existing_different_evidence_is_not_overwritten(self):
        first = self.prepare()
        archive = self.base / "candidate" / first["archive"]["name"]
        archive.write_bytes(b"changed evidence")
        with self.assertRaisesRegex(ValueError, "different evidence"):
            self.prepare()
        self.assertEqual(archive.read_bytes(), b"changed evidence")

    def test_gitlinks_are_rejected(self):
        (self.root / "vendor/submodule").mkdir(parents=True)
        self.git("update-index", "--add", "--cacheinfo", f"160000,{self.revision},vendor/submodule")
        self.git("commit", "--quiet", "-m", "Submodule fixture")
        self.revision = self.git("rev-parse", "HEAD").decode().strip()
        with self.assertRaisesRegex(ValueError, "submodules"):
            self.prepare()

    @unittest.skipIf(os.name == "nt", "creating symlinks requires Windows developer permissions")
    def test_relative_symlink_is_preserved_and_escaping_symlink_is_rejected(self):
        os.symlink("CHANGELOG.md", self.root / "release-notes")
        self.revision = self.commit()
        report = self.prepare()
        with tarfile.open(self.base / "candidate" / report["archive"]["name"], mode="r:gz") as archive:
            member = archive.getmember(f"apikit-source-{self.revision}/release-notes")
            self.assertTrue(member.issym())
            self.assertEqual(member.linkname, "CHANGELOG.md")
        (self.root / "release-notes").unlink()
        os.symlink("../outside", self.root / "release-notes")
        self.revision = self.commit()
        with self.assertRaisesRegex(ValueError, "symlink must stay"):
            self.prepare("escaping")
        self.assertFalse((self.base / "escaping").exists())


if __name__ == "__main__":
    unittest.main()
