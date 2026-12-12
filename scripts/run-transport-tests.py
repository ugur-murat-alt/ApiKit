#!/usr/bin/env python3
"""Exercise a built quickstart through an owned, verified loopback TLS proxy.

This is a disposable integration fixture, not a deployable proxy or a TLS
implementation. Native Python/OpenSSL perform TLS and HTTP; APIKit remains the
real backend. No caller-supplied URL, production service or persistent data is
accepted. The result does not establish production ingress/mTLS/OIDC acceptance.
"""

from __future__ import annotations

import argparse
import contextlib
from datetime import datetime, timedelta, timezone
import hashlib
import http.client
import http.server
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time


MAX_BODY = 64 * 1024
IO_TIMEOUT = 3
EXPECTED = {"id": 1, "name": "Demo product"}


class Blocked(Exception):
    """A required local capability is absent; never a successful skip."""


def run(command: list[str], cwd: Path) -> None:
    result = subprocess.run(
        command, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        timeout=15, check=False,
    )
    if result.returncode != 0:
        # All arguments/material are generated fixture inputs, but key material
        # and provider diagnostics still have no place in an acceptance report.
        raise RuntimeError(f"fixture command {Path(command[0]).name} {command[1]} failed")


def certificates(directory: Path, openssl: str) -> tuple[Path, Path, Path, Path]:
    ca = directory / "ca.pem"
    key = directory / "server-key.pem"
    valid = directory / "server.pem"
    expired = directory / "expired.pem"
    run([
        openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256",
        "-days", "2", "-keyout", "ca-key.pem", "-out", ca.name,
        "-subj", "/CN=APIKit disposable acceptance CA",
        "-addext", "basicConstraints=critical,CA:TRUE",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign",
    ], directory)
    run([
        openssl, "req", "-new", "-newkey", "rsa:2048", "-nodes", "-sha256",
        "-keyout", key.name, "-out", "server.csr", "-subj", "/CN=localhost",
    ], directory)
    extensions = directory / "server.ext"
    extensions.write_text(
        "[leaf]\nbasicConstraints=critical,CA:FALSE\n"
        "keyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\nsubjectAltName=DNS:localhost\n",
        encoding="utf-8",
    )
    run([
        openssl, "x509", "-req", "-in", "server.csr", "-CA", ca.name,
        "-CAkey", "ca-key.pem", "-CAcreateserial", "-out", valid.name,
        "-days", "2", "-sha256", "-extfile", extensions.name, "-extensions", "leaf",
    ], directory)
    # Use the native CA's explicit dates. A negative x509 -days value creates
    # an inverted interval and is rejected by recent OpenSSL releases.
    (directory / "issued").mkdir()
    (directory / "index.txt").write_text("", encoding="utf-8")
    (directory / "serial").write_text("01\n", encoding="utf-8")
    (directory / "ca.conf").write_text(
        "[ca]\ndefault_ca=fixture\n[fixture]\n"
        "database=index.txt\nnew_certs_dir=issued\nserial=serial\n"
        "private_key=ca-key.pem\ncertificate=ca.pem\n"
        "default_md=sha256\ndefault_days=2\npolicy=names\n"
        "[names]\ncommonName=supplied\n", encoding="utf-8",
    )
    now = datetime.now(timezone.utc)
    run([
        openssl, "ca", "-config", "ca.conf", "-batch", "-notext",
        "-in", "server.csr", "-out", expired.name,
        "-startdate", (now - timedelta(days=2)).strftime("%Y%m%d%H%M%SZ"),
        "-enddate", (now - timedelta(days=1)).strftime("%Y%m%d%H%M%SZ"),
        "-extfile", extensions.name, "-extensions", "leaf",
    ], directory)
    # TempDirectory is private on POSIX; explicitly restrict generated keys too.
    if os.name == "posix":
        (directory / "ca-key.pem").chmod(0o600)
        key.chmod(0o600)
    return ca, key, valid, expired


def read_response(connection: http.client.HTTPConnection) -> tuple[int, dict, bytes]:
    response = connection.getresponse()
    body = response.read(MAX_BODY + 1)
    if len(body) > MAX_BODY:
        raise AssertionError("owned fixture response exceeded the body bound")
    return response.status, dict(response.getheaders()), body


def plain_request(port: int, path: str) -> tuple[int, dict, bytes]:
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=IO_TIMEOUT)
    try:
        connection.request("GET", path, headers={"Connection": "close"})
        return read_response(connection)
    finally:
        connection.close()


class Application:
    def __init__(self, binary: Path, directory: Path):
        self.binary = binary
        self.directory = directory
        self.process: subprocess.Popen | None = None
        self.log = None
        with socket.socket() as reserved:
            reserved.bind(("127.0.0.1", 0))
            self.port = reserved.getsockname()[1]

    def start(self) -> None:
        if self.process is not None:
            raise AssertionError("fixture process already owned")
        self.log = (self.directory / "quickstart.log").open("ab")
        self.process = subprocess.Popen(
            [str(self.binary), "serve", "--addr", f"127.0.0.1:{self.port}"],
            stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log,
            env={**os.environ, "RUST_LOG": "error"},
        )
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise AssertionError("quickstart exited before becoming ready")
            try:
                status, _, _ = plain_request(self.port, "/health/ready")
                if status == 200:
                    return
            except (OSError, http.client.HTTPException):
                pass
            time.sleep(0.02)
        raise AssertionError("quickstart did not become ready within ten seconds")

    def stop(self) -> None:
        if self.process is None:
            raise AssertionError("fixture process is not running")
        process = self.process
        process.send_signal(signal.SIGINT if os.name == "posix" else signal.SIGTERM)
        try:
            code = process.wait(timeout=5)
        except subprocess.TimeoutExpired as error:
            self.cleanup()
            raise AssertionError("quickstart exceeded the graceful stop deadline") from error
        self.process = None
        self.log.close()
        self.log = None
        if code != 0:
            raise AssertionError(f"quickstart graceful stop returned {code}")

    def cleanup(self) -> None:
        if self.process is not None:
            process, self.process = self.process, None
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=3)
            else:
                process.wait()
        if self.log is not None:
            self.log.close()
            self.log = None


class ProxyHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args) -> None:
        pass

    def do_GET(self) -> None:
        # A fixed read-only path and fixed loopback upstream keep this fixture
        # incapable of being repurposed as a general forwarding/scanning tool.
        if self.path != "/v1/products/1":
            self.send_error(404)
            return
        try:
            status, headers, body = plain_request(self.server.backend_port, self.path)
        except (OSError, http.client.HTTPException):
            status, headers, body = 502, {}, b"fixture_backend_unavailable"
        try:
            self.send_response(status)
            self.send_header("Content-Length", str(len(body)))
            self.send_header("Connection", "close")
            for name, value in headers.items():
                if name.lower() in {"content-type", "x-request-id"}:
                    self.send_header(name, value)
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()
        except (OSError, ssl.SSLError):
            pass  # An owned client may deliberately disconnect.
        finally:
            self.close_connection = True


class TlsProxy(http.server.HTTPServer):
    allow_reuse_address = True

    def __init__(self, backend_port: int, certificate: Path, key: Path, port: int = 0):
        self.backend_port = backend_port
        self.tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self.tls.minimum_version = ssl.TLSVersion.TLSv1_2
        self.tls.load_cert_chain(certificate, key)
        super().__init__(("127.0.0.1", port), ProxyHandler)
        self.closed = False
        # One synchronous worker, finite I/O and listener backlog. No detached
        # task per connection or unbounded worker pool exists in this fixture.
        self.thread = threading.Thread(
            target=self.serve_forever, kwargs={"poll_interval": 0.02},
            name="apikit-owned-tls-proxy", daemon=True,
        )
        self.thread.start()

    def get_request(self):
        peer, address = super().get_request()
        peer.settimeout(IO_TIMEOUT)
        try:
            return self.tls.wrap_socket(peer, server_side=True), address
        except BaseException:
            peer.close()
            raise

    @property
    def port(self) -> int:
        return self.server_address[1]

    def close(self) -> None:
        if self.closed:
            return
        self.shutdown()
        self.server_close()
        self.thread.join(timeout=IO_TIMEOUT + 1)
        if self.thread.is_alive():
            raise AssertionError("TLS fixture worker survived shutdown")
        self.closed = True


def tls_request(port: int, trust: ssl.SSLContext, hostname: str = "localhost"):
    with socket.create_connection(("127.0.0.1", port), timeout=IO_TIMEOUT) as peer:
        with trust.wrap_socket(peer, server_hostname=hostname) as encrypted:
            encrypted.sendall(
                b"GET /v1/products/1 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            response = http.client.HTTPResponse(encrypted)
            try:
                response.begin()
                body = response.read(MAX_BODY + 1)
                if len(body) > MAX_BODY:
                    raise AssertionError("TLS response exceeded its bound")
                return response.status, dict(response.getheaders()), body
            finally:
                response.close()


def assert_product(result) -> None:
    status, headers, body = result
    assert status == 200, f"product route returned {status}"
    assert json.loads(body) == EXPECTED, "real application payload was not preserved"
    assert any(name.lower() == "x-request-id" for name in headers), "missing request identity"
    assert any(
        name.lower() == "content-type" and value.startswith("application/json")
        for name, value in headers.items()
    ), "missing JSON content type"


def assert_certificate_rejected(port, trust, codes, hostname="localhost") -> None:
    try:
        tls_request(port, trust, hostname)
    except ssl.SSLCertVerificationError as error:
        assert error.verify_code in codes, f"unexpected certificate failure code {error.verify_code}"
        return
    raise AssertionError("native TLS accepted an invalid fixture certificate")


def assert_proxy_stopped(port: int) -> None:
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=IO_TIMEOUT):
            raise AssertionError("TLS fixture still accepted connections after stop")
    except ConnectionRefusedError:
        return


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True, help="built quickstart executable")
    parser.add_argument("--requests", type=int, default=32, help="bounded complete TLS requests (1..1024)")
    parser.add_argument("--output", type=Path, help="optional machine-readable evidence file")
    args = parser.parse_args()
    if not 1 <= args.requests <= 1024:
        parser.error("--requests must be between 1 and 1024")
    report = {
        "report_version": 1,
        "suite": "owned_tls_proxy_recovery",
        "status": "failed",
        "checks": [],
        "limitations": [
            "Disposable native Python/OpenSSL TLS terminator and client, not APIKit outbound TLS.",
            "HTTP/1.1 quickstart only; production ingress, HTTP/2, mTLS, WS/SSE, gRPC and OIDC remain unverified.",
            "A bounded local repetition is not a long-duration soak, RSS bound or production capacity claim.",
            "Quickstart is volatile; restart verifies reachability/ownership, not durable business recovery.",
        ],
        "python": sys.version.split()[0],
        "openssl": ssl.OPENSSL_VERSION,
    }
    started = time.monotonic()
    deadline = started + 120

    def check(name, action):
        if time.monotonic() >= deadline:
            raise AssertionError("fixture exceeded its 120-second operation budget")
        row = {"name": name, "status": "failed"}
        report["checks"].append(row)
        result = action()
        row["status"] = "passed"
        return result

    try:
        if not __debug__:
            raise Blocked("TLS acceptance requires active Python assertions; remove -O/PYTHONOPTIMIZE")
        if os.name != "posix":
            raise Blocked("fixture process SIGINT acceptance currently requires POSIX")
        try:
            binary = args.binary.resolve(strict=True)
        except FileNotFoundError as error:
            raise Blocked("quickstart executable is unavailable; build it with Cargo first") from error
        if not binary.is_file() or not os.access(binary, os.X_OK):
            raise Blocked("quickstart executable is unavailable; build it with Cargo first")
        openssl = shutil.which("openssl")
        if openssl is None:
            raise Blocked("OpenSSL CLI is required to issue disposable test certificates")
        with binary.open("rb") as source:
            report["binary_sha256"] = hashlib.file_digest(source, "sha256").hexdigest()
        with tempfile.TemporaryDirectory(prefix="apikit-transport-") as temporary:
            directory = Path(temporary)
            ca, key, valid, expired = certificates(directory, openssl)
            trust = ssl.create_default_context(cafile=str(ca))
            assert trust.check_hostname and trust.verify_mode == ssl.CERT_REQUIRED
            app = Application(binary, directory)
            with contextlib.ExitStack() as owned:
                owned.callback(app.cleanup)
                check("backend_start", app.start)
                proxy = TlsProxy(app.port, valid, key)
                proxies = [proxy]
                owned.callback(proxy.close)
                check("verified_ca_hostname_payload", lambda: assert_product(tls_request(proxy.port, trust)))
                check("untrusted_ca_rejected", lambda: assert_certificate_rejected(
                    proxy.port, ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT), {18, 19, 20, 21},
                ))
                check("hostname_mismatch_rejected", lambda: assert_certificate_rejected(
                    proxy.port, trust, {62}, hostname="wrong.localhost",
                ))
                expired_proxy = TlsProxy(app.port, expired, key)
                proxies.append(expired_proxy)
                owned.callback(expired_proxy.close)
                check("expired_certificate_rejected", lambda: assert_certificate_rejected(
                    expired_proxy.port, trust, {10},
                ))
                for index in range(args.requests):
                    check(f"complete_tls_request_{index + 1}", lambda: assert_product(tls_request(proxy.port, trust)))
                check("backend_graceful_stop", app.stop)

                def outage():
                    status, _, body = tls_request(proxy.port, trust)
                    assert status == 502 and body == b"fixture_backend_unavailable"

                check("backend_outage_reported", outage)
                check("backend_same_address_restart", app.start)
                check("recovered_payload", lambda: assert_product(tls_request(proxy.port, trust)))
                proxy_port = proxy.port
                check("proxy_stop", proxy.close)
                check("proxy_outage_reported", lambda: assert_proxy_stopped(proxy_port))
                proxy = check("proxy_same_address_restart", lambda: TlsProxy(app.port, valid, key, proxy_port))
                proxies.append(proxy)
                owned.callback(proxy.close)
                check("proxy_recovered_payload", lambda: assert_product(tls_request(proxy.port, trust)))
                check("backend_final_graceful_stop", app.stop)
            def all_owned_workers_joined():
                assert app.process is None, "backend process survived cleanup"
                assert all(not item.thread.is_alive() for item in proxies), "TLS worker survived cleanup"

            check("all_owned_workers_joined", all_owned_workers_joined)
        report["status"] = "passed"
        code = 0
    except (Blocked, FileNotFoundError) as error:
        report["status"] = "blocked"
        report["error"] = str(error)
        code = 2
    except (AssertionError, OSError, RuntimeError, ValueError, subprocess.SubprocessError, http.client.HTTPException) as error:
        report["error"] = str(error)
        code = 1
    report["elapsed_seconds"] = round(time.monotonic() - started, 3)
    encoded = json.dumps(report, indent=2) + "\n"
    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(encoded, encoding="utf-8")
    print(encoded, end="")
    return code


if __name__ == "__main__":
    raise SystemExit(main())
