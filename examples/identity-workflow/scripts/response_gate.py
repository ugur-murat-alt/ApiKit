"""One bounded test barrier over the existing TLS relay, not a mock provider.

Only a real POST to the owned Keycloak token endpoint followed by HTTP 200
can witness the barrier. The relay holds its already bounded receive chunk;
this object never stores token bodies, headers, cookies or credentials.
"""
from __future__ import annotations

import threading
import time


class TokenResponseGate:
    def __init__(self, token_path):
        self.token_line = ("POST " + token_path + " HTTP/1.1").encode()
        self.local = threading.local()
        self.lock = threading.Lock()
        self.reached = threading.Event()
        self.release = threading.Event()
        self.epoch = 0
        self.armed = False
        self.witness = None
        self.error = None

    def arm(self):
        with self.lock:
            if self.armed:
                raise RuntimeError("token response gate already armed")
            self.epoch += 1
            self.armed = True
            self.witness = None
            self.error = None
            self.reached.clear()
            self.release.clear()

    def observe(self, upstream, chunk):
        with self.lock:
            epoch, armed = self.epoch, self.armed
        if not armed:
            return
        state = getattr(self.local, "state", None)
        if state is None or state["epoch"] != epoch:
            state = {"epoch": epoch, "request": bytearray(), "response": bytearray(),
                     "token_request": False, "request_done": False, "response_done": False}
            self.local.state = state
        if not upstream and not state["request_done"]:
            prefix = state["request"]
            # Only the first HTTP request line is retained. The rest of the
            # chunk may contain client credentials and is deliberately ignored.
            first = chunk.split(b"\n", 1)[0]
            if len(prefix) + len(first) > 4096:
                state["request_done"] = True
                prefix.clear()
                return
            prefix.extend(first)
            if b"\n" in chunk:
                state["token_request"] = bytes(prefix).rstrip(b"\r") == self.token_line
                state["request_done"] = True
                prefix.clear()
        elif upstream and state["token_request"] and not state["response_done"]:
            prefix = state["response"]
            first = chunk.split(b"\n", 1)[0]
            if len(prefix) + len(first) > 128:
                state["response_done"] = True
                prefix.clear()
                return
            prefix.extend(first)
            if b"\n" not in chunk:
                return
            line = bytes(prefix).rstrip(b"\r")
            prefix.clear()
            state["response_done"] = True
            if not line.startswith(b"HTTP/1.1 200 "):
                return
            with self.lock:
                if self.witness is not None or not self.armed:
                    return
                self.witness = {"request": "provider_token_exchange", "upstream_status": 200}
            self.reached.set()
            started = time.monotonic()
            if not self.release.wait(timeout=4):
                self.error = "token response gate release deadline exceeded"
                raise OSError(self.error)
            with self.lock:
                self.witness["held_ms"] = round((time.monotonic() - started) * 1000, 3)

    def wait(self, timeout=8):
        if not self.reached.wait(timeout):
            raise AssertionError("real provider token response barrier was not observed")
        if self.error:
            raise AssertionError(self.error)

    def open(self):
        self.release.set()
        with self.lock:
            self.armed = False
        if self.error:
            raise AssertionError(self.error)
