"""Failure controls for optional dependency isolation (no Cargo or network I/O)."""

from contextlib import redirect_stdout
import importlib.util
import io
from pathlib import Path
import unittest
from unittest.mock import patch


SOURCE = Path(__file__).resolve().parents[1] / "check-grpc-feature-isolation.py"
SPEC = importlib.util.spec_from_file_location("feature_isolation", SOURCE)
RUNNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RUNNER)
CLIENT = {"huskarl", "huskarl-crypto-native", "reqwest", "rustls"}


class FeatureIsolationControls(unittest.TestCase):
    def check(self, packages, features="", required=(), **allowed):
        with patch.object(RUNNER, "active_packages", return_value=packages):
            with redirect_stdout(io.StringIO()):
                return RUNNER.require_graph("apikit", features, required, **allowed)

    def client_graph(self):
        return {"huskarl": {"v0.11.11"}, "huskarl-crypto-native": {"v0.11.4"},
                "reqwest": {"v0.13.5"}, "rustls": {"v0.23.0"}}

    def test_default_and_unrelated_features_reject_oidc_dependencies(self):
        for feature in ("", "plugins", "grpc"):
            for package, version in (("huskarl", "v0.11.11"),
                                     ("huskarl-crypto-native", "v0.11.4"),
                                     ("reqwest", "v0.13.5")):
                with self.subTest(feature=feature, package=package):
                    with self.assertRaises(SystemExit):
                        self.check({package: {version}}, feature, grpc=feature == "grpc")

    def test_s3_does_not_authorize_oidc_dependencies(self):
        with self.assertRaises(SystemExit):
            self.check(self.client_graph(), "object-storage-s3", object_storage_s3=True)

    def test_explicit_client_and_composed_native_transports_are_accepted(self):
        self.check(self.client_graph(), "auth-oidc-client", CLIENT, oidc_client=True)
        composed = self.client_graph()
        composed["reqwest"].add("v0.12.0")
        composed["opendal-service-s3"] = {"v0.57.0"}
        self.check(composed, "auth-oidc-client,auth-oidc,object-storage-s3",
                   CLIENT | {"opendal-service-s3"}, oidc_client=True, object_storage_s3=True)

    def test_client_requires_native_verifier_and_its_transport_version(self):
        for missing in CLIENT:
            packages = self.client_graph()
            del packages[missing]
            with self.subTest(missing=missing), self.assertRaises(SystemExit):
                self.check(packages, "auth-oidc-client", CLIENT, oidc_client=True)
        packages = self.client_graph()
        packages["reqwest"] = {"v0.12.0"}
        with self.assertRaises(SystemExit):
            self.check(packages, "auth-oidc-client", CLIENT, oidc_client=True)

    def test_client_does_not_authorize_unrelated_adapters(self):
        for unrelated in ("opendal-service-s3", "sqlx-postgres", "tonic", "standardwebhooks"):
            packages = self.client_graph()
            packages[unrelated] = {"v1.0.0"}
            with self.subTest(package=unrelated), self.assertRaises(SystemExit):
                self.check(packages, "auth-oidc-client", CLIENT, oidc_client=True)


if __name__ == "__main__":
    unittest.main()
