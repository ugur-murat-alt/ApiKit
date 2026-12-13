#!/usr/bin/env python3
"""Observe startup/idle costs of owned disabled and enabled-unused fixtures.

Kernel threads, file descriptors and CPU ticks are finite-resolution process
observations, not Tokio task counts or evidence of literal zero runtime work.
No request load, tracing, global profiler or external service is activated.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import signal
import time

import run
from profile_http_allocations import preserve_variants


def snapshot(pid):
    root = Path(f"/proc/{pid}")
    status = (root / "status").read_text()
    stat = (root / "stat").read_text().rsplit(")", 1)[1].split()
    descriptors = {}
    for path in (root / "fd").iterdir():
        try:
            target = path.readlink().as_posix()
        except FileNotFoundError:
            continue
        kind = ("socket" if target.startswith("socket:") else "pipe" if target.startswith("pipe:")
                else target if target.startswith("anon_inode:") else "file")
        descriptors[kind] = descriptors.get(kind, 0) + 1
    threads = []
    for task in sorted((root / "task").iterdir()):
        thread_stat = (task / "stat").read_text().rsplit(")", 1)[1].split()
        thread_status = (task / "status").read_text()
        def field(name):
            match = re.search(rf"^{name}:\s+(\d+)", thread_status, re.M)
            return int(match.group(1)) if match else None
        threads.append({"tid": int(task.name), "cpu_ticks": int(thread_stat[11]) + int(thread_stat[12]),
                        "voluntary_context_switches": field("voluntary_ctxt_switches"),
                        "involuntary_context_switches": field("nonvoluntary_ctxt_switches")})
    return {**run.process_usage(pid), "cpu_ticks": int(stat[11]) + int(stat[12]),
            "kernel_threads": len(threads), "threads": threads,
            "descriptor_counts": descriptors, "file_descriptors": sum(descriptors.values()),
            "memory": run.process_memory(pid),
            "status_threads": int(re.search(r"^Threads:\s+(\d+)", status, re.M).group(1))}


def save_report(out, report):
    temporary = out / "idle.json.tmp"
    temporary.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    temporary.replace(out / "idle.json")


def comparisons(report):
    result = []
    names = list(report["variant_provenance"])
    for index, candidate in enumerate(names):
        for reference in names[:index]:
            before = [row for row in report["runs"] if row["variant"] == reference]
            after = [row for row in report["runs"] if row["variant"] == candidate]
            effects = {key: run.paired_effect(before, after, key) for key in (
                "process_start_to_listen_seconds", "application_startup_seconds", "startup_rss_bytes",
                "idle_peak_sampled_rss_bytes", "kernel_threads_peak", "file_descriptors_peak")}
            base = {row["trial"]: row for row in before}
            differences = [{"trial": row["trial"],
                "idle_cpu_ticks_difference": row["idle_cpu_ticks"] - base[row["trial"]]["idle_cpu_ticks"],
                "startup_cpu_ticks_difference": row["startup_cpu_ticks"] - base[row["trial"]]["startup_cpu_ticks"]}
                for row in after]
            prior_build = report["variant_provenance"][reference].get("build", {})
            current_build = report["variant_provenance"][candidate].get("build", {})
            sources = [item.get("product_source_sha256") for item in (prior_build, current_build)]
            features = [item.get("features") for item in (prior_build, current_build)]
            if not all(sources) or not all(features):
                lane = "unknown"
            elif sources[0] != sources[1] and features[0] != features[1]:
                lane = "mixed_revision_and_feature_comparison"
            elif sources[0] != sources[1]:
                lane = "apikit_revision_regression"
            elif features[0] != features[1]:
                lane = "enabled_unused_features"
            else:
                lane = "same_configuration_repeat"
            result.append({"reference": reference, "candidate": candidate, "effects": effects,
                "lane": lane, "reference_features": features[0], "candidate_features": features[1],
                "absolute_cpu_tick_differences": differences,
                "cpu_percent_effect": None,
                "scope": "Zero CPU ticks have no percentage denominator; all absolute observations remain visible.",
                "direct_axum_target_acceptance": "not_applicable"})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--variant", action="append", required=True, help="label=owned local binary; matching build.json required")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--trials", type=int, default=6)
    parser.add_argument("--idle-seconds", type=float, default=3)
    parser.add_argument("--sample-seconds", type=float, default=.25)
    args = parser.parse_args()
    if (platform.system() != "Linux" or not 1 <= args.trials <= 30
            or not 1 <= args.idle_seconds <= 60 or not .05 <= args.sample_seconds <= 1):
        parser.error("Linux; 1..30 trials, 1..60 idle seconds and .05..1 sample seconds are required")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output must be empty; failed and successful observations are retained")
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt("idle measurements interrupted; partial evidence retained")
    signal.signal(signal.SIGTERM, interrupted)
    report = {"schema_version": 1, "measurement_contract": "apikit-feature-idle-v1",
        "measurement_complete": False, "settings": {"trials": args.trials,
            "idle_seconds": args.idle_seconds, "sample_seconds": args.sample_seconds,
            "active_adapters": False, "metrics_enabled": False, "resources": 0},
        "cpu_ticks_per_second": os.sysconf("SC_CLK_TCK"), "platform": platform.platform(),
        "runner_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "helper_sha256": {name: hashlib.sha256(Path(__file__).with_name(name).read_bytes()).hexdigest()
                          for name in ("run.py", "profile_http_allocations.py")},
        "variant_provenance": {}, "attempts": [], "runs": [], "comparisons": [],
        "disabled_runtime_acceptance": "unverified",
        "limitations": ["Whole-process idle CPU has kernel-tick resolution; zero observed ticks is not literal zero CPU.",
            "Kernel thread/fd counts do not count Tokio tasks or attribute timer ownership.",
            "No socket request is sent until after idle observation; a complete response is then checked before owned shutdown.",
            "Enabled-unused features are separate from disabled-module evidence; generic code-layout and binary/startup costs remain observable.",
            "Combine this evidence with source/cfg/dependency or identical-executable controls; idle timing alone cannot establish disabled-feature absence.",
            "Startup CPU ticks include loader/runtime/application setup; RSS maps are process snapshots, not per-Rust-object sizes."]}
    save_report(out, report)
    try:
        specs, report["variant_provenance"] = preserve_variants(args.variant, out)
        if any(record["build"]["package"] != "apikit-bench-managed" for record in report["variant_provenance"].values()):
            raise ValueError("idle feature lane requires managed fixtures; direct Axum target comparisons are separate")
        save_report(out, report)
        for trial in range(args.trials):
            for name, binary in run.balanced_order(specs, trial):
                directory = out / f"trial-{trial}-{name}"
                attempt = {"trial": trial, "variant": name, "directory": directory.name, "status": "running"}
                report["attempts"].append(attempt)
                save_report(out, report)
                try:
                    with run.Server(binary, directory) as server:
                        initial = snapshot(server.process.pid)
                        samples = [{"elapsed_seconds": 0, **initial}]
                        started = time.monotonic()
                        deadline = started + args.idle_seconds
                        while time.monotonic() < deadline:
                            time.sleep(min(args.sample_seconds, max(0, deadline - time.monotonic())))
                            samples.append({"elapsed_seconds": time.monotonic() - started, **snapshot(server.process.pid)})
                        final = samples[-1]
                        status, headers, body = run.call(server.port, "GET", "/json")
                        if status != 200 or body != run.PAYLOAD_BYTES:
                            raise ValueError("post-idle complete response validation failed")
                        run.assert_correlation(headers)
                        row = {"trial": trial, "variant": name, "samples": samples,
                            "process_start_to_listen_seconds": server.startup_seconds,
                            "application_startup_seconds": server.application_startup_seconds,
                            "startup_cpu_ticks": initial["cpu_ticks"],
                            "startup_rss_bytes": server.startup_usage["rss_bytes"],
                            "idle_cpu_ticks": final["cpu_ticks"] - initial["cpu_ticks"],
                            "idle_elapsed_seconds": final["elapsed_seconds"],
                            "idle_peak_sampled_rss_bytes": max(sample["rss_bytes"] for sample in samples),
                            "kernel_threads_peak": max(sample["kernel_threads"] for sample in samples),
                            "file_descriptors_peak": max(sample["file_descriptors"] for sample in samples),
                            "post_idle_response_validated": True}
                        if row["idle_cpu_ticks"] < 0:
                            raise ValueError("process CPU accounting moved backwards")
                    report["runs"].append(row)
                    attempt.update(status="passed")
                except BaseException as error:
                    attempt.update(status="failed", error=f"{type(error).__name__}: {error}")
                    raise
                finally:
                    save_report(out, report)
        if run.variant_provenance(specs) != report["variant_provenance"]:
            raise ValueError("preserved binary/build provenance changed during idle observation")
        report["comparisons"] = comparisons(report)
        report["measurement_complete"] = True
    except BaseException as error:
        report["failure"] = f"{type(error).__name__}: {error}"
        save_report(out, report)
        raise
    save_report(out, report)
    print(json.dumps({"complete": True, "observations": len(report["runs"]), "report": str(out / "idle.json")}))


if __name__ == "__main__":
    main()
