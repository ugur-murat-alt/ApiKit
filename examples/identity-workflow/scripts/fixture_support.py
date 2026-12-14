"""Isolated E1 service ownership. No production URL or existing database input.

All child processes live in the caller's one execution environment. Native
Keycloak is an explicit alternative to a container, never container evidence.
The existing APIKit TLS Relay supplies the application's trusted termination.
"""
from __future__ import annotations

import base64
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import signal
import socket
import ssl
import subprocess
import tarfile
import time
import urllib.parse
import urllib.request

from response_gate import TokenResponseGate

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
FIXTURES = HERE.parent / "fixtures"
PROVIDER = json.loads((FIXTURES / "keycloak.json").read_text())
USERS = json.loads((FIXTURES / "users.json").read_text())


class Blocked(RuntimeError):
    """Missing capability; this is not a successful skipped case."""


class ProcessFailure(RuntimeError):
    """Safe, bounded command diagnostics without stdout, stderr or arguments."""

    def __init__(self, operation, returncode):
        self.operation = operation
        self.returncode = returncode
        super().__init__(f"{operation}: process exit {returncode}")


def load_relay():
    spec = importlib.util.spec_from_file_location(
        "identity_existing_tls_relay", REPO / "scripts/transport_tls_fixture.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def free_port():
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        return listener.getsockname()[1]


def private_json(path, value):
    path.write_text(json.dumps(value, indent=2), encoding="utf-8")
    path.chmod(0o600)


def sql_literal(value):
    return "'" + str(value).replace("'", "''") + "'"


class ProcessOwner:
    def __init__(self, directory):
        self.directory = directory
        self.processes = {}
        self.logs = {}
        self.stops = []
        self.observations = []

    def start(self, name, args, env=None, cwd=None):
        if name in self.processes and self.processes[name].poll() is None:
            raise RuntimeError("duplicate owned process")
        log = (self.directory / (name + ".log")).open("ab")
        process = subprocess.Popen(
            [str(arg) for arg in args], cwd=cwd, env=env,
            stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        self.processes[name] = process
        self.logs[name] = log
        self.sample(name, "spawn")
        return process

    def sample(self, name, phase):
        process = self.processes.get(name)
        if process is None:
            return
        try:
            fields = Path(f"/proc/{process.pid}/stat").read_text().rsplit(") ", 1)[1].split()
            ticks = os.sysconf("SC_CLK_TCK")
            self.observations.append({
                "process": name, "pid": process.pid, "phase": phase,
                "cpu_user_ms": round(int(fields[11]) * 1000 / ticks, 3),
                "cpu_system_ms": round(int(fields[12]) * 1000 / ticks, 3),
                "rss_bytes": int(fields[21]) * os.sysconf("SC_PAGE_SIZE"),
                "process_start_ticks": int(fields[19]),
                "observed_monotonic": time.monotonic(),
            })
        except (OSError, ValueError, IndexError):
            self.observations.append({"process": name, "phase": phase, "available": False})

    def run(self, name, args, env=None, cwd=None, timeout=30):
        result = subprocess.run(
            [str(arg) for arg in args], cwd=cwd, env=env,
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, timeout=timeout, check=False,
        )
        if result.returncode:
            # A failed command's bounded diagnostics stay in the private
            # fixture directory and never enter the public acceptance JSON.
            # Later failures of the same operation replace only that operation's
            # debug files; repeated readiness probes cannot grow storage.
            label = re.sub(r"[^a-zA-Z0-9_-]", "_", name)[:80]
            for suffix, content in (("stdout", result.stdout), ("stderr", result.stderr)):
                private = self.directory / ("command-" + label + "." + suffix)
                private.write_bytes(content[:65536])
                private.chmod(0o600)
            # Do not copy provider errors, credentials, callback URLs or DSNs.
            raise ProcessFailure(name, result.returncode)
        if len(result.stdout) > 2 * 1024 * 1024:
            raise RuntimeError(f"{name}: output budget exceeded")
        return result.stdout

    def stop(self, name, kill=False):
        process = self.processes.get(name)
        if process is None:
            return
        forced = kill
        self.sample(name, "before_stop")
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL if kill else signal.SIGTERM)
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                forced = True
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=5)
        self.logs.pop(name).close()
        self.processes.pop(name)
        self.stops.append({"process": name, "exit": process.returncode, "forced": forced})
        if forced and not kill:
            raise RuntimeError(f"{name}: graceful shutdown deadline exceeded")

    def close(self):
        errors = []
        for name in reversed(tuple(self.processes)):
            try:
                self.stop(name)
            except Exception as error:
                errors.append(error)
        if errors:
            raise ExceptionGroup("owned child cleanup failed", errors)


class Environment:
    def __init__(self, args, directory):
        self.args = args
        self.directory = directory
        self.owner = ProcessOwner(directory)
        self.relay_module = load_relay()
        self.relay = None
        self.provider_relay = None
        self.pg_port = free_port()
        self.provider_port = free_port()
        self.backend_port = free_port()
        self.run_id = secrets.token_hex(6)
        self.realm = "apikit-e1-" + self.run_id
        self.client_secret = secrets.token_urlsafe(40)
        self.provider_admin = "e1-fixture-" + self.run_id
        self.provider_admin_password = secrets.token_urlsafe(32)
        self.pg_password = secrets.token_urlsafe(32)
        self.session_key = base64.urlsafe_b64encode(secrets.token_bytes(32)).decode()
        self.passwords = {user["name"]: secrets.token_urlsafe(24) for user in USERS}
        self.provider_origin = f"https://localhost:{self.provider_port}"
        self.issuer = self.provider_origin + "/realms/" + self.realm
        self.pg_bin = Path(args.postgres_bin).resolve()
        for name in ("postgres", "initdb", "psql"):
            if not (self.pg_bin / name).is_file():
                raise Blocked("PostgreSQL executable missing: " + name)

    def setup_tls(self):
        tls = self.directory / "tls"
        tls.mkdir(mode=0o700)
        self.ca, self.key, self.cert, _ = self.relay_module._base.certificates(tls, "openssl")
        self.trust = ssl.create_default_context(cafile=str(self.ca))
        self.trust.set_alpn_protocols(["http/1.1"])
        self.http = urllib.request.build_opener(
            urllib.request.ProxyHandler({}), urllib.request.HTTPSHandler(context=self.trust)
        )
        public_key = self.owner.run("certificate public key", [
            "openssl", "x509", "-in", self.cert, "-pubkey", "-noout"
        ])
        der = subprocess.run(
            ["openssl", "pkey", "-pubin", "-outform", "DER"], input=public_key,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10, check=True,
        ).stdout
        self.spki_pin = base64.b64encode(hashlib.sha256(der).digest()).decode()
        self.relay = self.relay_module.Relay(
            self.backend_port,
            server_tls=self.relay_module.tls_context(self.cert, self.key, "http/1.1"),
        )
        self.app_origin = f"https://localhost:{self.relay.port}"
        self.token_gate = TokenResponseGate(
            "/realms/" + self.realm + "/protocol/openid-connect/token"
        )
        self.provider_relay = self.relay_module.Relay(
            self.provider_port,
            server_tls=self.relay_module.tls_context(self.cert, self.key, "http/1.1"),
            client_tls=self.trust,
            transfer_hook=self.token_gate.observe,
        )
        self.provider_origin = f"https://localhost:{self.provider_relay.port}"
        self.issuer = self.provider_origin + "/realms/" + self.realm

    def setup_postgres(self):
        self.pg_data = self.directory / "postgres"
        password_file = self.directory / "postgres-password"
        password_file.write_text(self.pg_password + "\n")
        password_file.chmod(0o600)
        args = [self.pg_bin / "initdb", "-D", self.pg_data, "--username=e1_owner",
                "--encoding=UTF8", "--locale=C", "--auth-local=scram-sha-256",
                "--auth-host=scram-sha-256", "--pwfile", password_file]
        if self.args.postgres_share:
            args += ["-L", Path(self.args.postgres_share).resolve()]
        self.owner.run("initdb", args, timeout=45)
        self.pg_env = dict(os.environ, PGHOST="localhost", PGPORT=str(self.pg_port),
                           PGUSER="e1_owner", PGPASSWORD=self.pg_password,
                           PGDATABASE="postgres", PGSSLMODE="verify-full",
                           PGSSLROOTCERT=str(self.ca))
        self.start_postgres()
        self.pg_version = self.sql("SHOW server_version")

    def start_postgres(self):
        self.owner.start("postgres", [
            self.pg_bin / "postgres", "-D", self.pg_data, "-h", "127.0.0.1",
            "-p", str(self.pg_port), "-c", "unix_socket_directories=",
            "-c", "ssl=on", "-c", "ssl_cert_file=" + str(self.cert),
            "-c", "ssl_key_file=" + str(self.key),
        ])
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            if self.owner.processes["postgres"].poll() is not None:
                raise RuntimeError("PostgreSQL exited during startup")
            try:
                if self.sql("SELECT 1") == "1":
                    return
            except RuntimeError:
                pass
            time.sleep(0.1)
        raise RuntimeError("PostgreSQL startup deadline exceeded")

    def sql(self, statement):
        return self.owner.run("fixture SQL", [
            self.pg_bin / "psql", "-X", "-v", "ON_ERROR_STOP=1", "-tAc", statement
        ], env=self.pg_env, timeout=15).decode().strip()

    def setup_provider(self):
        archive = Path(self.args.keycloak_archive).resolve()
        if not archive.is_file():
            raise Blocked("pinned native Keycloak archive is missing")
        with archive.open("rb") as source:
            archive_digest = hashlib.file_digest(source, "sha256").hexdigest()
        if archive_digest != PROVIDER["archive_sha256"]:
            raise RuntimeError("Keycloak archive checksum differs from pinned fixture")
        provider_dir = self.directory / "provider"
        provider_dir.mkdir(mode=0o700)
        with tarfile.open(archive, "r:gz") as package:
            package.extractall(provider_dir, filter="data")
        self.keycloak = provider_dir / ("keycloak-" + PROVIDER["version"])
        realm = dict(PROVIDER["realm"], realm=self.realm)
        client = dict(PROVIDER["client"], secret=self.client_secret,
                      redirectUris=[self.app_origin + "/auth/callback"],
                      webOrigins=[self.app_origin])
        realm["clients"] = [client]
        realm["users"] = [dict(
            id=user["provider_id"], username=user["username"], enabled=True,
            email=user["email"], emailVerified=True,
            firstName=user["display_name"], lastName="Fixture",
            credentials=[{"type": "password", "value": self.passwords[user["name"]],
                          "temporary": False}],
        ) for user in USERS]
        imports = self.keycloak / "data/import"
        imports.mkdir(parents=True)
        private_json(imports / (self.realm + "-realm.json"), realm)
        self.provider_env = dict(
            os.environ,
            JAVA_OPTS_APPEND="-Xms128m -Xmx512m -XX:MaxMetaspaceSize=256m",
            KC_BOOTSTRAP_ADMIN_USERNAME=self.provider_admin,
            KC_BOOTSTRAP_ADMIN_PASSWORD=self.provider_admin_password,
        )
        self.owner.run("Keycloak build", [self.keycloak / "bin/kc.sh", "build",
                                        "--db=dev-file", "--cache=local"],
                       env=self.provider_env, timeout=180)
        self.start_provider()
        self.provider_env.pop("KC_BOOTSTRAP_ADMIN_USERNAME")
        self.provider_env.pop("KC_BOOTSTRAP_ADMIN_PASSWORD")

    def start_provider(self):
        self.owner.start("keycloak", [
            self.keycloak / "bin/kc.sh", "start", "--optimized", "--cache=local",
            "--db=dev-file", "--import-realm", "--http-host=127.0.0.1",
            "--http-enabled=false", "--hostname=" + self.provider_origin,
            "--hostname-strict=true", "--https-port=" + str(self.provider_port),
            "--https-certificate-file=" + str(self.cert),
            "--https-certificate-key-file=" + str(self.key),
        ], env=self.provider_env)
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline:
            if self.owner.processes["keycloak"].poll() is not None:
                raise RuntimeError("Keycloak exited during startup")
            try:
                with self.http.open(self.issuer + "/.well-known/openid-configuration", timeout=3) as response:
                    discovery = json.loads(response.read(1024 * 1024))
                if discovery["issuer"] != self.issuer:
                    raise RuntimeError("provider issuer mismatch")
                if "S256" not in discovery["code_challenge_methods_supported"]:
                    raise RuntimeError("provider lacks S256")
                with self.http.open(discovery["jwks_uri"], timeout=3) as response:
                    keys = json.loads(response.read(1024 * 1024))["keys"]
                if not keys:
                    raise RuntimeError("provider has no actual JWKS")
                return
            except (OSError, urllib.error.URLError):
                time.sleep(0.25)
        raise RuntimeError("Keycloak startup deadline exceeded")

    def revoke_provider_sessions(self, user):
        # The admin exists only in this newly-created, loopback-only Keycloak
        # database. There is no external provider/realm input and no saved
        # admin token. Application users still use authorization code + S256.
        from clients import ProtocolActor

        if user not in USERS or not self.realm.startswith("apikit-e1-"):
            raise ValueError("provider revocation requires an owned fixture user")
        actor = ProtocolActor(self)
        try:
            response = actor.fetch(
                self.provider_origin + "/realms/master/protocol/openid-connect/token",
                "POST",
                urllib.parse.urlencode({
                    "client_id": "admin-cli", "grant_type": "password",
                    "username": self.provider_admin, "password": self.provider_admin_password,
                }).encode(),
                {"Content-Type": "application/x-www-form-urlencoded"},
            )
            assert response.status == 200, "isolated provider admin authentication failed"
            headers = {"Authorization": "Bearer " + response.json()["access_token"]}
            target = self.provider_origin + "/admin/realms/" + self.realm + "/users/" + user["provider_id"]
            before = actor.fetch(target + "/sessions", headers=headers)
            assert before.status == 200 and isinstance(before.json(), list)
            count = len(before.json())
            assert count > 0, "real provider session missing before revocation"
            assert actor.fetch(target + "/logout", "POST", b"", headers).status == 204, "real provider session revocation failed"
            after = actor.fetch(target + "/sessions", headers=headers)
            assert after.status == 200 and after.json() == [], "provider retained the revoked user session"
            return {"provider_sessions_before": count, "provider_sessions_after": 0}
        finally:
            actor.close()

    def config(self, arm):
        schema = "e1_" + arm + "_" + self.run_id
        if not re.fullmatch(r"e1_[a-z0-9_]+", schema):
            raise ValueError("non-disposable schema")
        query = urllib.parse.urlencode({"sslmode": "verify-full", "sslrootcert": str(self.ca)})
        value = {
            "database_url": f"postgres://e1_owner:{self.pg_password}@localhost:{self.pg_port}/postgres?{query}",
            "schema": schema, "issuer": self.issuer,
            "client_id": PROVIDER["client"]["clientId"],
            "client_secret": self.client_secret,
            "redirect_uri": self.app_origin + "/auth/callback",
            "app_origin": self.app_origin, "root_ca_pem": self.ca.read_text(),
            "session_key_base64": self.session_key, "isolated": True,
        }
        config_path = self.directory / (arm + "-config.json")
        private_json(config_path, value)
        return value, dict(os.environ, E1_CONFIG_FILE=str(config_path))

    def seed(self, schema):
        for user in USERS:
            grants = "ARRAY[" + ",".join(sql_literal(p) for p in user["permissions"]) + "]::text[]"
            self.sql(f"""SET search_path TO {schema};
                INSERT INTO identity_users(id,issuer,subject,display_name,email)
                VALUES({sql_literal(user['user_id'])},{sql_literal(self.issuer)},
                       {sql_literal(user['provider_id'])},{sql_literal(user['display_name'])},
                       {sql_literal(user['email'])});
                INSERT INTO identity_memberships(user_id,tenant_id,is_default,active,permissions)
                VALUES({sql_literal(user['user_id'])},{sql_literal(user['tenant_id'])},true,true,{grants});""")

    def start_app(self, arm, binary, env):
        started = time.monotonic()
        self.owner.start(arm, [binary, "serve", "--addr", f"127.0.0.1:{self.backend_port}"], env=env)
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            if self.owner.processes[arm].poll() is not None:
                raise RuntimeError(arm + " exited during startup")
            try:
                with self.http.open(self.app_origin + "/me", timeout=2) as response:
                    status = response.status
            except urllib.error.HTTPError as error:
                status = error.code
            except (OSError, urllib.error.URLError):
                time.sleep(0.1)
                continue
            if status == 401:
                self.owner.sample(arm, "ready")
                self.owner.observations.append({"process": arm, "phase": "startup",
                    "spawn_to_verified_https_denial_ms": round((time.monotonic() - started) * 1000, 3)})
                return
            raise RuntimeError(arm + " anonymous startup probe did not deny access")
        raise RuntimeError(arm + " startup deadline exceeded")

    def close(self):
        errors = []
        if hasattr(self, "token_gate"):
            try:
                self.token_gate.open()
            except Exception as error:
                errors.append(error)
        if self.provider_relay is not None:
            try:
                self.provider_relay_report = self.provider_relay.close()
            except Exception as error:
                errors.append(error)
        if self.relay is not None:
            try:
                self.relay_report = self.relay.close()
            except Exception as error:
                errors.append(error)
        try:
            self.owner.close()
        except Exception as error:
            errors.append(error)
        if errors:
            raise ExceptionGroup("isolated E1 cleanup failed", errors)
