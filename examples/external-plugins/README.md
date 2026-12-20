# External static Rust plugins

This unpublished downstream crate implements `apikit::plugins::Plugin` using
only public APIs. It is a workspace member so existing workspace tests compile
the actual consumer boundary. It does not use framework-private modules or
load code at runtime. The package version follows the workspace; each plugin's
independent manifest version is `1.0.0`.

| Plugin | Feature | Contributions |
| --- | --- | --- |
| `example.catalog` | Default example | One typed, graph-owned catalogue resource with a real read-only health probe; `GET /v1/catalog/{id}` |
| `example.catalog-cache` | `cache` | Native Moka and CacheAside resources; `GET /v1/catalog-cached/{id}`; explicit `example.catalog ^1.0.0` dependency |

Both declare compatibility with APIKit `^1.0.0-beta`. The cache plugin additionally
requires the compiled `cache-memory` feature. The host registers the catalogue
first; a missing, incompatible or late dependency is an error, not a request to
download, discover or execute another plugin.

## Run

From the repository root, build once and reuse the binary:

```sh
cargo build --locked -p apikit-external-plugins
target/debug/external-plugin-demo discover --json
target/debug/external-plugin-demo check --json
target/debug/external-plugin-demo doctor --json
target/debug/external-plugin-demo call GET /v1/catalog/1 --json
target/debug/external-plugin-demo test --all --json
target/debug/external-plugin-demo test --all --local --json
```

Use `target\debug\external-plugin-demo.exe` on Windows. Item `1` returns
`{"id":1,"name":"Notebook"}`. Item `999` returns a correlated RFC 9457
`404` with code `catalog_not_found`. Fixtures assert the actual values and
negative error code. Each case owns a fresh disposable application and awaits
the existing shutdown path. No external database, cache server, credentials or
write-test permission is needed.

```sh
cargo build --locked -p apikit-external-plugins --features cache
target/debug/external-plugin-demo discover --json
target/debug/external-plugin-demo call GET /v1/catalog-cached/1 --json
target/debug/external-plugin-demo test --all --json
target/debug/external-plugin-demo test --all --local --json
```

The cache build intentionally retains the native resources' health semantics:
`doctor --json` reports their probes as `unprobed` and exits `2`. Successful
startup does not establish a positive runtime health observation. The plain
catalogue build has a real health probe and can complete `doctor` successfully.

## What is reused

`CatalogPlugin::register` submits a `ResourceKey<Catalog>` and a normal endpoint
through `PluginRegistrar`. Configuration and registration are synchronous and
perform no I/O. APIKit's existing resource graph starts the catalogue, supplies
it through `AppState`, probes it, rolls it back after later startup failure and
closes it after application tasks finish. Retained handles reject reads after
shutdown, and stop is idempotent.

`CachedCatalogPlugin` takes the host's existing `Infrastructure` value and uses
its `cache_aside` composition. `MemoryCacheResource` remains the native Moka
owner, with a 64 KiB logical capacity, 256-byte keys, 1 KiB values and a 30-second
TTL. CacheAside uses four stripes and at most eight concurrent operations.
Resource dependencies are explicitly typed: catalogue → native store →
CacheAside. No additional cache, lifecycle manager, registry or scheduler is
implemented by this crate.

Cache access uses the original request budget. A cache hit does not poll the
domain loader; missing-item errors retain their `404` and are never cached.
The public key scope is correct only for these fixed, public sample records.
For protected data, use the existing authenticator and authorization contracts
and derive scoped keys from the verified principal/tenant. Manifest capabilities
are registration declarations, not a sandbox or proof of authorization.

The sample provider is `EnvironmentSecretProvider`, supplied explicitly to
`Infrastructure`; the local cache composition never resolves a secret. There
is no automatic environment lookup, secret polling or background work in this
example.

## Compatibility and lifecycle tests

```sh
cargo test --locked -p apikit-external-plugins
cargo test --locked -p apikit-external-plugins --features cache
```

The downstream tests cover real router payloads, negative domain errors,
health, incompatible host/plugin requirements before registration callbacks,
typed registry access, startup rollback, shared TaskSupervisor shutdown order,
closed retained resource handles, feature-off absence and actual native cache
reuse. Cache tests also reject reversed plugin registration order and verify
native cache handles close during normal application shutdown.

These commands describe the intended acceptance; exact executed checks and
unavailable toolchains are recorded in the PR and root `VERIFICATION.md`.
No performance, production-readiness or literal zero-cost result is claimed.
See [the plugin guide](../../docs/PLUGINS.md) for the complete contract.
