"""The same observable identity acceptance is applied to both real applications."""
from __future__ import annotations

import concurrent.futures
import json
import time
import os
import traceback
from pathlib import Path

from clients import BrowserActor, ProtocolActor, clone_cookies
from fixture_support import ProcessFailure, USERS, sql_literal, private_json


class Acceptance:
    def __init__(self, environment, arm, binary, app_env, schema, browser=None):
        self.environment = environment
        self.arm = arm
        self.binary = binary
        self.app_env = app_env
        self.schema = schema
        self.browser = browser
        self.actors = []
        self.results = []
        self.expired_session_id = None
        self.expired_browser_id = None
        self.users = {user["name"]: user for user in USERS}

    def actor(self, name=None):
        actor = BrowserActor(self.environment, self.browser) if self.browser else ProtocolActor(self.environment)
        self.actors.append(actor)
        if name:
            response = actor.login(self.users[name])
            assert response.status == 200, "real provider login failed"
        return actor

    def sql(self, statement):
        lines = self.environment.sql(f"SET search_path TO {self.schema}; " + statement).splitlines()
        if lines and lines[0] == "SET":
            lines.pop(0)
        return "\n".join(lines)

    def scalar(self, statement):
        rows = self.sql(statement).splitlines()
        return rows[-1] if rows else ""

    def current_session(self, actor):
        response = actor.request("GET", "/me/sessions")
        assert response.status == 200
        value = response.json()
        assert isinstance(value, list) and 0 < len(value) <= 100, "session list is not bounded"
        assert all(set(item) <= {"id", "created_at", "expires_at", "current"} for item in value), "session list leaked private fields"
        current = [item for item in value if item["current"]]
        assert len(current) == 1, "session list lost current-session identity"
        return current[0]["id"]

    def records(self):
        return int(self.scalar("SELECT count(*) FROM apikit_outbox_records_v1 WHERE namespace='identity-profile'"))

    def case(self, name, function):
        started = time.monotonic()
        self.environment.owner.sample(self.arm, "before:" + name)
        result = {"id": name, "status": "failed"}
        try:
            observation = function()
            result["status"] = "passed"
            if observation is not None:
                result["observation"] = observation
        except Exception as error:
            # Exception details from browsers can contain authorization codes
            # or login URLs. Only static assertion messages are reportable.
            result["error_type"] = type(error).__name__
            result["failure_frames"] = [
                {"file": Path(frame.filename).name, "line": frame.lineno, "function": frame.name}
                for frame in traceback.extract_tb(error.__traceback__)[-6:]
            ]
            if isinstance(error, ProcessFailure):
                result["process_failure"] = {"operation": error.operation, "exit": error.returncode}
            if isinstance(error, AssertionError):
                result["assertion"] = str(error)[:240]
        finally:
            cleanup = []
            for actor in reversed(self.actors):
                try:
                    actor.close()
                except Exception:
                    cleanup.append("client_cleanup_failed")
            self.actors.clear()
            if cleanup:
                result["status"] = "failed"
                result["cleanup"] = cleanup
            result["elapsed_ms"] = round((time.monotonic() - started) * 1000, 3)
            self.environment.owner.sample(self.arm, "after:" + name)
            self.results.append(result)
            print(json.dumps({"arm": self.arm, "case": name, "status": result["status"]}), flush=True)

    def anonymous(self):
        actor = self.actor()
        for path in ("/me", "/me/preferences", "/me/sessions", "/me/permissions", "/users"):
            assert actor.request("GET", path).status == 401, "missing credentials did not return 401"
        assert actor.request("PATCH", "/me", {"display_name": "Denied"}).status == 401
        assert actor.request("GET", "/me", headers={"Cookie": "__Host-apikit-session=invalid"}).status == 401

    def fixed_redirect(self):
        actor = ProtocolActor(self.environment)
        self.actors.append(actor)
        response = actor.request("GET", "/auth/login?redirect_uri=https%3A%2F%2Funtrusted.example.invalid&return_to=https%3A%2F%2Funtrusted.example.invalid")
        assert response.status in (400, 422), "unknown login inputs were not rejected"
        assert "location" not in response.headers, "rejected login inputs produced a redirect"
        response = actor.request("GET", "/auth/login")
        assert response.status in (302, 303)
        from urllib.parse import parse_qs, urlsplit
        parsed = urlsplit(response.headers["location"])
        assert parsed.scheme + "://" + parsed.netloc == self.environment.provider_origin
        assert parse_qs(parsed.query)["redirect_uri"] == [self.environment.app_origin + "/auth/callback"], "caller replaced the exact provider callback"

    def bad_callback(self, variant):
        actor = self.actor()
        count = self.scalar("SELECT count(*) FROM identity_sessions")
        options = {}
        if variant == "wrong_state":
            options["wrong_state"] = True
        elif variant == "wrong_nonce":
            options["wrong_nonce"] = True
        else:
            options["before_callback"] = lambda: self.sql("UPDATE identity_login_challenges SET expires_at=0")
        response = actor.login(self.users["a_admin"], **options)
        assert response.status in (400, 401, 403), "invalid callback was not rejected"
        assert actor.request("GET", "/me").status == 401, "failed callback established authentication"
        assert self.scalar("SELECT count(*) FROM identity_sessions") == count, "failed callback persisted an authenticated session"

    def login_cookie_replay(self):
        actor = self.actor("a_admin")
        profile = actor.request("GET", "/me")
        assert profile.json()["id"] == self.users["a_admin"]["user_id"]
        assert profile.json()["tenant_id"] == "tenant-a"
        cookie = [item for item in actor.cookies() if item["name"] == "__Host-apikit-session"]
        assert len(cookie) == 1, "host session cookie missing"
        cookie = cookie[0]
        assert cookie["secure"] and cookie["httpOnly"] and cookie["hostOnly"]
        assert cookie["path"] == "/" and str(cookie["sameSite"]).lower() == "lax"
        if self.browser:
            assert "__Host-apikit-session" not in actor.page.evaluate("document.cookie"), "HttpOnly session is JavaScript-readable"
        assert self.current_session(actor) != cookie["value"], "public session ID disclosed the credential"
        count = self.scalar("SELECT count(*) FROM identity_sessions")
        response, replay = actor.replay()
        self.actors.append(replay)
        assert response.status in (400, 401, 403), "consumed callback replay succeeded"
        assert replay.request("GET", "/me").status == 401
        assert self.scalar("SELECT count(*) FROM identity_sessions") == count

    def csrf(self, actor):
        response = actor.request("GET", "/me")
        assert response.status == 200
        assert "no-store" in response.headers.get("cache-control", ""), "private profile was cacheable"
        token = response.headers.get("x-csrf-token")
        assert token and len(token) >= 16, "CSRF token missing from current-session response"
        return token

    def csrf_denials(self):
        actor = self.actor("a_admin")
        original = actor.request("GET", "/me").json()
        good = self.csrf(actor)
        for csrf, origin in ((None, True), ("invalid-token", True), (good, False),
                             (good, "https://untrusted.example.invalid")):
            response = actor.request("PATCH", "/me", {"display_name": "Must Not Persist"}, csrf, origin)
            assert response.status == 403, "unsafe cookie request bypassed CSRF or exact Origin"
        assert actor.request("GET", "/me").json() == original

    def permissions(self):
        admin, reader, foreign = self.actor("a_admin"), self.actor("a_reader"), self.actor("b_admin")
        directory = admin.request("GET", "/users?limit=1&offset=0")
        assert directory.status == 200
        assert "no-store" in directory.headers.get("cache-control", "")
        assert len(directory.json()["items"]) == 1 and directory.json()["next_offset"] == 1
        assert admin.request("GET", "/users?limit=0&offset=0").status in (400, 422)
        assert reader.request("GET", "/users").status == 403
        foreign_page = foreign.request("GET", "/users").json()
        assert {item["id"] for item in foreign_page["items"]} == {self.users["b_admin"]["user_id"]}
        same = admin.request("GET", "/users/" + self.users["a_reader"]["user_id"])
        assert same.status == 200 and same.json()["id"] == self.users["a_reader"]["user_id"]
        denied = admin.request("GET", "/users/" + self.users["b_admin"]["user_id"])
        absent = admin.request("GET", "/users/ffffffff-ffff-4fff-8fff-ffffffffffff")
        assert denied.status == absent.status == 404
        for key in ("type", "title", "status", "detail"):
            assert denied.json().get(key) == absent.json().get(key), "foreign and absent object responses differ"
        assert admin.request("GET", "/me", headers={"X-Tenant-ID": "tenant-b"}).json()["tenant_id"] == "tenant-a"
        grants = admin.request("GET", "/me/permissions")
        assert grants.status == 200 and "directory:read" in json.dumps(grants.json())
        assert "directory:read" not in json.dumps(reader.request("GET", "/me/permissions").json())

    def authoritative_revocation(self):
        actor = self.actor("a_admin")
        user = sql_literal(self.users["a_admin"]["user_id"])
        try:
            self.sql(f"UPDATE identity_memberships SET permissions='{{}}' WHERE user_id={user}")
            assert actor.request("GET", "/users").status == 403, "route grants were cached after authoritative revocation"
            assert actor.request("GET", "/me").status == 200
            self.sql(f"UPDATE identity_memberships SET active=false WHERE user_id={user}")
            assert actor.request("GET", "/me").status in (401, 403), "inactive membership remained authenticated"
        finally:
            self.sql(f"UPDATE identity_memberships SET active=true,permissions=ARRAY['directory:read'] WHERE user_id={user}")

    def profile_outbox(self):
        actor = self.actor("a_admin")
        csrf = self.csrf(actor)
        before = self.records()
        response = actor.request("PATCH", "/me", {"display_name": "Persisted Profile"}, csrf)
        assert response.status == 200 and response.json()["display_name"] == "Persisted Profile"
        assert self.records() == before + 1, "profile commit did not stage exactly one logical outbox record"
        assert actor.request("PATCH", "/me", {"display_name": ""}, csrf).status in (400, 422)
        assert actor.request("PATCH", "/me", {"display_name": "Invalid", "tenant_id": "tenant-b"}, csrf).status in (400, 422)
        self.sql("""CREATE FUNCTION e1_reject_outbox() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN RAISE EXCEPTION 'controlled isolated rollback'; END $$;
            CREATE TRIGGER e1_reject_outbox BEFORE INSERT ON apikit_outbox_records_v1
            FOR EACH ROW EXECUTE FUNCTION e1_reject_outbox();""")
        try:
            response = actor.request("PATCH", "/me", {"display_name": "Must Roll Back"}, csrf)
            assert response.status in (500, 503), "forced SQL rollback was presented as success"
            assert actor.request("GET", "/me").json()["display_name"] == "Persisted Profile"
            assert self.records() == before + 1, "rolled back mutation left an outbox row"
        finally:
            self.sql("DROP TRIGGER e1_reject_outbox ON apikit_outbox_records_v1; DROP FUNCTION e1_reject_outbox()")

    def preferences_restart(self):
        actor = self.actor("a_reader")
        csrf = self.csrf(actor)
        initial = actor.request("GET", "/me/preferences")
        assert initial.status == 200 and set(initial.json()) == {"theme", "locale", "email_notifications"}
        assert "no-store" in initial.headers.get("cache-control", "")
        value = {"theme": "dark", "locale": "tr", "email_notifications": False}
        saved = actor.request("PUT", "/me/preferences", value, csrf)
        assert saved.status == 200 and saved.json() == value
        assert actor.request("PUT", "/me/preferences", dict(value, locale="unbounded"), csrf).status in (400, 422)
        self.environment.owner.stop(self.arm)
        self.environment.start_app(self.arm, self.binary, self.app_env)
        assert actor.request("GET", "/me/preferences").json() == value, "session or preference disappeared across restart"

    def session_revocation(self):
        first, second, foreign = self.actor("a_admin"), self.actor("a_admin"), self.actor("b_admin")
        current = self.current_session(first)
        other = self.current_session(second)
        forbidden = self.current_session(foreign)
        csrf = self.csrf(first)
        assert first.request("DELETE", "/me/sessions/" + forbidden, csrf=csrf).status == 404
        assert first.request("DELETE", "/me/sessions/ffffffff-ffff-4fff-8fff-ffffffffffff", csrf=csrf).status == 404
        assert first.request("DELETE", "/me/sessions/" + other, csrf=csrf).status == 204
        assert second.request("GET", "/me").status == 401
        assert first.request("DELETE", "/me/sessions/" + current, csrf=csrf).status == 204
        assert first.request("GET", "/me").status == 401
        assert foreign.request("GET", "/me").status == 200

    def all_sessions_logout(self):
        first, second = self.actor("a_reader"), self.actor("a_reader")
        assert first.request("DELETE", "/me/sessions", csrf=self.csrf(first)).status == 204
        assert first.request("GET", "/me").status == second.request("GET", "/me").status == 401
        actor = self.actor("a_reader")
        assert actor.request("POST", "/auth/logout", csrf=self.csrf(actor)).status == 204
        assert actor.request("GET", "/me").status == 401
        assert not [cookie for cookie in actor.cookies() if cookie["name"] == "__Host-apikit-session" and cookie["value"]], "logout did not clear cookie"

    def expired_session(self):
        actor = self.actor("a_reader")
        self.expired_session_id = self.current_session(actor)
        session = sql_literal(self.expired_session_id)
        self.expired_browser_id = self.scalar(f"SELECT browser_id FROM identity_sessions WHERE id={session}")
        self.sql(f"UPDATE identity_sessions SET created_at=0,expires_at=1 WHERE id={session}")
        assert actor.request("GET", "/me").status == 401
        self.sql(f"UPDATE identity_browser_sessions SET expiry_date=to_timestamp(0) WHERE id={sql_literal(self.expired_browser_id)}")

    @staticmethod
    def native_copy(actor):
        if isinstance(actor, BrowserActor):
            return actor._protocol_copy()
        other = ProtocolActor(actor.environment)
        other.jar = clone_cookies(actor.jar)
        other._rebuild()
        return other

    def refresh_concurrency(self):
        actor = self.actor("a_admin")
        csrf, session = self.csrf(actor), sql_literal(self.current_session(actor))
        generation = int(self.scalar(f"SELECT generation FROM identity_sessions WHERE id={session}"))
        workers = [self.native_copy(actor), self.native_copy(actor)]
        self.actors.extend(workers)
        with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
            results = list(pool.map(lambda client: client.request("POST", "/auth/refresh", csrf=csrf).status, workers))
        assert 204 in results and all(code in (204, 409) for code in results), "legitimate concurrent refresh lost its session or reused upstream credentials"
        assert actor.request("GET", "/me").status == 200
        actual = int(self.scalar(f"SELECT generation FROM identity_sessions WHERE id={session}"))
        assert actual - generation == results.count(204), "refresh generation does not match committed rotations"
        return {"statuses": sorted(results), "committed_generations": actual - generation}

    def refresh_late_logout(self):
        actor = self.actor("a_admin")
        csrf, session = self.csrf(actor), sql_literal(self.current_session(actor))
        worker = self.native_copy(actor)
        self.actors.append(worker)
        gate = self.environment.token_gate
        gate.arm()
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            refresh = pool.submit(worker.request, "POST", "/auth/refresh", None, csrf)
            try:
                gate.wait()
                assert self.scalar(f"SELECT refresh_state FROM identity_sessions WHERE id={session}") == "in_flight"
                assert actor.request("POST", "/auth/logout", csrf=csrf).status == 204
                assert self.scalar(f"SELECT revoked_at IS NOT NULL FROM identity_sessions WHERE id={session}") == "t"
            finally:
                gate.open()
            assert refresh.result(timeout=8).status in (401, 409), "late provider result resurrected a revoked local session"
        assert worker.request("GET", "/me").status == 401
        return gate.witness

    def provider_revocation(self):
        actor = self.actor("a_reader")
        csrf, session = self.csrf(actor), sql_literal(self.current_session(actor))
        observation = self.environment.revoke_provider_sessions(self.users["a_reader"])
        response = actor.request("POST", "/auth/refresh", csrf=csrf)
        assert response.status == 401, "confirmed provider revocation was not distinguished from an unknown exchange"
        assert self.scalar(f"SELECT refresh_state FROM identity_sessions WHERE id={session}") == "revoked"
        assert self.scalar(f"SELECT revoked_at IS NOT NULL AND credentials='' FROM identity_sessions WHERE id={session}") == "t"
        assert actor.request("GET", "/me").status == 401
        assert actor.request("POST", "/auth/refresh", csrf=csrf).status == 401
        return observation

    def provider_failure(self):
        actor = self.actor("a_admin")
        csrf = self.csrf(actor)
        self.environment.owner.stop("keycloak")
        started = time.monotonic()
        try:
            response = actor.request("POST", "/auth/refresh", csrf=csrf)
            assert response.status in (502, 503), "provider outage was presented as success or bad credentials"
            assert time.monotonic() - started < 10, "provider outage exceeded the operation bound"
            assert actor.request("GET", "/me").status == 401, "ambiguous exchange kept a usable local session"
        finally:
            self.environment.start_provider()
        assert actor.request("GET", "/me").status == 401, "provider recovery silently revived an uncertain local session"

    def retention_capacity(self):
        self.sql("UPDATE identity_login_challenges SET expires_at=0")
        assert self.expired_session_id and self.expired_browser_id, "expired-session retention witness missing"
        deadline = time.monotonic() + 35
        while time.monotonic() < deadline:
            remaining = self.scalar(
                "SELECT (SELECT count(*) FROM identity_login_challenges WHERE expires_at=0)"
                f"+(SELECT count(*) FROM identity_sessions WHERE id={sql_literal(self.expired_session_id)})"
                f"+(SELECT count(*) FROM identity_browser_sessions WHERE id={sql_literal(self.expired_browser_id)})"
            )
            if remaining == "0":
                break
            time.sleep(0.2)
        else:
            raise AssertionError("owned periodic cleanup did not remove expired fixture state within its bound")
        # Admission counts retained rows, including expired rows awaiting the
        # owned cleanup job. Wait for actual cleanup before lowering its quota.
        self.sql("UPDATE identity_admission SET max_challenges=1")
        first, second = ProtocolActor(self.environment), ProtocolActor(self.environment)
        self.actors.extend((first, second))
        try:
            assert first.request("GET", "/auth/login").status in (302, 303), "first login exceeded an empty isolated challenge quota"
            assert second.request("GET", "/auth/login").status in (429, 503), "challenge admission did not enforce its durable bound"
            assert int(self.scalar("SELECT count(*) FROM identity_login_challenges")) <= 1
        finally:
            self.sql("UPDATE identity_admission SET max_challenges=10000; UPDATE identity_login_challenges SET expires_at=0")
        return {"expired_challenges_sessions_and_browser_rows_removed": True, "durable_challenge_quota_enforced": True}

    def sdk_consumers(self):
        actor = self.actor("a_admin")
        cookie = next(cookie for cookie in actor.cookies() if cookie["name"] == "__Host-apikit-session")
        path = self.environment.directory / (self.arm + "-sdk-context.json")
        private_json(path, {
            "base_url": self.environment.app_origin,
            "root_ca_pem_file": str(self.environment.ca),
            "cookie_name": cookie["name"], "cookie_value": cookie["value"],
            "csrf_token": self.csrf(actor),
            "expected_user_id": self.users["a_admin"]["user_id"],
        })
        env = dict(os.environ, E1_SDK_CONTEXT_FILE=str(path), NODE_EXTRA_CA_CERTS=str(self.environment.ca))
        observations = []
        try:
            for language, command in (("rust", [self.environment.args.sdk_rust_bin]),
                                      ("typescript", ["node", self.environment.args.sdk_ts_script])):
                raw = self.environment.owner.run("generated " + language + " SDK", command, env=env, timeout=60)
                value = json.loads(raw)
                assert value.get("status") == "passed", "generated SDK consumer failed its assertions"
                assert isinstance(value.get("operations"), list) and value["operations"], "generated SDK reported no actual operations"
                # Keep only bounded operation names; never preserve arbitrary
                # SDK stdout or response data in the acceptance artifact.
                names = value["operations"]
                allowed = {"GET /auth/login", "GET /me", "PATCH /me", "GET /me/preferences",
                           "PUT /me/preferences", "GET /me/permissions", "GET /me/sessions",
                           "GET /users", "GET /users/{user_id}", "POST /auth/refresh"}
                assert len(names) <= 30 and all(name in allowed for name in names), "SDK operation report is outside the declared public allowlist"
                observations.append({"language": language, "operations": names})
        finally:
            path.unlink(missing_ok=True)
        return observations

    def refresh_process_death(self):
        actor = self.actor("a_admin")
        csrf, session = self.csrf(actor), sql_literal(self.current_session(actor))
        worker = self.native_copy(actor)
        self.actors.append(worker)
        gate = self.environment.token_gate
        gate.arm()
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            refresh = pool.submit(worker.request, "POST", "/auth/refresh", None, csrf)
            try:
                gate.wait()
                assert self.scalar(f"SELECT refresh_state FROM identity_sessions WHERE id={session}") == "in_flight"
                self.environment.owner.stop(self.arm, kill=True)
            finally:
                gate.open()
            try:
                result = refresh.result(timeout=8)
                assert result.status != 204, "killed operation claimed committed refresh"
            except (OSError, RuntimeError):
                pass
        self.environment.start_app(self.arm, self.binary, self.app_env)
        assert actor.request("GET", "/me").status == 401, "ambiguous provider rotation restored an old session"
        assert actor.request("POST", "/auth/refresh", csrf=csrf).status == 401
        assert self.scalar(f"SELECT refresh_state FROM identity_sessions WHERE id={session}") in ("in_flight", "uncertain", "revoked")
        return gate.witness

    def outbox_recovery(self):
        actor = self.actor("a_admin")
        self.sql("""CREATE FUNCTION e1_reject_receipt() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN PERFORM pg_sleep(2); RAISE EXCEPTION 'controlled isolated receiver failure'; END $$;
            CREATE TRIGGER e1_reject_receipt BEFORE INSERT ON identity_profile_receipts
            FOR EACH ROW EXECUTE FUNCTION e1_reject_receipt();""")
        try:
            assert actor.request("PATCH", "/me", {"display_name": "Recovery Profile"}, self.csrf(actor)).status == 200
            event = self.scalar("SELECT event_id FROM apikit_outbox_records_v1 WHERE namespace='identity-profile' ORDER BY created_at_ms DESC,event_id DESC LIMIT 1")
            assert event, "committed outbox event missing"
            deadline = time.monotonic() + 4
            while time.monotonic() < deadline:
                if self.scalar("SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() AND wait_event='PgSleep'") == "1":
                    break
                time.sleep(0.05)
            else:
                raise AssertionError("actual outbox receiver never reached the controlled database barrier")
            assert self.scalar(f"SELECT state FROM apikit_outbox_records_v1 WHERE event_id={sql_literal(event)}") == "leased"
            self.environment.owner.stop(self.arm, kill=True)
        finally:
            self.sql("DROP TRIGGER e1_reject_receipt ON identity_profile_receipts; DROP FUNCTION e1_reject_receipt()")
        self.environment.start_app(self.arm, self.binary, self.app_env)
        deadline = time.monotonic() + 35
        while time.monotonic() < deadline:
            if self.scalar(f"SELECT count(*) FROM identity_profile_receipts WHERE event_id={sql_literal(event)}") == "1":
                break
            time.sleep(0.1)
        else:
            raise AssertionError("retained outbox event did not recover after process restart")
        assert actor.request("GET", "/me").json()["display_name"] == "Recovery Profile"
        return {"actual_delivery_in_flight_before_kill": True, "receipt_after_restart": 1}

    def run(self):
        cases = [
            ("anonymous_denial", self.anonymous),
            ("fixed_provider_redirect", self.fixed_redirect),
            ("callback_wrong_state", lambda: self.bad_callback("wrong_state")),
            ("callback_wrong_nonce", lambda: self.bad_callback("wrong_nonce")),
            ("callback_expired_challenge", lambda: self.bad_callback("expired")),
            ("real_login_cookie_replay", self.login_cookie_replay),
            ("csrf_exact_origin", self.csrf_denials),
            ("tenant_directory_object_permissions", self.permissions),
            ("authoritative_membership_revocation", self.authoritative_revocation),
            ("profile_outbox_commit_rollback", self.profile_outbox),
            ("preferences_session_restart", self.preferences_restart),
            ("owned_foreign_current_session_revocation", self.session_revocation),
            ("all_sessions_and_logout", self.all_sessions_logout),
            ("expired_session", self.expired_session),
            ("durable_refresh_concurrency", self.refresh_concurrency),
            ("confirmed_provider_session_revocation", self.provider_revocation),
            ("provider_failure_deadline_no_resurrection", self.provider_failure),
            ("provider_200_then_logout_then_late_refresh", self.refresh_late_logout),
            ("provider_200_then_application_death", self.refresh_process_death),
            ("transactional_outbox_process_recovery", self.outbox_recovery),
            ("bounded_challenge_retention", self.retention_capacity),
        ]
        for name, function in cases:
            self.case(name, function)
        if self.environment.args.sdk_rust_bin and self.environment.args.sdk_ts_script:
            self.case("generated_rust_typescript_sdk", self.sdk_consumers)
        return self.results
