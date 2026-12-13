"""Fast owner/timeout regressions for the opt-in fixture; no Cargo or database."""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


if os.name != "posix":
    raise RuntimeError("the PostgreSQL recovery fixture requires POSIX process groups")
if sys.flags.optimize or "PYTHONOPTIMIZE" in os.environ:
    raise RuntimeError("run fixture regression checks with Python assertions enabled")

SCRIPT = Path(__file__).resolve().parents[1] / "run-postgres-recovery-tests.py"
SPEC = importlib.util.spec_from_file_location("postgres_recovery_fixture", SCRIPT)
RUNNER = importlib.util.module_from_spec(SPEC)
with mock.patch.object(sys, "dont_write_bytecode", True):
    SPEC.loader.exec_module(RUNNER)


def executable(path, body):
    path.write_text("#!/usr/bin/env python3\n" + body, encoding="utf-8")
    path.chmod(0o700)
    return path


class RecoveryFixtureTests(unittest.TestCase):
    def test_process_death_gate_requires_each_named_executed_case(self):
        with tempfile.TemporaryDirectory(prefix="apikit-death-gate-control-") as temporary:
            log = Path(temporary) / "outbox.log"
            complete = [f"test {name} ... ok" for name in RUNNER.PROCESS_DEATH_CASES]
            log.write_text("\n".join(complete) + "\n")
            self.assertEqual(RUNNER.require_process_death_cases(log), list(RUNNER.PROCESS_DEATH_CASES))
            for variant in (complete[:-1], complete[:-1] + [complete[-1].replace("... ok", "... ignored")],
                            complete[:-1] + [complete[-1].replace("... ok", "... FAILED")]):
                log.write_text("\n".join(variant) + "\ntest result: ok. 99 passed; 0 failed; 0 ignored;\n")
                with self.assertRaisesRegex(RuntimeError, "required process-death case did not pass"):
                    RUNNER.require_process_death_cases(log)

    def test_timeout_stops_grandchild_after_leader_exits(self):
        with tempfile.TemporaryDirectory(prefix="apikit-group-control-") as temporary:
            directory = Path(temporary)
            owners = directory / "owners.json"
            ready = directory / "child-ready"
            child = (
                "import signal, sys, time; from pathlib import Path; "
                "signal.signal(signal.SIGTERM, signal.SIG_IGN); "
                "Path(sys.argv[1]).write_text('ready'); time.sleep(60)"
            )
            leader = (
                "import json, os, subprocess, sys, time; from pathlib import Path; "
                "child=subprocess.Popen([sys.executable,'-c',sys.argv[1],sys.argv[3]]); "
                "Path(sys.argv[2]).write_text(json.dumps({'leader':os.getpid(),'child':child.pid})); "
                "time.sleep(60)"
            )
            report = {"checks": []}
            try:
                with self.assertRaises(subprocess.TimeoutExpired):
                    RUNNER.run(
                        [sys.executable, "-c", leader, child, str(owners), str(ready)],
                        "timeout.log", dict(os.environ), directory, report, 2,
                    )
                self.assertTrue(ready.exists(), "the TERM-ignoring grandchild must have started")
                identities = json.loads(owners.read_text())
                entry = report["checks"][0]
                self.assertNotIn("cleanup_error", entry, entry.get("cleanup_error"))
                self.assertIn("TimeoutExpired", entry["error"])
                self.assertEqual(entry["exit_code"], -signal.SIGTERM)
                # A reaped leader alone is insufficient: the original group and
                # grandchild must also be absent after bounded KILL escalation.
                with self.assertRaises(ProcessLookupError):
                    os.killpg(identities["leader"], 0)
                with self.assertRaises(ProcessLookupError):
                    os.kill(identities["child"], 0)
            finally:
                # Keep a failing regression from leaving this test's own child
                # behind. Never signal the test runner's inherited group.
                if owners.exists():
                    identities = json.loads(owners.read_text())
                    try:
                        if os.getpgid(identities["child"]) == identities["leader"]:
                            os.killpg(identities["leader"], signal.SIGKILL)
                        else:
                            os.kill(identities["child"], signal.SIGKILL)
                    except ProcessLookupError:
                        pass

    def test_force_cleanup_does_not_erase_failed_graceful_stop(self):
        with tempfile.TemporaryDirectory(prefix="apikit-stop-control-") as temporary:
            directory = Path(temporary)
            fixture = directory / "fixture"
            (fixture / "data").mkdir(parents=True)
            (fixture / "data/postmaster.pid").write_text("synthetic fixture only\n")
            output = directory / "logs"
            output.mkdir()
            control = executable(directory / "synthetic-pg-ctl", (
                "import pathlib, sys\n"
                "mode=sys.argv[sys.argv.index('-m')+1]\n"
                "if mode=='fast': raise SystemExit(7)\n"
                "(pathlib.Path(sys.argv[sys.argv.index('-D')+1])/'postmaster.pid').unlink()\n"
            ))
            report = {"checks": [], "cluster_stopped": False, "temporary_data_removed": False}
            failure = RUNNER.cleanup_database(fixture, control, dict(os.environ), output, report, None)
            self.assertIn("graceful database shutdown failed", failure)
            self.assertEqual([item["exit_code"] for item in report["checks"]], [7, 0])
            self.assertTrue(report["cluster_stopped"])
            self.assertTrue(report["temporary_data_removed"])
            self.assertFalse(fixture.exists())

    def test_test_cleanup_exception_still_tears_down_database(self):
        with tempfile.TemporaryDirectory(prefix="apikit-cleanup-control-") as temporary:
            directory = Path(temporary)
            tools = directory / "tools"
            tools.mkdir()
            for name in ("initdb", "pg_ctl", "psql", "postgres", "cargo"):
                executable(tools / name, "raise SystemExit('must not execute native tools')\n")
            test = executable(directory / "failing-test", "raise SystemExit(17)\n")
            output = directory / "report"
            calls = []

            def fake_run(command, name, environment, output, report, timeout):
                calls.append(name)
                text = ""
                if name in {"build-tests.log", "build-example.log"}:
                    names = ("outbox_postgres", "sql_fixtures") if name == "build-tests.log" else ("transactional_outbox",)
                    text = "\n".join(json.dumps({
                        "reason": "compiler-artifact", "target": {"name": target},
                        "executable": str(test),
                    }) for target in names)
                elif name == "postgres-version.log":
                    text = "synthetic tools for cleanup control"
                elif name == "initdb.log":
                    Path(command[command.index("-D") + 1]).mkdir()
                elif name == "start.log":
                    (Path(command[command.index("-D") + 1]) / "postmaster.pid").write_text("123\n")
                elif name == "observation-01.log":
                    text = "on|on|on|synthetic-before"
                elif name == "final-stop.log":
                    (Path(command[command.index("-D") + 1]) / "postmaster.pid").unlink()
                else:
                    self.fail(f"unexpected command in negative control: {name}")
                (output / name).write_text(text)
                report["checks"].append({"log": name, "exit_code": 0})

            arguments = [str(SCRIPT), "--allow-write", "--pg-bin", str(tools),
                         "--cargo", str(tools / "cargo"), "--output", str(output)]
            with (mock.patch.object(RUNNER, "run", side_effect=fake_run),
                  mock.patch.object(RUNNER, "stop_owned_group", side_effect=RuntimeError("controlled cleanup failure")),
                  mock.patch.object(sys, "argv", arguments),
                  mock.patch.object(signal, "signal", return_value=None),
                  contextlib.redirect_stdout(io.StringIO())):
                code = RUNNER.main()
            report = json.loads((output / "report.json").read_text())
            self.assertEqual(code, 1)
            self.assertFalse(report["ok"])
            self.assertIn("controlled cleanup failure", report["error"])
            self.assertIn("final-stop.log", calls)
            self.assertTrue(report["cluster_stopped"])
            self.assertTrue(report["temporary_data_removed"])
            self.assertEqual(next(item for item in report["checks"] if item.get("log") == "outbox.log")["exit_code"], 17)

    def test_optimized_python_cannot_disable_cli_assertions(self):
        with tempfile.TemporaryDirectory(prefix="apikit-python-control-") as temporary:
            for name, flags, extra in [("-O", ["-O"], {}), ("environment", [], {"PYTHONOPTIMIZE": "1"})]:
                with self.subTest(mode=name):
                    output = Path(temporary) / name
                    environment = dict(os.environ, **extra)
                    result = subprocess.run(
                        [sys.executable, *flags, str(SCRIPT), "--allow-write", "--pg-bin", str(Path(temporary) / "unused"),
                         "--output", str(output)],
                        env=environment, capture_output=True, text=True, timeout=5,
                    )
                    self.assertEqual(result.returncode, 2)
                    self.assertIn("Python assertions must be enabled", result.stderr)
                    self.assertFalse(output.exists())
            child = subprocess.run(
                [sys.executable, "-E", "-c", "import sys; print(sys.flags.optimize)"],
                env=dict(os.environ, PYTHONOPTIMIZE="1"), capture_output=True, text=True, timeout=5,
            )
            self.assertEqual(child.returncode, 0)
            self.assertEqual(child.stdout.strip(), "0")


if __name__ == "__main__":
    unittest.main()
