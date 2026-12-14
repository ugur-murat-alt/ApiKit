"""Run the owned E2 reference through the existing CLI and native clients.

Only caller-supplied local binaries are executed. Credentials are generated for
this subprocess environment, checked for redaction and never written to reports.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--client", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    binary, client = args.binary.resolve(), args.client.resolve()
    if not binary.is_file() or not client.is_file():
        parser.error("both prebuilt reference and native-client binaries are required")
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if any(output.iterdir()):
        parser.error("output must be empty; existing failure and success evidence is retained")
    environment = dict(os.environ)
    credentials = [secrets.token_urlsafe(48), secrets.token_urlsafe(48)]
    environment.update(zip(("APIKIT_BYTE_KEY", "APIKIT_BYTE_OTHER_KEY"), credentials))
    report = {"schema_version": 1, "status": "running", "steps": [],
              "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
              "client_sha256": hashlib.sha256(client.read_bytes()).hexdigest(),
              "online_revocation": False, "tls_deployment_acceptance": False}

    def save():
        (output / "acceptance.json").write_text(json.dumps(report, indent=2) + "\n")

    def run(name, program, arguments, cli=True):
        step = {"name": name, "arguments": arguments, "status": "running"}
        report["steps"].append(step)
        save()
        completed = subprocess.run([str(program), *arguments], env=environment,
                                   capture_output=True, text=True, timeout=60, check=False)
        step["exit_code"] = completed.returncode
        combined = completed.stdout + completed.stderr
        if any(secret in combined for secret in credentials):
            raise ValueError("credential redaction failed; raw output was not retained")
        if len(combined.encode()) > 8 * 1024 * 1024:
            raise ValueError("reference output exceeded its evidence bound")
        (output / f"{name}.stdout.json").write_text(completed.stdout)
        (output / f"{name}.stderr.log").write_text(completed.stderr)
        if completed.returncode != 0:
            raise ValueError(f"{name} failed with exit {completed.returncode}")
        value = json.loads(completed.stdout)
        if cli and not (value.get("report_version") == 1 and value.get("exit_code") == 0
                        and value.get("ok") is True):
            raise ValueError(f"{name} returned inconsistent CLI outcome")
        step["status"] = "passed"
        save()
        return value

    save()
    try:
        checked = run("check", binary, ["check", "--json"])
        if checked["diagnostics"]:
            raise ValueError("reference configuration has diagnostics")
        discovered = run("discover", binary, ["discover", "--json"])
        if discovered["executed"] is not False or discovered["tests"]["executed"] is not False:
            raise ValueError("static discovery unexpectedly executed requests")
        if not any(item["name"] == "byte-streams" and item["compiled"]
                   for item in discovered["features"]):
            raise ValueError("discovery omitted the implemented byte feature")
        document = discovered["openapi"]
        upload = document["paths"]["/v1/bytes/digest"]["post"]
        media = upload["requestBody"]["content"]["application/octet-stream"]
        if media["schema"] != {"type": "string", "format": "binary"}:
            raise ValueError("OpenAPI omitted the native binary schema")
        if upload["x-apikit-byte-stream"]["online_revocation"] is not False:
            raise ValueError("OpenAPI overstates revocation support")
        http_cases = ["bytes.upload-known", "bytes.upload-chunked", "bytes.download-known",
                      "bytes.download-unknown", "bytes.unauthenticated", "bytes.cross-tenant"]
        selected_http = [argument for case in http_cases for argument in ("--case", case)]
        # Realtime uses native loopback by contract; in-process selects only HTTP.
        for name, selection, count in (("in-process", selected_http, 6),
                                       ("loopback", ["--all", "--local"], 8)):
            actual = run(name, binary, ["test", *selection, "--allow-write", "--json"])
            if not (actual["passed"] == actual["total"] == count and actual["failed"] == 0
                    and actual["skipped"] == 0 and actual["runtime_errors"] == 0
                    and all(not case["lifecycle_errors"] for case in actual["cases"])):
                raise ValueError(f"{name} acceptance was failed, skipped or incomplete")
        native = run("native-client", client, [], cli=False)
        if not (native.get("status") == "passed" and native.get("http1_cases") == 6
                and native.get("http2_cases") == 6 and native.get("websocket_cases") == 4):
            raise ValueError("native HTTP and binary WebSocket acceptance was incomplete")
        report["status"] = "passed"
    except (OSError, ValueError, KeyError, subprocess.TimeoutExpired) as failure:
        report["status"] = "failed"
        if report["steps"] and report["steps"][-1]["status"] == "running":
            report["steps"][-1]["status"] = "failed"
        report["error"] = str(failure)
        save()
        print(json.dumps({"status": "failed", "error": report["error"], "output": str(output)}))
        return 1
    save()
    print(json.dumps({"status": "passed", "steps": len(report["steps"]), "output": str(output)}))
    return 0


if __name__ == "__main__":
    sys.exit(main())
