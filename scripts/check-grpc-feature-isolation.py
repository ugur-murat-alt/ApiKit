#!/usr/bin/env python3
"""Check composed optional normal/build graphs; no builds or runtime claims.

Keep the existing command path for consumers of the original gRPC check.
"""

import subprocess


def active_packages(package, features):
    command = [
        "cargo", "tree", "--locked", "-p", package, "--prefix", "none",
        "--format", "{p}", "--edges", "normal,build",
    ]
    if features:
        command += ["--features", features]
    result = subprocess.run(command, check=True, text=True, capture_output=True, timeout=120)
    packages = {}
    for line in result.stdout.splitlines():
        fields = line.split()
        if len(fields) >= 2:
            packages.setdefault(fields[0], set()).add(fields[1])
    return packages


def is_grpc_dependency(name):
    return name == "prost" or name.startswith(("tonic", "prost-", "protoc-"))


def require_graph(
    package, features, required=(), *, grpc=False, webhooks=False, sql=False,
    object_storage_s3=False, oidc_client=False
):
    packages = active_packages(package, features)
    unexpected = sorted(
        name for name, versions in packages.items()
        if (is_grpc_dependency(name) and not grpc)
        or (name == "standardwebhooks" and not webhooks)
        or (name.startswith("sqlx") and not sql)
        or name == "object_store"
        or (name.startswith(("opendal-", "reqsign-")) and not object_storage_s3)
        or (name.startswith("huskarl") and not oidc_client)
        or (name == "reqwest" and not (object_storage_s3 or oidc_client)
            and any(version.startswith("v0.13.") for version in versions))
        or name.startswith("protoc-")
        or name in {"tonic-build", "tonic-prost-build", "prost-build"}
    )
    label = features or "default"
    if unexpected:
        raise SystemExit(f"{package} {label} graph enables unrelated dependencies: {unexpected}")
    missing = sorted(set(required) - set(packages))
    if missing:
        raise SystemExit(f"{package} {label} graph lacks native dependencies: {missing}")
    if (object_storage_s3 or oidc_client) and not any(
        version.startswith("v0.13.") for version in packages.get("reqwest", ())
    ):
        raise SystemExit(f"{package} {label} graph lacks the native reqwest 0.13 transport")
    print(f"{package}: {label} normal/build graph preserves optional dependency isolation")
    return packages


def main():
    for package in ("apikit-rs", "apikit-rs-cli"):
        default = require_graph(package, "")
        byte_streams = require_graph(package, "byte-streams", {"http-body-util"})
        if set(byte_streams) - set(default) - {"http-body-util"}:
            raise SystemExit(f"{package} byte-streams enables unrelated normal/build dependencies")
        require_graph(package, "byte-streams,websocket", {"http-body-util", "tungstenite"})
        plugins = require_graph(package, "plugins", {"semver"})
        if set(plugins) - set(default) - {"semver"}:
            raise SystemExit(f"{package} plugins enables unrelated normal/build dependencies")
        if package == "apikit-rs" and "semver" in default:
            raise SystemExit("default facade unexpectedly activates plugin version parsing")
        require_graph(package, "jobs")
        require_graph(package, "outbox")
        require_graph(package, "outbox-postgres", {"sqlx", "sqlx-postgres"}, sql=True)
        require_graph(package, "grpc", {"tonic", "prost"}, grpc=True)
        require_graph(package, "grpc,jobs", {"tonic", "prost"}, grpc=True)
    require_graph("apikit-rs", "plugins,outbox,object-storage", {"semver"})
    require_graph(
        "apikit-rs", "plugins,outbox-postgres,object-storage-s3",
        {"semver", "sqlx-postgres", "opendal-service-s3"}, sql=True, object_storage_s3=True,
    )
    require_graph("apikit-rs", "events")
    require_graph("apikit-rs", "jobs,events")
    require_graph("apikit-rs", "object-storage")
    require_graph(
        "apikit-rs", "object-storage-s3",
        {"opendal-core", "opendal-service-s3", "opendal-http-transport-reqwest", "reqwest"},
        object_storage_s3=True,
    )
    require_graph(
        "apikit-rs", "auth-oidc-client",
        {"huskarl", "huskarl-crypto-native", "reqwest", "rustls"},
        oidc_client=True,
    )
    require_graph(
        "apikit-rs", "auth-oidc-client,auth-oidc,object-storage-s3",
        {"huskarl", "huskarl-crypto-native", "reqwest", "rustls", "opendal-service-s3"},
        oidc_client=True, object_storage_s3=True,
    )
    require_graph("apikit-rs", "webhooks", {"standardwebhooks"}, webhooks=True)
    require_graph(
        "apikit-rs", "grpc,jobs,webhooks", {"tonic", "prost", "standardwebhooks"},
        grpc=True, webhooks=True,
    )
    require_graph(
        "apikit-rs", "grpc,jobs,webhooks,object-storage-s3",
        {"tonic", "prost", "standardwebhooks", "opendal-core", "opendal-service-s3", "opendal-http-transport-reqwest", "reqwest"},
        grpc=True, webhooks=True, object_storage_s3=True,
    )


if __name__ == "__main__":
    main()
