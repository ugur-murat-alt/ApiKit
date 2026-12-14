#!/usr/bin/env python3
"""Reject the observed installed-MSRV/active-stable CI mismatch."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location("rust_toolchain", Path(__file__).with_name("check-rust-toolchain.py"))
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)


def version(name, release):
    return f"{name} {release} (fixture metadata)\nrelease: {release}\n"


class ActualCompiler(unittest.TestCase):
    def check(self, expected="1.95.0", selected="1.95.0", active="1.95.0-x86_64-unknown-linux-gnu",
              rust="1.95.0", cargo="1.95.0"):
        return gate.verify(expected, selected, active, version("rustc", rust), version("cargo", cargo))

    def test_explicit_linux_windows_and_stable_selection(self):
        self.assertEqual(self.check()["status"], "passed")
        self.assertEqual(self.check(active="1.95.0-x86_64-pc-windows-msvc")["status"], "passed")
        self.assertEqual(self.check(expected="stable", selected="stable", active="stable-x86_64-unknown-linux-gnu",
                                    rust="1.100.1", cargo="1.100.1")["status"], "passed")

    def test_installed_msrv_does_not_certify_commands_overridden_by_repository(self):
        with self.assertRaises(ValueError):
            self.check(selected=None, active="stable-x86_64-unknown-linux-gnu (directory override)",
                       rust="1.100.1", cargo="1.100.1")
        with self.assertRaises(ValueError):
            self.check(active="stable-x86_64-unknown-linux-gnu")

    def test_wrong_compiler_or_cargo_and_missing_selection_fail(self):
        for changes in ({"rust": "1.100.1"}, {"cargo": "1.100.1"}, {"selected": None},
                        {"expected": "1.95"}, {"active": ""}, {"active": "1.95.01-x86_64-unknown-linux-gnu"}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.check(**changes)

    def test_missing_or_contradictory_version_receipts_fail(self):
        for rust in ("", "rustc 1.95.0\n", "rustc 1.100.1 (fixture)\nrelease: 1.95.0\n"):
            with self.subTest(rust=rust), self.assertRaises(ValueError):
                gate.verify("1.95.0", "1.95.0", "1.95.0-x86_64-unknown-linux-gnu", rust, version("cargo", "1.95.0"))


if __name__ == "__main__":
    unittest.main()
