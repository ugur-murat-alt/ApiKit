"""Identity measurement boundary/provenance checks; no provider or Cargo run."""
import asyncio
import copy
import hashlib
import json
from pathlib import Path
import pickle
import ssl
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

import build
import identity_build
import identity_profile
import product_targets
import run


class IdentityProfileTests(unittest.TestCase):
    def test_build_deadline_or_cancellation_always_uses_owned_group_cleanup(self):
        for failure in (subprocess.TimeoutExpired(["cargo", "build"], 60), KeyboardInterrupt()):
            with self.subTest(failure=type(failure).__name__):
                process = mock.Mock()
                process.wait.side_effect = failure
                with mock.patch.object(identity_build.subprocess, "Popen", return_value=process) as start, \
                        mock.patch.object(identity_build, "stop_process") as stop:
                    with self.assertRaises(type(failure)):
                        identity_build.bounded_build(["cargo", "build"], Path("/owned"), {}, None, None, 60)
                    self.assertTrue(start.call_args.kwargs["start_new_session"])
                    process.wait.assert_called_once_with(timeout=60)
                    stop.assert_called_once_with(process)

    def test_owned_request_hides_cookie_and_csrf_from_repr_but_survives_worker_spawn(self):
        value = run.OwnedTlsRequest(b"GET /me\r\nCookie: private-cookie\r\n\r\n", b'{"id":"fixture"}',
                                   "/fixture/ca.pem", ((b"x-csrf-token", b"private-csrf"),))
        self.assertNotIn("private-cookie", repr(value))
        self.assertNotIn("private-csrf", repr(value))
        child_copy = pickle.loads(pickle.dumps(value))
        self.assertEqual(child_copy.payload, value.payload)
        self.assertEqual(child_copy.expected_headers, value.expected_headers)

    def test_tls_context_requires_the_selected_ca_and_hostname_validation(self):
        value = run.OwnedTlsRequest(b"", b"", ssl.get_default_verify_paths().cafile)
        context = value.tls_context()
        self.assertEqual(context.verify_mode, ssl.CERT_REQUIRED)
        self.assertTrue(context.check_hostname)
        with self.assertRaises((FileNotFoundError, TypeError)):
            run.OwnedTlsRequest(b"", b"", "/missing-identity-fixture-ca.pem").tls_context()

    def test_no_store_and_csrf_are_checked_in_addition_to_success_body(self):
        value = run.OwnedTlsRequest(b"", b"expected", "/unused", ((b"x-csrf-token", b"correct"),),
                                   ((b"cache-control", b"no-store"),))
        headers = {b"x-csrf-token": b"correct", b"cache-control": b"private, no-store"}
        self.assertTrue(value.accepts(200, b"expected", headers))
        for changed in ({**headers, b"x-csrf-token": b"wrong"},
                        {**headers, b"cache-control": b"public"},
                        {**headers, b"cache-control": b"not-no-store"}):
            self.assertFalse(value.accepts(200, b"expected", changed))
        self.assertFalse(value.accepts(401, b"expected", headers))
        self.assertFalse(value.accepts(200, b"another profile", headers))

    def test_response_parser_preserves_existing_shape_and_can_supply_headers(self):
        async def read(include):
            reader = asyncio.StreamReader()
            reader.feed_data(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nCache-Control: no-store\r\n\r\n{}")
            reader.feed_eof()
            return await run.read_response(reader, include_headers=include)
        self.assertEqual(asyncio.run(read(False)), (200, b"{}"))
        self.assertEqual(asyncio.run(read(True))[2][b"cache-control"], b"no-store")

    def test_identity_fixture_target_keeps_the_actual_package_and_source_identity(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            workspace, target, intermediate = root / "identity", root / "target", root / "build"
            executable = target / "release/identity-fixture"
            executable.parent.mkdir(parents=True)
            executable.write_bytes(b"unit fixture artifact")
            source = workspace / "apikit-app/src/bin/identity-fixture.rs"
            package = {"id": "actual-identity-package", "name": "identity-apikit",
                       "manifest_path": str(workspace / "apikit-app/Cargo.toml")}
            artifact = {"reason": "compiler-artifact", "package_id": package["id"],
                        "manifest_path": package["manifest_path"], "features": [],
                        "target": {"name": "identity-fixture", "kind": ["bin"], "src_path": str(source)},
                        "profile": {"opt_level": "3", "debuginfo": 1, "test": False, "debug_assertions": False},
                        "executable": str(executable), "filenames": [str(executable)]}
            path = root / "cargo.jsonl"
            def choose():
                path.write_text(json.dumps(artifact) + "\n" + json.dumps({"reason": "build-finished", "success": True}) + "\n")
                return build.select_artifact(path, workspace, "apikit-app", package, [], target, intermediate,
                                             target_name="identity-fixture", source_path=source)
            self.assertEqual(choose()[0], executable)
            artifact["target"]["src_path"] = str(workspace / "apikit-app/src/main.rs")
            with self.assertRaisesRegex(RuntimeError, "source"):
                choose()

    def test_debug_or_target_compiler_overrides_are_rejected_for_identity_release(self):
        for values in ({"CARGO_PROFILE_RELEASE_DEBUG": "0"}, {"RUSTFLAGS": "-C target-cpu=native"},
                       {"CARGO_BUILD_TARGET": "another-target"}, {"CARGO_PROFILE_RELEASE_LTO": "true"},
                       {"CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS": "-C target-cpu=native"},
                       {"CARGO_PROFILE_RELEASE_CODEGEN_UNITS": "1"}):
            with self.subTest(values=values), self.assertRaises(ValueError):
                identity_build.fixed_environment(values)
        self.assertEqual(identity_build.fixed_environment({})["CARGO_PROFILE_RELEASE_DEBUG"], "1")

    def test_runtime_rejects_source_drift_and_replaced_preserved_executables(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            inputs = {"frozen": "source digest"}
            record = {"build_complete": True, "measurement_contract": identity_build.CONTRACT,
                      "inputs_before": inputs, "inputs_after": inputs, "artifacts": {}}
            for arm in ("apikit", "axum", "fixture"):
                target = "identity-" + arm
                binary = root / target
                binary.write_bytes(target.encode())
                record["artifacts"][arm] = {"path": target, "target": target,
                    "package": "identity-axum" if arm == "axum" else "identity-apikit",
                    "sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
            manifest = root / "build.json"
            manifest.write_text(json.dumps(record))
            with mock.patch.object(identity_build, "source_inputs", return_value=inputs):
                self.assertEqual(len(identity_profile.validate_build(manifest, root)[1]), 3)
                (root / "identity-axum").write_bytes(b"concurrent build replacement")
                with self.assertRaisesRegex(ValueError, "checksum"):
                    identity_profile.validate_build(manifest, root)
            with mock.patch.object(identity_build, "source_inputs", return_value={"changed": True}):
                with self.assertRaisesRegex(ValueError, "bytes differ"):
                    identity_profile.validate_build(manifest, root)

    def test_existing_runtime_attempt_is_preserved_before_any_services_start(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            original = root / "report.json"
            original.write_text('{"measurement_complete":false}\n')
            arguments = ["identity_profile.py", "--allow-write", "--build", "/missing", "--out", str(root),
                         "--postgres-bin", "/missing", "--keycloak-archive", "/missing"]
            with mock.patch("sys.argv", arguments), mock.patch.object(identity_profile, "Environment") as environment:
                with self.assertRaises(FileExistsError):
                    identity_profile.main()
                environment.assert_not_called()
            self.assertEqual(original.read_text(), '{"measurement_complete":false}\n')

    def test_failed_or_unmatched_trials_never_receive_target_acceptance(self):
        report = {"measurement_complete": True, "parameters": {"trials": 6}, "runs": []}
        for trial in range(6):
            for arm in ("axum", "apikit"):
                report["runs"].append({"trial": trial, "variant": arm, "failures": 0,
                    "parity": {"profile_value_sha256": "same exact profile"},
                    **{key: 100 for key in identity_profile.METRICS.values()}})
        valid = identity_profile.evaluate(report)
        for metric in valid["product_targets"]["metrics"]:
            if metric["metric"] != "allocation_count_per_request_increase_percent":
                self.assertEqual(metric["primary"]["status"], "met")
                self.assertEqual(tuple(metric[level]["threshold_percent"] for level in ("primary", "advanced")),
                                 product_targets.RUNTIME_TARGETS[metric["metric"]])
        for mutation in (lambda value: value.update(measurement_complete=False),
                         lambda value: value["runs"][0].update(failures=1),
                         lambda value: value["runs"][0]["parity"].update(profile_value_sha256="different")):
            changed = copy.deepcopy(report)
            mutation(changed)
            for metric in identity_profile.evaluate(changed)["product_targets"]["metrics"]:
                self.assertEqual(metric["primary"]["status"], "unverified")

    def test_zero_quantized_cpu_is_retained_without_fabricating_positive_work(self):
        report = {"measurement_complete": True, "parameters": {"trials": 6}, "runs": []}
        for trial in range(6):
            for arm in ("axum", "apikit"):
                report["runs"].append({"trial": trial, "variant": arm, "failures": 0,
                    "parity": {"profile_value_sha256": "same"},
                    **{key: 100 for key in identity_profile.METRICS.values()}, "server_cpu_us_per_request": 0})
        result = identity_profile.evaluate(report)
        self.assertIsNone(result["paired_effects"]["cpu_per_request_increase_percent"])
        metric = next(value for value in result["product_targets"]["metrics"]
                      if value["metric"] == "cpu_per_request_increase_percent")
        self.assertEqual(metric["primary"]["status"], "unverified")
        self.assertEqual(metric["data"]["reference"][0]["value"], 0)


if __name__ == "__main__":
    unittest.main()
