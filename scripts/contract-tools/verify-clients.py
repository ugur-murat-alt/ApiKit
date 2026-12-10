"""Own a disposable quickstart process and execute the real generated clients."""
import argparse
import json
import os
import pathlib
import signal
import socket
import subprocess
import time
import urllib.error
import urllib.request


def run_owned(command, env, timeout):
    process = subprocess.Popen(command, env=env, start_new_session=True)
    try:
        code = process.wait(timeout=timeout)
        if code:
            raise RuntimeError(f"client exited {code}: {command[0]}")
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=5)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=pathlib.Path, required=True)
    parser.add_argument("--allow-write", action="store_true", required=True)
    args = parser.parse_args()
    binary = args.binary.resolve()
    # The only target is the process this harness starts. Never accept a remote
    # URL; quickstart's ProductResource is disposable, in-memory and isolated.
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    base = f"http://127.0.0.1:{port}"
    env = dict(os.environ, APIKIT_SDK_BASE_URL=base, APIKIT_SDK_ALLOW_WRITE="1")
    log_path = pathlib.Path("target/contract-sdk/server.log")
    with log_path.open("w") as log:
        server = subprocess.Popen([str(binary), "serve", "--addr", f"127.0.0.1:{port}"], stdout=log, stderr=log, start_new_session=True)
        try:
            deadline = time.monotonic() + 20
            while True:
                if server.poll() is not None:
                    raise RuntimeError("owned quickstart server exited before readiness")
                try:
                    with urllib.request.urlopen(f"{base}/health/ready", timeout=1) as response:
                        if response.status == 200 and json.load(response)["status"] == "ready":
                            break
                except (urllib.error.URLError, TimeoutError):
                    pass
                if time.monotonic() >= deadline:
                    raise RuntimeError("owned quickstart readiness deadline exceeded")
                time.sleep(0.1)
            run_owned(["cargo", "test", "--locked", "--manifest-path", "tests/sdk/rust/Cargo.toml", "--", "--nocapture"], env, 120)
            run_owned(["node", "target/contract-sdk/compiled-typescript/tests/sdk/typescript/contract.js"], env, 45)
        finally:
            if server.poll() is None:
                os.killpg(server.pid, signal.SIGINT)
                try:
                    # Match the combined default server/request drain, task
                    # shutdown and resource cleanup budgets (at most 58s).
                    server.wait(timeout=60)
                except subprocess.TimeoutExpired:
                    os.killpg(server.pid, signal.SIGKILL)
                    server.wait(timeout=5)
                    raise RuntimeError("owned server did not complete bounded cleanup")
            if server.returncode:
                raise RuntimeError(f"owned server shutdown failed: {server.returncode}")
    print("Rust and TypeScript SDKs passed against the same owned quickstart API")


if __name__ == "__main__":
    main()
