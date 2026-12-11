# Public API, compatibility and release policy

APIKit remains **0.3.0 pre-alpha**, with `publish = false` for all workspace
packages. The manifest version has no prerelease suffix; "pre-alpha" describes
project maturity, not a different Cargo version. This policy does not authorize
a release, merge, package-name reservation or license change. The existing
MIT OR Apache-2.0 licensing is unchanged.

## Compatibility surfaces

| Surface | Contract and required review |
|---|---|
| Rust libraries | Public types, fields, constructors, traits, implementations, bounds, error variants, exports and native driver types exposed by `apikit-core`, `apikit` and the CLI library are consumer API. Removing an item, adding required trait methods/struct fields, narrowing accepted bounds or breaking exhaustive matches is reviewed as breaking. |
| Cargo features | Existing names, default sets and independent combinations are API. Optional adapters must not become unconditional. Enabling a new default or changing an exposed upstream major can break consumers even if internal source compiles. |
| Macros | Accepted syntax, generated names/paths/traits and behavior must remain compatible. Renamed-dependency and trybuild tests complement manual review; rustdoc-based SemVer checks do not prove procedural-macro compatibility. |
| HTTP/OpenAPI | The route registry remains the only contract source. Public path/method/status/media/schema/security/version behavior follows ADR 0015 and the pinned OpenAPI/SDK acceptance workflow. Authorization and tenant policy are part of behavior, not optional documentation. |
| gRPC/Protobuf | Optional native Tonic/Prost public types, canonical service/method names, protobuf field numbers/types, streaming signatures, access policy, message/deadline bounds and status/trailer behavior are consumer contracts. Native codegen and descriptor export complement real generated-client tests; existing OpenAPI tooling does not certify protobuf compatibility. |
| CLI and machine reports | Command/flag behavior, exit precedence and version-1 field meaning/types are stable within the compatibility line. Consumers must tolerate additive report fields; incompatible meanings/removals require a new report version and migration path. Empty/skipped/cleanup-failed runs must never become success. |
| Stored coordination evidence | Cache and idempotency key format, namespace, scope and persistence semantics need explicit migration analysis. A version bump does not authorize dropping pending/unknown business outcomes. |
| Operations | Deadline/cancellation, resource ownership, startup/shutdown, safe defaults and tested platforms are reviewed behavior. Performance improvements need the separate measured evidence; no zero-cost or production-readiness claim follows from CI success. |

Native escape hatches remain native APIs. Their upstream types can expose an
upstream compatibility boundary; dependency updates must check consumer-facing
effects, not just successful workspace compilation. Internal/private items and
unstable test implementation details are not promised public API.

## Version decisions

APIKit follows [Cargo SemVer compatibility](https://doc.rust-lang.org/cargo/reference/semver.html).
Within the current `0.3.x` line, patches preserve supported consumer contracts.
Intentional incompatible changes move to the next minor line while the major
version is zero, and require a migration note and explicit release decision.
After 1.0, incompatible public changes require a major version; compatible
additions use a minor and compatible fixes use a patch. No publication has been
approved by introducing this policy.

Security fixes may reject previously accepted invalid/unsafe input. Document the
affected behavior, rationale, migration and tests explicitly; do not silently
weaken a protection to retain that input. This increment's production live HTTP
rejection is such a narrowing. It does not remove a Rust public item or change
the CLI report version. Redis provider selection is also deferred to native TLS
use: applications compiling multiple/custom providers must explicitly install
their choice before resource startup. This removes an implicit global ring
selection; it is not a change to the compiled crypto algorithm set. Unrelated
behavioral breakage is not exempt from review.

SemVer tooling compares the PR to its exact base revision. A passing tool only
covers the compiled feature/target and supported Rust API analyses; it cannot
prove behavioral, macro, wire, persistence, object-policy or security
compatibility. Do not use a fabricated baseline, an empty check, or an automatic
version bump to bypass a failure. Explain any intentional incompatible result
in the PR and apply the release decision above.

## Intentional 0.3.0 native SQL dependency boundary

The first dependency CI found RUSTSEC-2026-0459 in the bundled SQLite selected
by SQLx 0.8.6. No compatible published 0.8/0.30 fix exists. This candidate uses
SQLx 0.9.1 and explicitly requires patched `libsqlite3-sys 0.40` for the SQLite
feature, rather than suppressing the advisory or maintaining a driver fork.
SQLx is exposed as native types, so a 0.8-to-0.9 change is a consumer compatibility
boundary even when APIKit's own function/type names stay the same. The shared
unpublished version therefore advances to 0.3.0. No registry release or tag is
created. [MIGRATION-0.3](MIGRATION-0.3.md) lists the required consumer changes.

The public API gate still performs a patch-level signature comparison against
the PR base to identify additional/unintended surface changes; the version bump
must not turn that evidence into an empty successful check. The native SQLx
boundary is explicitly reviewed and recorded separately from what rustdoc
analysis can detect.

## MSRV and supported targets

The workspace's supported minimum Rust version is **1.95.0**, inherited by every
member through `rust-version.workspace`. The existing
`AtomicU64::try_update` calls require 1.95.0; selecting a lower version merely
from dependency metadata would be incorrect. See the
[standard-library API](https://doc.rust-lang.org/stable/core/sync/atomic/type.AtomicU64.html#method.try_update)
and [Cargo rust-version contract](https://doc.rust-lang.org/cargo/reference/rust-version.html).

CI checks the committed dependency graph on that toolchain on Linux and Windows
with a minimal facade (`--no-default-features`) and workspace
`--all-targets --all-features`. Stable CI retains runtime, service, feature,
macro/SDK and warning gates. This is a declared support floor, not a promise to
support every older compiler, target, arbitrary dependency resolution or
unreleased nightly. CI tooling may require a newer pinned compiler than the
library MSRV. See [SUPPLY-CHAIN](SUPPLY-CHAIN.md) for the exact gate commands and
current dependency policy.

Raising MSRV requires a dedicated explanation, manifest/docs/CI changes together,
and the next compatible release decision; it is not an unannounced patch-line
change. A lock refresh must pass MSRV again. For a future published library,
downstream resolver behavior also matters: a repository lockfile alone does not
constrain consumer resolution. Review minimum declared dependencies and public
dependency ranges before publication.

## Deprecation and removal

For a public Rust API, retain the existing entry point where feasible and add a
documented replacement. Use `#[deprecated(since = "...", note = "...")]` only
with a real version and actionable migration; update examples/internal callers
so library-owned builds remain warning-free. Do not mark APIs deprecated merely
to satisfy a roadmap item. Do not add blanket lint allowances or retrofit
`non_exhaustive` onto existing exhaustive types as an unnoticed change.

Removal requires the appropriate breaking version and migration documentation.
The pre-alpha state does not justify silent patch-line removals. HTTP route
deprecation is separate: preserve existing major paths, documented deprecation
and Sunset behavior and the explicit ADR 0015 schedule; a Rust deprecation
attribute does not retire a live endpoint.

## Review and release gates

Every relevant change records why it is needed, consumer behavior, threat-model
impact and tests. Required source/lock/format, stable/default/all-feature,
MSRV, warnings, dependency and compatibility jobs must complete on the actual
candidate commit. Old source-PR success and correction artifacts are not current
candidate success. Failed, cancelled, skipped or unavailable checks remain visible.

Advisory exceptions must identify the advisory/package path, reachability
assessment, compensating controls, owner, expiry and removal condition. License
allowlists inventory acceptable dependency terms; they do not relicense APIKit
or establish every downstream distribution's legal compliance. Required notices
and upstream license texts remain a release obligation.

Before any publication, the product owner must approve package naming, release
version, supported platform/feature matrix, migration notes, advisory disposition
and remaining production gates. Tags/packages are not created by CI in this
change. Incident handling and private disclosure are described in
[SECURITY](../SECURITY.md).
