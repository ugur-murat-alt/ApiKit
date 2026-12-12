#!/usr/bin/env python3
"""Descriptive DHAT N/2N storage profiles; instrumented time is not performance evidence."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess

from run import allocation_attribution, balanced_order, dhat_totals, marginal_allocation_stacks
from run_module_probes import integer, preserve_variants, read_json, save_report, stop_process, validate_result

OPERATIONS = (2, 4)
WARMUP = 1
PAYLOADS = (5 * 1024 * 1024 + 17, 10 * 1024 * 1024)
WORKLOAD_DEADLINE_SECONDS = 600
PROCESS_TIMEOUT_SECONDS = 660
MAX_DHAT_BYTES = 64 * 1024 * 1024


def storage_spec(payload_bytes, operations):
    return {"id": f"storage-b{payload_bytes}", "kind": "module", "scenario": "storage",
            "operations": operations, "warmup": WARMUP, "resources": 32, "payload_bytes": payload_bytes}


def validated_dhat(path):
    """Reject incomplete profiles before the shared accounting helpers consume them."""
    if path.stat().st_size > MAX_DHAT_BYTES:
        raise ValueError("DHAT evidence exceeds the declared 64 MiB bound")

    def unique_pairs(pairs):
        result = {}
        for key, value in pairs:
            if key in result:
                raise ValueError("duplicate DHAT JSON field")
            result[key] = value
        return result

    def reject_constant(value):
        raise ValueError(f"nonfinite DHAT JSON constant: {value}")

    data = json.loads(path.read_text(), object_pairs_hook=unique_pairs, parse_constant=reject_constant)
    if not isinstance(data, dict) or data.get("dhatFileVersion") != 2 or data.get("mode") != "heap":
        raise ValueError("unsupported DHAT format")
    points, frames = data.get("pps"), data.get("ftbl")
    if (not isinstance(points, list) or not points or not isinstance(frames, list)
            or any(not isinstance(frame, str) for frame in frames)):
        raise ValueError("missing DHAT allocation points or frame table")
    for point in points:
        if not isinstance(point, dict) or any(not integer(point.get(key))
                                             for key in ("tb", "tbk", "gb", "gbk", "eb", "ebk")):
            raise ValueError("invalid DHAT allocation accounting")
        if (not isinstance(point.get("fs"), list)
                or any(not integer(index) or index >= len(frames) for index in point["fs"])):
            raise ValueError("invalid DHAT frame references")
    totals = dhat_totals(path)
    if totals["allocation_blocks"] <= 0 or totals["allocated_bytes"] <= 0:
        raise ValueError("empty DHAT allocation profile")
    return totals, allocation_attribution(path)


def execute(valgrind, binary, spec, directory, ticks_per_second):
    directory.mkdir(parents=True, exist_ok=False)
    dhat_path = directory / "dhat.json"
    command = [valgrind, "--tool=dhat", "--error-exitcode=97", f"--dhat-out-file={dhat_path}",
               binary, "--scenario", "storage", "--operations", str(spec["operations"]),
               "--warmup", str(WARMUP), "--resources", str(spec["resources"]),
               "--payload-bytes", str(spec["payload_bytes"]),
               "--deadline-seconds", str(WORKLOAD_DEADLINE_SECONDS)]
    (directory / "command.json").write_text(json.dumps(command, indent=2) + "\n")
    with (directory / "stdout.json").open("w") as stdout, (directory / "stderr.log").open("w") as stderr:
        process = subprocess.Popen(command, stdout=stdout, stderr=stderr, start_new_session=True)
        try:
            returncode = process.wait(timeout=PROCESS_TIMEOUT_SECONDS)
        finally:
            stop_process(process)
    if returncode != 0:
        raise RuntimeError(f"instrumented storage probe exited {returncode}; retained {directory / 'stderr.log'}")
    payload = read_json(directory / "stdout.json")
    validate_result(payload, spec, ticks_per_second)
    totals, stacks = validated_dhat(dhat_path)
    return {"operations": spec["operations"], "warmup_operations": WARMUP,
            "completed_operations": spec["operations"], "complete_storage_json_validated": True,
            "command": command, "dhat_sha256": hashlib.sha256(dhat_path.read_bytes()).hexdigest(),
            **totals}, stacks


def marginal_result(points, attribution):
    if [point["operations"] for point in points] != list(OPERATIONS):
        raise ValueError("both predeclared N/2N observations are required")
    difference = OPERATIONS[1] - OPERATIONS[0]
    blocks = (points[1]["allocation_blocks"] - points[0]["allocation_blocks"]) / difference
    size = (points[1]["allocated_bytes"] - points[0]["allocated_bytes"]) / difference
    if blocks < 0 or size < 0:
        raise ValueError("negative total allocation slope; preserve this unsuccessful measurement without automatic rerun")
    stacks = [{"stack": row["stack"], "allocation_blocks_per_completed_operation": row["allocations_per_request"],
               "allocated_bytes_per_completed_operation": row["bytes_per_request"]}
              for row in marginal_allocation_stacks(*attribution, difference)]
    if (not math.isclose(sum(row["allocation_blocks_per_completed_operation"] for row in stacks), blocks, abs_tol=1e-6)
            or not math.isclose(sum(row["allocated_bytes_per_completed_operation"] for row in stacks), size, abs_tol=1e-6)):
        raise ValueError("DHAT stack attribution does not reconcile with total allocation slope")
    return {"marginal_allocation_blocks_per_completed_operation": blocks,
            "marginal_allocated_bytes_per_completed_operation": size, "marginal_stacks": stacks}


def comparisons(report):
    labels = [variant["label"] for variant in report["variants"]]
    result = []
    for payload in PAYLOADS:
        rows = {row["variant"]: row for row in report["runs"] if row["payload_bytes"] == payload}
        if set(rows) != set(labels) or len(rows) != 2:
            raise ValueError("partial allocation evidence cannot yield a revision comparison")
        effects = {}
        for key in ("marginal_allocation_blocks_per_completed_operation", "marginal_allocated_bytes_per_completed_operation"):
            reference, candidate = (rows[label][key] for label in labels)
            effects[key] = {"reference": reference, "candidate": candidate,
                            "difference": candidate - reference,
                            "percent_change": 100 * (candidate / reference - 1) if reference > 0 else None}
        result.append({"payload_bytes": payload, "reference": labels[0], "candidate": labels[1],
                       "effects": effects, "independent_n_2n_pairs_per_variant": 1,
                       "confidence_interval": None, "allocation_acceptance": "unverified",
                       "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified"})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--variant", action="append", required=True, help="reference then candidate: label=runtime_cost_probe; sibling build.json required")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if platform.system() != "Linux" or len(args.variant) != 2:
        parser.error("requires Linux and exactly two owned local variants")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output directory must be empty; previous attempts are never overwritten")

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt("allocation profile interrupted; partial evidence retained")

    signal.signal(signal.SIGTERM, interrupted)
    report = {"schema_version": 1, "measurement_contract": "apikit-storage-dhat-v1", "measurement_complete": False,
              "method": "Separate DHAT processes at N=2 and 2N=4 with identical one-operation warmup; (2N minus N)/2 estimates marginal allocations.",
              "operation": "complete managed upload, validated full download and EOF, then delete against a bounded deterministic adapter",
              "payload_bytes": list(PAYLOADS), "operations": list(OPERATIONS), "warmup_operations": WARMUP,
              "limits": {"workload_deadline_seconds": WORKLOAD_DEADLINE_SECONDS,
                         "process_timeout_seconds": PROCESS_TIMEOUT_SECONDS,
                         "existing_probe_operation_timeout_seconds": 5},
              "host": {"platform": platform.platform(), "python": platform.python_version(),
                       "cpu_ticks_per_second": os.sysconf("SC_CLK_TCK")},
              "runner_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              "helper_sha256": {name: hashlib.sha256(Path(__file__).with_name(name).read_bytes()).hexdigest()
                                for name in ("run.py", "run_module_probes.py")},
              "variants": [], "attempts": [], "runs": [], "comparisons": [],
              "comparison_lane": "previous APIKit with identical storage probe and build configuration",
              "allocation_acceptance": "unverified", "direct_axum_target_acceptance": "not_applicable",
              "production_acceptance": "unverified",
              "limitations": ["One N/2N pair per variant and payload is descriptive; it provides no repeated confidence interval or allocation acceptance.",
                  "Instrumented elapsed time and CPU are retained only in raw stdout; they are not timing or CPU gain evidence.",
                  "DHAT covers the whole process, including startup, warmup, assertions, process samples, serialization and cleanup.",
                  "Marginal stack differences may include process noise; negative individual stack differences are retained, not clamped.",
                  "Peak-live and exit-live allocations are whole-process observations, not marginal peaks, RSS, or automatic leak diagnoses.",
                  "The storage adapter is a bounded deterministic sink/source; remote S3, network and durability costs are excluded.",
                  "The existing probe keeps its five-second operation deadline; this runner does not loosen product or probe guarantees."]}
    save_report(out, report)
    try:
        report["variants"] = preserve_variants(args.variant, "module", out)
        valgrind = shutil.which("valgrind")
        if valgrind is None:
            raise FileNotFoundError("valgrind is required; no replacement measurements were run")
        version = subprocess.run([valgrind, "--version"], capture_output=True, text=True, check=True, timeout=10)
        report["instrument"] = {"path": valgrind, "version": version.stdout.strip(),
                                "binary_sha256": hashlib.sha256(Path(valgrind).read_bytes()).hexdigest()}
        save_report(out, report)
        for index, payload_bytes in enumerate(PAYLOADS):
            for variant in balanced_order(report["variants"], index):
                points, attribution = [], []
                for count in OPERATIONS:
                    relative = f"storage-b{payload_bytes}/{variant['label']}-n{count}"
                    attempt = {"variant": variant["label"], "payload_bytes": payload_bytes,
                               "operations": count, "directory": relative, "status": "running"}
                    report["attempts"].append(attempt)
                    save_report(out, report)
                    try:
                        point, stacks = execute(valgrind, variant["binary"], storage_spec(payload_bytes, count),
                                                out / relative, report["host"]["cpu_ticks_per_second"])
                        point["evidence_directory"] = relative
                        points.append(point)
                        attribution.append(stacks)
                        attempt.update(status="passed", observation=point)
                    except BaseException as error:
                        attempt.update(status="failed", error=f"{type(error).__name__}: {error}")
                        raise
                    finally:
                        save_report(out, report)
                report["runs"].append({"variant": variant["label"], "payload_bytes": payload_bytes,
                                       "samples": points, **marginal_result(points, attribution)})
                save_report(out, report)
        report["comparisons"] = comparisons(report)
        report["measurement_complete"] = True
    except BaseException as error:
        report["failure"] = f"{type(error).__name__}: {error}"
        save_report(out, report)
        raise
    save_report(out, report)
    print(json.dumps({"complete": True, "runs": len(report["runs"]), "report": str(out / "report.json")}))


if __name__ == "__main__":
    main()
