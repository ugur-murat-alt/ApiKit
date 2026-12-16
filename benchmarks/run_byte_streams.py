#!/usr/bin/env python3
"""Owned loopback E2 native/APIKit observations; timing and DHAT are separate.

Requires Python websockets 16 (native maintained client) for the WS lane.
Every response is consumed and checked; missing/failed work is never a pass.
Only the child binary's printed loopback address can become a load target.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import contextlib
from datetime import datetime, timezone
import hashlib
import http.client
import importlib.metadata
import json
import os
from pathlib import Path
import platform
import random
import re
import selectors
import shutil
import signal
import statistics
import subprocess
import threading
import time

from build import product_provenance
from profile_storage_allocations import validated_dhat


def save(path, value):
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=2, allow_nan=False) + "\n")
    temporary.replace(path)


def percentile(values, fraction):
    ordered = sorted(values)
    return ordered[max(0, min(len(ordered) - 1, int(len(ordered) * fraction + .999999) - 1))]


def usage(pid):
    root = Path(f"/proc/{pid}")
    stat = (root / "stat").read_text().rsplit(")", 1)[1].split()
    values = {}
    for line in (root / "status").read_text().splitlines():
        field = line.split()
        if field[0] in ("VmRSS:", "VmHWM:"):
            values[field[0][:-1]] = int(field[1]) * 1024
    return {"cpu_ticks": int(stat[11]) + int(stat[12]), "rss_bytes": values["VmRSS"],
            "high_water_rss_bytes": values["VmHWM"],
            "threads": len(list((root / "task").iterdir())),
            "file_descriptors": len(list((root / "fd").iterdir()))}


class Sampler:
    def __init__(self, pid):
        self.pid, self.samples, self.stopped = pid, [], threading.Event()
        self.thread = threading.Thread(target=self.run, daemon=True)

    def run(self):
        while not self.stopped.is_set():
            try:
                self.samples.append({"at": time.monotonic(), **usage(self.pid)})
            except FileNotFoundError:
                break
            self.stopped.wait(.025)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.stopped.set()
        self.thread.join(timeout=2)
        if self.thread.is_alive():
            raise RuntimeError("memory sampler did not stop")


@contextlib.contextmanager
def server(binary, variant, directory, affinity, valgrind=None):
    directory.mkdir(parents=True, exist_ok=False)
    prefix = [] if valgrind is None else [str(valgrind), "--tool=dhat", "--error-exitcode=97",
        f"--dhat-out-file={directory / 'dhat.json'}"]
    debug_root = os.environ.get("APIKIT_VALGRIND_DEBUG")
    if valgrind is not None and debug_root:
        prefix.append(f"--extra-debuginfo-path={debug_root}")
    taskset = shutil.which("taskset")
    if taskset is None:
        raise RuntimeError("taskset is required to apply server affinity before exec")
    command = [taskset, "--cpu-list", ",".join(map(str, affinity)),
        *prefix, str(binary), variant, "127.0.0.1:0"]
    save(directory / "command.json", command)
    with (directory / "stderr.log").open("w") as stderr:
        started = time.monotonic()
        process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=stderr, text=True,
            start_new_session=True, env={**os.environ, "RUST_LOG": "off"})
        try:
            with selectors.DefaultSelector() as selector:
                selector.register(process.stdout, selectors.EVENT_READ)
                if not selector.select(60):
                    raise TimeoutError("owned benchmark server did not announce its listener")
                line = process.stdout.readline().strip()
            (directory / "stdout.log").write_text(line + "\n")
            if not line.startswith("LISTEN 127.0.0.1:") or process.poll() is not None:
                raise RuntimeError(f"invalid server startup; see {directory}")
            port = int(line.rsplit(":", 1)[1])
            if not 1 <= port <= 65535:
                raise RuntimeError("invalid owned listener port")
            thread_masks = {thread.name: sorted(os.sched_getaffinity(int(thread.name)))
                for thread in Path(f"/proc/{process.pid}/task").iterdir()}
            save(directory / "thread-affinity.json", thread_masks)
            if not thread_masks or any(mask != sorted(affinity) for mask in thread_masks.values()):
                raise RuntimeError("native worker affinity differs from the declared server CPUs")
            yield process, port, time.monotonic() - started
        finally:
            if process.poll() is None:
                process.send_signal(signal.SIGINT)
            try:
                process.wait(timeout=30 if valgrind else 5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
                raise RuntimeError("owned benchmark server exceeded shutdown bound")
            if process.returncode != 0:
                raise RuntimeError(f"owned benchmark server exited {process.returncode}; see {directory}")


def check_correlation(headers):
    if not re.fullmatch(r"[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}", headers.get("x-request-id", "")):
        raise AssertionError("missing or malformed request ID")
    if not re.fullmatch(r"00-[0-9a-f]{32}-[0-9a-f]{16}-00", headers.get("traceparent", "")):
        raise AssertionError("missing or malformed root trace")


def http_worker(port, kind, size, count, barrier, warmup, correlated):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    payload = b"Z" * size
    expected = hashlib.sha256(payload).digest() if kind == "upload" else payload
    timings, first_byte, connection_first = [], [], []

    def one(measured):
        started = time.perf_counter_ns()
        if kind == "upload":
            # Deliberately unknown length; HTTP native framing is from stdlib.
            chunks = (payload[index:index + 65536] for index in range(0, size, 65536))
            connection.request("POST", "/upload", body=chunks,
                headers={"Content-Type": "application/octet-stream"}, encode_chunked=True)
        else:
            connection.request("GET", f"/{kind}/{size}")
        response = connection.getresponse()
        if response.status != 200 or response.getheader("Content-Type") != "application/octet-stream":
            raise AssertionError(f"HTTP byte contract rejected: {response.status}")
        if correlated and not measured:
            check_correlation(response.headers)
        first = response.read(1)
        first_ns = time.perf_counter_ns() - started
        body = first + response.read(len(expected))
        if response.read(1) or body != expected:
            raise AssertionError("HTTP byte payload length/digest mismatch")
        if kind == "known" and response.getheader("Content-Length") != str(size):
            raise AssertionError("known length is not represented by native Content-Length")
        if kind == "unknown" and response.getheader("Content-Length") is not None:
            raise AssertionError("unknown producer was collected into a known-length body")
        if measured:
            timings.append((time.perf_counter_ns() - started) / 1e6)
            first_byte.append(first_ns / 1e6)

    try:
        for _ in range(warmup):
            one(False)
        barrier.wait(timeout=30)
        for _ in range(count):
            one(True)
        connection_first = first_byte[:1]
        return timings, first_byte, connection_first
    finally:
        connection.close()


def ws_worker(port, _kind, size, count, barrier, warmup, correlated):
    from websockets.sync.client import connect
    payload = b"Z" * size
    timings, first_message = [], []
    with connect(f"ws://127.0.0.1:{port}/echo", compression=None, proxy=None,
                 open_timeout=30, close_timeout=5, max_size=65536) as connection:
        if correlated:
            check_correlation(connection.response.headers)
        for _ in range(warmup):
            connection.send(payload)
            if connection.recv(timeout=30) != payload:
                raise AssertionError("WS warmup mismatch")
        barrier.wait(timeout=30)
        for index in range(count):
            start = time.perf_counter_ns()
            connection.send(payload)
            if connection.recv(timeout=30) != payload:
                raise AssertionError("WS message mismatch")
            elapsed = (time.perf_counter_ns() - start) / 1e6
            timings.append(elapsed)
            if index == 0:
                first_message.append(elapsed)
    return timings, timings, first_message


def process_ns(pid):
    # Linux MAKE_PROCESS_CPUCLOCK(pid, CPUCLOCK_SCHED), all server threads.
    # A short test may otherwise measure zero whole /proc ticks.
    return time.clock_gettime_ns((~pid << 3) | 2)


def workload(process, port, kind, size, count, concurrency, warmup=8, *, mode=None):
    precise = mode is not None
    correlated = mode in ("matched", "apikit", "matched-borrowed", "apikit-borrowed",
                          "matched-forward", "apikit-forward")
    barrier = threading.Barrier(concurrency + 1)
    worker = ws_worker if kind == "websocket" else http_worker
    with ThreadPoolExecutor(max_workers=concurrency) as executor, Sampler(process.pid) as sampler:
        futures = [executor.submit(worker, port, kind, size, count // concurrency, barrier, warmup, correlated)
                   for _ in range(concurrency)]
        # Wait until all clients finished warmup, before sampling CPU/start.
        deadline = time.monotonic() + 60
        while barrier.n_waiting < concurrency:
            for future in futures:
                if future.done():
                    future.result()  # fail immediately instead of hiding failed warmup
            if time.monotonic() > deadline:
                barrier.abort()
                raise TimeoutError("client warmup did not complete")
            time.sleep(.002)
        before = usage(process.pid)
        if precise:
            before["cpu_ns"] = process_ns(process.pid)
        started = time.monotonic()
        barrier.wait(timeout=5)
        results = [future.result(timeout=120) for future in futures]
        elapsed = time.monotonic() - started
        after = usage(process.pid)
        if precise:
            after["cpu_ns"] = process_ns(process.pid)
    latencies = [sample for row in results for sample in row[0]]
    first = [sample for row in results for sample in row[1]]
    initial = [sample for row in results for sample in row[2]]
    if len(latencies) != count:
        raise AssertionError("incomplete workload")
    time.sleep(.25)
    post = usage(process.pid)
    cpu_seconds = (after["cpu_ticks"] - before["cpu_ticks"]) / os.sysconf("SC_CLK_TCK")
    if precise:
        cpu_seconds = (after["cpu_ns"] - before["cpu_ns"]) / 1e9
        if cpu_seconds <= 0:
            raise AssertionError("missing process CPU observation")
    mib = size * count / (1024 * 1024)
    return {"kind": kind, "payload_bytes": size, "completed": count, "failures": 0,
        "concurrency": concurrency, "warmup_per_connection": warmup, "elapsed_seconds": elapsed,
        "payload_mib_per_second": mib / elapsed, "operations_per_second": count / elapsed,
        "latency_ms": {"median": statistics.median(latencies), "p99": percentile(latencies, .99)},
        "first_byte_or_message_ms": {"median": statistics.median(first), "p99": percentile(first, .99)},
        "first_operation_per_connection_ms": initial,
        "server_cpu_seconds": cpu_seconds, "server_cpu_ns_per_payload_byte": cpu_seconds * 1e9 / (size * count),
        "before": before, "after": after, "post_load": post,
        "peak_sampled_rss_bytes": max([before["rss_bytes"], after["rss_bytes"],
                                      *[sample["rss_bytes"] for sample in sampler.samples]]),
        "latency_samples_ms": latencies, "first_byte_or_message_samples_ms": first}


def variants_for(trial, decompose, strategy=None):
    if not decompose:
        return ("native", "apikit") if trial % 2 == 0 else ("apikit", "native")
    modes = ("plain", "native", "matched", "apikit")
    if strategy:
        modes += (f"matched-{strategy}", f"apikit-{strategy}")
    offset = trial % len(modes)
    return modes[offset:] + modes[:offset]


def changes(medians, candidate, reference):
    return {key: (medians[candidate][key] / value - 1) * 100 if value else None
            for key, value in medians[reference].items()}


def paired_percent(rows, candidate, reference, metric):
    """Percentile interval over pairs of completed trials, never individual requests."""
    samples = {}
    for row in rows:
        if row["variant"] not in (candidate, reference):
            continue
        pair = samples.setdefault(row["trial"], {})
        if row["variant"] in pair or row.get("failures", 0):
            raise ValueError("duplicate or failed trial")
        pair[row["variant"]] = metric(row)
    if not samples or any(len(pair) != 2 for pair in samples.values()):
        raise ValueError("missing trial pair")
    if any(pair[reference] <= 0 for pair in samples.values()):
        return None
    deltas = [(pair[candidate] / pair[reference] - 1) * 100 for _, pair in sorted(samples.items())]
    result = {"pairs": len(deltas), "median": statistics.median(deltas), "ci95": None}
    if len(deltas) >= 6:
        rng = random.Random(52)
        draws = sorted(statistics.median(rng.choices(deltas, k=len(deltas))) for _ in range(10000))
        result["ci95"] = [draws[249], draws[9749]]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--trial-offset", type=int, default=0,
                        help="first trial ID when interleaving independently built revisions")
    parser.add_argument("--requests", type=int, default=256)
    parser.add_argument("--concurrency", type=int, default=4)
    parser.add_argument("--valgrind", type=Path)
    parser.add_argument("--allocation-trials", type=int, default=1)
    parser.add_argument("--allocation-count", type=int, default=32)
    parser.add_argument("--decompose", action="store_true",
                        help="v2: include plain Axum and matched Axum, rotate order and sample process CPU ns")
    ownership = parser.add_mutually_exclusive_group()
    ownership.add_argument("--borrowed-upload", dest="strategy", action="store_const", const="borrowed",
                        help="v3: compare both ownership strategies on uploads only, including matched Axum")
    ownership.add_argument("--forward-binary", dest="strategy", action="store_const", const="forward",
                           help="v4: compare same-connection WS forwarding with two-copy delivery")
    args = parser.parse_args()
    if not 1 <= args.allocation_trials <= 10 or (args.allocation_trials > 1 and
                                                 not (args.strategy and args.valgrind)):
        parser.error("1..10 allocation trials, repeats require an ownership strategy and Valgrind")
    if args.strategy:
        args.decompose = True
    if platform.system() != "Linux" or not 1 <= args.trials <= 10 or not 1 <= args.concurrency <= 8:
        parser.error("Linux; 1..10 trials and 1..8 concurrent clients required")
    if not 0 <= args.trial_offset <= 29 or args.trial_offset + args.trials > 30:
        parser.error("trial IDs must remain within 0..29")
    if not 16 <= args.requests <= 10000 or args.requests % args.concurrency:
        parser.error("16..10000 requests divisible by concurrency required")
    if not 8 <= args.allocation_count <= 512:
        parser.error("8..512 allocation operations required")
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        parser.error("output must be empty; failed evidence is retained")
    binary = args.binary.resolve(strict=True)
    root = Path(__file__).resolve().parent.parent
    allowed = sorted(os.sched_getaffinity(0))
    server_cpus = allowed[:2]
    client_cpus = allowed[2:4] if len(allowed) >= 4 else allowed
    os.sched_setaffinity(0, client_cpus)
    report = {"schema_version": 1, "contract": "apikit-e2-byte-observation-v1", "complete": False,
        "started_at_utc": datetime.now(timezone.utc).isoformat(),
        "campaign": {"trials": args.trials, "trial_offset": args.trial_offset,
            "requests_per_scenario": args.requests,
            "concurrency": args.concurrency, "allocation_count": args.allocation_count,
            "allocation_profiler": str(args.valgrind) if args.valgrind else None},
        "environment": {"platform": platform.platform(), "cpu_ticks_per_second": os.sysconf("SC_CLK_TCK"),
            "server_cpu_affinity": server_cpus, "client_cpu_affinity": client_cpus,
            "websockets_version": importlib.metadata.version("websockets"),
            "rustc": subprocess.check_output(["rustc", "-Vv"], text=True),
            "git_head": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()},
        "provenance": {"binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
            "runner_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
            "example_sha256": hashlib.sha256((root / "examples/quickstart/examples/byte_streams_bench.rs").read_bytes()).hexdigest(),
            **product_provenance(root / "benchmarks")},
        "limitations": ["Shared host loopback, not a dedicated deployment or product-threshold acceptance.",
            "Active comparison uses one release executable with two explicit native/APIKit configurations; it cannot compare feature-disabled binary RSS.",
            "Public deterministic payload/echo profile; authorized identity and failure acceptance is separate.",
            "Payload throughput counts useful one-way payload bytes; WS echoes incur both inbound and outbound traffic, HTTP framing excluded.",
            "WS first-message latency is complete native application message delivery; it is not first wire octet.",
            "Server CPU ticks are finite-resolution; client process CPU is excluded. Instrumented DHAT times are not latency evidence.",
            "RSS includes allocator/native/OS mappings; logical byte pools are not an RSS limit."],
        "runs": [], "allocations": [], "comparisons": []}
    modes = variants_for(0, args.decompose, args.strategy)
    if args.decompose:
        report.update(schema_version=2, contract="apikit-e2-byte-decomposition-v2")
        report["campaign"].update(variants=modes, cpu_source="Linux process CPU clock (ns)")
        report["limitations"][1] = ("One binary, four modes. Matched covers public success tasks only, "
                                    "not all framework policies or feature-disabled RSS.")
        report["limitations"][5] = "Server process CPU excludes load generation. DHAT timings are diagnostic only."
    if args.strategy == "borrowed":
        report.update(schema_version=3, contract="apikit-e2-upload-ownership-v3")
        report["limitations"][1] = ("Six modes in one executable. Borrowed modes consume slices "
                                    "synchronously. No comparison of retained buffers or idle binaries.")
    elif args.strategy == "forward":
        report.update(schema_version=4, contract="apikit-e2-ws-ownership-v4")
        report["limitations"][1] = ("Six modes in one executable. Forwarding covers unchanged messages "
                                    "on one connection. No transformed or cross-connection forwarding.")
    if args.strategy:
        report["campaign"].update(allocation_trials=args.allocation_trials if args.valgrind else 0,
                                  bootstrap_seed=52, bootstrap_draws=10000)
    path = out / "results.json"
    save(path, report)
    workloads = [(kind, size) for kind in ("known", "unknown", "upload") for size in (65536, 1048576)]
    workloads += [("websocket", size) for size in (4096, 65536)]
    selected = {"borrowed": "upload", "forward": "websocket"}.get(args.strategy)
    if selected:
        workloads = [case for case in workloads if case[0] == selected]
    try:
        for trial in range(args.trial_offset, args.trial_offset + args.trials):
            variants = variants_for(trial, args.decompose, args.strategy)
            for kind, size in workloads:
                for variant in variants:
                    directory = out / f"t{trial}-{variant}-{kind}-{size}"
                    with server(binary, variant, directory, server_cpus) as (process, port, startup):
                        row = workload(process, port, kind, size, args.requests, args.concurrency,
                                       mode=variant if args.decompose else None)
                        row.update(variant=variant, trial=trial, startup_seconds=startup)
                        report["runs"].append(row)
                    save(path, report)
        for kind, size in workloads:
            rows = [r for r in report["runs"] if r["kind"] == kind and r["payload_bytes"] == size]
            medians = {variant: {key: statistics.median([r[key] for r in rows if r["variant"] == variant])
                for key in ("payload_mib_per_second", "server_cpu_ns_per_payload_byte", "peak_sampled_rss_bytes")}
                for variant in modes}
            for variant in medians:
                values = [r for r in rows if r["variant"] == variant]
                medians[variant]["p99_latency_ms"] = statistics.median(r["latency_ms"]["p99"] for r in values)
                medians[variant]["p99_first_byte_or_message_ms"] = statistics.median(r["first_byte_or_message_ms"]["p99"] for r in values)
            comparison = {"kind": kind, "payload_bytes": size, "medians": medians,
                          "apikit_change_percent": changes(medians, "apikit", "native")}
            if args.decompose:
                pairs = list(zip(modes[1:4], modes))
                if args.strategy:
                    control, candidate = modes[-2:]
                    pairs += [(control, "matched"), (candidate, "apikit"),
                              (candidate, control), (candidate, "plain")]
                for candidate, reference in pairs:
                    comparison[f"{candidate}_vs_{reference}_percent"] = changes(medians, candidate, reference)
            if args.strategy:
                control, candidate = modes[-2:]
                metrics = {key: (lambda r, k=key: r[k]) for key in
                           ("payload_mib_per_second", "server_cpu_ns_per_payload_byte", "peak_sampled_rss_bytes")}
                metrics["p99_latency_ms"] = lambda r: r["latency_ms"]["p99"]
                comparison["paired_vs_matched_percent"] = {
                    key: paired_percent(rows, candidate, control, get) for key, get in metrics.items()}
            report["comparisons"].append(comparison)
        save(path, report)
        if args.valgrind:
            diagnostics = [("unknown", 65536), ("upload", 65536), ("websocket", 4096)]
            for kind, size in diagnostics:
                if selected and selected != kind:
                    continue
                orders = (variants_for(i, True, args.strategy) for i in range(args.allocation_trials))
                trials = enumerate(orders) if args.strategy else [(0, modes)]
                for i, variant in ((i, v) for i, order in trials for v in order):
                    points = []
                    for count in (args.allocation_count, 2 * args.allocation_count):
                        prefix = f"dhat-{i}" if args.strategy else "dhat"
                        directory = out / f"{prefix}-{variant}-{kind}-{count}"
                        with server(binary, variant, directory, server_cpus, args.valgrind) as (process, port, _):
                            observed = workload(process, port, kind, size, count, 1, warmup=4,
                                                mode=variant if args.strategy else None)
                        totals, _ = validated_dhat(directory / "dhat.json")
                        points.append({"completed": observed["completed"], "count": count, **totals,
                            "dhat_sha256": hashlib.sha256((directory / "dhat.json").read_bytes()).hexdigest()})
                        save(directory / "accounting.json", points[-1])
                    slope = {key: (points[1][key] - points[0][key]) / args.allocation_count
                             for key in ("allocation_blocks", "allocated_bytes")}
                    # A borrowed plain echo may perform no marginal heap work.
                    # Keep zeros as observations; never divide by them.
                    no_heap = variant == "plain" and kind == "websocket" and all(
                        value == 0 for value in slope.values())
                    if not no_heap and any(value <= 0 for value in slope.values()):
                        raise AssertionError("nonpositive DHAT allocation slope; retained failed pair")
                    report["allocations"].append({"variant": variant, "kind": kind, "payload_bytes": size,
                        "warmup": 4, "points": points, "per_operation": slope})
                    if args.strategy:
                        report["allocations"][-1]["trial"] = i
                    save(path, report)
            if args.strategy:
                control, candidate = modes[-2:]
                report["paired_allocations_vs_matched_percent"] = {
                    key: paired_percent(report["allocations"], candidate, control,
                                        lambda r, k=key: r["per_operation"][k])
                    for key in ("allocation_blocks", "allocated_bytes")}
        report["complete"] = True
    except BaseException as error:
        report["error"] = f"{type(error).__name__}: {error}"
        raise
    finally:
        report["finished_at_utc"] = datetime.now(timezone.utc).isoformat()
        save(path, report)


if __name__ == "__main__":
    main()
