# Static Rust plugin development

The optional `plugins` feature lets a reviewed Rust crate compose APIKit's
existing resources, routes, policies and adapters through one explicit
registration contract. Plugins compile into the application and are registered
by application code. The existing resource registry, Resource Lifecycle and
TaskSupervisor remain the runtime owners. See
[ADR 0028](adr/0028-static-plugin-interface.md) for the design decision and
[the external plugin example](../examples/external-plugins/README.md) for a
consumer outside APIKit's implementation crates.

This is a bounded first interface in the unpublished 0.3 line. Source support,
candidate verification and production acceptance are separate. Exact executed
checks belong in [VERIFICATION](../VERIFICATION.md); no source-reduction,
productivity or runtime-cost target is established by registration alone.

## Enable only the capabilities the application uses

Enable `apikit/plugins` in the application or downstream plugin crate. An
embedded CLI consumer enables `apikit-cli/plugins` to forward the same facade
feature. The default facade and CLI feature sets remain unchanged.

A plugin that uses an optional native integration must explicitly enable that
integration too. For example, a cache plugin forwards `apikit/cache-memory`
through its own optional Cargo feature. `PluginManifest::requires_feature`
checks the compiled facade capability; it does not download a crate, enable a
feature at runtime or install an adapter. Keep optional plugin dependencies
optional in the application's manifest so a feature-disabled build can exclude
them from its normal dependency graph.

## Implement the Rust contract

`Plugin` has two methods: a public static manifest and a synchronous registration
callback. The callback takes a typed `PluginRegistrar`, adds ordinary APIKit
registrations and returns a categorical `PluginError`. This small example
exposes a public liveness response; it creates no resource or worker:

```rust
use apikit::{Access, Endpoint, HttpMethod};
use apikit::plugins::{
    Plugin, PluginCapability, PluginError, PluginManifest, PluginRegistrar,
};

struct GreetingPlugin;

impl Plugin for GreetingPlugin {
    fn manifest(&self) -> PluginManifest {
        PluginManifest::new("example.greeting", "1.0.0", "^1.0.0-beta")
            .capability(PluginCapability::Transport)
    }

    fn register(self, registration: &mut PluginRegistrar) -> Result<(), PluginError> {
        registration.route(
            Endpoint::new(HttpMethod::Get, "/v1/greeting", Access::Public, 200),
            || async { "hello" },
        )?;
        Ok(())
    }
}

fn main() -> Result<(), apikit::AppError> {
    let api = apikit::Api::new("Plugin application").plugin(GreetingPlugin);
    api.check()?;
    Ok(())
}
```

The manifest is descriptive public contract data. Keep credentials, connection
strings, tenant identifiers and runtime configuration out of identifiers,
versions and capability metadata. Do not use request data to choose plugins.

Registration must be bounded, deterministic and free of I/O. Do not resolve
secrets, open sockets, migrate a database or spawn tasks in `manifest`,
`register` or the application factory. Rust code is trusted in-process code;
the registrar cannot prevent a malicious implementation from using Rust's
other APIs. Review the plugin crate, its dependencies and build scripts before
including it in the application's supply chain.

Registration is synchronous and has no async execution deadline. A blocking
callback can block the caller; a panic propagates with ordinary Rust panic
behavior rather than becoming `PluginError`. APIKit does not suppress panic
hooks or roll back arbitrary callback side effects. Keep fallible validation
in ordinary `Result` paths and move runtime work into managed resources.

## Identity, versions and dependencies

The manifest records a unique plugin ID, the plugin's own semantic version,
the supported APIKit semantic-version requirement, interface version and
declared capabilities. The first interface version is **1**; it is distinct
from the plugin package version and APIKit's **1.0.0-beta** package version.
Compatibility uses native `semver` parsing and requirement matching. A
declaration is not evidence that a downstream crate has passed behavioral or
security tests against every accepted version.

At most **128 plugins** may be registered. Each manifest's capabilities,
dependencies and required-feature lists are limited to **64 entries**, as is
each dependency's required-capability list. Public IDs, version strings and
version requirements are limited to **128 bytes**. IDs and required-feature
names begin with a lowercase ASCII letter and contain only lowercase ASCII
letters, digits, `-`, `_` and `.`. Repeated declarations and unsupported
capabilities/features fail validation. These are metadata limits, not a
hard process-memory budget or a bound on arbitrary trusted Rust code.

`Api::plugin` validates the manifest and prerequisites before calling that
plugin's registration callback. Register providers before consumers:

```rust
use apikit::plugins::{PluginDependency, PluginManifest};

let manifest = PluginManifest::new("example.catalog-http", "1.0.0", "^1.0.0-beta")
    .dependency(PluginDependency::new("example.catalog", "^1.0.0"));
```

A dependency can also require the provider's declared capability with
`PluginDependency::capability`. This checks its registered manifest; it does
not probe a service or establish the provider's behavior independently.

The application must call `.plugin(catalog)` before `.plugin(catalog_http)`.
Missing, incompatible or duplicate providers are errors. Forward references
are rejected, so self-dependencies and dependency cycles cannot form an
accepted registration sequence. There is no implicit discovery, dependency
download, topological callback scheduler or later repair of an earlier failed
registration. Fix the factory and construct a fresh `Api`.

The builder retains its first plugin error. `check`, `build`, `discover` and
`doctor` reject the invalid application before resource startup. A callback
failure is not a valid partially installed plugin; the application remains
unusable until rebuilt correctly. Configuration failure does not roll back
external effects from an incorrectly implemented registration callback, which
is why registration must remain free of I/O.

## Extend the existing mechanisms

| Plugin contribution | Existing contract and owner |
|---|---|
| Resource or custom driver handle | `Resource`, `ResourceSpec`, `ResourceKey<T>` and the existing typed registry |
| HTTP or optional native transport | Existing route/transport registration and request or connection lifecycle |
| Authentication / authorization | Existing `Authenticator`, `Authorizer`, `PrincipalContext` and explicit access/policy checks |
| Cache | Existing native cache resources, scoped stores and bounded operation contracts |
| Event / job / webhook integration | Existing optional registration, delivery contracts and application TaskSupervisor |
| Outbox | `Outbox` capability and `registrar.outbox(definition)` with `outbox`. The store uses a typed resource key. Registration rejects an occupied slot. Only explicit host activation starts supervised delivery. |
| Object storage | `ObjectStorage` and `Resource` capabilities with `object-storage`. Use `registrar.object_storage(&key, adapter)` for managed handles. Require `object-storage-s3` for S3. |
| Policy / resilience / observability | Existing policy builders, Resource Lifecycle and finite metric/operation contracts |
| Secrets | Existing explicit `SecretProvider` and deadline-bound resolution from managed startup/operation code |

For storage with a shared resilience dependency, use
`registrar.resource(key.spec(adapter).depends_on_key(&resilience_key))`
to preserve startup and reverse shutdown order. Resolve secrets during
managed startup. Outbox attribution cannot supply a verified tenant principal.
Reauthorize access before using the storage handle. A PostgreSQL transaction
does not commit S3 operations. Reconcile ambiguous results before replay.
Budget worker memory and storage buffers together when sizing the process.

Declare only the capabilities the plugin contributes. `resource` and
`resource_key` always require `Resource`, including when the concrete adapter
is a cache, secret-provider or resilience resource. Those integration-specific
capabilities additionally describe the extension for consumers and dependency
checks; they do not replace the `Resource` contribution capability.
Registrar methods retain
their typed handler, resource and adapter bounds; they delegate to existing
APIKit registration rather than installing a second request path or registry.
Optional methods remain gated by the corresponding facade feature. Singleton
mechanisms cannot silently replace an existing registration through a plugin.
The application remains responsible for choosing one compatible verifier,
event bus or other singleton and for intentional configuration outside the
plugin interface.

A capability declaration is not an access grant. A transport plugin still
declares `Endpoint::access`; protected routes still require a verifier and
their authorization policy. Serialized tenant/principal values cannot become
trusted identity. Cache/replay and event/job effects retain their existing
scope and verification rules. Use authoritative application state for object
authorization and delayed work as required by those contracts.

## Resource and task lifetime

Register runtime state as ordinary `ResourceSpec` values, preferably through
typed `ResourceKey<T>` values. Initialization, health, recovery and cleanup
belong to `Resource`; the plugin trait has no competing start/stop hooks.
Existing startup parallelism, required/optional behavior, deadlines,
rollback and reverse shutdown apply to those resources.

**A plugin dependency is not a resource dependency.** If one resource needs
another handle, its spec must still declare `depends_on_key` (or the existing
explicit dependency API). That edge controls dependency visibility, startup
and reverse cleanup in the existing ResourceGraph. The order of `.plugin`
calls does not establish a runtime lifetime guarantee between unrelated
resources.

Submit background work through the running application's existing `AppTasks`
or the optional jobs/events APIs. Configure finite capacities and propagate
the supplied operation deadline and cancellation signal. The application
stops owned work before stopping resources. The plugin interface does not
discover arbitrary spawned tasks, preempt blocking code or guarantee cleanup
after process/runtime destruction.

## Discover and diagnose

Use the existing application commands after building once:

```sh
cargo build --locked -p apikit-external-plugins
target/debug/external-plugin-demo discover --json
target/debug/external-plugin-demo check --json
target/debug/external-plugin-demo doctor --json
target/debug/external-plugin-demo test --all --json
target/debug/external-plugin-demo test --all --local --json
```

The default `example.catalog` plugin exposes `/v1/catalog/{id}` from a managed
catalog resource. ID 1 yields a Notebook entry; an unknown ID returns a real
404 domain error. Build with `--features cache` to add `example.catalog-cache`
and `/v1/catalog-cached/{id}` through native memory cache and cache-aside
resources. Those cache resources have no health probe; cache-enabled `doctor`
must retain the existing incomplete result rather than invent a healthy probe.

`Api::plugin_inventory()` is available in every feature configuration and
returns an empty array when `plugins` is disabled. It supplies successful
registration metadata without performing validation; call `check` first when
using it directly on an unvalidated builder. The application inventory adds
`plugins` and, when the interface is compiled, `plugin_interface_version: 1`; existing route,
resource, policy and compiled-feature inventories remain authoritative for
their respective contributions. CLI `check` includes plugin metadata on
success, including when only the application's facade dependency enables
`plugins`. `doctor` and `health` return that static metadata alongside resource
probes, with `plugin_health_basis: "resource_reports"`. A registered plugin
is not a separate healthy resource or a live transport test. Resources with
no positive health observation remain incomplete under the existing CLI rules.

Each plugin entry has `id`, `version`, `apikit`, `interface_version`,
`capabilities`, `dependencies`, `required_features`, `resources`, `endpoints`
and `policies`. Dependencies contain `id`, `version_requirement` and required
`capabilities`. Contribution lists identify resource names, endpoint
method/path pairs and named policy profiles from the existing registrations;
they do not copy resource settings, handler payloads or credentials.

Static `discover` and `check` start no resources. `doctor` and `health` do
perform the existing owned startup, probes and cleanup. No command loads code
from a filename, remote URL or discovery response. CLI report version 1,
existing top-level error meanings and exit precedence remain unchanged.

| Diagnostic | Action |
|---|---|
| `AK_PLUGIN_IDENTITY` | Use a valid bounded unique public identifier. |
| `AK_PLUGIN_VERSION` | Correct plugin/APIKit semantic versions and requirements. |
| `AK_PLUGIN_INTERFACE` | Select the supported interface version. |
| `AK_PLUGIN_DEPENDENCY` | Register compatible prerequisites first; remove cycles or forward references. |
| `AK_PLUGIN_CAPABILITY` | Align the declared capabilities and actual contributions. |
| `AK_PLUGIN_FEATURE` | Enable the required optional facade feature explicitly. |
| `AK_PLUGIN_DUPLICATE` | Resolve duplicate plugin identity or conflicting singleton registration. |
| `AK_PLUGIN_REGISTRATION` | Correct the plugin callback and reconstruct the application. |
| `AK_PLUGIN_CAPACITY` | Keep registration metadata within its documented bounds. |

Errors and diagnostics expose categorical codes, not plugin configuration or
arbitrary callback error strings. Normal resource/route/policy errors continue
to use their existing diagnostics. Do not suppress a failed check or weaken
authorization to obtain a usable inventory.

## Compatibility and verification workflow

For each downstream plugin, keep public typed resource handles and its own
semantic-version contract explicit. Pin the tested APIKit revision for an
unpublished Git/path consumer. Compile with only the declared feature set,
then check its supported compositions and downstream callers. Exercise actual
resource and route behavior, missing/incompatible dependencies, denied access,
callback failure, failed startup and cleanup. An inventory-only test cannot
establish those outcomes.

The [external example](../examples/external-plugins/README.md) has real catalog
resources/routes and an optional native cache contribution. Its tests consume
APIKit as a separate crate through public APIs; they are not a dynamic loader
or a claim that any external plugin is automatically trusted. Reuse the
repository's existing format, lint, MSRV, feature, dependency, public-API and
functional gates. Verification gaps remain visible when tools or CI capacity
are unavailable.

The first interface does not supply dynamic libraries, a stable Rust ABI,
runtime code loading, hot replacement, plugin unloading, remote installation,
process isolation or a plugin marketplace. Those require independent product
and protocol decisions. Feature-off dependency checks describe the compiled
graph; disabled, enabled-unused and active runtime costs require their own
matched measurements under [PRODUCT-TARGETS](PRODUCT-TARGETS.md).
