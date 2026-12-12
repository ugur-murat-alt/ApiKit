#!/usr/bin/env python3
"""Prepare a reproducible, unpublished source candidate from one clean commit.

This is not cargo package/publish, a compiled artifact or release acceptance.
Only committed Git blobs are read. No registry, tag or network is accessed.
"""

import argparse
import gzip
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
import tarfile
import tomllib


def git(root: Path, *arguments: str) -> bytes:
    return subprocess.run(
        ["git", "-C", str(root), *arguments], check=True, capture_output=True, timeout=60
    ).stdout


def source_files(root: Path, revision: str) -> tuple[str, int, list[dict]]:
    if not re.fullmatch(r"[0-9a-f]{40}", revision):
        raise ValueError("revision must be the full 40-character commit SHA")
    if git(root, "rev-parse", "HEAD").decode().strip() != revision:
        raise ValueError("revision must equal the checked-out HEAD")
    if git(root, "status", "--porcelain=v1", "--untracked-files=all"):
        raise ValueError("tracked changes and untracked files must be committed or removed first")
    tree = git(root, "rev-parse", f"{revision}^{{tree}}").decode().strip()
    epoch = int(git(root, "show", "-s", "--format=%ct", revision))
    entries = {}
    for record in git(root, "ls-tree", "-rz", "--full-tree", revision).split(b"\0"):
        if not record:
            continue
        metadata, raw_name = record.split(b"\t", 1)
        mode, kind, oid = metadata.decode().split()
        name = raw_name.decode("utf-8")
        path = PurePosixPath(name)
        if path.is_absolute() or ".." in path.parts or "\\" in name:
            raise ValueError("source contains an unsupported archive path")
        if kind != "blob" or mode not in {"100644", "100755", "120000"}:
            raise ValueError(f"{name}: submodules and unsupported file modes cannot be packaged")
        entries[name] = (mode, oid)
    if not entries:
        raise ValueError("source tree is empty")

    files = []
    # Git's native archive reads only the requested commit. Verify every blob
    # against its object ID so export-ignore/subst cannot silently change scope.
    with tarfile.open(fileobj=io.BytesIO(git(root, "archive", "--format=tar", revision))) as source:
        for member in source:
            if member.isdir():
                continue
            mode, oid = entries.pop(member.name)
            if member.issym() and mode == "120000":
                data = member.linkname.encode("utf-8")
                link = PurePosixPath(member.linkname)
                if link.is_absolute() or ".." in link.parts or "\\" in member.linkname:
                    raise ValueError(f"{member.name}: archive symlink must stay within the source tree")
            elif member.isfile() and mode != "120000":
                data = source.extractfile(member).read()
            else:
                raise ValueError(f"{member.name}: archive type differs from the Git tree")
            object_bytes = b"blob " + str(len(data)).encode() + b"\0" + data
            if hashlib.sha1(object_bytes, usedforsecurity=False).hexdigest() != oid:
                raise ValueError(f"{member.name}: exported bytes differ from the committed Git blob")
            files.append({"path": member.name, "mode": mode, "data": data})
    if entries:
        raise ValueError("Git export attributes omitted committed source files")
    return tree, epoch, sorted(files, key=lambda item: item["path"])


def package_metadata(files: list[dict]) -> dict:
    contents = {item["path"]: item["data"] for item in files}
    for required in ("Cargo.toml", "Cargo.lock", "LICENSE-MIT", "LICENSE-APACHE", "CHANGELOG.md"):
        if required not in contents:
            raise ValueError(f"required release input is missing: {required}")
    manifest = tomllib.loads(contents["Cargo.toml"].decode())
    workspace = manifest["workspace"]["package"]
    if workspace.get("publish") is not False:
        raise ValueError("source preparation requires workspace publish = false")
    packages = []
    for member in manifest["workspace"]["members"]:
        package = tomllib.loads(contents[f"{member}/Cargo.toml"].decode())["package"]
        publish = package.get("publish")
        if publish is not False and publish != {"workspace": True}:
            raise ValueError(f"{member}: publication must remain explicitly disabled")
        packages.append(package["name"])
    return {
        "version": workspace["version"],
        "rust_version": workspace["rust-version"],
        "license": workspace["license"],
        "workspace_packages": sorted(packages),
    }


def prepare(root: Path, revision: str, output: Path) -> dict:
    tree, epoch, files = source_files(root, revision)
    metadata = package_metadata(files)
    prefix = f"apikit-source-{revision}"
    tar_bytes = io.BytesIO()
    with tarfile.open(fileobj=tar_bytes, mode="w", format=tarfile.PAX_FORMAT) as archive:
        for item in files:
            info = tarfile.TarInfo(f"{prefix}/{item['path']}")
            info.mtime = epoch
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            if item["mode"] == "120000":
                info.type = tarfile.SYMTYPE
                info.linkname = item["data"].decode()
                info.mode = 0o777
                archive.addfile(info)
            else:
                info.mode = 0o755 if item["mode"] == "100755" else 0o644
                info.size = len(item["data"])
                archive.addfile(info, io.BytesIO(item["data"]))
    compressed = io.BytesIO()
    with gzip.GzipFile(filename="", mode="wb", fileobj=compressed, mtime=0, compresslevel=9) as stream:
        stream.write(tar_bytes.getvalue())
    archive_bytes = compressed.getvalue()
    archive_name = f"{prefix}.tar.gz"
    manifest_name = f"{prefix}.json"
    digest = hashlib.sha256(archive_bytes).hexdigest()
    report = {
        "schema_version": 1,
        "artifact_kind": "unpublished-source-candidate",
        "revision": revision,
        "tree": tree,
        "source_date_epoch": epoch,
        "production_accepted": False,
        "publication_authorized": False,
        **metadata,
        "archive": {"name": archive_name, "sha256": digest},
        "files": [{"path": item["path"], "mode": item["mode"], "bytes": len(item["data"]),
                   "sha256": hashlib.sha256(item["data"]).hexdigest()} for item in files],
    }
    manifest_bytes = (json.dumps(report, indent=2, sort_keys=True) + "\n").encode()
    artifacts = {
        archive_name: archive_bytes,
        manifest_name: manifest_bytes,
        "SHA256SUMS": (f"{digest}  {archive_name}\n"
                       f"{hashlib.sha256(manifest_bytes).hexdigest()}  {manifest_name}\n").encode(),
    }
    # A rerun is idempotent; never overwrite different evidence at an existing path.
    for name, data in artifacts.items():
        destination = output / name
        if destination.exists() and destination.read_bytes() != data:
            raise ValueError(f"output already contains different evidence: {destination}")
    output.mkdir(parents=True, exist_ok=True)
    for name, data in artifacts.items():
        (output / name).write_bytes(data)
    return report


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", required=True, help="full checked-out commit SHA")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[2]
    try:
        report = prepare(root, args.revision, args.output)
    except (KeyError, OSError, UnicodeError, ValueError, subprocess.SubprocessError, tarfile.TarError) as error:
        print(json.dumps({"schema_version": 1, "status": "failed", "error": str(error)}), file=sys.stderr)
        return 1
    print(json.dumps({"schema_version": 1, "status": "prepared", "revision": report["revision"],
                      "archive": report["archive"], "production_accepted": False,
                      "publication_authorized": False}, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
