#!/usr/bin/env python3
"""Marginal instructions per 64 KiB chunked upload under callgrind (N vs 2N requests).

Usage: cg.py BINARY OUTDIR MODE [MODE...]
Each mode runs twice (N and 2N completed uploads after warmup) in a fresh server
under callgrind; per-function inclusive/self Ir differences / N give marginal cost.
"""
import hashlib
import http.client
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

# Valgrind prefix (an extracted Ubuntu valgrind 3.26 package was used; no root install).
VG = Path(os.environ.get("VALGRIND_PREFIX", "/usr"))
ENV = {**os.environ, "VALGRIND_LIB": str(VG / "libexec/valgrind"), "RUST_LOG": "off"}
N = int(os.environ.get("CG_N", "32"))
SIZE = 65536
WARMUP = 8


def upload(connection, payload, expected):
    chunks = (payload[i:i + 65536] for i in range(0, len(payload), 65536))
    connection.request("POST", "/upload", body=chunks,
                       headers={"Content-Type": "application/octet-stream"}, encode_chunked=True)
    response = connection.getresponse()
    body = response.read()
    if response.status != 200 or body != expected:
        raise AssertionError(f"upload failed {response.status}")


def run(binary, out, mode, count):
    target = out / f"{mode}-{count}.cg"
    command = [str(VG / "bin/valgrind"), "--tool=callgrind", f"--callgrind-out-file={target}",
               "--collect-atstart=yes", str(binary), mode, "127.0.0.1:0"]
    process = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=open(out / f"{mode}-{count}.log", "w"),
                               text=True, env=ENV, start_new_session=True)
    try:
        line = process.stdout.readline().strip()
        if not line.startswith("LISTEN "):
            raise RuntimeError(f"bad startup {line!r}")
        port = int(line.rsplit(":", 1)[1])
        payload = b"Z" * SIZE
        expected = hashlib.sha256(payload).digest()
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=120)
        for _ in range(WARMUP + count):
            upload(connection, payload, expected)
        connection.close()
        time.sleep(0.5)
    finally:
        process.send_signal(signal.SIGINT)
        process.wait(timeout=120)
    if process.returncode != 0:
        raise RuntimeError(f"{mode} exited {process.returncode}")
    return target


def main():
    binary, out, modes = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3:]
    out.mkdir(parents=True, exist_ok=True)
    for mode in modes:
        for count in (N, 2 * N):
            print(mode, count, run(binary, out, mode, count), flush=True)


main()
