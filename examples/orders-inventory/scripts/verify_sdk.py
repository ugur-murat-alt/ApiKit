"""Execute compiled, unmodified generated SDKs against an owned SQL-backed API."""

import argparse
import json
import os
from pathlib import Path

from harness import REPO, OwnedServer, database_fixture, run


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--reports", type=Path, required=True)
    parser.add_argument("--allow-write", action="store_true", required=True)
    args = parser.parse_args()
    reports = args.reports.resolve()
    reports.mkdir(parents=True, exist_ok=True)
    binary = args.binary.resolve()
    result = {"version": 1, "generated_rust": False, "generated_typescript": False, "ok": False}
    try:
        with database_fixture(binary, dict(os.environ), reports, "sdk") as env:
            with OwnedServer(binary, env, reports / "sdk-server.log") as server:
                client_env = dict(env, ORDER_SDK_BASE_URL=server.base, ORDER_SDK_ALLOW_WRITE="1")
                run(["cargo", "test", "--locked", "--manifest-path", "examples/orders-inventory/sdk/rust/Cargo.toml"],
                    env=client_env, cwd=REPO, timeout=120)
                result["generated_rust"] = True
                run(["node", "target/orders-reference/sdk/compiled-typescript/examples/orders-inventory/sdk/typescript/acceptance.js"],
                    env=client_env, cwd=REPO, timeout=40)
                result["generated_typescript"] = True
        result["ok"] = True
    finally:
        (reports / "sdk-acceptance.json").write_text(json.dumps(result, indent=2) + "\n")
    print("Rust and TypeScript generated SDKs passed against owned PostgreSQL-backed API")


if __name__ == "__main__":
    main()
