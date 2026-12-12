# ADR 0028: Explicit static Rust plugin interface

Status: implemented bounded first interface; execution evidence is recorded
separately in [VERIFICATION](../../VERIFICATION.md).
Baseline: merged PR #30, main
`e07133b43df0f1213b2bb47bf697601711cdff04`.

## Context

APIKit already exposes typed resources, policies, native adapters and static
discovery. Downstream developers need a consistent way to package those
contributions with identity, version compatibility and dependencies without
creating a second registry or runtime owner. The roadmap explicitly starts
with statically compiled Rust traits and Cargo feature isolation. Rust's
unstable ABI and unreviewed runtime loading are outside this increment.

## Decision

1. Add the default-disabled facade `plugins` feature and the corresponding
   CLI forwarding feature. `Plugin::manifest` returns a typed `PluginManifest`;
   `Plugin::register` consumes the implementation and receives a scoped typed
   `PluginRegistrar`. Registration composes the existing API builder. There is
   no new core dependency, dynamic loader, service container or runtime
   registry.
2. Manifest metadata includes a unique bounded public ID, semantic version,
   APIKit version requirement, interface version, capability declarations,
   plugin prerequisites and required compiled facade features. Interface
   version 1 is independent of package versions. The optional mature `semver`
   dependency parses and matches versions instead of a new version parser.
   Metadata contains no arbitrary runtime configuration or secret payload.
3. Registration is explicit and dependency-first. Validate identity,
   compatibility, features and prerequisites before invoking a plugin's
   callback. A prerequisite must already be successfully registered and match
   its declared version requirement. Reject duplicates and forward/self
   references; accepted registrations cannot contain dependency cycles. This
   avoids a parallel dependency DAG or callback scheduler.
4. Registrar methods retain the existing typed resource, handler, policy and
   adapter bounds. Optional mechanisms retain their feature gates. Capability
   declarations describe permitted contributions through this interface, not
   HTTP permissions or isolation against trusted native code. Plugin paths
   reject conflicting singleton replacement. Existing application APIs remain
   available and maintain their original behavior.
5. Preserve the ordinary `Api::plugin(...)->Self` builder flow, latching the
   first plugin failure. An invalid application fails `check`, `build` and
   their discovery/doctor callers before resource I/O. A callback error cannot
   turn a partial installation into a usable application. Registration itself
   must be synchronous, bounded and free of I/O; APIKit cannot undo external
   side effects from nonconforming trusted Rust code.
6. Put plugin runtime state into existing `ResourceSpec` registrations. The
   existing Resource Lifecycle owns start, health, recovery, rollback and
   reverse shutdown. Plugin prerequisites do not imply resource lifetime
   edges: dependent resources still declare typed `depends_on_key` edges.
   Plugin traits add no start/stop hooks and no parallel ownership state
   machine. Work runs through the existing application TaskSupervisor,
   optionally through existing jobs/events registration.
7. Add `Api::plugin_inventory` and additive versioned discovery fields. The
   CLI keeps the current `discover`, `check`, `doctor` and `health` commands,
   report version and exit semantics. Doctor associates plugin metadata with
   existing resource health evidence; it does not invent a plugin probe or
   mark registration as health. Diagnostics use static categorical codes and
   link the [plugin guide](../PLUGINS.md).
8. Add real downstream plugin examples in an unpublished workspace member,
   using public APIKit APIs for resource-backed behavior and an optional
   native cache contribution. Meaningful compatibility and lifecycle tests
   cover composition failures and cleanup through existing owners. Reuse
   the current test and CI structure; do not make old gates optional to fit
   a limited CI budget.

## Trust and compatibility boundaries

A statically linked plugin has the application's trust level. Its crate,
dependencies and build scripts require the normal supply-chain review.
The interface does not sandbox code, prevent arbitrary Rust API calls,
authenticate a remote author or authorize application data access. Its
capabilities do not grant a PrincipalContext, tenant scope or route permission.
Existing protected routes, cache/replay, event/job identity and native egress
policies stay authoritative. Metadata-only compatibility cannot prove a
plugin's behavioral or security correctness.

Synchronous registration is not deadline-preempted. Blocking code can block
the caller and plugin panics propagate under ordinary Rust panic behavior;
the interface does not translate them into a successful or recoverable
registration. Arbitrary callback side effects cannot be rolled back. Plugins
must use ordinary fallible registration and put runtime work into managed
resources.

Public plugin types are additive; existing constructible structs, required
trait methods and exhaustive error enums retain their prior contracts. New
extensible plugin error/type surfaces use their own compatibility design.
Version, license and MSRV remain unchanged. No package is published, no
application is deployed and no plugin is loaded from a request or URL.

Feature-disabled consumers do not acquire the plugin implementation or its
optional semantic-version dependency through this feature. Enabling `plugins`
does not register plugins or start a worker. Actual downstream feature
unification remains Cargo behavior. A native cache/transport plugin must keep
its relevant dependency feature explicit. This is source/graph isolation,
not a literal zero-cost or measured binary-size claim.

## Verification and limits

Tests should exercise valid typed composition and real resource/handler
behavior, missing or incompatible prerequisites, unsupported interface/feature
requirements, duplicate identity, conflicting singleton registration,
capability mismatches, latched callback failure, denied access and existing
resource startup/rollback/shutdown behavior. Compatibility includes a
downstream crate and legacy public construction paths, not only manifest JSON.
Static discovery must not start resources or include configuration secrets.

Current-head format, build, test, Clippy, CLI, feature isolation, MSRV,
dependency/license and real-base SemVer results remain separately reported.
Source and test presence are not executed success; unavailable or skipped
checks stay unverified. The former PR #30 results remain historical and are
not used as this increment's evidence.

Runtime, enabled-unused/disabled cost, consumer-source reduction and
developer/agent productivity remain unmeasured for this interface. Current
[product targets](../PRODUCT-TARGETS.md), phase gates and production acceptance
are unchanged. Runtime code loading, stable binary ABI, hot replacement,
remote plugin installation, process isolation and plugin marketplace behavior
are not supplied by this decision.
