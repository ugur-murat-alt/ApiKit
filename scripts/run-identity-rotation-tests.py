#!/usr/bin/env python3
"""Run APIKit identity rotation acceptance against one owned HTTPS fixture.

No URL, credentials or external provider are accepted. Native Python/OpenSSL
serves disposable discovery/JWKS, secret and entitlement documents; the Rust
test exercises real signatures, reqwest/rustls TLS and APIKit's request path.
This is an application-supplied private-CA source, not production-issuer or
default public-egress interoperability acceptance. No service is installed.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import http.server
import importlib.util
import json
import os
from pathlib import Path
import shutil
import signal
import ssl
import subprocess
import sys
import tempfile
import threading
import time


ROOT = Path(__file__).resolve().parents[1]
MARKER = "apikit-owned-identity-v1"
TEST = "owned_https_identity_rotation_and_revocation"
REQUIRED_CHECKS = {
    "verified_ca_hostname_document",
    "untrusted_ca_rejected", "hostname_mismatch_rejected", "expired_certificate_rejected",
    "default_private_egress_still_rejected", "initial_signed_identity_over_https",
    "new_signing_key_accepted", "overlap_old_key_still_valid",
    "retired_signing_key_rejected_after_ttl", "replacement_key_survives_old_key_retirement",
    "current_entitlement_revocation_denies_same_token", "entitlement_restore_without_rebuild",
    "signed_other_tenant_denied", "entitlement_outage_fails_closed",
    "expired_snapshot_issuer_outage_denies", "outage_cooldown_never_falls_back_to_stale_keys",
    "issuer_recovery_without_rebuild", "denied_requests_never_reach_handler",
    "issuer_application_graceful_shutdown", "initial_secret_resolved_over_https",
    "old_secret_denied_on_next_request", "new_secret_accepted_without_rebuild",
    "secret_provider_outage_fails_closed", "secret_provider_recovery_without_rebuild",
    "secret_application_graceful_shutdown",
}


class Blocked(RuntimeError):
    """Missing local prerequisite is visible and never successful acceptance."""


def transport_helpers():
    # Reuse the existing fixture's native certificate issuance and finite
    # subprocess deadlines instead of adding another TLS implementation.
    spec = importlib.util.spec_from_file_location("apikit_transport_fixture", ROOT / "scripts/run-transport-tests.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class IssuerHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        pass

    def do_GET(self):
        self.server.requests[self.path] = self.server.requests.get(self.path, 0) + 1
        if any(self.headers.get(name) is not None for name in ("Authorization", "X-Api-Key", "Cookie")):
            self.server.forwarded_credentials += 1
        state = json.loads(self.server.state.read_text(encoding="utf-8"))
        status = 200
        if self.path == "/.well-known/openid-configuration":
            status = 503 if state.get("issuer_unavailable") else 200
            value = {"issuer": self.server.origin, "jwks_uri": self.server.origin + "/keys"}
        elif self.path == "/keys":
            selection = state["jwks"]
            keys = []
            for name in selection:
                keys.extend(self.server.jwks[name]["keys"])
            value = {"keys": keys}
        elif self.path == "/entitlements":
            status = 503 if state.get("entitlements_unavailable") else 200
            value = {"allowed": state["allowed"]}
        elif self.path == "/secret":
            status = 503 if state.get("secret_unavailable") else 200
            # Deliberately public disposable fixtures, never real credentials.
            value = {"value": "test-only-old-key-000000000000000000000000" if state["secret"] == "old" else "test-only-new-key-111111111111111111111111"}
        else:
            status, value = 404, {"error": "fixture_path_unknown"}
        if status != 200:
            value = {"error": "fixture_unavailable"}
        body = json.dumps(value).encode()
        try:
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()
        except (OSError, ssl.SSLError):
            pass  # Negative certificate tests deliberately close the peer.
        finally:
            self.close_connection = True


class Issuer(http.server.HTTPServer):
    request_queue_size = 8

    def __init__(self, state: Path, certificate: Path, key: Path):
        self.state = state
        self.requests = {}
        self.forwarded_credentials = 0
        self.jwks = {name: json.loads((ROOT / f"crates/apikit/tests/fixtures/auth/jwks-{name}.json").read_text()) for name in ("a", "b")}
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.minimum_version = ssl.TLSVersion.TLSv1_2
        self.tls.load_cert_chain(certificate, key)
        super().__init__(("127.0.0.1", 0), IssuerHandler)
        self.origin = f"https://localhost:{self.server_port}"
        self.thread = threading.Thread(target=self.serve_forever, kwargs={"poll_interval": 0.02}, name="apikit-owned-issuer")
        self.thread.start()

    def get_request(self):
        peer, address = super().get_request()
        peer.settimeout(3)
        try:
            return self.tls.wrap_socket(peer, server_side=True), address
        except BaseException:
            peer.close()
            raise

    def close(self):
        self.shutdown()
        self.server_close()
        self.thread.join(timeout=4)
        if self.thread.is_alive():
            raise AssertionError("owned HTTPS issuer did not join")


def validate_result(returncode: int, output: str, evidence: dict) -> None:
    if returncode != 0:
        raise AssertionError(f"identity acceptance test returned {returncode}")
    if "test result: ok. 1 passed; 0 failed; 0 ignored;" not in output:
        raise AssertionError("exact identity test did not execute successfully")
    checks = evidence.get("checks", [])
    if evidence.get("marker") != MARKER or len(checks) != len(set(checks)) or set(checks) != REQUIRED_CHECKS:
        raise AssertionError("identity acceptance checks are missing, duplicated or unexpected")


def run_test(binary: Path, manifest: Path, directory: Path) -> tuple[int, str]:
    output_path = directory / "test.log"
    with output_path.open("wb") as output:
        process = subprocess.Popen(
            [str(binary), "--exact", TEST, "--ignored", "--test-threads=1", "--nocapture"],
            stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
            env={**os.environ, "APIKIT_IDENTITY_ALLOW_WRITE": "owned-loopback-only", "APIKIT_IDENTITY_FIXTURE": str(manifest)},
            start_new_session=True,
        )
        try:
            code = process.wait(timeout=60)
        except BaseException:
            # Only the explicitly owned child process group; bounded TERM/KILL.
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGTERM)
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait(timeout=3)
            raise
    if output_path.stat().st_size > 256 * 1024:
        raise AssertionError("identity test output exceeded its evidence bound")
    return code, output_path.read_text(encoding="utf-8", errors="replace")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-write", action="store_true", help="explicitly allow owned temporary fixture state")
    parser.add_argument("--test-binary", type=Path, required=True, help="compiled identity_rotation_https integration test")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if not args.allow_write:
        parser.error("--allow-write is required; this runner owns temporary identity state")
    report = {
        "report_version": 1, "suite": "owned_https_identity_rotation", "status": "failed", "checks": [],
        "limitations": [
            "Owned protocol issuer/provider fixture, not deployment or commercial-provider interoperability.",
            "Explicit application private-CA OidcDocumentSource; default public-egress policy remains unchanged.",
            "Online revocation is the application's Authorizer hook on each new request; existing streams are not reauthorized.",
            "Secret resolution rotation does not establish automatic rotation of existing SQL/Redis pools.",
        ],
        "python": sys.version.split()[0], "openssl": ssl.OPENSSL_VERSION,
    }
    started = time.monotonic()
    code = 1
    try:
        if not __debug__ or os.name != "posix":
            raise Blocked("identity fixture requires POSIX and active Python assertions")
        openssl = shutil.which("openssl")
        if openssl is None:
            raise Blocked("native OpenSSL CLI is required")
        try:
            binary = args.test_binary.resolve(strict=True)
        except FileNotFoundError as error:
            raise Blocked("build the identity_rotation_https integration test first") from error
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise Blocked("build the identity_rotation_https integration test first")
        with binary.open("rb") as source:
            report["binary_sha256"] = hashlib.file_digest(source, "sha256").hexdigest()
        with tempfile.TemporaryDirectory(prefix="apikit-identity-") as temporary:
            directory = Path(temporary)
            ca, key, valid, expired = transport_helpers().certificates(directory, openssl)
            state = directory / "state.json"
            state.write_text(json.dumps({"jwks": "a", "allowed": True, "secret": "old"}), encoding="utf-8")
            manifest = directory / "fixture.json"
            evidence = directory / "checks.json"
            with contextlib.ExitStack() as owned:
                issuer = Issuer(state, valid, key)
                owned.callback(issuer.close)
                expired_issuer = Issuer(state, expired, key)
                owned.callback(expired_issuer.close)
                manifest.write_text(json.dumps({"marker": MARKER, "port": issuer.server_port, "expired_port": expired_issuer.server_port,
                    "ca": str(ca), "state": str(state), "evidence": str(evidence)}), encoding="utf-8")
                returncode, output = run_test(binary, manifest, directory)
                # Assertions only print safe case names/statuses. Retain every
                # test attempt separately from its machine acceptance verdict.
                args.output.parent.mkdir(parents=True, exist_ok=True)
                args.output.with_suffix(".test.log").write_text(output, encoding="utf-8")
                # Keys/tokens are never in normal output; do not copy raw panic
                # text/provider diagnostics into a publishable JSON report.
                result = json.loads(evidence.read_text(encoding="utf-8")) if evidence.exists() else {}
                try:
                    validate_result(returncode, output, result)
                except AssertionError as error:
                    report["test_failure"] = str(error)
                    raise
                report["checks"] = [{"name": name, "status": "passed"} for name in result["checks"]]
                if issuer.forwarded_credentials or expired_issuer.forwarded_credentials:
                    raise AssertionError("incoming credentials reached the issuer/provider")
                if expired_issuer.requests:
                    raise AssertionError("expired-certificate client reached the HTTP handler")
                required_paths = {"/.well-known/openid-configuration", "/keys", "/secret", "/entitlements"}
                if set(issuer.requests) != required_paths:
                    raise AssertionError("all four native HTTPS provider paths must execute")
                report["https_requests"] = issuer.requests
                report["checks"].append({"name": "no_incoming_credentials_forwarded", "status": "passed"})
            if issuer.thread.is_alive() or expired_issuer.thread.is_alive():
                raise AssertionError("owned issuer survived cleanup")
            report["checks"].append({"name": "issuer_workers_joined", "status": "passed"})
        if directory.exists():
            raise AssertionError("temporary identity state survived cleanup")
        report["checks"].append({"name": "temporary_keys_and_state_removed", "status": "passed"})
        report["status"], code = "passed", 0
    except Blocked as error:
        report["status"], report["error"], code = "blocked", str(error), 2
    except (AssertionError, OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        report["error"] = str(error)
    report["elapsed_seconds"] = round(time.monotonic() - started, 3)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))
    return code


if __name__ == "__main__":
    raise SystemExit(main())
