#!/usr/bin/env python3
"""Exercise S3 against a disposable, loopback-only upstream storage service.

The write opt-in is mandatory. No endpoint or bucket can be supplied: this
runner owns a fresh server, random credentials, temporary data and one bucket.
Pinned official binaries are SHA-256 checked on every invocation, including
cache hits. Garage 2.6.0 is the default; MinIO is an alternate real service.
It is a service fixture, not an S3 emulator or production test.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request


ROOT = Path(__file__).resolve().parents[1]
DEATH_TEST = "real_s3_process_death_boundary"
BINARIES = {
    # The Garage digest is the repository pin of the official HTTPS download,
    # not a separately published upstream checksum or a signature claim.
    "garage": (
        "https://garagehq.deuxfleurs.fr/_releases/v2.6.0/"
        "x86_64-unknown-linux-musl/garage",
        "c270bd65431ca32f0b0d5df23bab71e3b64a08517fdf9037968f146ed17c51c7",
    ),
    # MinIO and mc digests match their official GitHub release asset digests.
    "minio": (
        "https://github.com/minio/minio/releases/download/"
        "RELEASE.2025-09-07T16-13-09Z/"
        "minio.linux-amd64.RELEASE.2025-09-07T16-13-09Z",
        "7c5bd8512c6e966455b1d198209358b2d191c77a83ab377c4073281065fb855f",
    ),
    "mc": (
        "https://github.com/minio/mc/releases/download/"
        "RELEASE.2025-08-13T08-35-41Z/"
        "mc.linux-amd64.RELEASE.2025-08-13T08-35-41Z",
        "01f866e9c5f9b87c2b09116fa5d7c06695b106242d829a8bb32990c00312e891",
    ),
}


def verified_binary(directory, name):
    url, expected = BINARIES[name]
    directory = directory.resolve()
    path = directory / name
    directory.mkdir(parents=True, exist_ok=True)
    if not path.exists():
        partial = directory / (name + ".download")
        try:
            with urllib.request.urlopen(url, timeout=60) as response, partial.open("wb") as output:
                total = 0
                while chunk := response.read(1024 * 1024):
                    total += len(chunk)
                    if total > 160 * 1024 * 1024:
                        raise RuntimeError("service binary exceeds download bound")
                    output.write(chunk)
            with partial.open("rb") as source:
                if hashlib.file_digest(source, "sha256").hexdigest() != expected:
                    raise RuntimeError(f"{name} download SHA-256 mismatch")
            partial.replace(path)
        finally:
            partial.unlink(missing_ok=True)
    with path.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != expected:
            raise RuntimeError(f"{name} cached binary SHA-256 mismatch")
    path.chmod(0o755)
    return path


def port():
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def distinct_ports(count):
    ports = set()
    while len(ports) < count:
        ports.add(port())
    return sorted(ports)


def run(command, environment, timeout=900):
    subprocess.run(command, cwd=ROOT, env=environment, check=True, timeout=timeout)


def logged_run(command, environment, output, name, timeout=900, input_text=None):
    result = subprocess.run(
        list(map(str, command)), cwd=ROOT, env=environment, capture_output=True,
        text=True, timeout=timeout, input=input_text,
    )
    (output / name).write_text(result.stdout + result.stderr, encoding="utf-8")
    if result.returncode:
        raise RuntimeError(f"{name}: native command exited {result.returncode}; inspect retained log")
    return result.stdout


def service_test_binary(cargo, environment, output, all_features):
    features = ["--all-features"] if all_features else ["--no-default-features", "--features", "object-storage-s3"]
    text = logged_run(
        [cargo, "test", "--locked", "-p", "apikit", *features,
         "--test", "object_storage_s3", "--no-run", "--message-format=json"],
        environment, output, "build-service-tests.log",
    )
    for line in text.splitlines():
        item = json.loads(line)
        if (item.get("reason") == "compiler-artifact"
                and item.get("target", {}).get("name") == "object_storage_s3"
                and item.get("executable")):
            binary = Path(item["executable"])
            if binary.is_file():
                return binary.resolve()
    raise RuntimeError("Cargo did not report the actual object_storage_s3 test executable")


def check_native_service_tests(text):
    match = re.search(r"test result: ok\. (\d+) passed; 0 failed; 0 ignored;", text)
    if not match or int(match[1]) < 3:
        raise RuntimeError("native S3 service tests were missing, skipped or failed")
    return int(match[1])


def lifecycle_rule_covers_orphans(document):
    if not isinstance(document, dict):
        return False
    rules = document.get("Rules", [])
    # This controller imports exactly one rule into its fresh owned bucket.
    # A matching abort rule must not conceal another rule that deletes objects.
    if not isinstance(rules, list) or len(rules) != 1 or not isinstance(rules[0], dict):
        return False
    return any(
        rule.get("ID") == "apikit-owned-orphan-cleanup"
        and rule.get("Status") == "Enabled"
        and (rule.get("Filter") == {"Prefix": ""}
             # Native S3 export may omit an empty bucket-wide filter entirely.
             or ("Filter" not in rule and rule.get("Prefix", "") == ""))
        and set(rule) <= {"ID", "Status", "Filter", "Prefix", "AbortIncompleteMultipartUpload"}
        and type(rule.get("AbortIncompleteMultipartUpload", {}).get("DaysAfterInitiation")) is int
        and rule["AbortIncompleteMultipartUpload"]["DaysAfterInitiation"] == 1
        for rule in rules
    )


def checked_object_key(entry, suffix):
    key = entry.get("key")
    if (not isinstance(key, str) or not key.endswith("/" + suffix)
            or key.startswith("/") or any(part in {"", ".", ".."} for part in key.split("/"))):
        raise RuntimeError("native inventory did not identify the exact owned fixture object")
    return key


def process_death_checks(test_binary, mc, config, environment, fixture, output, bucket):
    target = "apikit/" + bucket
    native = [mc, "--config-dir", config]
    rule = {"Rules": [{"ID": "apikit-owned-orphan-cleanup", "Status": "Enabled",
                       "Filter": {"Prefix": ""}, "AbortIncompleteMultipartUpload": {"DaysAfterInitiation": 1}}]}
    logged_run([*native, "ilm", "rule", "import", target], environment, output,
               "lifecycle-import.log", 30, json.dumps(rule))
    exported = json.loads(logged_run([*native, "ilm", "rule", "export", target], environment,
                                    output, "lifecycle-export.json", 30))
    if not lifecycle_rule_covers_orphans(exported):
        raise RuntimeError("the provider did not retain the required multipart-only lifecycle rule")
    if mc_json(mc, config, environment, "ls", "--incomplete", "--recursive", target):
        raise RuntimeError("process-death fixture requires an initially empty multipart inventory")
    if mc_json(mc, config, environment, "ls", "--recursive", target):
        raise RuntimeError("process-death fixture requires an initially empty object inventory")
    control = fixture / ("death-control-" + secrets.token_hex(12))
    control.mkdir()
    child_environment = dict(environment, APIKIT_S3_DEATH_CONTROL=str(control), APIKIT_S3_DEATH_STAGE="upload")
    command = [str(test_binary), "--exact", DEATH_TEST, "--ignored", "--nocapture", "--test-threads=1"]
    process = None
    with (output / "process-death-upload.log").open("w", encoding="utf-8") as log:
        try:
            process = subprocess.Popen(command, cwd=ROOT, env=child_environment, stdin=subprocess.DEVNULL,
                                       stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            deadline = time.monotonic() + 20
            while time.monotonic() < deadline:
                if process.poll() is not None:
                    raise RuntimeError("upload child exited before the required process-death boundary")
                if (control / "ready").is_file():
                    if (control / "ready").read_text() != str(process.pid):
                        raise RuntimeError("upload readiness did not belong to the owned child")
                    incomplete = mc_json(mc, config, environment, "ls", "--incomplete", "--recursive", target,
                                         timeout=min(3, max(0.1, deadline - time.monotonic())))
                    if len(incomplete) == 1:
                        break
                time.sleep(0.025)
            else:
                raise RuntimeError("native inventory did not observe one live multipart upload before death")
            orphan_key = checked_object_key(incomplete[0], "abandoned.bin")
            os.killpg(process.pid, signal.SIGKILL)
            exit_code = process.wait(timeout=5)
            if exit_code != -signal.SIGKILL:
                raise RuntimeError("upload process did not die at the forced boundary")
        finally:
            if process is not None and process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=5)
    orphan_after_death = mc_json(mc, config, environment, "ls", "--incomplete", "--recursive", target)
    if len(orphan_after_death) != 1 or checked_object_key(orphan_after_death[0], "abandoned.bin") != orphan_key:
        raise RuntimeError("the actual upload did not survive process death as the expected orphan")
    objects = mc_json(mc, config, environment, "ls", "--recursive", target)
    if len(objects) != 1:
        raise RuntimeError("only the acknowledged sentinel may appear as a committed object")
    committed_key = checked_object_key(objects[0], "committed.bin")
    child_environment["APIKIT_S3_DEATH_STAGE"] = "reopen"
    text = logged_run(command, child_environment, output, "process-death-reopen.log", 30)
    if not re.search(r"test result: ok\. 1 passed; 0 failed; 0 ignored;", text):
        raise RuntimeError("reopened-process journal acceptance did not execute")
    after_local_cleanup = mc_json(mc, config, environment, "ls", "--incomplete", "--recursive", target)
    if len(after_local_cleanup) != 1 or checked_object_key(after_local_cleanup[0], "abandoned.bin") != orphan_key:
        raise RuntimeError("new-process local cleanup must not claim provider orphan ownership")
    # This is an explicit provider-native abort of one independently observed
    # owned object key. It is not an APIKit journal scan or an automatic expiry.
    # mc enumerates incomplete uploads only with --recursive; the target is
    # still this one preverified random-namespace key, never the bucket root.
    mc_json(mc, config, environment, "rm", "--incomplete", "--recursive", "--force", target + "/" + orphan_key)
    remaining = mc_json(mc, config, environment, "ls", "--incomplete", "--recursive", target)
    if remaining:
        raise RuntimeError("provider-native abort left an incomplete upload")
    retained = mc_json(mc, config, environment, "ls", "--recursive", target)
    if len(retained) != 1 or checked_object_key(retained[0], "committed.bin") != committed_key:
        raise RuntimeError("orphan cleanup changed the separately committed sentinel")
    child_environment["APIKIT_S3_DEATH_STAGE"] = "cleanup"
    text = logged_run(command, child_environment, output, "process-death-cleanup.log", 30)
    if not re.search(r"test result: ok\. 1 passed; 0 failed; 0 ignored;", text):
        raise RuntimeError("post-abort content verification and sentinel cleanup did not execute")
    return {"child_exit_code": exit_code, "orphan_after_death": 1, "orphan_after_local_cleanup": 1,
            "orphan_after_native_abort": 0, "committed_object_preserved": True,
            "lifecycle_rule_roundtrip": True, "automatic_age_based_lifecycle_execution": "unverified",
            "cleanup_mode": "native_explicit_abort_of_owned_key"}


def mc_json(binary, config, environment, *arguments, timeout=30):
    result = subprocess.run(
        [str(binary), "--config-dir", str(config), "--json", *arguments],
        env=environment, check=False, capture_output=True, text=True, timeout=timeout,
    )
    if result.returncode:
        # Provider diagnostics may contain signed URLs or credentials. Retain
        # the categorical operation/exit, not arbitrary native error text.
        raise RuntimeError(f"native S3 fixture inspection failed: {arguments[0]}, exit {result.returncode}")
    records = [json.loads(line) for line in result.stdout.splitlines() if line.strip()]
    if any(record.get("status") == "error" for record in records):
        raise RuntimeError("native S3 fixture inspection command failed")
    return records


def configure_service(service, binary, fixture, environment, access, secret, bucket):
    if service == "minio":
        server_port, console_port = distinct_ports(2)
        endpoint = f"http://127.0.0.1:{server_port}"
        data = fixture / "data"
        data.mkdir()
        environment.update({
            "MINIO_ROOT_USER": access,
            "MINIO_ROOT_PASSWORD": secret,
            "MINIO_BROWSER": "off",
        })
        command = [str(binary), "server", str(data), "--address", f"127.0.0.1:{server_port}",
                   "--console-address", f"127.0.0.1:{console_port}", "--quiet"]
        return command, endpoint, endpoint + "/minio/health/ready", {}, []

    server_port, rpc_port, admin_port = distinct_ports(3)
    endpoint = f"http://127.0.0.1:{server_port}"
    admin_token, metrics_token = secrets.token_urlsafe(32), secrets.token_urlsafe(32)
    rpc_secret = secrets.token_hex(32)
    config = fixture / "garage.toml"
    config.write_text(f'''metadata_dir = "{fixture}/meta"
data_dir = "{fixture}/data"
db_engine = "sqlite"
replication_factor = 1
rpc_bind_addr = "127.0.0.1:{rpc_port}"
rpc_public_addr = "127.0.0.1:{rpc_port}"
rpc_secret = "{rpc_secret}"
[s3_api]
s3_region = "us-east-1"
api_bind_addr = "127.0.0.1:{server_port}"
root_domain = ".s3.garage.localhost"
[admin]
api_bind_addr = "127.0.0.1:{admin_port}"
admin_token = "{admin_token}"
metrics_token = "{metrics_token}"
''')
    config.chmod(0o600)
    environment.update({
        "GARAGE_CONFIG_FILE": str(config),
        "GARAGE_DEFAULT_ACCESS_KEY": access,
        "GARAGE_DEFAULT_SECRET_KEY": secret,
        "GARAGE_DEFAULT_BUCKET": bucket,
        "RUST_LOG": "warn",
    })
    command = [str(binary), "server", "--single-node", "--default-bucket"]
    return (
        command, endpoint, f"http://127.0.0.1:{admin_port}/health",
        {"Authorization": "Bearer " + admin_token}, [admin_token, metrics_token, rpc_secret],
    )


def wait_until_ready(server, ready_url, headers, mc, config, environment, bucket, service):
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline and server.poll() is None:
        try:
            request = urllib.request.Request(ready_url, headers=headers)
            with opener.open(request, timeout=1) as response:
                if response.status == 200:
                    # Garage bootstraps the owned bucket. Check authenticated
                    # readiness too: admin health alone does not prove S3 setup.
                    if service == "garage":
                        remaining = deadline - time.monotonic()
                        if remaining <= 0:
                            return False
                        mc_json(mc, config, environment, "ls", "apikit/" + bucket,
                                timeout=min(2, remaining))
                    return True
        except (urllib.error.URLError, TimeoutError, subprocess.CalledProcessError,
                subprocess.TimeoutExpired):
            pass
        time.sleep(0.1)
    return False


def stop_service(server):
    if server.poll() is not None:
        raise RuntimeError("owned service exited before controlled shutdown")
    server.terminate()
    try:
        exit_code = server.wait(timeout=10)
    except subprocess.TimeoutExpired:
        server.kill()
        server.wait(timeout=5)
        raise RuntimeError("owned service exceeded graceful shutdown; forced cleanup completed")
    if exit_code != 0:
        raise RuntimeError(f"owned service graceful shutdown had nonzero exit {exit_code}")


def example_checks(environment, cargo):
    run(
        [cargo, "build", "--locked", "-q", "-p", "quickstart", "--example",
         "object_storage", "--features", "object-storage"],
        environment,
    )
    target = Path(environment.get("CARGO_TARGET_DIR", "target"))
    if not target.is_absolute():
        target = ROOT / target
    binary = str(target / "debug/examples/object_storage")
    for command in ("check", "discover"):
        result = subprocess.run(
            [binary, command, "--json"], cwd=ROOT, env=environment,
            check=True, capture_output=True, text=True, timeout=30,
        )
        json.loads(result.stdout)
        print(f"object-storage example {command}: valid JSON, exit 0", flush=True)
    run([binary, "test", "--all", "--allow-write", "--local", "--json"], environment, 180)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-write", action="store_true", help="approve writes to this owned temporary fixture")
    parser.add_argument("--tools-dir", type=Path, default=ROOT / "target/object-storage-tools")
    parser.add_argument("--cargo", default="cargo")
    parser.add_argument("--suite", choices=("service", "full"), default="full")
    parser.add_argument("--service", choices=("garage", "minio"), default="garage")
    parser.add_argument("--all-features", action="store_true", help="reuse the workspace all-feature graph; default keeps the isolated S3 graph")
    parser.add_argument("--output", type=Path, default=ROOT / "target/object-storage-acceptance", help="new or empty retained log/report directory")
    args = parser.parse_args()
    if not args.allow_write:
        parser.error("--allow-write is required for isolated service writes")
    if sys.flags.optimize or "PYTHONOPTIMIZE" in os.environ:
        parser.error("Python assertions must be enabled: remove PYTHONOPTIMIZE and do not use -O/-OO")
    if platform.system() != "Linux" or platform.machine() not in ("x86_64", "amd64"):
        parser.error("the pinned service fixture currently supports Linux x86-64 only")
    output = args.output.resolve()
    if output.exists() and (not output.is_dir() or any(output.iterdir())):
        parser.error("--output must be new or empty; prior evidence is never overwritten")
    output.mkdir(parents=True, exist_ok=True)
    report = {"ok": False, "suite": args.suite, "service": args.service, "all_features": args.all_features}
    report_path = output / "report.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n")

    binary = verified_binary(args.tools_dir, args.service)
    mc = verified_binary(args.tools_dir, "mc")
    with tempfile.TemporaryDirectory(prefix="apikit-object-storage-") as scratch:
        fixture = Path(scratch)
        # Both native services accept this format; Garage requires GK + 32 hex
        # characters for an access key and a 64-character hexadecimal secret.
        access = "GK" + secrets.token_hex(16)
        secret = secrets.token_hex(32)
        bucket = "apikit-test-" + secrets.token_hex(12)
        environment = os.environ.copy()
        for key in list(environment):
            if key.startswith(("MINIO_", "GARAGE_", "MC_HOST_", "APIKIT_S3_DEATH_")):
                environment.pop(key)
        for key in ("APIKIT_S3_SESSION_TOKEN", "AWS_SESSION_TOKEN", "MINIO_CONFIG_ENV_FILE"):
            environment.pop(key, None)
        command, endpoint, ready_url, headers, native_secrets = configure_service(
            args.service, binary, fixture, environment, access, secret, bucket,
        )
        environment.update({
            "APIKIT_S3_ENDPOINT": endpoint,
            "APIKIT_S3_REGION": "us-east-1",
            "APIKIT_S3_BUCKET": bucket,
            "APIKIT_S3_ACCESS_KEY": access,
            "APIKIT_S3_SECRET_KEY": secret,
            "APIKIT_OBJECT_KEY": secrets.token_urlsafe(32),
            "APIKIT_OBJECT_TEST": "1",
            "APIKIT_OBJECT_NAMESPACE": "service-fixture",
            "MC_HOST_apikit": f"http://{urllib.parse.quote(access)}:{urllib.parse.quote(secret)}@{endpoint.removeprefix('http://')}",
        })
        config = fixture / "mc-config"
        test_binary = service_test_binary(args.cargo, environment, output, args.all_features)
        with (fixture / "server.log").open("wb") as log:
            server = subprocess.Popen(
                command, cwd=fixture, env=environment, stdout=log, stderr=subprocess.STDOUT,
            )
            try:
                if not wait_until_ready(
                    server, ready_url, headers, mc, config, environment, bucket, args.service,
                ):
                    log.flush()
                    with (fixture / "server.log").open("rb") as source:
                        source.seek(0, os.SEEK_END)
                        source.seek(max(source.tell() - 8192, 0))
                        detail = source.read(8192).decode("utf-8", errors="replace")
                    for value in (access, secret, environment["APIKIT_OBJECT_KEY"], *native_secrets):
                        detail = detail.replace(value, "[REDACTED]")
                    print(detail, file=sys.stderr)
                    raise RuntimeError(f"owned {args.service} fixture did not become ready within 30 seconds")
                if args.service == "minio":
                    mc_json(mc, config, environment, "mb", "apikit/" + bucket)
                print(f"Started pinned {args.service} with a new isolated loopback bucket", flush=True)
                service_result = logged_run(
                    [test_binary, "--ignored", "--skip", DEATH_TEST, "--test-threads=1"],
                    environment, output, "service-tests.log", 120,
                )
                report["service_tests_passed"] = check_native_service_tests(service_result)
                if args.suite == "full":
                    example_checks(environment, args.cargo)
                report["process_death"] = process_death_checks(
                    test_binary, mc, config, environment, fixture, output, bucket,
                )
                incomplete = mc_json(mc, config, environment, "ls", "--incomplete", "--recursive", "apikit/" + bucket)
                objects = mc_json(mc, config, environment, "ls", "--recursive", "apikit/" + bucket)
                if incomplete or objects:
                    raise RuntimeError(f"fixture cleanup incomplete: {len(incomplete)} multipart entries, {len(objects)} objects")
                report.update(incomplete_uploads=0, objects_after_cleanup=0, ok=True)
            except BaseException as error:
                report.update(ok=False, error=f"{type(error).__name__}: {error}")
                raise
            finally:
                try:
                    stop_service(server)
                    report["service_stopped"] = server.poll() is not None
                    report["service_exit_code"] = server.returncode
                except BaseException as error:
                    report.update(ok=False, cleanup_error=f"{type(error).__name__}: {error}")
                    raise
                finally:
                    log.flush()
                    detail = (fixture / "server.log").read_text(errors="replace")
                    for value in (access, secret, environment["APIKIT_OBJECT_KEY"], *native_secrets):
                        detail = detail.replace(value, "[REDACTED]")
                    (output / "server.log").write_text(detail)
                    report_path.write_text(json.dumps(report, indent=2) + "\n")
    report["temporary_data_removed"] = not fixture.exists()
    report_path.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
