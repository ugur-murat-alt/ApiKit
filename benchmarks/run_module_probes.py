#!/usr/bin/env python3
"""Serial paired, owned-process module probes; never a direct-Axum acceptance gate."""
import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import re
import shutil
import signal
import subprocess
import time

from run import balanced_order, paired_effect

MODULE_CONTRACT = "apikit-owned-runtime-probe-v1"
GRPC_CONTRACT = "apikit-owned-grpc-probe-v1"
GRPC_FIXTURE_KEY = "runtime-cost-probe-disposable-grpc-key-32-bytes"
MAX_JSON_BYTES = 8 * 1024 * 1024


def scenarios(include_grpc=False):
    result = []

    def add(name, operations, warmup, resources=32, payload=16 * 1024, kind="module"):
        result.append({"id": f"{name}-r{resources}-b{payload}" if name == "storage" or name.startswith("registry-") else name,
                       "kind": kind, "scenario": name, "operations": operations,
                       "warmup": warmup, "resources": resources, "payload_bytes": payload})

    for name in ("registry-lookup", "registry-clone"):
        for count in (0, 32):
            add(name, 100_000, 1000, resources=count)
    add("router-clone", 100_000, 1000)
    for name in ("tasks", "jobs", "events"):
        add(name, 2000, 100)
    for name in ("resource-lifecycle", "plugin-lifecycle"):
        add(name, 100, 2)
    for size in (16 * 1024, 5 * 1024 * 1024 + 17, 10 * 1024 * 1024):
        add("storage", 16, 2, payload=size)
    add("webhooks", 1000, 100)
    if include_grpc:
        for mode in ("unary", "server-streaming"):
            add(f"grpc-{mode}", 2000, 100, kind="grpc")
    return result


def read_json(path):
    path = Path(path)
    if path.stat().st_size > MAX_JSON_BYTES:
        raise ValueError("JSON evidence exceeds its finite size bound")

    def unique_pairs(pairs):
        value = {}
        for key, item in pairs:
            if key in value:
                raise ValueError("duplicate JSON field")
            value[key] = item
        return value

    def reject_constant(value):
        raise ValueError(f"nonfinite JSON constant: {value}")

    return json.loads(path.read_text(), object_pairs_hook=unique_pairs, parse_constant=reject_constant)


def integer(value, minimum=0):
    return isinstance(value, int) and not isinstance(value, bool) and value >= minimum


def require_equal(record, fields, description):
    if not isinstance(record, dict) or any(type(record.get(key)) is not type(value) or record[key] != value
                                           for key, value in fields.items()):
        raise ValueError(f"missing or invalid {description}")


def validate_result(payload, spec, ticks_per_second):
    contract = GRPC_CONTRACT if spec["kind"] == "grpc" else MODULE_CONTRACT
    require_equal(payload, {"schema_version": 1, "measurement_contract": contract,
                           "scenario": spec["scenario"], "operations": spec["operations"],
                           "warmup_operations": spec["warmup"],
                           "direct_axum_target_acceptance": "not_applicable",
                           "production_acceptance": "unverified"}, "probe contract")
    if any(not isinstance(payload.get(key), str) or not payload[key]
           for key in ("runtime", "cpu_scope", "timed_loop_scope", "comparison_lane")):
        raise ValueError("missing explicit probe measurement scope")
    observation = payload.get("observation")
    if not isinstance(observation, dict):
        raise ValueError("missing completed observation")
    measured = observation.get("measurement")
    require_equal(measured, {"completed_operations": spec["operations"]}, "completed operations")
    elapsed, per_operation = measured.get("elapsed_ns"), measured.get("ns_per_completed_operation")
    if (not integer(elapsed, 1) or isinstance(per_operation, bool)
            or not isinstance(per_operation, (int, float)) or not math.isfinite(per_operation)
            or not math.isclose(per_operation, elapsed / spec["operations"], rel_tol=1e-10, abs_tol=1e-6)):
        raise ValueError("invalid elapsed time or per-operation arithmetic")
    before, after = measured.get("process_before"), measured.get("process_after")
    if not isinstance(before, dict) or not isinstance(after, dict):
        raise ValueError("missing process observations")
    memory_keys = ("rss_bytes", "lifetime_peak_rss_bytes", "rss_anonymous_bytes", "rss_file_bytes", "rss_shared_bytes")
    for sample in (before, after):
        if any(key not in sample or (sample[key] is not None and not integer(sample[key])) for key in memory_keys):
            raise ValueError("invalid process memory observation")
    cpu_keys = ("user_cpu_ticks", "system_cpu_ticks")
    cpu_values = [sample.get(key) for sample in (before, after) for key in cpu_keys]
    if any(value is not None and not integer(value) for value in cpu_values):
        raise ValueError("invalid process CPU observation")
    reported_ticks = payload.get("cpu_ticks_per_second")
    if reported_ticks is not None and (not integer(reported_ticks, 1) or reported_ticks != ticks_per_second):
        raise ValueError("probe CPU tick frequency differs from this host")
    delta, cpu_per_operation = None, None
    status = "unresolved_missing_ticks"
    if all(integer(value) for value in cpu_values) and reported_ticks is not None:
        if after["user_cpu_ticks"] < before["user_cpu_ticks"] or after["system_cpu_ticks"] < before["system_cpu_ticks"]:
            raise ValueError("process CPU counters moved backwards")
        delta = sum(cpu_values[2:]) - sum(cpu_values[:2])
        status = "unresolved_zero_ticks" if delta == 0 else "coarse_positive_ticks"
        if delta > 0:
            cpu_per_operation = delta * 1_000_000 / ticks_per_second / spec["operations"]
    total = spec["operations"] + spec["warmup"]
    name = spec["scenario"]
    if name not in ("resource-lifecycle", "plugin-lifecycle") and spec["kind"] != "grpc":
        if not integer(observation.get("cleanup_elapsed_ns")):
            raise ValueError("missing completed cleanup observation")
    if spec["kind"] == "grpc":
        require_equal(observation, {"messages_per_completed_operation": 1 if name == "grpc-unary" else 2}, "gRPC response scope")
        require_equal(observation.get("preflight"), dict.fromkeys(
            ("validated_positive", "unauthenticated", "wrong_key", "tenant_denied", "invalid_quantity"), True), "gRPC preflight")
        cleanup = observation.get("cleanup")
        require_equal(cleanup, {"joined": True}, "gRPC joined cleanup")
        require_equal(cleanup.get("tasks"), dict.fromkeys(
            ("unfinished", "failed", "panicked", "cancelled", "timed_out"), 0), "gRPC task cleanup")
        latencies = measured.get("latency_ns")
        if (not isinstance(latencies, list) or len(latencies) != spec["operations"]
                or any(not integer(value, 1) for value in latencies) or sum(latencies) > elapsed):
            raise ValueError("invalid full gRPC latency series")
    else:
        require_equal(payload, {"payload_bytes_requested": spec["payload_bytes"], "postgres_fixture_opt_in": False}, "module scope")
        if name.startswith("registry-"):
            require_equal(observation, {"registered_resources": spec["resources"],
                                       "resources_started_and_stopped": spec["resources"]}, "resource cleanup counts")
        elif name == "router-clone":
            require_equal(observation, {"registered_resources": spec["resources"]}, "router resource scope")
        elif name in ("resource-lifecycle", "plugin-lifecycle"):
            require_equal(observation, {"resources_started_and_stopped_including_warmup": total,
                                       "static_plugin_registration": name == "plugin-lifecycle"}, "lifecycle completion")
        elif name == "tasks":
            require_equal(observation.get("outcomes_including_warmup"), {"completed": total, **dict.fromkeys(
                ("unfinished", "failed", "panicked", "cancelled", "timed_out", "dropped_completions"), 0)}, "task completion")
        elif name == "jobs":
            require_equal(observation.get("outcomes_including_warmup"), {"accepted": total, "completed": total,
                **dict.fromkeys(("failed", "cancelled", "queued", "running"), 0)}, "job completion")
        elif name == "events":
            require_equal(observation.get("outcomes_including_warmup"), {"published": total, "enqueued": total,
                "completed": total, "closed": True, **dict.fromkeys(
                    ("rejected", "failed", "timed_out", "cancelled", "pending", "workers"), 0)}, "event drain")
        elif name == "storage":
            require_equal(observation, {"payload_bytes": spec["payload_bytes"], "multipart": spec["payload_bytes"] > 5 * 1024 * 1024}, "storage workload")
            require_equal(observation.get("outcomes_including_warmup"), {"closed": True,
                "uploaded_bytes": total * spec["payload_bytes"], "downloaded_bytes": total * spec["payload_bytes"],
                **dict.fromkeys(("active_operations", "reserved_buffer_bytes", "pending_multipart_uploads",
                                "cleanup_failures", "unknown_multipart_outcomes"), 0)}, "storage cleanup and byte counts")
        elif name == "webhooks":
            require_equal(observation, {"verified_and_completed_including_warmup": total, "dedup_capacity": total}, "webhook completion")
            require_equal(observation.get("preflight"), dict.fromkeys(
                ("tampered_body_rejected", "missing_signature_rejected", "completed_duplicate_rejected"), True), "webhook preflight")
        else:
            raise ValueError("unsupported module scenario")
    return {"ns_per_completed_operation": per_operation, "elapsed_ns": elapsed,
            "completed_operations": spec["operations"], "process_before": before, "process_after": after,
            "process_cpu_ticks_delta": delta, "cpu_ticks_status": status,
            "process_cpu_us_per_completed_operation": cpu_per_operation,
            "cpu_scope": payload.get("cpu_scope"), "timed_loop_scope": payload.get("timed_loop_scope"),
            "memory_scope": payload.get("memory_scope", "before/after process snapshots; VmHWM includes startup and warmup, not sampled workload peak"),
            "operation": observation.get("operation", name)}


def save_report(out, report):
    temporary = out / "report.json.tmp"
    temporary.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    temporary.replace(out / "report.json")


def check_probe_sources(result, kind):
    if len({item["probe_source_sha256"] for item in result}) == 1:
        return
    # Only the module builder validates the complete one-to-one forwarding
    # table and verifies actual selected features in Cargo's artifact event.
    if kind not in ("module", "outbox"):
        raise ValueError("paired variants do not use the identical probe source")
    builds = [item["build"] for item in result]
    for metadata in builds:
        features = metadata.get("features")
        artifact = metadata.get("cargo_artifact", {})
        if (metadata.get("kind") != "module" or not isinstance(features, str) or not features
                or not isinstance(artifact, dict) or sorted(artifact.get("features", [])) != sorted(features.split(","))
                or not isinstance(metadata.get("guarded_inputs_sha256"), dict)
                or not metadata["guarded_inputs_sha256"].get("benchmarks/Cargo.toml")
                or not all(isinstance(metadata.get(key), str) and re.fullmatch(r"[0-9a-f]{64}", metadata[key])
                           for key in ("builder_sha256", "selected_module_sha256", "probe_source_sha256"))):
            raise ValueError("missing matched module build identity")
    # The product workspace Cargo.toml can differ between revisions. The
    # benchmark workspace and Cargo configuration must still match.
    guards = [{k: v for k, v in item["guarded_inputs_sha256"].items() if k != "Cargo.toml"} for item in builds]
    if any(value != guards[0] for value in guards[1:]):
        raise ValueError("paired module build configuration differs")
    for key in ("builder_sha256", "selected_module_sha256"):
        if not builds[0].get(key) or any(item.get(key) != builds[0][key] for item in builds[1:]):
            raise ValueError(f"paired module variants differ in {key}")
    for item in result:
        item["source_comparison"] = "identical except unselected feature forwarding"


def preserve_variants(values, kind, out):
    result = []
    for value in values:
        label, path = value.split("=", 1)
        if not re.fullmatch(r"[a-z0-9_-]{1,40}", label):
            raise ValueError("invalid variant label")
        binary = Path(path).resolve(strict=True)
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        metadata_path = binary.parent / "build.json"
        metadata = read_json(metadata_path)
        if not isinstance(metadata, dict) or metadata.get("binary_sha256") != digest:
            raise ValueError(f"{kind}/{label}: build metadata does not identify this binary")
        source_hash = metadata.get("probe_source_sha256", metadata.get("harness_sha256"))
        for field in (source_hash, metadata.get("product_source_sha256")):
            if not isinstance(field, str) or not re.fullmatch(r"[0-9a-f]{64}", field):
                raise ValueError(f"{kind}/{label}: missing source identity")
        destination = out / "provenance" / kind / label
        destination.mkdir(parents=True, exist_ok=False)
        shutil.copy2(binary, destination / "probe")
        shutil.copy2(metadata_path, destination / "build.json")
        if hashlib.sha256((destination / "probe").read_bytes()).hexdigest() != digest:
            raise ValueError("binary changed while copying provenance")
        result.append({"label": label, "binary": str(destination / "probe"),
                       "binary_sha256": digest, "probe_source_sha256": source_hash,
                       "build": metadata, "original_binary": str(binary)})
    if not 2 <= len(result) <= 3 or len({item["label"] for item in result}) != len(result):
        raise ValueError("each probe kind requires two or three unique paired variants")
    check_probe_sources(result, kind)
    for key in ("rustc", "cargo", "profile", "features", "build_environment"):
        items = [item["build"].get(key) for item in result]
        if any(item is None for item in items) or any(item != items[0] for item in items[1:]):
            raise ValueError(f"paired variants have missing or unequal {key}")
    return result


def stop_process(process):
    if process.poll() is not None:
        return
    try:
        os.killpg(process.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=5)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        process.wait(timeout=5)


def execute(binary, spec, directory, deadline_seconds, timeout_seconds):
    directory.mkdir(parents=True, exist_ok=False)
    command = [binary, "--operations", str(spec["operations"]), "--warmup", str(spec["warmup"]),
               "--deadline-seconds", str(deadline_seconds)]
    environment = os.environ.copy()
    if spec["kind"] == "grpc":
        command += ["--mode", spec["scenario"].removeprefix("grpc-")]
        environment["APIKIT_GRPC_KEY"] = GRPC_FIXTURE_KEY
    else:
        command += ["--scenario", spec["scenario"], "--resources", str(spec["resources"]),
                    "--payload-bytes", str(spec["payload_bytes"])]
    started = time.monotonic()
    with (directory / "stdout.json").open("w") as stdout, (directory / "stderr.log").open("w") as stderr:
        process = subprocess.Popen(command, stdout=stdout, stderr=stderr, env=environment, start_new_session=True)
        try:
            returncode = process.wait(timeout=timeout_seconds)
        finally:
            stop_process(process)
    if returncode != 0:
        raise RuntimeError(f"probe exited {returncode}; retained {directory / 'stderr.log'}")
    return read_json(directory / "stdout.json"), time.monotonic() - started, command


def comparisons(report):
    results = []
    for spec in report["scenarios"]:
        variants = report["variants"][spec["kind"]]
        rows = [item for item in report["runs"] if item["scenario_id"] == spec["id"]]
        for index, candidate in enumerate(variants):
            for reference in variants[:index]:
                before = [row for row in rows if row["variant"] == reference["label"]]
                after = [row for row in rows if row["variant"] == candidate["label"]]
                if len(before) != report["trials"] or len(after) != report["trials"]:
                    raise ValueError("partial scenario cannot yield a paired result")
                results.append({"scenario_id": spec["id"], "kind": spec["kind"],
                    "reference": reference["label"], "candidate": candidate["label"],
                    "wall_ns_per_completed_operation": paired_effect(before, after, "ns_per_completed_operation"),
                    "cpu_percentage_effect": None,
                    "cpu_reason": "Coarse process ticks are retained per trial; no CPU percentage claim is inferred, including from zero-tick runs.",
                    "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified"})
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--variant", action="append", required=True, help="label=runtime_cost_probe; sibling build.json required")
    parser.add_argument("--grpc-variant", action="append", default=[], help="label=runtime_cost_grpc; sibling build.json required")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--trials", type=int, default=6)
    parser.add_argument("--deadline-seconds", type=int, default=120)
    parser.add_argument("--process-timeout-seconds", type=int, default=150)
    args = parser.parse_args()
    if (os.name != "posix" or not 6 <= args.trials <= 30 or not 1 <= args.deadline_seconds <= 600
            or not args.deadline_seconds + 15 <= args.process_timeout_seconds <= 660):
        parser.error("requires POSIX, 6–30 trials and a finite process timeout at least 15 seconds beyond the workload deadline")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output directory must be empty; existing attempts are never overwritten")
    report = {"schema_version": 1, "measurement_contract": "apikit-paired-module-probes-v1",
              "measurement_complete": False, "trials": args.trials, "scenarios": scenarios(bool(args.grpc_variant)),
              "variants": {}, "attempts": [], "runs": [], "comparisons": [],
              "host": {"platform": platform.platform(), "python": platform.python_version(),
                       "cpu_ticks_per_second": os.sysconf("SC_CLK_TCK")},
              "runner_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
              "ordering": "serial processes; variant and scenario order use balanced rotation/reversal",
              "limits": {"workload_deadline_seconds": args.deadline_seconds, "process_timeout_seconds": args.process_timeout_seconds},
              "comparison_lane": "previous APIKit source with identical fixture and recorded build configuration",
              "direct_axum_target_acceptance": "not_applicable", "production_acceptance": "unverified",
              "limitations": ["same-process costs include assertions and probe bookkeeping", "gRPC includes native client and server CPU/memory",
                  "memory is before/after RSS plus process-lifetime VmHWM, not a sampled workload peak",
                  "CPU ticks include sampling overhead; zero ticks are unresolved, never zero cost",
                  "storage uses a bounded deterministic sink/source, not S3 or durability", "webhooks exclude HTTP receiver delivery",
                  "no PostgreSQL calls, independent load generator, maximum capacity or production acceptance"]}
    save_report(out, report)
    try:
        report["variants"]["module"] = preserve_variants(args.variant, "module", out)
        if args.grpc_variant:
            report["variants"]["grpc"] = preserve_variants(args.grpc_variant, "grpc", out)
        if any(args.trials % len(group) for group in report["variants"].values()):
            raise ValueError("trial count must balance every variant position")
        save_report(out, report)
        for trial in range(args.trials):
            for spec in balanced_order(report["scenarios"], trial):
                ordered = balanced_order(report["variants"][spec["kind"]], trial)
                for variant in ordered:
                    relative = f"trial-{trial}/{spec['id']}/{variant['label']}"
                    attempt = {"trial": trial, "scenario_id": spec["id"], "variant": variant["label"],
                               "kind": spec["kind"], "directory": relative, "status": "running",
                               "variant_order": [item["label"] for item in ordered]}
                    report["attempts"].append(attempt)
                    save_report(out, report)
                    try:
                        payload, wall, command = execute(variant["binary"], spec, out / relative,
                                                         args.deadline_seconds, args.process_timeout_seconds)
                        row = validate_result(payload, spec, report["host"]["cpu_ticks_per_second"])
                        row.update(trial=trial, scenario_id=spec["id"], variant=variant["label"], kind=spec["kind"],
                                   evidence_directory=relative, command_wall_seconds=wall, command=command)
                        report["runs"].append(row)
                        attempt["status"] = "passed"
                    except BaseException as error:
                        attempt.update(status="failed", error=f"{type(error).__name__}: {error}")
                        raise
                    finally:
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
