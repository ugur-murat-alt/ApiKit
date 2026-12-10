"""Use the existing CLI launcher build/dev paths with a real owned SQL API."""

import argparse
import http.client
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import time

from harness import EXAMPLE, cli, database_fixture


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--launcher", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--reports", type=Path, required=True)
    parser.add_argument("--allow-write", action="store_true", required=True)
    args = parser.parse_args()
    launcher, binary, reports = args.launcher.resolve(), args.binary.resolve(), args.reports.resolve()
    reports.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ)
    built = cli(launcher, ["--bin", "orders-apikit", "build", "--locked"], reports / "launcher-build.json", env=env, timeout=120)
    assert built["executed"] is False and built["profile"] == "dev"
    assert Path(built["executable"]).is_file()
    result = {"version": 1, "readiness_probed": False, "graceful_shutdown": False, "ok": False}
    try:
        with database_fixture(binary, env, reports, "dev") as fixture:
            with socket.socket() as reservation:
                reservation.bind(("127.0.0.1", 0))
                port = reservation.getsockname()[1]
            with (reports / "dev.ndjson").open("w") as output, (reports / "dev.log").open("w") as errors:
                process = subprocess.Popen([
                    str(launcher), "--bin", "orders-apikit", "dev", "--once", "--locked", "--json",
                    "--build-timeout-ms", "120000", "--shutdown-timeout-ms", "30000",
                    "--", "--addr", f"127.0.0.1:{port}",
                ], cwd=EXAMPLE, env=fixture, stdout=output, stderr=errors, start_new_session=True)
                try:
                    deadline = time.monotonic() + 140
                    while not result["readiness_probed"]:
                        assert process.poll() is None, "dev exited before actual readiness"
                        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
                        try:
                            connection.request("GET", "/health/ready")
                            response = connection.getresponse()
                            response.read(65536)
                            result["readiness_probed"] = response.status == 200
                        except (OSError, http.client.HTTPException, TimeoutError):
                            pass
                        finally:
                            connection.close()
                        assert time.monotonic() < deadline, "dev readiness exceeded bounded deadline"
                        if not result["readiness_probed"]:
                            time.sleep(0.1)
                    # Signal the launcher only: it must request/join child cleanup.
                    process.send_signal(signal.SIGTERM)
                    assert process.wait(timeout=35) == 0
                    result["graceful_shutdown"] = True
                finally:
                    if process.poll() is None:
                        os.killpg(process.pid, signal.SIGKILL)
                        process.wait(timeout=5)
            events = [json.loads(line) for line in (reports / "dev.ndjson").read_text().splitlines() if line.strip()]
            assert events and all(event["report_version"] == 1 for event in events)
            assert any(event.get("readiness") == "not_probed" for event in events), "launcher spawn must not assert readiness"
            assert events[-1]["ok"] is True and events[-1]["exit_code"] == 0
        result["ok"] = True
    finally:
        (reports / "dev-acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
    print("Existing CLI build and dev launcher passed actual readiness and graceful cleanup")


if __name__ == "__main__":
    main()
