"""Cookie and browser-driver regressions; no provider/browser acceptance claim."""
import copy
import hashlib
import http.cookiejar
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch
import urllib.parse

from clients import BrowserActor, ProtocolActor, Response, clone_cookies
import run_acceptance


class CookieWitnessTest(unittest.TestCase):
    def test_cookie_snapshot_has_independent_records_and_preserves_security(self):
        source = http.cookiejar.CookieJar()
        source.set_cookie(http.cookiejar.Cookie(
            0, "__Host-apikit-session", "fixture", None, False,
            "localhost.local", False, False, "/", True, True,
            None, True, None, None, {"HttpOnly": None, "SameSite": "Lax"}, False,
        ))
        witness = clone_cookies(source)
        cookie = next(iter(witness))
        self.assertTrue(cookie.secure)
        self.assertTrue(cookie.has_nonstandard_attr("HttpOnly"))
        self.assertEqual(cookie.get_nonstandard_attr("SameSite"), "Lax")
        self.assertFalse(cookie.domain_specified)
        self.assertEqual(cookie.path, "/")
        cookie.value = "changed"
        cookie.set_nonstandard_attr("SameSite", "Strict")
        self.assertEqual(next(iter(source)).value, "fixture")
        self.assertEqual(next(iter(source)).get_nonstandard_attr("SameSite"), "Lax")
        source.clear()
        self.assertEqual(len(witness), 1)


class AcceptanceBinaryRolesTest(unittest.TestCase):
    """Exercise executable selection only; synthetic services are not E1 evidence."""

    def run_roles(self, tooling="separate", corrupt=False):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            binaries = {name: root / name for name in ("apikit", "axum", "fixture", "tooling")}
            for name, path in binaries.items():
                if name != "tooling" or tooling != "missing":
                    path.write_bytes(name.encode())
            report = root / "report.json"
            arguments = ["run_acceptance.py", "--allow-write", "--client", "protocol",
                         "--apikit-bin", str(binaries["apikit"]), "--axum-bin", str(binaries["axum"]),
                         "--fixture-bin", str(binaries["fixture"]), "--postgres-bin", "/unused",
                         "--keycloak-archive", "/unused", "--work-dir", str(root), "--report", str(report)]
            if tooling != "default":
                arguments += ["--apikit-tooling-bin", str(binaries["tooling"])]
            observed = []

            def owner_run(label, command, **_options):
                observed.append((label, Path(command[0]).read_bytes()))
                return b"{}"

            def offline(_environment, binary):
                observed.append(("offline", Path(binary).read_bytes()))
                return {"status": "passed"}

            def start(arm, binary, _environment):
                observed.append(("serve:" + arm, Path(binary).read_bytes()))

            def acceptance(_environment, arm, binary, *_args):
                observed.append(("suite:" + arm, Path(binary).read_bytes()))
                return SimpleNamespace(run=lambda: [{"id": "synthetic-role-check", "status": "passed"}])

            environment = SimpleNamespace(
                owner=SimpleNamespace(run=owner_run, stop=Mock(), stops=[], observations=[]),
                setup_tls=Mock(), setup_postgres=Mock(), setup_provider=Mock(), pg_version="synthetic",
                config=lambda arm: ({"schema": "e1_unit_" + arm}, {}), seed=Mock(), start_app=start, close=Mock(),
            )
            original_copy = run_acceptance.shutil.copyfile

            def copy_binary(source, destination):
                result = original_copy(source, destination)
                if corrupt and Path(source) == binaries["tooling"]:
                    Path(destination).write_bytes(b"changed-tooling-copy")
                return result

            with patch("sys.argv", arguments), patch("builtins.print"), \
                    patch.object(run_acceptance, "snapshot_test_inputs", return_value={}), \
                    patch.object(run_acceptance, "Environment", return_value=environment) as setup, \
                    patch.object(run_acceptance, "offline_contracts", side_effect=offline), \
                    patch.object(run_acceptance, "Acceptance", side_effect=acceptance), \
                    patch.object(run_acceptance.shutil, "copyfile", side_effect=copy_binary):
                code = run_acceptance.main()
                return code, json.loads(report.read_text()), observed, setup.called

    def test_tooling_and_serving_binaries_keep_distinct_roles_and_hashes(self):
        for selection, expected_tooling in (("separate", b"tooling"), ("default", b"apikit")):
            with self.subTest(selection=selection):
                code, report, observed, setup = self.run_roles(selection)
                self.assertTrue(setup)
                self.assertEqual(code, 2)
                self.assertEqual(report["status"], "incomplete")
                self.assertFalse(report["browser_verified"])
                self.assertFalse(report["full_e1_acceptance"])
                self.assertIn(("offline", expected_tooling), observed)
                self.assertIn(("real resource doctor", expected_tooling), observed)
                self.assertIn(("serve:apikit", b"apikit"), observed)
                self.assertIn(("suite:apikit", b"apikit"), observed)
                self.assertIn(("serve:axum", b"axum"), observed)
                expected = hashlib.sha256(expected_tooling).hexdigest()
                self.assertEqual(report["binary_sha256"]["apikit_tooling_bin"], expected)
                self.assertEqual(report["canonical_cli"]["binary_sha256"], expected)

    def test_missing_or_changed_tooling_fails_before_service_setup(self):
        for selection, corrupt in (("missing", False), ("separate", True)):
            with self.subTest(selection=selection):
                code, report, observed, setup = self.run_roles(selection, corrupt)
                self.assertEqual(code, 2)
                self.assertEqual(report["status"], "blocked")
                self.assertFalse(setup)
                self.assertEqual(observed, [])
                self.assertFalse(report["full_e1_acceptance"])


class BrowserDriver:
    """Synchronous driver double emitting redirect hops, never page.route.

    The response is a unit-test sentinel. These tests check interception and
    lifecycle ordering, not whether a real identity server rejects an input.
    """
    def __init__(self, *, provider=True, callback=True, status=400):
        self.environment = SimpleNamespace(
            app_origin="https://localhost:4001", provider_origin="https://localhost:4002",
            issuer="https://localhost:4002/realms/fixture", trust=None,
            passwords={"fixture": "fixture-password"},
        )
        self.user = {"name": "fixture", "username": "fixture-user"}
        self.provider_url = self.environment.issuer + "/protocol/openid-connect/auth?" + urllib.parse.urlencode({
            "code_challenge_method": "S256", "code_challenge": "fixture-challenge",
            "state": "fixture-state", "nonce": "fixture-nonce",
            "redirect_uri": self.environment.app_origin + "/auth/callback",
        })
        self.callback_url = self.environment.app_origin + "/auth/callback?code=fixture-code&state=fixture-state"
        self.records, self.handlers, self.fail, self.aborted = [], {}, set(), set()
        self.provider, self.callback, self.status = provider, callback, status
        self.cookie_records = [{
            "name": "__Host-apikit-session", "value": "before-callback",
            "domain": "localhost", "path": "/", "secure": True,
            "httpOnly": True, "sameSite": "Lax",
        }]
        self.session = SimpleNamespace(send=self.send, on=self.on, detach=lambda: self.records.append(("detach",)))
        self.page = SimpleNamespace(
            url="about:blank", goto=self.goto, locator=self.locator,
            expect_response=self.expect_response, set_default_timeout=lambda value: None,
            wait_for_url=self.wait_for_url, evaluate=self.evaluate,
            close=lambda: self.records.append(("close_page",)),
        )
        self.context = SimpleNamespace(
            new_page=lambda: self.page, cookies=self.cookies,
            new_cdp_session=lambda page: self.session, close=lambda: None,
        )
        self.browser = SimpleNamespace(new_context=self.new_context)
        self.actor = BrowserActor(self.environment, self.browser)

    def new_context(self, **options):
        assert options == {"ignore_https_errors": False}
        return self.context

    def on(self, name, callback):
        self.handlers[name] = callback

    def send(self, method, parameters=None):
        self.records.append((method, copy.deepcopy(parameters)))
        if method in self.fail:
            raise RuntimeError("controlled driver command failure")
        if method == "Fetch.failRequest":
            self.aborted.add(parameters["requestId"])
        if method == "Fetch.continueRequest" and parameters["requestId"] == "callback":
            self.cookie_records[0]["value"] = "after-callback"

    def cookies(self):
        self.records.append(("cookies",))
        return copy.deepcopy(self.cookie_records)

    def emit(self, name, url):
        # redirectedRequestId is optional; cross-origin redirect hops must
        # still be processed when Chromium does not include it.
        self.handlers["Fetch.requestPaused"]({
            "requestId": name, "resourceType": "Document",
            "request": {"url": url, "method": "GET"},
        })
        if name in self.aborted:
            raise RuntimeError("controlled navigation aborted")

    def goto(self, url, **options):
        self.records.append(("goto", url, options))
        if "goto" in self.fail:
            raise RuntimeError("controlled navigation failure")
        if self.provider:
            self.emit("provider", self.provider_url)
        self.page.url = self.provider_url

    def locator(self, selector):
        return SimpleNamespace(
            fill=lambda value: self.records.append(("fill", selector, value)),
            click=self.submit,
        )

    def submit(self):
        self.records.append(("submit",))
        if self.callback:
            self.emit("callback", self.callback_url)

    def expect_response(self, predicate):
        response = SimpleNamespace(url=self.callback_url, status=self.status,
                                   headers={"content-type": "application/problem+json"},
                                   body=lambda: b"unit-driver-response")

        class Pending:
            value = response

            def __enter__(self):
                return self

            def __exit__(self, kind, error, traceback):
                if error is None:
                    assert predicate(response), "driver callback response did not match"
                return False

        return Pending()

    def wait_for_url(self, url):
        self.records.append(("wait_for_url", url))
        self.page.url = url

    def evaluate(self, expression, value):
        self.records.append(("evaluate", value))
        return {"status": 200, "headers": {"content-type": "application/json"}, "body": "{}"}

    def continued(self, request_id):
        return [record[1] for record in self.records
                if record[0] == "Fetch.continueRequest" and record[1]["requestId"] == request_id]


class BrowserRedirectTest(unittest.TestCase):
    def assert_cleanup(self, driver):
        self.assertEqual(driver.records[-2:], [("Fetch.disable", None), ("detach",)])

    def test_redirect_hops_are_observed_and_replay_uses_pre_callback_cookie_snapshot(self):
        driver = BrowserDriver(status=303)
        response = driver.actor.login(driver.user)
        self.assertEqual(response.status, 200)
        self.assertEqual(driver.continued("provider"), [{"requestId": "provider"}])
        self.assertEqual(driver.continued("callback"), [{"requestId": "callback"}])
        self.assertEqual(driver.records[0][0], "Fetch.enable")
        patterns = driver.records[0][1]["patterns"]
        self.assertEqual(len(patterns), 2)
        self.assertTrue(all(p["requestStage"] == "Request" and p["resourceType"] == "Document" for p in patterns))
        self.assertEqual([p["urlPattern"] for p in patterns], [
            driver.environment.issuer + "/protocol/openid-connect/auth*",
            driver.environment.app_origin + "/auth/callback*",
        ])
        self.assertEqual([record[1] for record in driver.records if record[0] == "fill"], ["#username", "#password"])
        self.assertIn(("wait_for_url", driver.environment.app_origin + "/me"), driver.records)
        self.assertEqual(driver.cookie_records[0]["value"], "after-callback")
        witness = next(iter(driver.actor.before_callback_cookies))
        self.assertEqual(witness.value, "before-callback")
        self.assertTrue(witness.secure and witness.has_nonstandard_attr("HttpOnly"))
        self.assertFalse(witness.domain_specified)
        with patch.object(ProtocolActor, "fetch", return_value=Response(403, {}, b"")) as fetch:
            response, replay = driver.actor.replay()
            fetch.assert_called_once_with(driver.callback_url)
            self.assertEqual(next(iter(replay.jar)).value, "before-callback")
            replay.close()
        self.assertEqual(witness.value, "before-callback")
        self.assert_cleanup(driver)

    def test_nonce_changes_only_the_real_provider_request_url(self):
        driver = BrowserDriver()
        response = driver.actor.login(driver.user, wrong_nonce=True)
        request = driver.continued("provider")[0]
        self.assertEqual(set(request), {"requestId", "url"})
        query = urllib.parse.parse_qs(urllib.parse.urlsplit(request["url"]).query)
        self.assertEqual(query["nonce"], ["controlled-negative-nonce"])
        self.assertEqual(query["state"], ["fixture-state"])
        self.assertEqual(query["code_challenge_method"], ["S256"])
        self.assertEqual(driver.continued("callback"), [{"requestId": "callback"}])
        self.assertEqual((response.status, response.body), (400, b"unit-driver-response"))
        self.assertFalse(any(record[0] == "Fetch.fulfillRequest" for record in driver.records))
        self.assert_cleanup(driver)

    def test_cookie_snapshot_and_expiry_hook_run_before_callback_state_change_is_sent(self):
        driver = BrowserDriver()

        def before_callback():
            self.assertEqual(next(iter(driver.actor.before_callback_cookies)).value, "before-callback")
            self.assertEqual(driver.continued("callback"), [])
            driver.records.append(("expiry_hook",))

        driver.actor.login(driver.user, wrong_state=True, before_callback=before_callback)
        request = driver.continued("callback")[0]
        self.assertEqual(set(request), {"requestId", "url"})
        query = urllib.parse.parse_qs(urllib.parse.urlsplit(request["url"]).query)
        self.assertEqual(query, {"code": ["fixture-code"], "state": ["controlled-negative-state"]})
        self.assertEqual(driver.actor.callback_url, driver.callback_url)
        self.assertLess(driver.records.index(("expiry_hook",)), driver.records.index(("Fetch.continueRequest", request)))
        self.assert_cleanup(driver)

    def test_missing_either_redirect_event_cannot_report_success(self):
        for options in ({"provider": False}, {"callback": False}):
            with self.subTest(options=options):
                driver = BrowserDriver(status=303, **options)
                driver.actor.callback_url = "stale-witness"
                driver.actor.before_callback_cookies = http.cookiejar.CookieJar()
                with self.assertRaisesRegex(AssertionError, "required login redirect hops"):
                    driver.actor.login(driver.user)
                self.assertIsNone(driver.actor.callback_url)
                self.assertIsNone(driver.actor.before_callback_cookies)
                self.assert_cleanup(driver)

    def test_missing_or_ambiguous_authorization_inputs_abort_before_form_submission(self):
        for name, values in (("nonce", []), ("nonce", [""]), ("state", ["a", "b"]),
                             ("code_challenge", []), ("code_challenge_method", ["plain"]),
                             ("redirect_uri", ["https://unowned.example.invalid/callback"])):
            with self.subTest(name=name, values=values):
                driver = BrowserDriver()
                parts = urllib.parse.urlsplit(driver.provider_url)
                query = urllib.parse.parse_qs(parts.query)
                query[name] = values
                driver.provider_url = urllib.parse.urlunsplit(parts._replace(query=urllib.parse.urlencode(query, doseq=True)))
                with self.assertRaises(AssertionError):
                    driver.actor.login(driver.user)
                self.assertEqual(driver.aborted, {"provider"})
                self.assertEqual(driver.continued("provider"), [])
                self.assertNotIn(("submit",), driver.records)
                self.assert_cleanup(driver)

    def test_callback_hook_failure_aborts_and_preserves_the_actual_failure(self):
        driver = BrowserDriver()

        def failed_hook():
            raise AssertionError("controlled expiry hook failure")

        with self.assertRaisesRegex(AssertionError, "controlled expiry hook failure"):
            driver.actor.login(driver.user, before_callback=failed_hook)
        self.assertEqual(driver.aborted, {"callback"})
        self.assertEqual(driver.continued("callback"), [])
        self.assertEqual(driver.cookie_records[0]["value"], "before-callback")
        self.assert_cleanup(driver)

    def test_abort_failure_closes_the_page_before_disabling_interception(self):
        driver = BrowserDriver()
        driver.fail.add("Fetch.failRequest")

        def failed_hook():
            raise AssertionError("controlled expiry hook failure")

        with self.assertRaisesRegex(RuntimeError, "interception cleanup failed"):
            driver.actor.login(driver.user, before_callback=failed_hook)
        aborts = [record for record in driver.records if record[0] == "Fetch.failRequest"]
        self.assertEqual(len(aborts), 2)
        self.assertEqual(driver.continued("callback"), [])
        self.assertLess(driver.records.index(("close_page",)), driver.records.index(("Fetch.disable", None)))
        self.assert_cleanup(driver)

    def test_setup_and_navigation_failures_still_disable_and_detach(self):
        for command in ("Fetch.enable", "goto", "Fetch.disable"):
            with self.subTest(command=command):
                driver = BrowserDriver()
                driver.fail.add(command)
                with self.assertRaises(RuntimeError):
                    driver.actor.login(driver.user)
                self.assert_cleanup(driver)

    def test_late_event_handler_failure_cannot_be_swallowed_after_callback_response(self):
        driver = BrowserDriver(status=303)

        def evaluate(expression, value):
            driver.handlers["Fetch.requestPaused"]({
                "requestId": "duplicate-callback", "resourceType": "Document",
                "request": {"url": driver.callback_url, "method": "GET"},
            })
            return driver.evaluate(expression, value)

        driver.page.evaluate = evaluate
        with self.assertRaisesRegex(AssertionError, "more than once or before authorization"):
            driver.actor.login(driver.user)
        self.assertEqual(driver.aborted, {"duplicate-callback"})
        self.assert_cleanup(driver)

    def test_missing_cookie_witness_aborts_callback_instead_of_creating_a_replay(self):
        driver = BrowserDriver()
        driver.cookie_records.clear()
        with self.assertRaisesRegex(AssertionError, "cookie witness missing"):
            driver.actor.login(driver.user)
        self.assertEqual(driver.aborted, {"callback"})
        self.assertEqual(driver.continued("callback"), [])
        self.assert_cleanup(driver)

    def test_callback_scope_and_required_inputs_are_checked_before_transmission(self):
        for callback in ("https://localhost:4001/auth/callback-suffix?code=x&state=y",
                         "https://unowned.example.invalid/auth/callback?code=x&state=y",
                         "https://localhost:4001/auth/callback?code=x"):
            with self.subTest(callback=callback):
                driver = BrowserDriver()
                driver.callback_url = callback
                with self.assertRaises(AssertionError):
                    driver.actor.login(driver.user)
                self.assertEqual(driver.aborted, {"callback"})
                self.assertEqual(driver.continued("callback"), [])
                self.assert_cleanup(driver)

    def test_replay_without_observed_witness_fails_with_a_static_diagnostic(self):
        driver = BrowserDriver()
        with self.assertRaisesRegex(AssertionError, "callback replay witness was not captured"):
            driver.actor.replay()


if __name__ == "__main__":
    unittest.main()
