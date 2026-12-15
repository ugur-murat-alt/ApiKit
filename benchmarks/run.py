#!/usr/bin/env python3
"""Bounded, owned loopback measurements. Never accepts a remote target URL."""
import argparse
import asyncio
import concurrent.futures
import contextlib
from dataclasses import dataclass, field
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
import random
import selectors
import signal
import ssl
import statistics
import subprocess
import time
import product_targets

PAYLOAD = {"id": 42, "message": "APIKit benchmark", "values": [1, 2, 3, 5, 8]}
PAYLOAD_BYTES = json.dumps(PAYLOAD, separators=(",", ":")).encode()
MAX_SAMPLES_PER_WORKER = 500_000
MAX_BODY = 1024 * 1024
ACTIVE_PATHS = ("/auth", "/cache", "/sql", "/schema")
# Deliberately public, disposable loopback fixture material; never a real secret.
FIXTURE_KEY = "benchmark-only-key-000000000000000000000000"


@dataclass(frozen=True)
class OwnedTlsRequest:
    """Private request bytes for an already-owned loopback TLS fixture.

    Credentials stay in worker memory, never in metadata or exception reprs.
    The identity profile supplies this to the existing load/measurement engine;
    the public HTTP benchmark command and its defaults remain unchanged.
    """
    payload: bytes = field(repr=False)
    expected_body: bytes = field(repr=False)
    root_ca: str
    expected_headers: tuple = field(default=(), repr=False)
    header_tokens: tuple = field(default=(), repr=False)

    def tls_context(self):
        context = ssl.create_default_context(cafile=self.root_ca)
        context.set_alpn_protocols(["http/1.1"])
        return context

    def accepts(self, status, body, headers):
        return (status == 200 and body == self.expected_body
                and all(headers.get(name) == value for name, value in self.expected_headers)
                and all(token in [part.strip().lower() for part in headers.get(name, b"").split(b",")]
                        for name, token in self.header_tokens))


def request_bytes(path, resources=0):
    if path in ("/echo", "/schema"):
        return (f"POST {path} HTTP/1.1\r\nHost: benchmark.invalid\r\nContent-Type: application/json\r\nContent-Length: ".encode()
                + str(len(PAYLOAD_BYTES)).encode() + b"\r\n\r\n" + PAYLOAD_BYTES)
    if path == "/auth":
        return f"GET /auth HTTP/1.1\r\nHost: benchmark.invalid\r\nx-api-key: {FIXTURE_KEY}\r\n\r\n".encode()
    return f"GET {path} HTTP/1.1\r\nHost: benchmark.invalid\r\n\r\n".encode()


def expected_body(path, resources):
    if path == "/plaintext":
        return b"Hello, APIKit!"
    if path == "/resources":
        return json.dumps({"value": 42 if resources else 0}, separators=(",", ":")).encode()
    if path == "/sql":
        return b'{"value":42}'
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


def memory_map_summary(contents, executable=None):
    """Account owned-process RSS by mapping class, not guessed Rust objects."""
    classes, current = {}, None
    executable_rss = {"image": 0, "other_files": 0}
    fields = {"Rss", "Pss", "Private_Clean", "Private_Dirty", "Anonymous"}
    for line in contents.splitlines():
        match = re.match(r"^[0-9a-f]+-[0-9a-f]+\s+(\S+)\s+\S+\s+\S+\s+\S+\s*(.*)$", line)
        if match:
            permissions, name = match.groups()
            if name == "[heap]":
                current = "allocator_heap"
            elif name.startswith("[stack"):
                current = "named_stack"
            elif name.startswith("/"):
                current = "file_executable" if "x" in permissions else "file_other"
            elif not name or name.startswith("[anon"):
                current = "anonymous"
            else:
                current = "other_special"
            classes.setdefault(current, {key: 0 for key in fields})
        elif current is not None:
            parts = line.split()
            if len(parts) == 3 and parts[0].rstrip(":") in fields and parts[2] == "kB":
                key, size = parts[0].rstrip(":"), int(parts[1]) * 1024
                classes[current][key] += size
                if key == "Rss" and current == "file_executable" and executable is not None:
                    executable_rss["image" if name == executable else "other_files"] += size
    result = {"classes_bytes": classes,
              "totals_bytes": {key: sum(row[key] for row in classes.values()) for key in fields}}
    if executable is not None:
        result["executable_rss_bytes"] = executable_rss
    return result


def process_memory(pid):
    try:
        executable = None
        with contextlib.suppress(OSError):
            executable = os.readlink(f"/proc/{pid}/exe")
        result = memory_map_summary(Path(f"/proc/{pid}/smaps").read_text(), executable)
        result["scope"] = "mapping RSS/PSS snapshot outside timed work; anonymous includes allocator arenas and unnamed thread stacks; not per-Rust-object attribution"
        return result
    except OSError as error:
        return {"unavailable": type(error).__name__}


class Server:
    def __init__(self, binary, directory, resources=0, metrics=False, prefix=None, timeout_ms=2000, capacity=128, active=False):
        self.binary = Path(binary).resolve()
        self.directory = Path(directory)
        self.resources = resources
        self.metrics = metrics
        self.prefix = prefix or []
        self.timeout_ms = timeout_ms
        self.capacity = capacity
        self.active = active

    def __enter__(self):
        self.directory.mkdir(parents=True, exist_ok=True)
        self.log = (self.directory / "server.stderr").open("w")
        command = self.prefix + [str(self.binary), "--addr", "127.0.0.1:0", "--workers", "2", "--capacity", str(self.capacity), "--resources", str(self.resources), "--timeout-ms", str(self.timeout_ms)]
        if self.metrics:
            command.append("--metrics")
        if self.active:
            command.append("--active")
        started = time.monotonic()
        self.process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=self.log, text=True, start_new_session=True)
        selector = selectors.DefaultSelector()
        selector.register(self.process.stdout, selectors.EVENT_READ)
        try:
            startup_bound = 180 if self.prefix else 45
            if not selector.select(startup_bound):
                raise RuntimeError(f"server startup exceeded {startup_bound} seconds")
            line = self.process.stdout.readline().strip()
            match = re.fullmatch(r"LISTEN 127\.0\.0\.1:(\d+)", line)
            if match is None:
                raise RuntimeError(f"server did not advertise owned loopback listener: {line!r}")
            self.port = int(match.group(1))
            self.startup_seconds = time.monotonic() - started
            startup = re.search(r"^STARTUP_ELAPSED_NS=(\d+)$", (self.directory / "server.stderr").read_text(), re.M)
            self.application_startup_seconds = int(startup.group(1)) / 1_000_000_000 if startup else None
            self.startup_usage = process_usage(self.process.pid)
            self.startup_memory = process_memory(self.process.pid)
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
        return response.status, {key.lower(): value for key, value in response.getheaders()}, data
    finally:
        connection.close()


PROBLEMS = {
    400: ("Bad Request", "bad_request", "Request could not be accepted."),
    404: ("Not Found", "not_found", "No matching route."),
    405: ("Method Not Allowed", "method_not_allowed", "Method is not allowed for this route."),
    413: ("Payload Too Large", "payload_too_large", "Request body exceeds the configured limit."),
}
ACTIVE_PROBLEMS = {
    "authentication_required": (401, "Unauthorized", "Valid authentication credentials are required."),
    "validation_failed": (422, "Unprocessable Entity", "Request body does not match the registered schema."),
    "invalid_json": (400, "Bad Request", "Request body must contain valid JSON."),
    "unsupported_media_type": (415, "Unsupported Media Type", "Request content type must be JSON."),
    "unsupported_content_encoding": (415, "Unsupported Media Type", "Encoded request bodies are unsupported by schema validation."),
    "response_contract_violation": (500, "Internal Server Error", "Response did not match the registered API contract."),
}


def assert_problem(status, headers, body, code=None, detail=None):
    headers = {key.lower(): value for key, value in headers.items()}
    request_id = headers["x-request-id"]
    if code in ACTIVE_PROBLEMS:
        expected_status, title, expected_detail = ACTIVE_PROBLEMS[code]
        assert status == expected_status
    elif status == 503:
        title = "Service Unavailable"
        expected_detail = {"capacity_exceeded": "Service capacity exceeded.",
                           "request_deadline_exceeded": "Request deadline exceeded."}[code]
    else:
        title, default_code, expected_detail = PROBLEMS[status]
        code = code or default_code
    expected = {"type": "about:blank", "title": title, "status": status, "code": code,
                "detail": expected_detail if detail is None else detail,
                "instance": "urn:uuid:" + request_id, "request_id": request_id}
    assert json.loads(body) == expected, (json.loads(body), expected)
    assert headers["content-type"] == "application/problem+json"


def assert_correlation(headers):
    assert re.fullmatch(r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}", headers.get("x-request-id", ""))
    assert re.fullmatch(r"00-[0-9a-f]{32}-[0-9a-f]{16}-[0-9a-f]{2}", headers.get("traceparent", ""))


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


def active_parity(port):
    """Exercise the configured mechanism before accepting any timing sample."""
    records = []
    for path in ACTIVE_PATHS:
        method = "POST" if path == "/schema" else "GET"
        body = PAYLOAD_BYTES if method == "POST" else None
        headers = {"Content-Type": "application/json"}
        if path == "/auth":
            headers["x-api-key"] = FIXTURE_KEY
        status, response_headers, data = call(port, method, path, body, headers)
        assert status == 200 and data == expected_body(path, 0), (path, status, data)
        assert response_headers.get("content-type", "").startswith("application/json")
        assert_correlation(response_headers)
        records.append({"method": method, "path": path, "status": status})
    for headers in ({}, {"x-api-key": "invalid-fixture-key-11111111111111111111111111111111"}):
        status, response_headers, data = call(port, "GET", "/auth", headers=headers)
        assert status == 401, (status, data)
        assert response_headers.get("www-authenticate") == "ApiKey"
        assert_correlation(response_headers)
        assert_problem(status, response_headers, data, "authentication_required")
        assert FIXTURE_KEY.encode() not in data
        records.append({"method": "GET", "path": "/auth", "status": status, "credential": "missing" if not headers else "invalid"})
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        connection.putrequest("GET", "/auth")
        connection.putheader("x-api-key", FIXTURE_KEY)
        connection.putheader("x-api-key", FIXTURE_KEY)
        connection.endheaders()
        response = connection.getresponse()
        assert response.status == 401
        assert response.getheader("www-authenticate") == "ApiKey"
        data = response.read(MAX_BODY + 1)
        response_headers = {key.lower(): value for key, value in response.getheaders()}
        assert len(data) <= MAX_BODY and FIXTURE_KEY.encode() not in data
        assert_correlation(response_headers)
        assert_problem(401, response_headers, data, "authentication_required")
        records.append({"method": "GET", "path": "/auth", "status": 401, "credential": "duplicate"})
    finally:
        connection.close()
    status, response_headers, data = call(port, "GET", "/cache-miss")
    assert status == 404, (status, data)
    assert_correlation(response_headers)
    assert_problem(status, response_headers, data, "not_found", "No matching cache record.")
    records.append({"method": "GET", "path": "/cache-miss", "status": status})
    invalid = json.dumps(dict(PAYLOAD, id="not-an-integer")).encode()
    for body, media, expected, code in ((invalid, "application/json", 422, "validation_failed"),
                                        (b"{", "application/json", 400, "invalid_json"),
                                        (PAYLOAD_BYTES, "text/plain", 415, "unsupported_media_type"),
                                        (b"x" * 65537, "application/json", 413, "payload_too_large")):
        status, response_headers, data = call(port, "POST", "/schema", body, {"Content-Type": media})
        assert status == expected, (status, expected, data)
        assert_correlation(response_headers)
        assert_problem(status, response_headers, data, code)
        records.append({"method": "POST", "path": "/schema", "status": status, "input": "negative"})
    status, response_headers, data = call(port, "POST", "/schema", PAYLOAD_BYTES,
                                        {"Content-Type": "application/json", "Content-Encoding": "gzip"})
    assert_correlation(response_headers)
    assert_problem(status, response_headers, data, "unsupported_content_encoding")
    records.append({"method": "POST", "path": "/schema", "status": status, "input": "encoded"})
    # A handler intentionally violates its declared response schema. A harness
    # that only validates requests must not pass the exercised-schema preflight.
    status, response_headers, data = call(port, "POST", "/schema-invalid", PAYLOAD_BYTES, {"Content-Type": "application/json"})
    assert status == 500, (status, data)
    assert_correlation(response_headers)
    assert_problem(status, response_headers, data, "response_contract_violation")
    assert response_headers.get("cache-control") == "no-store"
    assert b'"invalid"' not in data
    records.append({"method": "POST", "path": "/schema-invalid", "status": status})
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


async def read_response(reader, include_headers=False):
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
    return (status, body, headers) if include_headers else (status, body)


async def async_load(port, path, resources, concurrency, seconds, control, owned_request=None):
    samples, failures, errors, start_lags = [], 0, [], []
    payload, expected = ((owned_request.payload, owned_request.expected_body) if owned_request
                         else (request_bytes(path), expected_body(path, resources)))
    connection_options = ({"ssl": owned_request.tls_context(), "server_hostname": "localhost",
                           "ssl_handshake_timeout": 10} if owned_request else {})
    connections = await asyncio.gather(*(asyncio.wait_for(asyncio.open_connection("127.0.0.1", port, **connection_options), 10)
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
                response = await asyncio.wait_for(read_response(reader, include_headers=owned_request is not None), 10)
                elapsed = time.perf_counter_ns() - began
                status, body = response[:2]
                accepted = (owned_request.accepts(status, body, response[2]) if owned_request
                            else status == 200 and body == expected)
                if not accepted:
                    failures += 1
                    if len(errors) < 5:
                        errors.append(f"status/body/header mismatch: {status}" if owned_request
                                      else f"status/body mismatch: {status}")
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


def worker_load(control, port, path, resources, concurrency, seconds, owned_request=None):
    cpu = time.process_time()
    try:
        result = asyncio.run(async_load(port, path, resources, concurrency, seconds, control, owned_request))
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


def preserve_measurement_attempt(directory, results, usage, *, failure=None, snapshots=None):
    """Retain unsuccessful observations too; none are accepted response metrics."""
    import gzip
    directory = Path(directory)
    directory.mkdir(parents=True, exist_ok=True)
    samples = [sample for result in results for sample in result["samples_ns"]]
    with gzip.open(directory / "latencies-ns.json.gz", "wt") as output:
        json.dump(samples, output)
    (directory / "process-samples.json").write_text(json.dumps(usage))
    workers = [{**{key: value for key, value in result.items() if key != "samples_ns"},
                "successful_response_samples": len(result["samples_ns"])} for result in results]
    (directory / "attempt.json").write_text(json.dumps({
        "schema_version": 1, "status": "failed" if failure else "passed", "failure": failure,
        "successful_response_samples": len(samples),
        "recorded_response_failures": sum(result["failures"] for result in results),
        "worker_results": workers, "process_snapshots": snapshots or {},
        "scope": "Partial successful samples remain raw observations; a failed attempt is not performance acceptance and is never replaced automatically.",
    }, indent=2, allow_nan=False) + "\n")
    return samples


def measure(server, path, seconds, concurrency, workers, directory, owned_request=None):
    usage, processes, controls, results = [], [], [], []
    before = after = memory_before = memory_after = start_at = None
    context = multiprocessing.get_context("spawn")
    try:
        for index in range(workers):
            parent, child = context.Pipe()
            process = context.Process(target=worker_load, args=(child, server.port, path, server.resources,
                                      concurrency // workers + (index < concurrency % workers), seconds, owned_request))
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
        memory_before = process_memory(server.process.pid)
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
        memory_after = process_memory(server.process.pid)
    except BaseException as error:
        preserve_measurement_attempt(directory, results, usage,
            failure=f"{type(error).__name__}: {error}",
            snapshots={"before": before, "after": after, "memory_before": memory_before,
                       "memory_after": memory_after, "start_at": start_at})
        raise
    finally:
        stop_workers(processes)
        for control in controls:
            control.close()
    samples = [sample for result in results for sample in result["samples_ns"]]
    failures = sum(result["failures"] for result in results)
    elapsed = max(result["finished_at"] for result in results) - start_at
    cpu = after["cpu_seconds"] - before["cpu_seconds"]
    failure = f"load run invalid: {len(samples)} successes, {failures} failures: {[r['errors'] for r in results]}" if not samples or failures else None
    preserve_measurement_attempt(directory, results, usage, failure=failure,
        snapshots={"before": before, "after": after, "memory_before": memory_before,
                   "memory_after": memory_after, "start_at": start_at})
    if failure:
        raise RuntimeError(failure)
    result = {
        "successes": len(samples), "failures": failures, "elapsed_seconds": elapsed,
        "success_requests_per_second": len(samples) / elapsed,
        "p50_ms": percentile(samples, .5), "p95_ms": percentile(samples, .95), "p99_ms": percentile(samples, .99),
        "server_cpu_seconds": cpu, "server_cpu_percent_one_core": 100 * cpu / elapsed,
        "server_cpu_us_per_request": cpu * 1_000_000 / len(samples),
        "rss_start_bytes": before["rss_bytes"], "rss_end_bytes": after["rss_bytes"],
        "rss_peak_sampled_bytes": max([before["rss_bytes"], after["rss_bytes"]] + [u[1]["rss_bytes"] for u in usage]),
        "process_lifetime_peak_rss_bytes": after["lifetime_peak_rss_bytes"],
        "memory_before": memory_before, "memory_after": memory_after,
        "client_cpu_seconds": sum(r["client_cpu_seconds"] for r in results),
        "client_cpu_percent_allocated_workers": 100 * sum(r["client_cpu_seconds"] for r in results) / (workers * elapsed),
        "max_client_start_lag_seconds": max(r["max_start_lag_seconds"] for r in results),
        "latency_scope": "closed-loop HTTP/1 keepalive; send to complete response body; client validation outside latency timer",
        "cpu_scope": "server process utime+stime after all connections ready through complete response/body teardown",
        "client_cpu_scope": "includes per-worker connection setup and teardown; high utilization suggests possible client limitation, not proven server saturation",
    }
    if owned_request is not None:
        result["latency_scope"] = "closed-loop verified TLS HTTP/1 keepalive through the owned relay; send to complete response body; status/body/header validation outside latency timer; handshake outside timed work"
    (Path(directory) / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def environment():
    return {
        "schema_version": 2, "platform": platform.platform(), "machine": platform.machine(),
        "cpu_count": os.cpu_count(), "cpuinfo": Path("/proc/cpuinfo").read_text(),
        "run_id": os.environ.get("GITHUB_RUN_ID"), "run_attempt": os.environ.get("GITHUB_RUN_ATTEMPT"),
        "python": platform.python_version(), "driver_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "limits": {"server_workers": 2, "capacity": 128, "request_body_bytes": 65536, "request_timeout_ms": 2000},
        "limitations": ["shared runner, loopback client/server compete for CPU", "closed-loop load has coordinated-omission bias and is not an open-loop overload SLO", "throughput may be client-limited; reported rates are observed rates, not proven server maximum", "no TLS, external storage service, HTTP/2 or telemetry exporter exercise", "paired bootstrap assumes independent trial-level effects; individual request samples are not independent trials; intervals are exploratory and not adjusted for multiple comparisons", "no hard performance threshold on noisy hosted runners"],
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


def variant_provenance(specs):
    """Attach existing build evidence; arbitrary labels never certify equivalence."""
    result = {}
    for name, binary in specs:
        record = {"verified": False, "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
        try:
            metadata = json.loads((binary.parent / "build.json").read_text())
            record["build"] = metadata
            record["verified"] = (metadata.get("binary_sha256") == record["binary_sha256"]
                                  and metadata.get("package") in ("apikit-bench-raw", "apikit-bench-managed")
                                  and metadata.get("measurement_contract") == product_targets.FIXTURE_CONTRACT
                                  and bool(re.fullmatch(r"[0-9a-f]{40}", metadata.get("revision", ""))))
            if not record["verified"]:
                record["reason"] = "Build metadata does not identify this binary and measurement contract."
        except (OSError, ValueError, TypeError, AttributeError) as error:
            record["reason"] = f"Build provenance unavailable: {type(error).__name__}."
        result[name] = record
    return result


def balanced_order(values, trial):
    """Every variant occupies every position once per len(values) trials."""
    if not values:
        raise ValueError("empty measurement order")
    values = list(values)
    if (trial // len(values)) % 2:
        values.reverse()
    offset = trial % len(values)
    return values[offset:] + values[:offset]


def quantile(values, q):
    if not values or not 0 <= q <= 1:
        raise ValueError("bounded quantile requires nonempty samples")
    ordered = sorted(values)
    position = (len(ordered) - 1) * q
    lower = math.floor(position)
    fraction = position - lower
    return ordered[lower] * (1 - fraction) + ordered[math.ceil(position)] * fraction


def paired_effect(reference, candidate, key, seed=1729, resamples=10000):
    """Resample paired trial effects, never requests from autocorrelated streams."""
    base = {row["trial"]: row[key] for row in reference}
    head = {row["trial"]: row[key] for row in candidate}
    if len(base) != len(reference) or len(head) != len(candidate) or set(base) != set(head) or not base:
        raise ValueError("paired comparison requires unique, complete matching trials")
    if any(not math.isfinite(value) or value <= 0 for value in list(base.values()) + list(head.values())):
        raise ValueError("paired comparison requires finite positive observations")
    effects = [100 * (head[trial] / base[trial] - 1) for trial in sorted(base)]
    result = {"paired_trials": len(effects), "median_percent_change": statistics.median(effects),
              "trial_percent_changes": effects, "confidence": .95, "method": "percentile bootstrap of paired trial median percent changes",
              "resamples": resamples, "seed": seed, "ci_percent": None}
    if len(effects) >= 6:
        rng = random.Random(seed)
        distribution = [statistics.median(rng.choices(effects, k=len(effects))) for _ in range(resamples)]
        result["ci_percent"] = [quantile(distribution, .025), quantile(distribution, .975)]
    return result


def target_status(throughput, p99):
    """Report uncertainty explicitly; do not turn hosted-runner noise into a gate."""
    rps, tail = throughput["ci_percent"], p99["ci_percent"]
    if rps is None or tail is None:
        return "insufficient_trials"
    if rps[0] > -3 and tail[1] < 5:
        return "within_targets"
    if rps[1] <= -3 or tail[0] >= 5:
        return "outside_targets"
    return "inconclusive"


def comparison_effects(report):
    groups, names = {}, []
    for row in report["runs"]:
        if row["variant"] not in names:
            names.append(row["variant"])
        groups.setdefault((row["path"], row["resources"]), {}).setdefault(row["variant"], []).append(row)
    result = []
    for (path, resources), group in groups.items():
        for index, candidate in enumerate(names):
            for reference in names[:index]:
                if reference not in group or candidate not in group:
                    raise ValueError("scenario is missing a comparison variant")
                rps = paired_effect(group[reference], group[candidate], "success_requests_per_second")
                p99 = paired_effect(group[reference], group[candidate], "p99_ms")
                cpu = paired_effect(group[reference], group[candidate], "server_cpu_us_per_request")
                result.append({"reference": reference, "candidate": candidate, "path": path, "resources": resources,
                               "throughput": rps, "p99": p99, "cpu_per_request": cpu,
                               "p50": paired_effect(group[reference], group[candidate], "p50_ms"),
                               "peak_rss": paired_effect(group[reference], group[candidate], "rss_peak_sampled_bytes"),
                               "targets": {"min_throughput_percent": -3, "max_p99_percent": 5,
                                           "strict_bounds": True,
                                           "status": target_status(rps, p99), "hard_ci_gate": False}})
    return result


def comparison_checkpoint(report, out):
    temporary = out / "report.json.tmp"
    temporary.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n")
    temporary.replace(out / "report.json")


@contextlib.contextmanager
def comparison_attempt(report, out, **identity):
    attempt = {**identity, "status": "running"}
    report["attempts"].append(attempt)
    comparison_checkpoint(report, out)
    try:
        yield
    except BaseException as error:
        attempt.update(status="failed", failure=f"{type(error).__name__}: {error}")
        report["measurement_complete"] = False
        raise
    else:
        attempt["status"] = "passed"
    finally:
        comparison_checkpoint(report, out)


def comparison(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    report = environment()
    report["settings"] = {"trials": args.trials, "seconds": args.seconds, "warmup_seconds": args.warmup, "concurrency": args.concurrency, "client_workers": args.client_workers,
                          "active_adapters": args.active, "ordering": "rotate variants/scenarios; reverse each complete rotation block"}
    report["runs"], report["parity"], report["attempts"] = [], [], []
    specs = variants(args.variant)
    report["variant_provenance"] = variant_provenance(specs)
    report["measurement_complete"] = False
    comparison_checkpoint(report, out)
    try:
        for name, binary in specs:
            with comparison_attempt(report, out, kind="capacity_parity", variant=name):
                with Server(binary, out / f"capacity-parity-{name}", capacity=1, metrics=name.endswith("metrics"), active=args.active) as server:
                    report["parity"].append({"variant": name, "capacity_probe": capacity_parity(server)})
        scenarios = [("/plaintext", 0), ("/json", 0), ("/echo", 0), ("/resources", 0), ("/resources", 32)] if not args.quick else [("/json", 0)]
        if args.active:
            scenarios = [(path, 0) for path in ACTIVE_PATHS] if not args.quick else [("/schema", 0)]
        for trial in range(args.trials):
            order = balanced_order(specs, trial)
            for path, resource_count in balanced_order(scenarios, trial):
                for name, binary in order:
                    directory = out / f"trial-{trial}-{path[1:]}-r{resource_count}-{name}"
                    with comparison_attempt(report, out, kind="ordinary_http", trial=trial, variant=name,
                                            path=path, resources=resource_count, directory=directory.name):
                        with Server(binary, directory, resources=resource_count, metrics=name.endswith("metrics"), active=args.active) as server:
                            if trial == 0:
                                checks = parity(server.port, resource_count)
                                report["parity"].append({"variant": name, "resources": resource_count, "checks": checks})
                                if args.active:
                                    report["parity"].append({"variant": name, "active_checks": active_parity(server.port)})
                            measure(server, path, args.warmup, args.concurrency, args.client_workers, directory / "warmup")
                            row = measure(server, path, args.seconds, args.concurrency, args.client_workers, directory / "measurement")
                            row.update(variant=name, trial=trial, path=path, resources=resource_count,
                                       process_start_to_listen_seconds=server.startup_seconds,
                                       application_startup_seconds=server.application_startup_seconds,
                                       startup_rss_bytes=server.startup_usage["rss_bytes"],
                                       startup_lifetime_peak_rss_bytes=server.startup_usage["lifetime_peak_rss_bytes"],
                                       startup_memory=server.startup_memory,
                                       variant_order=[entry[0] for entry in order])
                        # A failed owned-server shutdown cannot enter the valid run list.
                        report["runs"].append(row)
        report["measurement_complete"] = True
        summarize(report, out)
    except BaseException as error:
        report["measurement_complete"] = False
        report["failure"] = f"{type(error).__name__}: {error}"
        comparison_checkpoint(report, out)
        raise


def summarize(report, out):
    groups = {}
    for row in report["runs"]:
        groups.setdefault((row["variant"], row["path"], row["resources"]), []).append(row)
    lines = ["# Performance observations", "", "Shared-runner measurements; full raw results and provenance are in the artifact. No universal speedup or capacity claim.", "", "| Variant | Scenario | RPS median [min, max] | P50 / P95 / P99 median ms | Server CPU us/request | Peak sampled RSS MiB | Client CPU % workers |", "|---|---|---|---|---|---|---|"]
    for (name, path, resources), rows in groups.items():
        rps = [r["success_requests_per_second"] for r in rows]
        med = lambda key: statistics.median(r[key] for r in rows)
        lines.append(f"| {name} | {path}, {resources} resources | {statistics.median(rps):.0f} [{min(rps):.0f}, {max(rps):.0f}] | {med('p50_ms'):.3f} / {med('p95_ms'):.3f} / {med('p99_ms'):.3f} | {med('server_cpu_us_per_request'):.3f} | {med('rss_peak_sampled_bytes') / 1048576:.2f} | {med('client_cpu_percent_allocated_workers'):.1f} |")
    lines += ["", "## Startup observations", "", "Fresh owned process per trial; process-to-listen includes loader/runtime setup. Application timing, when emitted by the fixture, covers resource/validator initialization. RSS/HWM are observed at listener readiness.", "", "| Variant | Scenario | Process to listen median ms | Application initialization median ms | Ready RSS median MiB | Ready lifetime peak median MiB |", "|---|---|---|---|---|---|"]
    for (name, path, resources), rows in groups.items():
        med = lambda key: statistics.median(row[key] for row in rows)
        app = [row["application_startup_seconds"] for row in rows if row["application_startup_seconds"] is not None]
        app_time = f"{statistics.median(app) * 1000:.3f}" if app else "not emitted"
        lines.append(f"| {name} | {path}, {resources} resources | {med('process_start_to_listen_seconds') * 1000:.3f} | {app_time} | {med('startup_rss_bytes') / 1048576:.2f} | {med('startup_lifetime_peak_rss_bytes') / 1048576:.2f} |")
    report["comparisons"] = comparison_effects(report)
    report["product_targets"] = product_targets.runtime_report(report)
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    lines += ["", "## Paired trial effects", "", "Individual 95% bootstrap intervals resample complete paired trials, not requests. Minimum six pairs; targets remain observations, not a hosted-runner merge gate. Targets: throughput loss <3%, P99 increase <5%.", "", "| Candidate / reference | Scenario | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] | Target observation |", "|---|---|---|---|---|---|"]
    def effect_cell(effect):
        bounds = effect["ci_percent"]
        interval = f"{bounds[0]:+.2f}, {bounds[1]:+.2f}" if bounds else "insufficient trials"
        return f"{effect['median_percent_change']:+.2f} [{interval}]"
    for result in report["comparisons"]:
        lines.append(f"| {result['candidate']} / {result['reference']} | {result['path']}, {result['resources']} resources | {effect_cell(result['throughput'])} | {effect_cell(result['p99'])} | {effect_cell(result['cpu_per_request'])} | {result['targets']['status']} |")
    lines += ["", "## Current product target observations", "",
              f"Target set `{product_targets.TARGET_SET_VERSION}`; inclusive primary/advanced limits. Historical strict classifications above are unchanged. Missing, unequal or incomplete evidence cannot pass. No whole-product or production acceptance is inferred.", "",
              "| Candidate / reference | Scenario | Lane | Metric | Primary | Advanced |",
              "|---|---|---|---|---|---|"]
    for comparison in report["product_targets"]["comparisons"]:
        pair, scenario = comparison["comparator"], comparison["scenario"]
        for metric in comparison["metrics"]:
            lines.append(f"| {pair['candidate']} / {pair['reference']} | {scenario['path']}, {scenario['resources']} resources | {comparison['lane']} | {metric['metric']} | {metric['primary']['status']} | {metric['advanced']['status']} |")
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


def profile_scenarios(args, instructions=False):
    if getattr(args, "profile_path", None):
        allowed = ACTIVE_PATHS if args.active else ("/plaintext", "/json", "/echo", "/resources")
        if args.profile_path not in allowed:
            raise ValueError("profile path does not belong to the selected fixture")
        return [(args.profile_path, 0)]
    if args.active:
        paths = ["/schema"] if instructions or args.quick else ACTIVE_PATHS
        return [(path, 0) for path in paths]
    return [("/resources", 0)] if instructions or args.quick else [("/resources", 0), ("/resources", 32)]


def instrument_requests(server, path, count):
    connection = http.client.HTTPConnection("127.0.0.1", server.port, timeout=30)
    method = "POST" if path in ("/echo", "/schema") else "GET"
    headers = {"Content-Type": "application/json"} if method == "POST" else {}
    if path == "/auth":
        headers["x-api-key"] = FIXTURE_KEY
    try:
        for _ in range(100 + count):
            connection.request(method, path, body=PAYLOAD_BYTES if method == "POST" else None, headers=headers)
            response = connection.getresponse()
            body = response.read(MAX_BODY + 1)
            if response.status != 200 or body != expected_body(path, server.resources):
                raise ValueError(f"instrumented fixture response failed: {path}, {response.status}")
    finally:
        connection.close()


def allocation_attribution(path):
    data = json.loads(Path(path).read_text())
    frames = data.get("ftbl", [])
    values = {}
    for point in data["pps"]:
        stack = "\n".join(re.sub(r"0x[0-9A-Fa-f]+: ?", "", frames[index]) for index in point.get("fs", []))
        blocks, size = values.get(stack, (0, 0))
        values[stack] = (blocks + point["tbk"], size + point["tb"])
    return values


def marginal_allocation_stacks(first, second, requests):
    rows = []
    for stack in set(first) | set(second):
        old, new = first.get(stack, (0, 0)), second.get(stack, (0, 0))
        blocks, size = ((new[index] - old[index]) / requests for index in (0, 1))
        if blocks or size:
            rows.append({"stack": stack, "allocations_per_request": blocks, "bytes_per_request": size})
    return sorted(rows, key=lambda row: abs(row["bytes_per_request"]), reverse=True)


def allocations(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    report = environment()
    report["instrument"] = subprocess.check_output(["valgrind", "--version"], text=True).strip()
    report["method"] = "separate DHAT processes at N and 2N requests; same warmup, one keepalive client; difference/N is a marginal allocation estimate; no timing from instrumented runs"
    report["runs"] = []
    report["active_adapters"] = args.active
    report["variant_provenance"] = variant_provenance(variants(args.variant))
    for path, resources in profile_scenarios(args):
        for name, binary in variants(args.variant):
            points, attribution = [], []
            for count in [args.requests, args.requests * 2]:
                suffix = f"-{path[1:]}" if args.active else ""
                directory = out / f"{name}{suffix}-r{resources}-n{count}"
                directory.mkdir(parents=True, exist_ok=True)
                dhat = directory / "dhat.json"
                prefix = ["valgrind", "--tool=dhat", "--error-exitcode=97", f"--dhat-out-file={dhat}"]
                with Server(binary, directory, resources=resources, prefix=prefix, timeout_ms=10000, active=args.active) as server:
                    instrument_requests(server, path, count)
                points.append({"requests": count, **dhat_totals(dhat)})
                attribution.append(allocation_attribution(dhat))
            marginal_blocks = (points[1]["allocation_blocks"] - points[0]["allocation_blocks"]) / args.requests
            marginal_bytes = (points[1]["allocated_bytes"] - points[0]["allocated_bytes"]) / args.requests
            if marginal_blocks < 0 or marginal_bytes < 0:
                raise ValueError("negative allocation difference; rerun with larger N")
            report["runs"].append({"variant": name, "path": path, "resources": resources, "samples": points,
                                   "marginal_allocations_per_request": marginal_blocks,
                                   "marginal_allocated_bytes_per_request": marginal_bytes,
                                   "marginal_stacks": marginal_allocation_stacks(*attribution, args.requests)})
            (out / "allocations.json").write_text(json.dumps(report, indent=2) + "\n")
    report["product_targets"] = product_targets.allocation_report(report)
    (out / "allocations.json").write_text(json.dumps(report, indent=2) + "\n")
    lines = ["# Allocation observations", "", "DHAT marginal estimates; whole-process totals and stacks are retained. Exit-live allocations are not automatically leaks. Stack differences can include process noise; negative individual differences are retained, not clamped.", "",
             f"Current target set `{product_targets.TARGET_SET_VERSION}` is recorded additively in allocations.json. One N/2N process pair provides no independent repeated 95% interval, so allocation targets remain unverified; other comparison lanes are not applicable.", "",
             "| Variant | Path | Resources | Allocations/request | Allocated bytes/request |", "|---|---|---|---|---|"]
    lines += [f"| {r['variant']} | {r['path']} | {r['resources']} | {r['marginal_allocations_per_request']:.3f} | {r['marginal_allocated_bytes_per_request']:.3f} |" for r in report["runs"]]
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


def callgrind_instructions(path):
    text = Path(path).read_text()
    events = re.findall(r"^events:\s+(.+)$", text, re.M)
    totals = re.findall(r"^summary:\s+(.+)$", text, re.M)
    if len(events) != 1 or len(totals) != 1 or "Ir" not in events[0].split():
        raise ValueError("unrecognized Callgrind instruction summary")
    columns = events[0].split()
    values = totals[0].split()
    if len(values) != len(columns):
        raise ValueError("Callgrind summary does not match event columns")
    total = int(values[columns.index("Ir")])
    if total <= 0:
        raise ValueError("empty Callgrind instruction profile")
    return total


def instructions(args):
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    report = environment()
    report.update(instrument=subprocess.check_output(["valgrind", "--version"], text=True).strip(),
                  active_adapters=args.active, runs=[],
                  method="separate Callgrind processes at N and 2N requests; 100 identical warmup requests; marginal simulated instructions, not cycles or release latency; call graph retains Arc/lock/middleware targets but does not directly count dynamic dispatch")
    for path, resources in profile_scenarios(args, instructions=True):
        for name, binary in variants(args.variant):
            points = []
            for count in (args.requests, 2 * args.requests):
                directory = out / f"{name}-{path[1:]}-r{resources}-n{count}"
                directory.mkdir(parents=True, exist_ok=True)
                profile = directory / "callgrind.out"
                prefix = ["valgrind", "--tool=callgrind", "--error-exitcode=97", "--collect-jumps=yes",
                          f"--callgrind-out-file={profile}"]
                with Server(binary, directory, resources=resources, prefix=prefix, timeout_ms=10000, active=args.active) as server:
                    instrument_requests(server, path, count)
                points.append({"requests": count, "instructions": callgrind_instructions(profile)})
                with (directory / "self-costs.txt").open("w") as output:
                    subprocess.run(["callgrind_annotate", "--auto=no", "--show=Ir", "--threshold=100", "--inclusive=no", str(profile)], check=True, stdout=output)
                with (directory / "call-tree.txt").open("w") as output:
                    subprocess.run(["callgrind_annotate", "--auto=no", "--show=Ir", "--threshold=99", "--inclusive=yes", "--tree=both", str(profile)], check=True, stdout=output)
            marginal = (points[1]["instructions"] - points[0]["instructions"]) / args.requests
            if marginal <= 0:
                raise ValueError("nonpositive instruction slope; profile is invalid")
            report["runs"].append({"variant": name, "path": path, "resources": resources,
                                   "samples": points, "marginal_instructions_per_request": marginal})
            (out / "instructions.json").write_text(json.dumps(report, indent=2) + "\n")
    lines = ["# Instruction profile observations", "", report["method"], "", "| Variant | Path | Marginal instructions/request |", "|---|---|---|"]
    lines += [f"| {row['variant']} | {row['path']} | {row['marginal_instructions_per_request']:.1f} |" for row in report["runs"]]
    (out / "summary.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["compare", "allocations", "instructions"])
    parser.add_argument("--variant", action="append", required=True, help="label=owned-local-binary; no target URL")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--trials", type=int, default=9)
    parser.add_argument("--seconds", type=float, default=5)
    parser.add_argument("--warmup", type=float, default=2)
    parser.add_argument("--concurrency", type=int, default=16)
    parser.add_argument("--client-workers", type=int, default=2)
    parser.add_argument("--requests", type=int, default=2000)
    parser.add_argument("--quick", action="store_true")
    parser.add_argument("--profile-path", choices=["/plaintext", "/json", "/echo", "/resources", *ACTIVE_PATHS],
                        help="select one instrumented workload; does not alter timing comparison scenarios")
    parser.add_argument("--active", action="store_true", help="exercise real API-key, cache, SQLite and schema routes; binaries must enable their features")
    args = parser.parse_args()
    if not (1 <= args.trials <= 30 and .1 <= args.seconds <= 60 and .1 <= args.warmup <= 10
            and 1 <= args.concurrency <= 128 and 1 <= args.client_workers <= min(args.concurrency, 8)
            and 100 <= args.requests <= 20000):
        parser.error("bounded measurement settings required")
    if platform.system() != "Linux":
        parser.error("CPU/RSS collection currently requires Linux /proc")
    # The CLI owns this process and gives it a bounded SIGTERM grace. Unwind
    # existing Server/worker owners before exiting nonzero; partial artifacts
    # must never imply a completed measurement.
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt("benchmark interrupted; partial measurements retained")

    signal.signal(signal.SIGTERM, interrupted)
    if args.mode == "compare":
        comparison(args)
    elif args.mode == "allocations":
        allocations(args)
    else:
        instructions(args)


if __name__ == "__main__":
    main()
