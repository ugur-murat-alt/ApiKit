"""Real owned-process and fail-closed controls for the CLI bench observer."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

import bench_cli


def _read_ready(process):
    if not select.select([process.stdout], [], [], 5)[0]:
        raise AssertionError("owned observation fixture did not become ready")
    line = process.stdout.readline()
    if not line:
        raise AssertionError("owned observation fixture exited before readiness")
    return json.loads(line)


def _stop(process):
    if process.poll() is None:
        process.stdin.write("stop\n")
        process.stdin.flush()
    process.wait(timeout=5)
    if process.returncode != 0:
        raise AssertionError("owned observation fixture failed")


def _await_stop():
    if not select.select([sys.stdin], [], [], 20)[0]:
        raise AssertionError("owned observation fixture exceeded its lifetime")
    if sys.stdin.readline() != "stop\n":
        raise AssertionError("owned observation fixture lost its owner")


def _spawn(role, **options):
    return subprocess.Popen(
        [sys.executable, "-u", str(Path(__file__).resolve()), "--owned-fixture", role],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, **options,
    )


def _fixture(role):
    if role == "grandchild":
        print(json.dumps({"pid": os.getpid()}), flush=True)
        _await_stop()
        return
    if role == "child":
        with _spawn("grandchild") as child:
            details = _read_ready(child)
            print(json.dumps({"pid": os.getpid(), "grandchild": details["pid"]}), flush=True)
            try:
                _await_stop()
            finally:
                _stop(child)
        return
    if role != "parent":
        raise ValueError("unknown owned fixture role")
    ready, release = threading.Event(), threading.Event()
    details, failures = {}, []

    def worker():
        try:
            with _spawn("child") as child:
                details.update(_read_ready(child))
                details["worker_tid"] = threading.get_native_id()
                ready.set()
                try:
                    if not release.wait(timeout=20):
                        raise AssertionError("owned worker exceeded its lifetime")
                finally:
                    _stop(child)
        except BaseException as error:
            failures.append(error)
            ready.set()

    thread = threading.Thread(target=worker)
    thread.start()
    try:
        if not ready.wait(timeout=5):
            raise AssertionError("owned worker did not become ready")
        if failures:
            raise failures[0]
        print(json.dumps({"parent": os.getpid(), "child": details["pid"],
                          "grandchild": details["grandchild"],
                          "worker_tid": details["worker_tid"]}), flush=True)
        _await_stop()
    finally:
        release.set()
        thread.join(timeout=6)
    if thread.is_alive() or failures:
        raise AssertionError("owned worker failed to reap its children")


@contextmanager
def owned_tree():
    # Only this session's process group belongs to the regression fixture.
    process = _spawn("parent", start_new_session=True)
    forced_cleanup = False
    try:
        details = _read_ready(process)
        if details["parent"] != process.pid:
            raise AssertionError("owned parent identity mismatch")
        yield process, details
    finally:
        try:
            _stop(process)
        finally:
            # This also bounds cleanup after a failed readiness/ownership assertion.
            try:
                os.killpg(process.pid, 0)
            except ProcessLookupError:
                pass
            else:
                forced_cleanup = True
                os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=5)
            for stream in (process.stdin, process.stdout, process.stderr):
                stream.close()
        if forced_cleanup:
            raise AssertionError("owned observation fixture required forced cleanup")


@contextmanager
def synthetic_proc(records):
    with tempfile.TemporaryDirectory(prefix="apikit-process-observer-") as directory:
        root = Path(directory)
        (root / "self").mkdir()
        (root / "self" / "stat").write_bytes(b"99 (observer) S 1 0 0\n")
        for pid, record in records.items():
            (root / str(pid)).mkdir()
            (root / str(pid) / "stat").write_bytes(record)
        with mock.patch.object(bench_cli, "Path", return_value=root):
            yield root


class ProcessObservationTests(unittest.TestCase):
    def observe_tree(self, process, details):
        expected = {details["child"], details["grandchild"]}
        end = time.monotonic() + 3
        while time.monotonic() < end:
            observed = bench_cli.descendants(process.pid)
            if expected <= observed:
                return observed
            time.sleep(0.01)
        self.fail("did not observe the real owned child and grandchild")

    def test_real_worker_thread_children_and_grandchild_are_observed_and_reaped(self):
        with owned_tree() as (process, details):
            self.assertNotEqual(details["worker_tid"], process.pid)
            observed = self.observe_tree(process, details)
            self.assertEqual(observed, {details["child"], details["grandchild"]})
            self.assertNotIn(process.pid, observed)
        self.assertFalse([pid for pid in observed if Path(f"/proc/{pid}").exists()])

    def test_deliberately_live_child_fails_the_existing_cleanup_assertion(self):
        with owned_tree() as (process, details):
            observed = self.observe_tree(process, details)
            self.assertGreaterEqual(len(observed), 2)
            self.assertIn(details["child"], observed)
            self.assertIsNone(process.poll())
            with self.assertRaisesRegex(AssertionError, "bench left an owned child running"):
                assert not [pid for pid in observed if Path(f"/proc/{pid}").exists()], "bench left an owned child running"

    def test_stat_graph_handles_spaces_parentheses_and_non_utf8_comm(self):
        with synthetic_proc({10: b"10 (root) S 1 0 0\n",
                             11: b"11 (worker ) with ( spaces \xff) S 10 0 0\n",
                             12: b"12 (leaf) S 11 0 0\n",
                             20: b"20 (unrelated) S 1 0 0\n"}):
            self.assertEqual(bench_cli.descendants(10), {11, 12})

    def test_disappearing_candidate_is_ignored_without_losing_live_sibling(self):
        for error in (FileNotFoundError, ProcessLookupError):
            with self.subTest(error=error.__name__):
                with synthetic_proc({10: b"10 (root) S 1 0 0\n",
                                     11: b"11 (exiting) S 10 0 0\n",
                                     12: b"12 (live) S 10 0 0\n"}) as root:
                    read = Path.read_bytes

                    def read_with_exit(path):
                        if path == root / "11" / "stat":
                            raise error("concurrent owned process exit")
                        return read(path)

                    with mock.patch.object(Path, "read_bytes", read_with_exit):
                        self.assertEqual(bench_cli.descendants(10), {12})

    def test_missing_proc_capability_fails_instead_of_returning_empty(self):
        with synthetic_proc({}) as root:
            (root / "self" / "stat").unlink()
            with self.assertRaisesRegex(RuntimeError, "requires readable proc stat"):
                bench_cli.descendants(10)

    def test_malformed_record_fails_instead_of_returning_empty(self):
        with synthetic_proc({10: b"malformed process record\n"}):
            with self.assertRaisesRegex(RuntimeError, "cannot read process parent"):
                bench_cli.descendants(10)

    def test_permission_error_fails_instead_of_hiding_a_process(self):
        with synthetic_proc({10: b"10 (root) S 1 0 0\n"}) as root:
            read = Path.read_bytes

            def denied(path):
                if path == root / "10" / "stat":
                    raise PermissionError("proc stat access denied")
                return read(path)

            with mock.patch.object(Path, "read_bytes", denied):
                with self.assertRaisesRegex(RuntimeError, "cannot read process parent"):
                    bench_cli.descendants(10)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--owned-fixture":
        _fixture(sys.argv[2])
    else:
        unittest.main()
