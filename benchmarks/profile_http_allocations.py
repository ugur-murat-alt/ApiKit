#!/usr/bin/env python3
"""Repeated owned HTTP DHAT trials; never use instrumented time as CPU/latency evidence.

Run public and active fixtures separately with matching raw/base/head builds.
Each trial is an independent pair of processes at N and 2N complete requests.
Historical single-pair reports and their evaluator retain their original meaning.
"""
import argparse
import contextlib
import hashlib
import json
import math
from pathlib import Path
import platform
import shutil
import signal
import subprocess

import product_targets
import run
from profile_storage_allocations import validated_dhat


PUBLIC_SCENARIOS = (("/plaintext", 0), ("/json", 0), ("/echo", 0),
                    ("/resources", 0), ("/resources", 32))
POINT_TIMEOUT_SECONDS = 600
WARMUP_REQUESTS = 100


def scenarios(active, paths=()):
    values = [(path, 0) for path in run.ACTIVE_PATHS] if active else list(PUBLIC_SCENARIOS)
    if paths and not set(paths).issubset({path for path, _ in values}):
        raise ValueError("profile path does not belong to the selected public/active fixture")
    return [value for value in values if not paths or value[0] in paths]


def save_report(out, report):
    temporary = out / "allocations.json.tmp"
    temporary.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    temporary.replace(out / "allocations.json")


@contextlib.contextmanager
def point_deadline():
    def expired(_signum, _frame):
        raise TimeoutError(f"instrumented point exceeded {POINT_TIMEOUT_SECONDS} seconds")

    previous = signal.signal(signal.SIGALRM, expired)
    signal.setitimer(signal.ITIMER_REAL, POINT_TIMEOUT_SECONDS)
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)


def preserve_variants(values, out):
    original = run.variants(values)
    if len(original) < 2:
        raise ValueError("at least two distinct variants are required")
    provenance = run.variant_provenance(original)
    if any(not record["verified"] for record in provenance.values()):
        raise ValueError("every binary requires matching sibling build.json provenance")
    copied = []
    for name, binary in original:
        directory = out / "variants" / name
        directory.mkdir(parents=True, exist_ok=False)
        destination = directory / "server"
        shutil.copy2(binary, destination)
        shutil.copy2(binary.parent / "build.json", directory / "build.json")
        if hashlib.sha256(destination.read_bytes()).hexdigest() != provenance[name]["binary_sha256"]:
            raise ValueError("binary changed while preserving allocation inputs")
        copied.append((name, destination))
    return copied, provenance


def collect_point(binary, directory, path, resources, count, active, valgrind, metrics=False):
    directory.mkdir(parents=True, exist_ok=False)
    dhat = directory / "dhat.json"
    prefix = [valgrind, "--tool=dhat", "--error-exitcode=97", f"--dhat-out-file={dhat}"]
    (directory / "input.json").write_text(json.dumps({"binary": str(binary), "prefix": prefix,
        "path": path, "resources": resources, "requests": count, "warmup_requests": WARMUP_REQUESTS,
        "active": active, "metrics": metrics, "instrumented_request_timeout_ms": 10000,
        "point_timeout_seconds": POINT_TIMEOUT_SECONDS}, indent=2) + "\n")
    with point_deadline():
        with run.Server(binary, directory, resources=resources, prefix=prefix,
                        timeout_ms=10000, active=active, metrics=metrics) as server:
            run.instrument_requests(server, path, count)
    totals, stacks = validated_dhat(dhat)
    return {"requests": count, "warmup_requests": WARMUP_REQUESTS,
            "completed_requests": count, "failures": 0,
            "dhat_sha256": hashlib.sha256(dhat.read_bytes()).hexdigest(), **totals}, stacks


def marginal_result(points, attributions, requests):
    if (not isinstance(requests, int) or isinstance(requests, bool) or requests <= 0
            or [point.get("requests") for point in points] != [requests, 2 * requests]):
        raise ValueError("exactly the declared N and 2N observations are required")
    for point in points:
        if (point.get("completed_requests") != point["requests"] or point.get("failures") != 0
                or point.get("warmup_requests") != WARMUP_REQUESTS):
            raise ValueError("incomplete responses or unmatched warmup invalidate an allocation pair")
        for key in ("allocation_blocks", "allocated_bytes", "peak_live_bytes", "peak_live_blocks",
                    "exit_live_bytes", "exit_live_blocks"):
            if not isinstance(point.get(key), int) or isinstance(point[key], bool) or point[key] < 0:
                raise ValueError("invalid whole-process allocation totals")
    blocks = (points[1]["allocation_blocks"] - points[0]["allocation_blocks"]) / requests
    size = (points[1]["allocated_bytes"] - points[0]["allocated_bytes"]) / requests
    if blocks <= 0 or size <= 0:
        raise ValueError("nonpositive allocation slope; preserve the failed pair without automatic retry")
    result = {"successes": 3 * requests, "failures": 0,
              "marginal_allocations_per_request": blocks,
              "marginal_allocated_bytes_per_request": size}
    if attributions is not None:
        stacks = run.marginal_allocation_stacks(*attributions, requests)
        if (not math.isclose(sum(row["allocations_per_request"] for row in stacks), blocks, abs_tol=1e-6)
                or not math.isclose(sum(row["bytes_per_request"] for row in stacks), size, abs_tol=1e-6)):
            raise ValueError("allocation stack slopes do not reconcile with total slopes")
        result["marginal_stacks"] = stacks
    return result


def allocation_assessments(report):
    """Recompute paired effects from complete raw trial points, not cached summaries."""
    comparisons = []
    names = list(report["variant_provenance"])
    for path, resources in report["scenarios"]:
        for index, candidate in enumerate(names):
            for reference in names[:index]:
                rows = [row for row in report["runs"] if row["variant"] in (reference, candidate)
                        and row["path"] == path and row["resources"] == resources]
                lane, applicable, comparable, reason, comparator = product_targets.comparison_scope(
                    report, reference, candidate)
                invalid = product_targets.valid_runtime_evidence(report, reference, candidate, rows, path, resources)
                for row in rows:
                    try:
                        actual = marginal_result(row["samples"], None, report["settings"]["requests"])
                        if any(row.get(key) != value for key, value in actual.items()):
                            invalid = "Stored allocation slope differs from the retained N/2N accounting."
                    except (KeyError, TypeError, ValueError):
                        invalid = "Missing, incomplete or invalid retained N/2N accounting."
                if invalid:
                    comparable = False
                    reason = invalid if applicable is not False else reason
                effects = {}
                if not invalid:
                    for name, key in (("allocations", "marginal_allocations_per_request"),
                                      ("allocated_bytes", "marginal_allocated_bytes_per_request")):
                        effects[name] = run.paired_effect([row for row in rows if row["variant"] == reference],
                            [row for row in rows if row["variant"] == candidate], key)
                data = {name: [{"trial": row.get("trial"), "value": row.get("marginal_allocations_per_request")}
                               for row in rows if row["variant"] == variant]
                        for name, variant in (("reference", reference), ("candidate", candidate))}
                metric = product_targets.effect_assessment("allocation_count_per_request_increase_percent",
                    effects.get("allocations"), data, comparable=comparable, applicable=applicable,
                    reason=reason, exclusions=report["allocation_limitations"])
                comparisons.append({"lane": lane, "comparator": comparator,
                    "scenario": {"path": path, "resources": resources},
                    "effects": effects, "metrics": [metric], "evidence_error": invalid})
    return product_targets.target_set(comparisons=comparisons, production_acceptance="unverified")


def check_parity(specs, selected, active, out, report):
    for name, binary in specs:
        with run.Server(binary, out / f"capacity-parity-{name}", capacity=1,
                        active=active, metrics=name.endswith("metrics")) as server:
            report["parity"].append({"variant": name, "capacity_probe": run.capacity_parity(server)})
        for resources in sorted({resources for _, resources in selected}):
            with run.Server(binary, out / f"parity-{name}-r{resources}", resources=resources,
                            active=active, metrics=name.endswith("metrics")) as server:
                report["parity"].append({"variant": name, "resources": resources,
                                         "checks": run.parity(server.port, resources)})
                if active:
                    report["parity"].append({"variant": name, "active_checks": run.active_parity(server.port)})
            save_report(out, report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--variant", action="append", required=True, help="label=owned local server; sibling build.json required")
    parser.add_argument("--out", type=Path, required=True, help="new or empty output; failures are never overwritten")
    parser.add_argument("--trials", type=int, default=6)
    parser.add_argument("--requests", type=int, default=500, help="N complete requests per process, plus fixed 100-request warmup")
    parser.add_argument("--active", action="store_true")
    parser.add_argument("--path", action="append", default=[], choices=[path for path, _ in PUBLIC_SCENARIOS] + list(run.ACTIVE_PATHS))
    args = parser.parse_args()
    if platform.system() != "Linux" or not 1 <= args.trials <= 30 or not 1 <= args.requests <= 10000:
        parser.error("Linux, 1..30 trials and 1..10000 requests are required; fewer than six trials remain unverified")
    try:
        selected = scenarios(args.active, args.path)
    except ValueError as error:
        parser.error(str(error))
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output must be empty; existing successful and failed evidence is preserved")
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt("allocation measurements interrupted; partial evidence retained")
    signal.signal(signal.SIGTERM, interrupted)
    report = run.environment()
    report.update(schema_version=1, measurement_contract="apikit-http-dhat-repeated-v1",
        measurement_complete=False, settings={"trials": args.trials, "requests": args.requests,
        "warmup_requests": WARMUP_REQUESTS, "active_adapters": args.active,
        "ordering": "balanced variant/scenario rotation; alternating N/2N order"},
        scenarios=selected, variant_provenance={}, parity=[], attempts=[], runs=[],
        method="Independent fresh DHAT processes at N and 2N; (2N minus N)/N per trial, then paired trial bootstrap. One fully consumed keepalive client; fixed 100-request warmup in each process.",
        allocation_limitations=[
            "Instrumentation changes execution speed; its wall time and CPU are not ordinary runtime evidence.",
            "Whole-process peak-live/exit-live bytes and blocks are retained per process, not subtracted as per-request peaks or labelled as leaks.",
            "Negative individual stack differences are retained as noise; a nonpositive total slope invalidates that pair without automatic retry.",
            "Shared-host paired intervals are exploratory; no production capacity, TLS, remote-service or open-loop acceptance is inferred.",
            "All declared pairs and behavior/capacity parity must complete; a failed attempt cannot yield target acceptance.",
        ],
        runner_sha256=hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        helper_sha256={name: hashlib.sha256(Path(__file__).with_name(name).read_bytes()).hexdigest()
            for name in ("run.py", "product_targets.py", "profile_storage_allocations.py", "run_module_probes.py")})
    save_report(out, report)
    try:
        valgrind = shutil.which("valgrind")
        if valgrind is None:
            raise FileNotFoundError("Valgrind DHAT is required; no replacement allocation data is fabricated")
        report["instrument"] = subprocess.check_output([valgrind, "--version"], text=True, timeout=10).strip()
        specs, report["variant_provenance"] = preserve_variants(args.variant, out)
        save_report(out, report)
        check_parity(specs, selected, args.active, out, report)
        for trial in range(args.trials):
            for path, resources in run.balanced_order(selected, trial):
                for name, binary in run.balanced_order(specs, trial):
                    points, stacks = {}, {}
                    for count in run.balanced_order([args.requests, 2 * args.requests], trial):
                        relative = f"trial-{trial}/{path[1:]}-r{resources}/{name}-n{count}"
                        attempt = {"trial": trial, "variant": name, "path": path, "resources": resources,
                                   "requests": count, "directory": relative, "status": "running"}
                        report["attempts"].append(attempt)
                        save_report(out, report)
                        try:
                            point, attribution = collect_point(binary, out / relative, path, resources,
                                                               count, args.active, valgrind,
                                                               metrics=name.endswith("metrics"))
                            point["evidence_directory"] = relative
                            points[count], stacks[count] = point, attribution
                            attempt.update(status="passed", observation=point)
                        except BaseException as error:
                            attempt.update(status="failed", error=f"{type(error).__name__}: {error}")
                            raise
                        finally:
                            save_report(out, report)
                    ordered = [args.requests, 2 * args.requests]
                    samples = [points[count] for count in ordered]
                    row = {"trial": trial, "variant": name, "path": path, "resources": resources,
                           "samples": samples, "point_order": list(points)}
                    report["runs"].append(row)
                    row.update(marginal_result(samples, [stacks[count] for count in ordered], args.requests))
                    save_report(out, report)
        if run.variant_provenance(specs) != report["variant_provenance"]:
            raise ValueError("preserved binary or build provenance changed during measurement")
        report["measurement_complete"] = True
        report["product_targets"] = allocation_assessments(report)
    except BaseException as error:
        report["measurement_complete"] = False
        report["failure"] = f"{type(error).__name__}: {error}"
        report["product_targets"] = allocation_assessments(report)
        save_report(out, report)
        raise
    save_report(out, report)
    print(json.dumps({"complete": True, "pairs": len(report["runs"]), "report": str(out / "allocations.json")}))


if __name__ == "__main__":
    main()
