#!/usr/bin/env python3
"""Owned post-load memory snapshots; separate from ordinary peak-RSS acceptance.

Example: python collect_memory_diagnostics.py --benchmarks /repo/benchmarks \
  --variant raw=/build/raw/server --variant final=/build/final/server \
  --out /new/memory-diagnostics --trials 6

Every fresh process receives 100 warmup and 500 complete GET /json responses
on one keepalive connection. Close that connection, retain raw Linux smaps,
status and stat, then use the existing fixture's bounded graceful shutdown.
No component is subtracted from RSS, and mappings do not identify Rust objects.
"""
import argparse
import contextlib
import hashlib
import http.client
import importlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import sys
import time

FIELDS = ("Rss", "Pss", "Private_Clean", "Private_Dirty", "Anonymous")
HEADER = re.compile(r"^([0-9a-fA-F]+)-([0-9a-fA-F]+)\s+(\S+)\s+"
                    r"([0-9a-fA-F]+)\s+([0-9a-fA-F]+:[0-9a-fA-F]+)\s+(\d+)\s*(.*)$")
WARMUP, REQUESTS = 100, 500
POINT_TIMEOUT_SECONDS = 120


def digest(path):
    with Path(path).open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def save(path, value):
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n")
    temporary.replace(path)


def totals(rows):
    return {field: sum(row["bytes"][field] for row in rows) for field in FIELDS}


def grouped(rows, keys):
    groups = {}
    for row in rows:
        identity = tuple(row[key] for key in keys)
        group = groups.setdefault(identity, {**dict(zip(keys, identity)), "mapping_count": 0,
                                             "bytes": {field: 0 for field in FIELDS}})
        group["mapping_count"] += 1
        for field in FIELDS:
            group["bytes"][field] += row["bytes"][field]
    return [groups[key] for key in sorted(groups)]


def mapping_class(name, permissions):
    if name == "[heap]":
        return "allocator_heap"
    if name.startswith("[stack"):
        return "named_stack"
    if name.startswith("/"):
        return "file_executable" if "x" in permissions else "file_other"
    if not name or name.startswith("[anon"):
        return "anonymous"
    return "other_special"


def parse_smaps(contents):
    rows = []
    for line in contents.splitlines():
        match = HEADER.fullmatch(line)
        if match:
            start, end, permissions, offset, device, inode, name = match.groups()
            start, end = int(start, 16), int(end, 16)
            if (end <= start or (rows and start < rows[-1]["end"])
                    or not re.fullmatch(r"[r-][w-][x-][ps]", permissions)):
                raise ValueError("invalid or overlapping smaps mapping")
            rows.append({"start": start, "end": end, "offset": int(offset, 16),
                         "permissions": permissions, "device": device, "inode": int(inode),
                         "name": name, "class": mapping_class(name, permissions), "bytes": {}})
            continue
        parts = line.split()
        if parts and parts[0].rstrip(":") in FIELDS:
            field = parts[0].rstrip(":")
            if (not rows or len(parts) != 3 or parts[2] != "kB" or not parts[1].isdigit()
                    or field in rows[-1]["bytes"]):
                raise ValueError("invalid, duplicate or unowned smaps field")
            rows[-1]["bytes"][field] = int(parts[1]) * 1024
    if not rows or any(set(row["bytes"]) != set(FIELDS) for row in rows):
        raise ValueError("empty or incomplete smaps snapshot")
    result = {"mapping_count": len(rows), "mappings": rows, "totals_bytes": totals(rows)}
    for key, columns in (("by_file_permission", ("name", "permissions", "class")),
                         ("by_file", ("name",)), ("by_permission", ("permissions",)),
                         ("by_class", ("class",))):
        result[key] = grouped(rows, columns)
        if totals(result[key]) != result["totals_bytes"]:
            raise ValueError("smaps group accounting does not reconcile")
    return result


@contextlib.contextmanager
def point_deadline():
    def expired(_signum, _frame):
        raise TimeoutError("memory diagnostic point exceeded its 120-second bound")
    previous = signal.signal(signal.SIGALRM, expired)
    signal.setitimer(signal.ITIMER_REAL, POINT_TIMEOUT_SECONDS)
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def complete_requests(run, server, progress):
    connection = http.client.HTTPConnection("127.0.0.1", server.port, timeout=10)
    try:
        for index in range(WARMUP + REQUESTS):
            connection.request("GET", "/json")
            response = connection.getresponse()
            body = response.read(run.MAX_BODY + 1)
            headers = {key.lower(): value for key, value in response.getheaders()}
            if (response.status != 200 or body != run.PAYLOAD_BYTES
                    or headers.get("content-type") != "application/json"):
                raise ValueError("complete /json response validation failed")
            run.assert_correlation(headers)
            key = "warmup_completed" if index < WARMUP else "completed_requests"
            progress[key] += 1
    except BaseException:
        progress["response_sequence_complete"] = False
        raise
    else:
        progress["response_sequence_complete"] = True
    finally:
        connection.close()
        progress["request_connection_closed"] = True


def snapshot(run, server, directory):
    proc = Path(f"/proc/{server.process.pid}")
    started = time.monotonic_ns()
    executable = (proc / "exe").readlink().as_posix()
    executable_stat = (proc / "exe").stat()
    raw = (proc / "smaps").read_text()
    ended = time.monotonic_ns()
    (directory / "smaps.txt").write_text(raw)
    for name in ("status", "stat"):
        (directory / f"{name}.txt").write_text((proc / name).read_text())
    summary = parse_smaps(raw)
    existing = run.memory_map_summary(raw)
    classes = {row["class"]: row["bytes"] for row in summary["by_class"]}
    if existing["totals_bytes"] != summary["totals_bytes"] or existing["classes_bytes"] != classes:
        raise ValueError("existing memory_map_summary disagrees with captured smaps accounting")
    main = [row for row in summary["mappings"] if row["inode"] == executable_stat.st_ino
            and tuple(int(part, 16) for part in row["device"].split(":"))
            == (os.major(executable_stat.st_dev), os.minor(executable_stat.st_dev))]
    if not main:
        raise ValueError("owned executable mappings absent from captured smaps")
    summary.update(raw_files_sha256={name: digest(directory / name)
                                    for name in ("smaps.txt", "status.txt", "stat.txt")},
                   captured_monotonic_ns={"start": started, "end": ended}, executable=executable,
                   main_executable_bytes=totals(main),
                   main_executable_executable_subset_bytes=totals(
                       [row for row in main if "x" in row["permissions"]]),
                   main_executable_by_permission=grouped(main, ("permissions",)),
                   reconciled_with_existing_parser=True,
                   helper_observations_after_raw_snapshot={
                       "usage": run.process_usage(server.process.pid),
                       "memory": run.process_memory(server.process.pid)},
                   helper_observation_scope="Separate later reads; equality to the earlier raw snapshot is not required.")
    save(directory / "snapshot.json", summary)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--benchmarks", required=True, type=Path, help="existing repository benchmarks directory")
    parser.add_argument("--variant", action="append", required=True, help="label=binary; sibling build.json required")
    parser.add_argument("--out", required=True, type=Path, help="new or empty directory; no overwrite or retry")
    parser.add_argument("--trials", type=int, default=6)
    args = parser.parse_args()
    if platform.system() != "Linux" or not 1 <= args.trials <= 30 or not __debug__:
        parser.error("Linux, 1..30 trials and enabled Python assertions are required")
    benchmarks, out = args.benchmarks.resolve(), args.out.resolve()
    sys.path.insert(0, str(benchmarks))
    run = importlib.import_module("run")
    if Path(run.__file__).resolve() != benchmarks / "run.py":
        parser.error("unexpected measurement helper module")
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output must be empty; all failed and successful evidence is retained")
    (out / "sources").mkdir()
    source_paths = [Path(__file__).resolve(), benchmarks / "run.py", benchmarks / "product_targets.py"]
    source_hashes = {path.name: digest(path) for path in source_paths}
    for path in source_paths:
        shutil.copy2(path, out / "sources" / path.name)
    report = {"schema_version": 1, "measurement_contract": "apikit-postload-smaps-diagnostic-v1",
              "measurement_complete": False, "diagnostic_only": True,
              "peak_rss_target_acceptance": "not_evaluated", "command": [sys.executable, *sys.argv],
              "source_sha256": source_hashes, "environment": run.environment(),
              "settings": {"trials": args.trials, "path": "/json", "resources": 0,
                           "active": False, "metrics": False, "warmup_requests": WARMUP,
                           "complete_requests": REQUESTS, "point_timeout_seconds": POINT_TIMEOUT_SECONDS,
                           "timeout_scope": "request/snapshot body only; existing Server startup and cleanup have separate bounds",
                           "ordering": "existing balanced variant rotation; one fresh process per point"},
              "variant_provenance": {}, "build_json_sha256": {}, "attempts": [], "runs": [],
              "limitations": ["Post-load snapshots are not ordinary sampled peak-RSS acceptance or CPU timing.",
                              "Main-executable executable mappings are a subset of main-executable totals.",
                              "Mapping groups partition one snapshot, not Rust objects; anonymous memory can include allocator arenas and unnamed thread stacks.",
                              "The existing allocator_heap class means the kernel-named [heap] mapping, not every allocator allocation.",
                              "Allocator/live-object attribution requires separate instrumentation; no RSS component is subtracted to meet a target.",
                              "Snapshots are taken immediately after closing the complete-response connection; asynchronous teardown and adjacent proc reads may differ.",
                              "Shared-host loopback observations do not establish production capacity or literal zero unused work."]}
    save(out / "memory.json", report)
    def interrupted(_signum, _frame):
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        raise KeyboardInterrupt("memory diagnostics interrupted; partial evidence retained")
    previous_term = signal.signal(signal.SIGTERM, interrupted)
    try:
        specs = run.variants(args.variant)
        if len(specs) < 2:
            raise ValueError("at least two named variants are required")
        report["variant_provenance"] = run.variant_provenance(specs)
        if any(not value["verified"] for value in report["variant_provenance"].values()):
            raise ValueError("all binaries require matching sibling build.json provenance")
        for name, binary in specs:
            provenance = out / "provenance" / name
            provenance.mkdir(parents=True)
            shutil.copy2(binary.parent / "build.json", provenance / "build.json")
            report["build_json_sha256"][name] = digest(provenance / "build.json")
        save(out / "memory.json", report)
        for trial in range(args.trials):
            for name, binary in run.balanced_order(specs, trial):
                directory = out / f"trial-{trial}-{name}"
                directory.mkdir()
                attempt = {"trial": trial, "variant": name, "directory": directory.name, "status": "running",
                           "warmup_completed": 0, "completed_requests": 0, "response_sequence_complete": False}
                report["attempts"].append(attempt)
                save(out / "memory.json", report)
                server = run.Server(binary, directory)
                try:
                    with server:
                        attempt["server_command"] = server.process.args
                        attempt["pid"] = server.process.pid
                        with point_deadline():
                            complete_requests(run, server, attempt)
                            observation = snapshot(run, server, directory)
                            attempt["snapshot_sha256"] = digest(directory / "snapshot.json")
                    report["runs"].append({"trial": trial, "variant": name, "directory": directory.name,
                                           "completed_requests": REQUESTS, "warmup_completed": WARMUP,
                                           "totals_bytes": observation["totals_bytes"],
                                           "main_executable_bytes": observation["main_executable_bytes"],
                                           "snapshot_sha256": attempt["snapshot_sha256"]})
                    attempt["status"] = "passed"
                except BaseException as error:
                    attempt.update(status="failed", error=f"{type(error).__name__}: {error}")
                    raise
                finally:
                    process = getattr(server, "process", None)
                    attempt["server_exit_code"] = process.returncode if process is not None else None
                    attempt["owned_process_stopped"] = process is not None and process.poll() is not None
                    attempt["graceful_shutdown"] = process is not None and process.returncode == 0
                    if hasattr(server, "log") and not server.log.closed:
                        server.log.close()
                    save(directory / "attempt.json", attempt)
                    save(out / "memory.json", report)
        if (run.variant_provenance(specs) != report["variant_provenance"]
                or {path.name: digest(path) for path in source_paths} != source_hashes
                or any(digest(binary.parent / "build.json") != report["build_json_sha256"][name]
                       for name, binary in specs)):
            raise ValueError("binary, build or helper source provenance changed during diagnostics")
        report["measurement_complete"] = True
    except BaseException as error:
        report["failure"] = f"{type(error).__name__}: {error}"
        save(out / "memory.json", report)
        raise
    finally:
        signal.signal(signal.SIGTERM, previous_term)
    save(out / "memory.json", report)
    print(json.dumps({"complete": True, "snapshots": len(report["runs"]), "report": str(out / "memory.json")}))


if __name__ == "__main__":
    main()
