#!/usr/bin/env python3
"""Check active normal/build dependency graphs; no builds or runtime claims."""

import subprocess


def active_packages(package, features):
    command = [
        "cargo", "tree", "--locked", "-p", package, "--prefix", "none",
        "--format", "{p}", "--edges", "normal,build",
    ]
    if features:
        command += ["--features", features]
    result = subprocess.run(command, check=True, text=True, capture_output=True, timeout=120)
    return {line.split()[0] for line in result.stdout.splitlines() if line.strip()}


def is_grpc_dependency(name):
    return name == "prost" or name.startswith(("tonic", "prost-", "protoc-"))


def main():
    for package in ("apikit", "apikit-cli"):
        default = active_packages(package, "")
        unexpected = sorted(name for name in default if is_grpc_dependency(name))
        if unexpected:
            raise SystemExit(f"{package} default graph enables gRPC dependencies: {unexpected}")
        enabled = active_packages(package, "grpc")
        required = {"tonic", "prost"}
        missing = sorted(required - enabled)
        if missing:
            raise SystemExit(f"{package} grpc graph lacks native dependencies: {missing}")
        print(f"{package}: default graph excludes gRPC; explicit grpc includes Tonic/Prost")


if __name__ == "__main__":
    main()
