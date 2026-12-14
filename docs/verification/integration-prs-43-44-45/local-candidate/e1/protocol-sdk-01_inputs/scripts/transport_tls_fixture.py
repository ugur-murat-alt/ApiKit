#!/usr/bin/env python3
"""Bounded loopback-only native TLS relay for the existing transport tests.

A native protocol client connects to a disposable plaintext loopback entrance.
Python/OpenSSL's client validates the generated CA, hostname and ALPN; its bytes
then cross a real TLS session to the owned terminating proxy and APIKit listener.
This tests termination/proxy transport, not native client TLS configuration,
mTLS, production ingress or the security of a deployment's plaintext hop.
"""
from __future__ import annotations

import argparse
import importlib.util
import json
import os
from pathlib import Path
import select
import shutil
import socket
import ssl
import sys
import tempfile
import threading
import time

_spec = importlib.util.spec_from_file_location(
    "apikit_transport_acceptance", Path(__file__).with_name("run-transport-tests.py")
)
_base = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_base)

CAPACITY = 16
IO_TIMEOUT = 2.0
BUFFER_BYTES = 16 * 1024


class Relay:
    """A finite owned socket relay; all protocol parsing stays with native clients."""

    def __init__(self, backend_port, server_tls=None, client_tls=None, protocol="http/1.1", transfer_hook=None):
        self.backend_port = backend_port
        self.server_tls = server_tls
        self.client_tls = client_tls
        self.protocol = protocol
        # Optional bounded fault-injection seam for owned service acceptance.
        # Production transports never use this fixture or inspect its chunks.
        self.transfer_hook = transfer_hook
        self.stop = threading.Event()
        self.lock = threading.Lock()
        self.sockets = set()
        self.workers = []
        self.capacity = threading.BoundedSemaphore(CAPACITY)
        self.accepted = 0
        self.verified = 0
        self.forwarded_bytes = 0
        self.listener = socket.socket()
        self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen(CAPACITY)
        self.listener.settimeout(0.1)
        self.port = self.listener.getsockname()[1]
        self.acceptor = threading.Thread(target=self.accept, name="owned-tls-accept")
        self.acceptor.start()

    def own(self, peer):
        with self.lock:
            self.sockets.add(peer)
        return peer

    def release(self, peer):
        with self.lock:
            self.sockets.discard(peer)
        try:
            peer.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        peer.close()

    def accept(self):
        while not self.stop.is_set():
            try:
                peer, _ = self.listener.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            if not self.capacity.acquire(blocking=False):
                peer.close()
                continue
            self.own(peer)
            worker = threading.Thread(target=self.connection, args=(peer,), name="owned-tls-session")
            with self.lock:
                # Reap completed handles; lifetime metadata is bounded too.
                self.workers = [item for item in self.workers if item.is_alive()]
                self.workers.append(worker)
                self.accepted += 1
            worker.start()

    def connection(self, peer):
        upstream = None
        try:
            peer.settimeout(IO_TIMEOUT)
            if self.server_tls is not None:
                wrapped = self.server_tls.wrap_socket(peer, server_side=True)
                with self.lock:
                    self.sockets.discard(peer)
                peer = self.own(wrapped)
                if peer.selected_alpn_protocol() != self.protocol:
                    return
            upstream = self.own(socket.create_connection(("127.0.0.1", self.backend_port), IO_TIMEOUT))
            if self.client_tls is not None:
                wrapped = self.client_tls.wrap_socket(upstream, server_hostname="localhost")
                with self.lock:
                    self.sockets.discard(upstream)
                upstream = self.own(wrapped)
                if upstream.selected_alpn_protocol() != self.protocol:
                    return
                with self.lock:
                    self.verified += 1
            # A single thread owns each SSL object. Nonblocking native TLS read
            # and write preserve full duplex without concurrent SSL operations.
            peer.setblocking(False)
            upstream.setblocking(False)
            sockets = (peer, upstream)
            pending = {peer: bytearray(), upstream: bytearray()}
            writing = {peer: None, upstream: None}
            read_closed = set()
            last_progress = time.monotonic()
            while not self.stop.is_set():
                if time.monotonic() - last_progress > 30:
                    return  # finite idle bound, longer than fixture request budgets
                readers = [item for item in sockets if item not in read_closed and
                           len(pending[upstream if item is peer else peer]) < BUFFER_BYTES]
                writers = [item for item in sockets if pending[item]]
                if read_closed and not writers:
                    return
                ready_read, ready_write, _ = select.select(readers, writers, [], 0.05)
                for item in readers:
                    if isinstance(item, ssl.SSLSocket) and item.pending() and item not in ready_read:
                        ready_read.append(item)
                for item in ready_read:
                    destination = upstream if item is peer else peer
                    try:
                        chunk = item.recv(BUFFER_BYTES - len(pending[destination]))
                    except (BlockingIOError, ssl.SSLWantReadError, ssl.SSLWantWriteError):
                        continue
                    if not chunk:
                        # Flush already received final bytes before propagating
                        # EOF; a lost final frame must not be hidden by a relay.
                        read_closed.add(item)
                        continue
                    if self.transfer_hook is not None:
                        self.transfer_hook(item is upstream, chunk)
                    pending[destination].extend(chunk)
                    last_progress = time.monotonic()
                for item in ready_write:
                    try:
                        if writing[item] is None:
                            writing[item] = bytes(pending[item])
                        # Native SSL retries must use the same bytes/length even
                        # while more data arrives in the other direction.
                        sent = item.send(writing[item])
                    except (BlockingIOError, ssl.SSLWantReadError, ssl.SSLWantWriteError):
                        continue
                    if sent == 0:
                        return
                    del pending[item][:sent]
                    writing[item] = None
                    with self.lock:
                        self.forwarded_bytes += sent
                    last_progress = time.monotonic()
        except (OSError, ssl.SSLError):
            # Deliberate peer reset / failed certificate probes are expected.
            # The native transport tests verify their observable result.
            pass
        finally:
            self.release(peer)
            if upstream is not None:
                self.release(upstream)
            self.capacity.release()

    def close(self):
        self.stop.set()
        self.listener.close()
        with self.lock:
            peers = list(self.sockets)
        for peer in peers:
            self.release(peer)
        self.acceptor.join(timeout=3)
        with self.lock:
            workers = list(self.workers)
        deadline = time.monotonic() + 4
        for worker in workers:
            worker.join(timeout=max(0, deadline - time.monotonic()))
        alive = self.acceptor.is_alive() or any(item.is_alive() for item in workers)
        if alive:
            raise RuntimeError("owned TLS relay retained a worker after shutdown")
        with self.lock:
            if self.sockets:
                raise RuntimeError("owned TLS relay retained a socket after shutdown")
        return {"accepted": self.accepted, "verified_tls_sessions": self.verified,
                "forwarded_bytes": self.forwarded_bytes, "workers_remaining": 0,
                "sockets_remaining": 0}


def tls_context(cert, key, protocol):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    context.load_cert_chain(cert, key)
    context.set_alpn_protocols([protocol])
    return context


def check_rejection(port, context, hostname, expected_codes):
    with socket.create_connection(("127.0.0.1", port), IO_TIMEOUT) as peer:
        try:
            with context.wrap_socket(peer, server_hostname=hostname):
                raise AssertionError("invalid TLS certificate was accepted")
        except ssl.SSLCertVerificationError as error:
            if error.verify_code not in expected_codes:
                raise AssertionError("certificate failed for an unexpected reason") from error


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend-port", required=True, type=int)
    parser.add_argument("--protocol", choices=("http/1.1", "h2"), required=True)
    args = parser.parse_args()
    if not 1 <= args.backend_port <= 65535:
        parser.error("backend port must be a valid owned loopback listener")
    if not __debug__ or os.name != "posix":
        parser.error("TLS acceptance requires POSIX and enabled Python assertions")
    openssl = shutil.which("openssl")
    if openssl is None:
        parser.error("native OpenSSL is required; missing fixture is not success")
    with tempfile.TemporaryDirectory(prefix="apikit-tls-relay-") as temporary:
        directory = Path(temporary)
        ca, key, valid, expired = _base.certificates(directory, openssl)
        trust = ssl.create_default_context(cafile=str(ca))
        trust.set_alpn_protocols([args.protocol])
        assert trust.check_hostname and trust.verify_mode == ssl.CERT_REQUIRED
        proxy = Relay(args.backend_port, server_tls=tls_context(valid, key, args.protocol), protocol=args.protocol)
        bridge = None
        try:
            check_rejection(proxy.port, ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT), "localhost", {18, 19, 20, 21})
            check_rejection(proxy.port, trust, "wrong.localhost", {62})
            expired_proxy = Relay(args.backend_port, server_tls=tls_context(expired, key, args.protocol), protocol=args.protocol)
            try:
                check_rejection(expired_proxy.port, trust, "localhost", {10})
            finally:
                expired_proxy.close()
            bridge = Relay(proxy.port, client_tls=trust, protocol=args.protocol)
            print(json.dumps({"status": "ready", "port": bridge.port, "alpn": args.protocol,
                              "certificate_negative_controls": 3}), flush=True)
            # EOF closes the complete fixture even when its Rust owner panics.
            ready, _, _ = select.select([sys.stdin], [], [], 60)
            if not ready or sys.stdin.readline().strip() != "shutdown":
                raise AssertionError("owned TLS fixture did not receive bounded shutdown")
        finally:
            cleanup_errors = []
            bridge_report = None
            proxy_report = None
            try:
                bridge_report = bridge.close() if bridge is not None else None
            except RuntimeError as error:
                cleanup_errors.append(error)
            try:
                proxy_report = proxy.close()
            except RuntimeError as error:
                cleanup_errors.append(error)
            if cleanup_errors:
                raise ExceptionGroup("owned TLS cleanup failed", cleanup_errors)
        if bridge_report["verified_tls_sessions"] < 1 or bridge_report["forwarded_bytes"] == 0:
            raise AssertionError("native clients did not complete a verified TLS session")
        print(json.dumps({"status": "passed", "bridge": bridge_report, "proxy": proxy_report}), flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
