"""Create disposable local credentials and a PostgreSQL TLS identity.

Credentials are emitted only through GitHub's masking commands when requested.
reference.env is mode 0600 and must never be uploaded. The generated CA/server
certificate is only for this owned loopback fixture.
"""

import argparse
import json
import os
from pathlib import Path
import secrets
import shlex
import subprocess
import urllib.parse


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--github-env", type=Path)
    parser.add_argument("--cache-image", choices=["redis:7-alpine", "valkey/valkey:8-alpine"], default="redis:7-alpine")
    parser.add_argument("--pg-port", type=int, default=55432)
    parser.add_argument("--redis-port", type=int, default=56379)
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False, mode=0o700)
    tls = output / "tls"
    # PostgreSQL reads the certificate after dropping container root privileges.
    # The private key itself remains 0600 and is copied by the root entrypoint.
    tls.mkdir(mode=0o755)
    subprocess.run([
        "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2",
        "-sha256", "-subj", "/CN=APIKit owned reference fixture CA",
        "-addext", "basicConstraints=critical,CA:TRUE",
        "-addext", "keyUsage=critical,keyCertSign,cRLSign",
        "-keyout", str(tls / "ca.key"), "-out", str(tls / "ca.crt"),
    ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
    os.chmod(tls / "ca.key", 0o600)
    subprocess.run([
        "openssl", "req", "-new", "-newkey", "rsa:2048", "-nodes", "-sha256",
        "-subj", "/CN=localhost", "-keyout", str(tls / "server.key"),
        "-out", str(tls / "server.csr"),
    ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
    os.chmod(tls / "server.key", 0o600)
    extensions = tls / "server.ext"
    extensions.write_text(
        "basicConstraints=critical,CA:FALSE\n"
        "keyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\n"
        "subjectAltName=DNS:localhost,IP:127.0.0.1\n"
    )
    subprocess.run([
        "openssl", "x509", "-req", "-in", str(tls / "server.csr"),
        "-CA", str(tls / "ca.crt"), "-CAkey", str(tls / "ca.key"),
        "-CAcreateserial", "-days", "2", "-sha256", "-extfile", str(extensions),
        "-out", str(tls / "server.crt"),
    ], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
    for temporary in ("ca.key", "ca.srl", "server.csr", "server.ext"):
        (tls / temporary).unlink()
    os.chmod(tls / "ca.crt", 0o644)
    os.chmod(tls / "server.crt", 0o644)
    password = secrets.token_urlsafe(24)
    query = urllib.parse.urlencode({"sslmode": "verify-full", "sslrootcert": str(tls / "ca.crt")})
    env = {
        "ORDER_POSTGRES_PASSWORD": password,
        "ORDER_TLS_DIR": str(tls),
        "ORDER_PG_PORT": str(args.pg_port),
        "ORDER_REDIS_PORT": str(args.redis_port),
        "ORDER_CACHE_IMAGE": args.cache_image,
        "ORDER_CACHE_SERVER": "valkey-server" if args.cache_image.startswith("valkey/") else "redis-server",
        "ORDER_CACHE_CLI": "valkey-cli" if args.cache_image.startswith("valkey/") else "redis-cli",
        "ORDER_DATABASE_URL": f"postgres://orders_ref:{password}@127.0.0.1:{args.pg_port}/orders_ref?{query}",
        "ORDER_REDIS_URL": f"redis://127.0.0.1:{args.redis_port}/0",
        "ORDER_SCHEMA": "orders_reference",
        "ORDER_CACHE_NAMESPACE": "orders-reference",
        "ORDER_ALLOW_TEST_DATABASE": "1",
        "ORDER_TENANT_A_ADMIN_KEY": secrets.token_urlsafe(32),
        "ORDER_TENANT_A_READER_KEY": secrets.token_urlsafe(32),
        "ORDER_TENANT_B_ADMIN_KEY": secrets.token_urlsafe(32),
    }
    for name, body in [("environment.json", json.dumps(env, indent=2) + "\n"),
                       ("reference.env", "".join(f"export {key}={shlex.quote(value)}\n" for key, value in env.items()))]:
        path = output / name
        path.write_text(body)
        os.chmod(path, 0o600)
    if args.github_env:
        # Register secrets before the next Actions step displays GITHUB_ENV.
        for key in ("ORDER_POSTGRES_PASSWORD", "ORDER_DATABASE_URL", "ORDER_TENANT_A_ADMIN_KEY",
                    "ORDER_TENANT_A_READER_KEY", "ORDER_TENANT_B_ADMIN_KEY"):
            masked = env[key].replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
            print(f"::add-mask::{masked}", flush=True)
        with args.github_env.open("a") as sink:
            for key, value in env.items():
                sink.write(f"{key}={value}\n")
    print("Prepared isolated credentials and verified PostgreSQL TLS fixture")


if __name__ == "__main__":
    main()
