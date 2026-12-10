#!/usr/bin/env python3
"""Bounded, owned loopback measurements. Never accepts a remote target URL."""
import argparse
import asyncio
import concurrent.futures
import contextlib
import hashlib
import http.client
import json
import math
import multiprocessing
from multiprocessing.connection import wait as wait_connections
import os
from pathlib import Path
import platform
import re
import selectors
import signal
import statistics
import subprocess
import time

PAYLOAD = {"id": 42, "message": "APIKit benchmark", "values": [1, 2, 3, 5, 8]}
PAYLOAD_BYTES = json.dumps(PAYLOAD, separators=(",", ":")).encode()
MAX_SAMPLES_PER_WORKER = 500_000
MAX_BODY = 1024 * 1024


def request_bytes(path, resources=0):
    if path == "/echo":
        return (b"POST /echo HTTP/1.1\r\nHost: benchmark.invalid\r\nContent-Type: application/json\r\nContent-Length: "
                + str(len(PAYLOAD_BYTES)).encode() + b"\r\n\r\n" + PAYLOAD_BYTES)
    return f"GET {path} HTTP/1.1\r\nHost: benchmark.invalid\r\n\r\n".encode()


def expected_body(path, resources):
    if path == "/plaintext":
        return b"Hello, APIKit!"
    if path == "/resources":
        return json.dumps({"value": 42 if resources else 0}, separators=(",", ":")).encode()
    return PAYLOAD_BYTES


def percentile(samples, q):
    if not samples:
        raise ValueError("empty latency sample is not a benchmark result")
    ordered = sorted(samples)
    return ordered[max(0, math.ceil(q * len(ordered)) - 1)] / 1_000_000


def process_usage(pid):
    stat = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    status = Path(f"/proc/{pid}/status").read_text()
    rss = int(re.search(r"^VmRSS:\s+(\d+)", status, re.M).group(1)) * 1024
    peak = int(re.search(r"^VmHWM:\s+(\d+)", status, re.M).group(1)) * 1024
    # stat fields 14/15; first token after ')' is field 3.
    cpu = (int(stat[11]) + int(stat[12])) / os.sysconf("SC_CLK_TCK")
    return {"cpu_seconds": cpu, "rss_bytes": rss, "lifetime_peak_rss_bytes": peak}


class Server:
    def __init__(self, binary, directory, resources=0, metrics=False, prefix=None, timeout_ms=2000, capacity=128):
        self.binary = Path(binary).resolve()
        self.directory = Path(directory)
        self.resources = resources
        self.metrics = metrics
        self.prefix = prefix or []
        self.timeout_ms = timeout_ms
        self.capacity = capacity

    def __enter__(self):
        self.directory.mkdir(parents=True, exist_ok=True)
        self.log = (self.directory / "server.stderr").open("w")
        command = self.prefix + [str(self.binary), "--addr", "127.0.0.1:0", "--workers", "2", "--capacity", str(self.capacity), "--resources", str(self.resources), "--timeout-ms", str(self.timeout_ms)]
        if self.metrics:
            command.append("--metrics")
        self.process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=self.log, text=True, start_new_session=True)
        selector = selectors.DefaultSelector()
        selector.register(self.process.stdout, selectors.EVENT_READ)
        try:
            if not selector.select(45):
                raise RuntimeError("server startup exceeded 45 seconds")
            line = self.process.stdout.readline().strip()
            match = re.fullmatch(r"LISTEN 127\.0\.0\.1:(\d+)", line)
            if match is None:
                raise RuntimeError(f"server did not advertise owned loopback listener: {line!r}")
            self.port = int(match.group(1))
            return self
        except BaseException:
            self.__exit__(None, None, None)
            raise
        finally:
            selector.close()

    def __exit__(self, exc_type, exc, traceback):
        try:
            if self.process.poll() is None:
                os.killpg(self.process.pid, signal.SIGTERM)
                try:
                    self.process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    os.killpg(self.process.pid, signal.SIGKILL)
                    self.process.wait(timeout=5)
                    if exc_type is None:
                        raise RuntimeError("fixture did not drain within 15 seconds")
            if self.process.returncode != 0 and exc_type is None:
                raise RuntimeError(f"fixture exited {self.process.returncode}; see {self.directory}")
        finally:
            self.process.stdout.close()
            self.log.close()


def call(port, method, path, body=None, headers=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        connection.request(method, path, body=body, headers=headers or {})
        response = connection.getresponse()
        data = response.read(MAX_BODY + 1)
        if len(data) > MAX_BODY:
            raise ValueError("parity response exceeds bound")
        return response.status, dict(response.getheaders()), data
    finally:
        connection.close()


PROBLEMS = {
    400: ("Bad Request", "bad_request", "Request could not be accepted."),
    404: ("Not Found", "not_found", "No matching route."),
    405: ("Method Not Allowed", "method_not_allowed", "Method is not allowed for this route."),
    413: ("Payload Too Large", "payload_too_large", "Request body exceeds the configured limit."),
}


def assert_problem(status, headers, body, code=None):
    headers = {key.lower(): value for key, value in headers.items()}
    request_id = headers["x-request-id"]
    if status == 503:
        title = "Service Unavailable"
        detail = {"capacity_exceeded": "Service capacity exceeded.",
                  "request_deadline_exceeded": "Request deadline exceeded."}[code]
    else:
        title, code, detail = PROBLEMS[status]
    expected = {"type": "about:blank", "title": title, "status": status, "code": code,
                "detail": detail, "instance": "urn:uuid:" + request_id, "request_id": request_id}
    assert json.loads(body) == expected, (json.loads(body), expected)
    assert headers["content-type"] == "application/problem+json"


def parity(port, resources):
    cases = [("GET", "/plaintext", None, 200), ("GET", "/json", None, 200),
             ("POST", "/echo", PAYLOAD_BYTES, 200), ("GET", "/resources", None, 200),
             ("HEAD", "/json", None, 200), ("GET", "/missing", None, 404),
             ("POST", "/plaintext", None, 405), ("POST", "/echo", b"{", 400),
             ("POST", "/echo", b"x" * (65536 + 1), 413)]
    records = []
    ids = set()
    for method, path, body, expected_status in cases:
        status, headers, data = call(port, method, path, body, {"Content-Type": "application/json", "X-Request-Id": "untrusted-input"})
        headers = {key.lower(): value for key, value in headers.items()}
        assert status == expected_status, (method, path, status, data)
        request_id = headers.get("x-request-id", "")
        assert re.fullmatch(r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}", request_id)
        assert request_id not in ids
        ids.add(request_id)
        assert re.fullmatch(r"00-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}", headers.get("traceparent", ""))
        if status == 200:
            assert data == (b"" if method == "HEAD" else expected_body(path, resources)), (path, data)
            if path != "/plaintext":
                assert headers["content-type"].startswith("application/json")
        else:
            assert_problem(status, headers, data)
            if status == 405:
                assert set(headers.get("allow", "").replace(" ", "").split(",")) == {"GET", "HEAD"}
        records.append({"method": method, "path": path, "status": status})
    status, headers, body = call(port, "GET", "/slow")
    assert status == 503
    assert_problem(status, headers, body, "request_deadline_exceeded")
    records.append({"method": "GET", "path": "/slow", "status": status})
    return records


def capacity_parity(server):
    # The non-measured slow handler emits an admission handshake. Receipt proves
    # it owns the sole slot, avoiding scheduler-dependent sleep assertions.
    with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
        slow = executor.submit(call, server.port, "GET", "/slow")
        selector = selectors.DefaultSelector()
        selector.register(server.process.stdout, selectors.EVENT_READ)
        try:
            if not selector.select(5) or server.process.stdout.readline().strip() != "SLOW_ENTERED":
                raise ValueError("slow-handler admission handshake missing")
        finally:
            selector.close()
        status, headers, body = call(server.port, "GET", "/json")
        assert status == 503
        assert_problem(status, headers, body, "capacity_exceeded")
        status, headers, body = slow.result(timeout=5)
        assert status == 503
        assert_problem(status, headers, body, "request_deadline_exceeded")
    status, _, body = call(server.port, "GET", "/json")
    assert status == 200 and body == PAYLOAD_BYTES
    return {"capacity": 1, "rejected_while_occupied": True, "reusable_after_timeout": True}


async def read_response(reader):
    header = await reader.readuntil(b"\r\n\r\n")
    if len(header) > 65536:
        raise ValueError("oversize response header")
    lines = header.split(b"\r\n")
    status = int(lines[0].split()[1])
    headers = dict(line.split(b":", 1) for line in lines[1:] if b":" in line)
    headers = {k.lower(): v.strip() for k, v in headers.items()}
    if b"content-length" in headers:
        length = int(headers[b"content-length"])
        if not 0 <= length <= MAX_BODY:
            raise ValueError("oversize response body")
        body = await reader.readexactly(length)
    elif headers.get(b"transfer-encoding") == b"chunked":
        chunks, size = [], 0
        while True:
            length = int((await reader.readline()).split(b";", 1)[0], 16)
            if length == 0:
                if await reader.readline() != b"\r\n":
                    raise ValueError("unexpected trailers")
                break
            size += length
            if size > MAX_BODY:
                raise ValueError("oversize chunked body")
            chunks.append(await reader.readexactly(length))
            if await reader.readexactly(2) != b"\r\n":
                raise ValueError("invalid chunk delimiter")
        body = b"".join(chunks)
    else:
        raise ValueError("fixture requires explicit HTTP/1 response framing")
    return status, body


async def async_load(port, path, resources, concurrency, seconds, control):
    samples, failures, errors, start_lags = [], 0, [], []
    payload, expected = request_bytes(path), expected_body(path, resources)
    connections = await asyncio.gather(*(asyncio.wait_for(asyncio.open_connection("127.0.0.1", port), 10)
                                         for _ in range(concurrency)))
    control.send({"kind": "ready", "clients": len(connections)})
    if not control.poll(20):
        raise RuntimeError("coordinator did not release ready workers")
    start_at = control.recv()["start_at"]
    deadline = start_at + seconds
    async def client(reader, writer):
        nonlocal failures
        await asyncio.sleep(max(0, start_at - time.monotonic()))
        lag = max(0, time.monotonic() - start_at)
        start_lags.append(lag)
        try:
            if lag > .100:
                raise RuntimeError(f"client start lag {lag:.3f}s exceeds 100ms")
            while time.monotonic() < deadline:
                if len(samples) >= MAX_SAMPLES_PER_WORKER:
                    raise RuntimeError("sample bound reached; lower duration/concurrency")
                began = time.perf_counter_ns()
                writer.write(payload)
                await writer.drain()
                status, body = await asyncio.wait_for(read_response(reader), 10)
                elapsed = time.perf_counter_ns() - began
                if status != 200 or body != expected:
                    failures += 1
                    if len(errors) < 5:
                        errors.append(f"status/body mismatch: {status}")
                else:
                    samples.append(elapsed)
        except Exception as error:
            failures += 1
            if len(errors) < 5:
                errors.append(type(error).__name__ + ": " + str(error))
        finally:
            writer.close()
            await asyncio.wait_for(writer.wait_closed(), 2)
    await asyncio.gather(*(client(reader, writer) for reader, writer in connections))
    return {"samples_ns": samples, "failures": failures, "errors": errors,
            "clients": len(connections), "max_start_lag_seconds": max(start_lags),
            "finished_at": time.monotonic()}


def worker_load(control, port, path, resources, concurrency, seconds):
    cpu = time.process_time()
    try:
        result = asyncio.run(async_load(port, path, resources, concurrency, seconds, control))
        result["client_cpu_seconds"] = time.process_time() - cpu
        control.send({"kind": "result", "result": result})
    except BaseException as error:
        control.send({"kind": "error", "error": type(error).__name__ + ": " + str(error)})
    finally:
        control.close()


def stop_workers(processes):
    # No ProcessPoolExecutor context shutdown: its implicit wait may outlive a
    # failed benchmark deadline. Every owned process has a finite terminate/join.
    for process in processes:
        if process.is_alive():
            process.terminate()
    for process in processes:
        process.join(timeout=2)
        if process.is_alive():
            process.kill()
            process.join(timeout=2)
        if process.is_alive():
            raise RuntimeError("load worker did not terminate after kill")
        process.close()


def measure(server, path, seconds, concurrency, workers, directory):
    usage, processes, controls, results = [], [], [], []
    context = multiprocessing.get_context("spawn")
    try:
        for index in range(workers):
            parent, child = context.Pipe()
            process = context.Process(target=worker_load, args=(child, server.port, path, server.resources,
                                      concurrency // workers + (index < concurrency % workers), seconds))
            process.start()
            child.close()
            processes.append(process)
            controls.append(parent)
        pending = set(controls)
        ready_deadline = time.monotonic() + 15
        while pending:
            if time.monotonic() >= ready_deadline:
                raise RuntimeError("load worker connection readiness exceeded 15 seconds")
            for control in wait_connections(list(pending), timeout=.025):
                message = control.recv()
                if message["kind"] != "ready":
                    raise RuntimeError(f"load worker failed before start: {message}")
                pending.remove(control)
        before = process_usage(server.process.pid)
        start_at = time.monotonic() + .100
        for control in controls:
            control.send({"start_at": start_at})
        pending = set(controls)
        while pending:
            current = time.monotonic()
            if current > start_at + seconds + 15:
                raise RuntimeError("load generation exceeded global deadline")
            if current >= start_at:
                usage.append((current - start_at, process_usage(server.process.pid)))
            for control in wait_connections(list(pending), timeout=.025):
                message = control.recv()
                if message["kind"] != "result":
                    raise RuntimeError(f"load worker failed: {message}")
                results.append(message["result"])
                pending.remove(control)
        after = process_usage(server.process.pid)
    finally:
        stop_workers(processes)
        for control in controls:
            control.close()
    samples = [sample for result in results for sample in result["samples_ns"]]
    failures = sum(result["failures"] for result in results)
    elapsed = max(result["finished_at"] for result in results) - start_at
    cpu = after["cpu_seconds"] - before["cpu_seconds"]
    if not samples or failures:
        raise RuntimeError(f"load run invalid: {len(samples)} successes, {failures} failures: {[r['errors'] for r in results]}")
    Path(directory).mkdir(parents=True, exist_ok=True)
    import gzip
    with gzip.open(Path(directory) / "latencies-ns.json.gz", "wt") as output:
        json.dump(samples, output)
    (Path(directory) / "process-samples.json").write_text(json.dumps(usage))
    result = {
        "successes": len(samples), "failures": failures, "elapsed_seconds": elapsed,
        "success_requests_per_second": len(samples) / elapsed,
        "p50_ms": percentile(samples, .5), "p95_ms": percentile(samples, .95), "p99_ms": percentile(samples, .99),
        "server_cpu_seconds": cpu, "server_cpu_percent_one_core": 100 * cpu / elapsed,
        "rss_start_bytes": before["rss_bytes"], "rss_end_bytes": after["rss_bytes"],
        "rss_peak_sampled_bytes": max([before["rss_bytes"], after["rss_bytes"]] + [u[1]["rss_bytes"] for u in usage]),
        "process_lifetime_peak_rss_bytes": after["lifetime_peak_rss_bytes"],
        "client_cpu_seconds": sum(r["client_cpu_seconds"] for r in results),
        "max_client_start_lag_seconds": max(r["max_start_lag_seconds"] for r in results),
        "latency_scope": "closed-loop HTTP/1 keepalive; send to complete response body; client validation outside latency timer",
        "cpu_scope": "server process utime+stime after all connections ready through complete response/body teardown",
    }
    (Path(directory) / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def environment():
    return {
        "schema_version": 1, "platform": platform.platform(), "machine": platform.machine(),
        "cpu_count": os.cpu_count(), "cpuinfo": Path("/proc/cpuinfo").read_text(),
        "run_id": os.environ.get("GITHUB_RUN_ID"), "run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT"),
        "python": platform.python_version(), "driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "limits": {"server_workers": 2, "capacity": 128, "request_body_bytes": 65536, "request_timeout_ms": 2000},
        "limitations": ["shared runner, loopback client/server compete for CPU", "closed-loop load has coordinated-omission bias and is not an open-loop overload SLO", "throughput may be client-limited; reported rates are observed rates, not proven server maximum", "no TLS, protected-route authentication, external storage, exporter or active optional-adapter exercise", "no performance threshold on noisy hosted runners"],
    }


def variants(values):
    result = []
    for value in values:
        name, binary = value.split("=", 1)
        if not re.fullmatch(r"[a-z0-9_-]{1,40}", name):
            raise ValueError("invalid variant label")
        result.append((name, Path(binary).resolve()))
    if len(result) > 8 or len({name for name, _ in result}) != len(result):
        raise ValueError("invalid variant set")
    return result


def comparison(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    report = environment()
    report["settings"] = {"trials": args.trials, "seconds": args.seconds, "warmup_seconds": args.warmup, "concurrency": args.concurrency, "client_workers": args.client_workers}
    report["runs"], report["parity"] = [], []
    specs = variants(args.variant)
    for name, binary in specs:
        with Server(binary, out / f"capacity-parity-{name}", capacity=1, metrics=name.endswith("metrics")) as server:
            report["parity"].append({"variant": name, "capacity_probe": capacity_parity(server)})
    scenarios = [("/plaintext", 0), ("/json", 0), ("/echo", 0), ("/resources", 0), ("/resources", 32)] if not args.quick else [("/json", 0)]
    for trial in range(args.trials):
        order = specs if trial % 2 == 0 else list(reversed(specs))
        for path, resource_count in scenarios:
            for name, binary in order:
                directory = out / f"trial-{trial}-{path[1:]}-r{resource_count}-{name}"
                with Server(binary, directory, resources=resource_count, metrics=name.endswith("metrics")) as server:
                    if trial == 0:
                        checks = parity(server.port, resource_count)
                        report["parity"].append({"variant": name, "resources": resource_count, "checks": checks})
                    measure(server, path, args.warmup, args.concurrency, args.client_workers, directory / "warmup")
                    row = measure(server, path, args.seconds, args.concurrency, args.client_workers, directory / "measurement")
                    row.update(variant=name, trial=trial, path=path, resources=resource_count)
                    report["runs"].append(row)
                (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    summarize(report, out)


def summarize(report, out):
    groups = {}
    for row in report["runs"]:
        groups.setdefault((row["variant"], row["path"], row["resources"]), []).append(row)
    lines = ["# Performance observations", "", "Shared-runner measurements; full raw results and provenance are in the artifact. No universal speedup or capacity claim.", "", "| Variant | Scenario | RPS median [min, max] | P50 / P95 / P99 median ms | Server CPU % of one core | Peak sampled RSS MiB |", "|---|---|---|---|---|---|"]
    for (name, path, resources), rows in groups.items():
        rps = [r["success_requests_per_second"] for r in rows]
        med = lambda key: statistics.median(r[key] for r in rows)
        lines.append(f"| {name} | {path}, {resources} resources | {statistics.median(rps):.0f} [{min(rps):.0f}, {max(rps):.0f}] | {med('p50_ms'):.3f} / {med('p95_ms'):.3f} / {med('p99_ms'):.3f} | {med('server_cpu_percent_one_core'):.1f} | {med('rss_peak_sampled_bytes') / 1048576:.2f} |")
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


def dhat_totals(path):
    data = json.loads(Path(path).read_text())
    if data.get("dhatFileVersion") != 2 or data.get("mode") != "heap":
        raise ValueError("unsupported DHAT format")
    points = data["pps"]
    return {"allocated_bytes": sum(p["tb"] for p in points), "allocation_blocks": sum(p["tbk"] for p in points),
            "peak_live_bytes": sum(p["gb"] for p in points), "peak_live_blocks": sum(p["gbk"] for p in points),
            "exit_live_bytes": sum(p["eb"] for p in points), "exit_live_blocks": sum(p["ebk"] for p in points)}


def allocations(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    report = environment()
    report["instrument"] = subprocess.check_output(["valgrind", "--version"], text=True).strip()
    report["method"] = "separate DHAT processes at N and 2N requests; same warmup, one keepalive client; difference/N is a marginal allocation estimate; no timing from instrumented runs"
    report["runs"] = []
    for resources in [0, 32]:
        for name, binary in variants(args.variant):
            points = []
            for count in [args.requests, args.requests * 2]:
                directory = out / f"{name}-r{resources}-n{count}"
                directory.mkdir(parents=True, exist_ok=True)
                dhat = directory / "dhat.json"
                prefix = ["valgrind", "--tool=dhat", "--error-exitcode=97", f"--dhat-out-file={dhat}"]
                with Server(binary, directory, resources=resources, prefix=prefix, timeout_ms=10000) as server:
                    connection = http.client.HTTPConnection("127.0.0.1", server.port, timeout=20)
                    try:
                        for _ in range(100 + count):
                            connection.request("GET", "/resources")
                            response = connection.getresponse()
                            body = response.read(MAX_BODY + 1)
                            if response.status != 200 or body != expected_body("/resources", resources):
                                raise ValueError("allocation fixture response failed")
                    finally:
                        connection.close()
                points.append({"requests": count, **dhat_totals(dhat)})
            marginal_blocks = (points[1]["allocation_blocks"] - points[0]["allocation_blocks"]) / args.requests
            marginal_bytes = (points[1]["allocated_bytes"] - points[0]["allocated_bytes"]) / args.requests
            if marginal_blocks < 0 or marginal_bytes < 0:
                raise ValueError("negative allocation difference; rerun with larger N")
            report["runs"].append({"variant": name, "resources": resources, "samples": points,
                                   "marginal_allocations_per_request": marginal_blocks,
                                   "marginal_allocated_bytes_per_request": marginal_bytes})
            (out / "allocations.json").write_text(json.dumps(report, indent=2) + "\n")
    lines = ["# Allocation observations", "", "DHAT marginal estimates; whole-process totals and stacks are retained. Exit-live allocations are not automatically leaks.", "", "| Variant | Resources | Allocations/request | Allocated bytes/request |", "|---|---|---|---|"]
    lines += [f"| {r['variant']} | {r['resources']} | {r['marginal_allocations_per_request']:.2f} | {r['marginal_allocated_bytes_per_request']:.2f} |" for r in report["runs"]]
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["compare", "allocations"])
    parser.add_argument("--variant", action="append", required=True, help="label=owned-local-binary; no target URL")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--seconds", type=float, default=3)
    parser.add_argument("--warmup", type=float, default=1)
    parser.add_argument("--concurrency", type=int, default=16)
    parser.add_argument("--client-workers", type=int, default=2)
    parser.add_argument("--requests", type=int, default=2000)
    parser.add_argument("--quick", action="store_true")
    args = parser.parse_args()
    if not (1 <= args.trials <= 10 and .1 <= args.seconds <= 60 and .1 <= args.warmup <= 10
            and 1 <= args.concurrency <= 128 and 1 <= args.client_workers <= min(args.concurrency, 8)
            and 100 <= args.requests <= 20000):
        parser.error("bounded measurement settings required")
    if platform.system() != "Linux":
        parser.error("CPU/RSS collection currently requires Linux /proc")
    if args.mode == "compare":
        comparison(args)
    else:
        allocations(args)


if __name__ == "__main__":
    main()
