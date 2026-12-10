#!/usr/bin/env python3
"""Keep native cargo-audit exceptions within the expiring cargo-deny policy."""

from datetime import date
from pathlib import Path
import sys
import tomllib


def validate(root: Path, today: date) -> None:
    deny = tomllib.loads((root / "deny.toml").read_text(encoding="utf-8"))
    audit = tomllib.loads((root / ".cargo/audit.toml").read_text(encoding="utf-8"))
    exceptions = deny["advisories"].get("ignore", [])
    ids = []
    for exception in exceptions:
        if not isinstance(exception, dict):
            raise ValueError("each advisory exception needs a reason, expiry and exact parent")
        advisory = exception["id"]
        if not exception.get("reason") or not exception.get("allow"):
            raise ValueError(f"{advisory}: missing reason or parent restriction")
        for parent in exception["allow"]:
            if "@" not in parent or not parent.rsplit("@", 1)[1]:
                raise ValueError(f"{advisory}: parent must include an exact version")
        if today >= date.fromisoformat(exception["expiry"]):
            raise ValueError(f"{advisory}: exception expired; review the upstream fix")
        ids.append(advisory)
    if len(set(ids)) != len(ids):
        raise ValueError("duplicate advisory exceptions")
    if sorted(audit["advisories"].get("ignore", [])) != sorted(ids):
        raise ValueError("cargo-audit and cargo-deny exceptions differ")
    if "severity_threshold" in audit["advisories"]:
        raise ValueError("advisories must not be filtered by severity")
    if audit.get("database", {}).get("stale", False):
        raise ValueError("stale advisory databases must not be accepted")
    if audit.get("output", {}).get("deny") != ["warnings"]:
        raise ValueError("cargo-audit informational warnings must remain blocking")
    if audit.get("output", {}).get("quiet") is not False:
        raise ValueError("cargo-audit requires explicit output.quiet = false")


if __name__ == "__main__":
    try:
        validate(Path(__file__).resolve().parents[2], date.today())
    except (KeyError, OSError, TypeError, ValueError) as error:
        print(f"Dependency policy rejected: {error}", file=sys.stderr)
        raise SystemExit(1) from error
    print("Dependency exception policies agree and have not expired.")
