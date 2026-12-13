#!/usr/bin/env python3
"""Regression proof for the test-only barrier, not identity/provider acceptance."""
import concurrent.futures
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import ssl
import tempfile
import threading
import unittest
import urllib.request

from fixture_support import load_relay
from response_gate import TokenResponseGate


class BarrierTests(unittest.TestCase):
    def test_only_token_post_and_real_success_arm_the_barrier(self):
        gate = TokenResponseGate("/token")
        gate.arm()
        gate.observe(False, b"GET /token HTTP/1.1\r\n\r\n")
        gate.observe(True, b"HTTP/1.1 200 OK\r\n\r\n")
        self.assertFalse(gate.reached.is_set())
        gate.open()
        gate.arm()
        gate.observe(False, b"POST /token HTTP/1.1\r\n\r\n")
        gate.observe(True, b"HTTP/1.1 401 Unauthorized\r\n\r\n")
        self.assertFalse(gate.reached.is_set())
        gate.open()

    def test_actual_tls_response_waits_until_release_and_owners_close(self):
        relay_module = load_relay()
        gate = TokenResponseGate("/token")
        backend_completed = threading.Event()
        payload = b"fixture-response-kept-in-native-transport"

        class Handler(BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_POST(self):
                self.rfile.read(int(self.headers.get("Content-Length", "0")))
                self.send_response(200)
                self.send_header("Content-Length", str(len(payload)))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(payload)
                self.wfile.flush()
                backend_completed.set()

            def log_message(self, *_args):
                pass

        with tempfile.TemporaryDirectory(prefix="e1-gate-test-") as temporary:
            directory = Path(temporary)
            ca, key, cert, _ = relay_module._base.certificates(directory, "openssl")
            server_tls = relay_module.tls_context(cert, key, "http/1.1")
            trust = ssl.create_default_context(cafile=str(ca))
            trust.set_alpn_protocols(["http/1.1"])
            backend = HTTPServer(("127.0.0.1", 0), Handler)
            backend.socket = server_tls.wrap_socket(backend.socket, server_side=True)
            worker = threading.Thread(target=backend.serve_forever)
            worker.start()
            relay = relay_module.Relay(backend.server_port, server_tls=server_tls,
                                       client_tls=trust, transfer_hook=gate.observe)
            try:
                opener = urllib.request.build_opener(urllib.request.ProxyHandler({}),
                                                     urllib.request.HTTPSHandler(context=trust))
                def exchange():
                    request = urllib.request.Request(f"https://localhost:{relay.port}/token", data=b"fixture", method="POST")
                    with opener.open(request, timeout=6) as response:
                        return response.read()
                gate.arm()
                with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
                    future = pool.submit(exchange)
                    try:
                        gate.wait(timeout=3)
                        self.assertTrue(backend_completed.wait(timeout=1))
                        self.assertFalse(future.done(), "response crossed the barrier before release")
                        self.assertEqual(gate.witness["upstream_status"], 200)
                    finally:
                        gate.open()
                    self.assertEqual(future.result(timeout=3), payload)
            finally:
                gate.open()
                cleanup = relay.close()
                backend.shutdown()
                backend.server_close()
                worker.join(timeout=3)
            self.assertFalse(worker.is_alive())
            self.assertEqual(cleanup["workers_remaining"], 0)
            self.assertEqual(cleanup["sockets_remaining"], 0)
            self.assertGreater(cleanup["verified_tls_sessions"], 0)


if __name__ == "__main__":
    unittest.main()
