#!/usr/bin/env python3
"""Restore archived historical evidence into a new directory outside Git worktrees."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tarfile

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "docs/evidence/historical-048c72e.json"
SOURCE = "048c72eb772340e30ffacb13a93f8cd639ad15c4"
HEX40 = re.compile(r"[0-9a-f]{40}\Z")
HEX64 = re.compile(r"[0-9a-f]{64}\Z")


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def load_manifest(path=MANIFEST):
    record = json.loads(Path(path).read_text(), object_pairs_hook=unique_object)
    require(record["schema_version"] == 1 and record["kind"] == "apikit.historical-evidence.v1",
            "unsupported evidence manifest")
    require(record["source_commit"] == SOURCE and HEX40.fullmatch(record["source_tree"]),
            "unexpected original source identity")
    archive, files = record["archive"], record["files"]
    require(isinstance(files, list) and len(files) == archive["file_count"] == 605,
            "incomplete historical file inventory")
    require(HEX64.fullmatch(archive["sha256"]) and type(archive["bytes"]) is int
            and archive["bytes"] > 0, "invalid archive identity")
    seen, total = set(), 0
    for row in files:
        path = row["path"]
        require(isinstance(path, str) and path and not any(c in path for c in "\\\x00:"),
                "invalid repository-relative evidence path")
        parts = path.split("/")
        require(not PurePosixPath(path).is_absolute() and all(p not in {"", ".", ".."} for p in parts),
                "evidence path traversal or noncanonical path")
        require(path not in seen, "duplicate evidence path")
        require(row["mode"] in {"100644", "100755"}, "non-regular or unsafe evidence mode")
        require(type(row["bytes"]) is int and row["bytes"] >= 0
                and HEX64.fullmatch(row["sha256"]) and HEX40.fullmatch(row["git_blob"]),
                "invalid evidence size or digest")
        seen.add(path)
        total += row["bytes"]
    require(total == archive["total_file_bytes"] == 17412302, "historical byte count differs")
    return record


def destination(path):
    path = Path(path).expanduser()
    require(not path.is_symlink(), "output cannot be a symlink")
    path = path.resolve()
    require(not path.is_relative_to(ROOT), "output must be outside the repository")
    require(not path.exists(), "output already exists; no files will be overwritten")
    ancestor = path.parent
    while not ancestor.exists():
        ancestor = ancestor.parent
    probe = subprocess.run(["git", "-C", str(ancestor), "rev-parse", "--is-inside-work-tree"],
                           capture_output=True, text=True, timeout=30)
    require(probe.returncode != 0 or probe.stdout.strip() != "true",
            "output must be outside every Git worktree")
    return path


def git(*arguments):
    return subprocess.check_output(["git", "-C", str(ROOT), *arguments], stderr=subprocess.PIPE,
                                   timeout=30)


def validate_bytes(data, row):
    require(len(data) == row["bytes"] and hashlib.sha256(data).hexdigest() == row["sha256"],
            "evidence size/SHA-256 mismatch: " + row["path"])
    blob = hashlib.sha1(f"blob {len(data)}\0".encode() + data).hexdigest()
    require(blob == row["git_blob"], "Git blob mismatch: " + row["path"])


def git_records(record):
    require(git("rev-parse", SOURCE + "^{tree}").decode().strip() == record["source_tree"],
            "original Git tree is unavailable or differs")
    tree = {}
    for entry in git("ls-tree", "-rz", SOURCE).split(b"\0"):
        if entry:
            metadata, name = entry.split(b"\t", 1)
            tree[name.decode()] = metadata.decode().split()
    for row in record["files"]:
        require(tree.get(row["path"]) == [row["mode"], "blob", row["git_blob"]],
                "original Git path/mode/blob differs: " + row["path"])
    return ((row, git("show", SOURCE + ":" + row["path"])) for row in record["files"])


def archive_records(record, archive):
    expected = {row["path"]: row for row in record["files"]}
    seen = set()
    with tarfile.open(archive, "r:gz") as bundle:
        for member in bundle:
            require(member.isfile() and member.name in expected and member.name not in seen,
                    "unexpected, duplicate or non-regular archive member")
            row = expected[member.name]
            require(member.size == row["bytes"] and member.mode == int(row["mode"][-3:], 8),
                    "archive member size/mode differs")
            with bundle.extractfile(member) as source:
                data = source.read(row["bytes"] + 1)
            seen.add(member.name)
            yield row, data
    require(seen == set(expected), "archive has missing evidence members")


def restore(record, output, archive=None):
    output = destination(output)
    if archive is None:
        records = git_records(record)
    else:
        archive = Path(archive)
        require(archive.is_file() and archive.stat().st_size == record["archive"]["bytes"],
                "archive file is missing or has the wrong size")
        with archive.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()
        require(digest == record["archive"]["sha256"], "archive SHA-256 differs")
        records = archive_records(record, archive)
    output.mkdir(parents=True, exist_ok=False)
    marker = output / "RESTORE_INCOMPLETE.json"
    with marker.open("x") as file:
        json.dump({"status": "incomplete", "source_commit": SOURCE}, file)
        file.write("\n")
    completed = 0
    for row, data in records:
        validate_bytes(data, row)
        path = output.joinpath(*PurePosixPath(row["path"]).parts)
        path.parent.mkdir(parents=True, exist_ok=True)
        require(path.parent.resolve().is_relative_to(output), "output parent escaped destination")
        with path.open("xb") as file:
            file.write(data)
        os.chmod(path, int(row["mode"][-3:], 8))
        require(path.stat().st_mode & 0o777 == int(row["mode"][-3:], 8), "restored mode differs")
        completed += 1
    require(completed == record["archive"]["file_count"], "incomplete evidence restoration")
    result = {"status": "restored", "source_commit": SOURCE, "files": completed,
              "file_bytes": record["archive"]["total_file_bytes"], "output": str(output),
              "source": "verified_archive" if archive is not None else "original_git_objects"}
    with (output / "RESTORE.json").open("x") as file:
        json.dump(result, file, indent=2)
        file.write("\n")
    marker.unlink()
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True, help="new directory outside Git worktrees")
    parser.add_argument("--archive", type=Path, help="optional SHA-256-pinned archive; default reads local Git objects")
    parser.add_argument("--manifest", type=Path, default=MANIFEST)
    args = parser.parse_args()
    try:
        print(json.dumps(restore(load_manifest(args.manifest), args.output, args.archive)))
        return 0
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError, tarfile.TarError) as error:
        print(f"Evidence restore failed: {error}. A partial directory, if created, remains incomplete.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
