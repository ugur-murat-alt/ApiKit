# Dependency, compiler and CI policy

## Post-PR-34 acceptance tooling

ADR 0031 adds no product dependency, feature default or lockfile change. Native
protobuf compatibility uses Buf **1.76.0**, SHA-256-pinned to the official Linux
x86-64 release asset, in the existing contract job. The gate checks the binary
digest and reported version before execution and retains native failure output.
The existing OpenAPI Generator **7.20.0** Maven JAR now also has a repository
SHA-256 content pin. Its official Maven bytes were checked against the upstream
SHA-1; the SHA-256 is a repository pin, not a claim that Maven publishes that
digest or an upstream signature. No new workflow/job, advisory ignore, license
exception or publish capability is introduced.

Unpublished source-candidate preparation and native TLS/PostgreSQL fixtures
are explicit test/review tools. Their provenance, limits and current execution
belong to [VERIFICATION](../VERIFICATION.md) and
[PRODUCTION-READINESS](PRODUCTION-READINESS.md); they do not certify a deployed
service or satisfy registry/binary signing requirements.

This policy applies to the members of the product workspace, the composed
orders/inventory and developer-productivity reference workspaces, and their
committed dependency resolution. All three workspaces are checked explicitly
by the all-feature dependency/license policy and exported inventory gates.
All six tracked Rust lockfiles, including benchmark, developer-productivity
and both SDK consumer locks, are
automatically included in the advisory audit. The owner-selected project license
remains `MIT OR Apache-2.0`; the 2026-12-20 decision approves the first beta's
package names and publication, subject to the release policy's prerequisites.
Third-party license and notice obligations remain unchanged.

## Supported compiler

The product MSRV is **Rust 1.95.0**, inherited by every workspace member through
`rust-version.workspace = true`. The current implementation already uses
`AtomicU64::try_update` in the core metrics counters. That method was stabilized
in [Rust 1.95.0](https://doc.rust-lang.org/stable/core/sync/atomic/type.AtomicU64.html#method.try_update);
reverting to its deprecated alias simply to advertise an older compiler would
not improve the release baseline. The lockfile also includes dependencies with
their own minimum compiler requirements; the entire selected graph must compile.

The `Security and compatibility` workflow runs the minimal facade and the
all-target/all-feature product, benchmark, orders/inventory and
developer-productivity workspaces on
**1.95.0** on Linux and Windows. The existing Rust workflow continues testing the
latest stable compiler, including its independent feature matrix. The reference
Redis/Valkey acceptance jobs build, test and lint the composed applications on
1.95.0 and compile the generated Rust SDK consumer on that same toolchain.
The jobs explicitly set `RUSTUP_TOOLCHAIN` so the root `rust-toolchain.toml`'s
stable override cannot silently replace the declared MSRV or the public-API
toolchain. Actual `rustc`/Cargo versions are recorded before these commands;
installing 1.95.0 alone is not evidence that a bare Cargo command used it.
Historical PR #17 jobs installed 1.95.0 but did not override the repository's
stable toolchain file. Their green status is preserved as historical CI evidence,
not accepted as proof of actual 1.95.0 compilation. The integrated jobs must
establish that result with the explicit override and recorded compiler version.
Source formatting remains on stable. The quickstart SDK consumer also declares
1.95.0; its separate stable SDK workflow is not a second MSRV result. Configured
jobs are not passing evidence until the candidate runs complete.
Other targets are not claimed as supported by these checks.

MSRV changes require an explicit compatibility decision and an updated manifest,
CI pin, migration/release note and [release policy](RELEASE-POLICY.md). A successful
stable build is not an MSRV result. Benchmark and generated-client toolchains
have their own workflows; they do not define the product's compiler contract.

## Native security checks

The security workflow uses pinned **cargo-audit 0.23.0**, **cargo-deny 0.22.3** and
SHA-pinned GitHub Actions with read-only repository permissions. The installer
checks release checksums and has no fallback to an unpinned tool build. Jobs have
finite timeouts and superseded runs are cancelled. The weekly run executes only
dependency checks, allowing new RustSec advisories to fail without rebuilding
the entire product. PR/main events run the corresponding source gates as well.

- `cargo audit` discovers every tracked Rust lockfile with Git: product,
  benchmark, quickstart Rust SDK, orders/inventory, reference Rust SDK and
  developer-productivity (six locks at this integration). A missing/empty
  lock inventory is a failure.
  Vulnerabilities and informational warnings are blocking; there
  are no current advisory exceptions. The advisory database is fetched
  on every run and stale databases are rejected.
- `cargo deny` checks the product, orders/inventory and developer-productivity
  all-feature dependency graphs against the same root policy for both supported targets, including
  build and development dependencies. Unknown Git/registry sources, yanked
  crates, unmaintained/unsound advisories and unapproved licenses fail.
  Unpublished workspace members are still checked. Reference native dependencies
  inherit its shared constraints; the unused `thiserror` declaration is removed.
- A compatible fix for an ignored advisory, a new direct parent of an affected
  crate, an expired exception or an exception that is no longer needed fails the
  native deny check. The small `check-policy.py` guard additionally requires
  cargo-audit's exception list to match cargo-deny's dated, explained list, and
  rejects expired exceptions before either tool runs.
- The job uploads audit JSON for all lockfiles and separate cargo-deny logs,
  resolved Cargo metadata and native license inventories for all three workspaces. Failed checks keep their failure
  status when evidence is uploaded. These are per-commit results; the presence of
  a workflow or policy file alone is not evidence of a clean dependency audit.

Run the same checks locally when needed, using the pinned tool versions:

```sh
python3 scripts/security/check-policy.py
cargo audit --json
cargo deny --locked --all-features check advisories licenses bans sources
cargo deny --locked --all-features list --format json --layout crate
```

Use `cargo audit --file <path>/Cargo.lock` for each auxiliary lock. The reference
license/source policy uses the same configuration, for example:

```sh
cargo deny --manifest-path examples/orders-inventory/Cargo.toml --config deny.toml --locked --all-features check advisories licenses bans sources
```

Benchmark and generated-client artifact license graphs remain outside the two
product/reference inventories; any distribution must review those artifacts
and notices. Their committed Rust resolutions are still included in every audit.

## SQLx and bundled SQLite security update

The initial CI audit identified [RUSTSEC-2026-0459 / CVE-2026-119375](https://rustsec.org/advisories/RUSTSEC-2026-0459.html)
in `libsqlite3-sys 0.30.1`, selected by SQLx 0.8.6. The fixed native SQLite line
requires upgrading the upstream SQLx driver: APIKit now requires **SQLx 0.9.1**.
Its [upstream manifest](https://github.com/transact-rs/sqlx/blob/v0.9.1/Cargo.toml)
declares Rust 1.94.0, within APIKit's 1.95.0 MSRV.

The `sqlite` feature additionally requires **libsqlite3-sys 0.40**, with its
default features disabled. SQLx supplies the bundled-SQLite configuration; this
direct constraint prevents a downstream consumer's new resolution from choosing
the older native versions still permitted by SQLx's broad range. A compile-time
version assertion and a normal in-memory database version test verify that the
linked SQLite is at least 3.54.0. The committed locks and the native audit gates
must verify the actual resolution. No advisory is ignored to enable the update.

SQLx 0.9 makes the MySQL RSA fallback opt-in. APIKit enables `sqlx/mysql-rsa` to
preserve its existing MySQL authentication support; production still requires
verified TLS unless an explicit isolated-test opt-out is selected. The upstream
RSA requirement now accepts the patched 0.10 line, so the former narrow
[RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071.html) exception
has been removed from both audit configurations. CI must reject any remaining
vulnerable resolution instead of silently accepting the old exception.

APIKit exposes native SQLx types through its public adapter API. This driver
upgrade therefore moves the unpublished workspace from **0.2.0 to 0.3.0**;
consumers of those types must align their SQLx dependency and migration calls.
See the [release policy](RELEASE-POLICY.md) for the explicit compatibility boundary.

## License and dependency review

`deny.toml` explicitly permits the permissive license families needed by this
ecosystem, including certificate/Unicode data.
Everything else fails unless reviewed and recorded as a narrow per-crate
exception. Unknown licenses fail; private workspace metadata is not exempt.
The inventory records the resolved packages and their SPDX expressions. A
distribution still needs the appropriate license texts and notices, including
native/bundled sources; a passing SPDX check is not a legal distribution opinion.

The schema graph's [`borrow-or-share 0.2.4` manifest](https://docs.rs/crate/borrow-or-share/0.2.4/source/Cargo.toml.orig)
declares `MIT-0` (MIT No Attribution). That exact package/version has a narrow
license exception; `MIT-0` is not enabled for arbitrary future dependencies.
On 2026-12-12 the product owner approved a narrow exception for
`tiny-keccak@2.0.2` (CC0-1.0), introduced through the optional OpenDAL S3
dependency chain (ADR 0027). This is the compile-time `const-random-macro`
dependency, not a new APIKit signer. CC0 permits commercial copying,
modification and distribution but does not grant patent or trademark rights;
see the [CC0 terms](https://creativecommons.org/publicdomain/zero/1.0/legalcode).
Keep the upstream license text and applicable notices with distribution
materials. This approval accepts the exact package/version, not CC0 generally,
and does not change APIKit's MIT OR Apache-2.0 license. A version change
requires a fresh license review. No advisory, source, dependency ban or
security check is waived. The original failed license check remains recorded;
a fresh native license check is required on the integrated candidate.

Unused `Apache-2.0 WITH LLVM-exception` and `OpenSSL` allowances were removed after
the initial supported-target inventory showed neither expression was required.

Direct dependencies were reviewed against current use. APIKit still delegates
HTTP, crypto, schema validation and data access to the existing mature libraries.
The two direct SHA-256 declarations now inherit one workspace constraint without
changing their resolved packages. The SQLx/native SQLite upgrade above addresses
the audit finding; no speculative dependency removal or broad version refresh
was made. `sha2`, `httpdate`, `base64` and the explicit TLS/crypto feature
selections have current contract or validation uses. Cargo-deny rejects unused
workspace dependency declarations and duplicate constraints. The existing
independent feature matrix checks optional-adapter boundaries.

`socket2` is declared directly on Linux and Android, for one socket option
(`TCP_NOTSENT_LOWAT`, ADR 0038). Tokio already brings the same locked
version, so no package was added.

`flate2` 1.1.11 (MIT OR Apache-2.0) with `zlib-rs` 0.6.10 (Zlib) does DEFLATE for
`websocket-compression` (ADR 0039) and is absent without that feature. Both are
maintained under rust-lang and the Trifecta Tech Foundation; there is no C code.
`zlib-rs` contains `unsafe` code, `miniz_oxide`, the default of `flate2`, does not.
It was chosen nevertheless because 16 KiB of empty blocks, which any client may
send, keep `miniz_oxide` busy for 24 ms and `zlib-rs` for 0.18 ms
([measurement](performance/websocket-compression/README.md)).

Multiple upstream crypto/platform versions remain visible warnings: APIKit and
some dependencies use different digest generations, and platform libraries
bring separate Windows bindings. Deduplication is not itself a security fix and must
not force an incompatible upgrade. The product dependency policy additionally
rejects enabling `jsonschema` HTTP/file resolution, preserving offline schemas.
Consumer applications can unify additional dependency features in their own
graph and must apply equivalent controls there.

## Optional object-storage dependencies (ADR 0027)

`object-storage` contains the neutral contract and managed limits; it enables
no S3/HTTP dependency. `object-storage-s3` selects Apache OpenDAL 0.59.5 through
separate `opendal-core`, `opendal-service-s3` and
`opendal-http-transport-reqwest` dependencies with default features disabled;
only the reqwest transport enables `rustls-no-provider`.
Optional `reqsign-core 3.3.4` and `reqsign-aws-v4 3.5.0` expose native credential
provider types with their default features disabled. They let the adapter use
an explicit redacted provider chain without placing plaintext credentials in
builder diagnostics; no custom signing algorithm is introduced.
Its native transport requires `reqwest 0.13.5`, imported under the
private dependency name `reqwest013` with `rustls-no-provider` and `stream`.
The existing public reqwest 0.12 adapter remains compatible and independent;
both generations may coexist when consumers enable both integrations.

The optional resolution adds 48 packages relative to this increment's main
baseline. This is explicit feature-enabled dependency/build cost, not a
runtime/performance improvement. Executed audit/lock evidence and outstanding
license checks belong in the candidate verification record.
Ring and Rustls reuse the existing provider family; this feature does not
enable aws-lc or install a process-wide crypto provider. Applications that
unify multiple/custom Rustls providers must select their default before
startup. Native HTTP, signing, XML and TLS remain upstream responsibilities.

The initial object_store 0.14.2 candidate was removed after the existing audit
policy rejected its required chrono/humantime dependencies under
[RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html) and
[RUSTSEC-2026-0542](https://rustsec.org/advisories/RUSTSEC-2026-0542.html).
These unmaintained-package advisories have no patched versions. The native
adapter was changed instead of adding advisory exceptions. Earlier candidate
compilation/testing does not prove the replacement graph passed.

The S3 graph is absent from default and contract-only facade dependency trees;
the independent feature-isolation check covers those states and enabled
composition. Existing Rust 1.95.0, license, advisory and public API checks are
unchanged. Lockfile/source presence is not proof of a successful MSRV or audit
run: consult VERIFICATION for actual executed checks and limitations. The only subsequent license-policy change is the explicitly approved exact-version
CC0 exception documented above. No advisory suppression, package publication
or change to APIKit's own license is introduced by this adapter.

## Public API and compiler warnings

Stable facade/workspace Clippy now runs with `-D warnings`, matching the existing
core gate. Fix deprecated calls and their actual behavior instead of hiding
warnings with crate-wide allowances. Upstream dependency diagnostics remain
subject to Cargo's dependency lint policy.

The PR-only public API job uses **cargo-semver-checks 0.52.0** paired with
**Rust 1.100.1** for a supported rustdoc JSON format. One all-feature comparison
checks `apikit-core`, `apikit` and `apikit-cli` against the actual PR base commit,
explicitly requesting patch-compatible public Rust signatures even for the 0.3.0
candidate. The version bump does not skip this comparison; any reported native
type changes require review against the documented driver upgrade. Tool/rustdoc
pins must be updated together. Procedural macro expansion,
runtime semantics, CLI/report behavior, disabled-feature combinations and all
target-specific APIs are not proven by this comparison; existing regression,
trybuild, Linux/Windows and contract/SDK CI remain necessary. See
[ADR 0018](adr/0018-security-release-stability.md) and the release policy.

## Primary tool references

- [cargo-audit](https://github.com/rustsec/rustsec/tree/main/cargo-audit)
- [cargo-deny advisory policy and scoped expiry](https://embarkstudios.github.io/cargo-deny/checks/advisories/cfg.html)
- [cargo-deny license policy](https://embarkstudios.github.io/cargo-deny/checks/licenses/cfg.html)
- [cargo-semver-checks supported compiler and scope](https://github.com/obi1kenobi/cargo-semver-checks/tree/v0.52.0)
- [Cargo rust-version contract](https://doc.rust-lang.org/cargo/reference/rust-version.html)

## PR #17/#18/#19 integration evidence

At this historical integration the independent reference workspace consumed the
unpublished 0.3.0 development label and the same SQLx 0.9.1 native types as the
product and active benchmark fixture. Its own
application version remains 0.1.0; that is distinct from the framework version.
SQLite's optional patched floor and runtime/header checks remain in the facade.

SQLx 0.9 requires an explicit native safety assertion for dynamically assembled
SQL. The reference has four operator-schema identifier statements; each keeps
the bounded lowercase/digit/underscore validation before native
`AssertSqlSafe`. Tenant IDs, business fields and query values remain bind
parameters. Existing row/transaction/audit ownership is unchanged.

Committed-lock, formatting, source-measurement and SDK compilation gates remain
blocking. A failed reference source gate may produce Cargo/rustfmt/measurement
correction artifacts and bounded, SHA-256-labelled source log records. Those
outputs do not turn the failed run into success; corrections must be reviewed,
committed and verified on a new head. No dependency checks use fabricated locks.

Performance evidence separates the actual older main from the immutable
security-updated comparator. SQLx, SQLite and crypto dependency changes must be
identified in measured graphs; old 0.8 measurements do not verify the integrated
0.9 candidate. Exact results and limitations remain in
[PERFORMANCE](PERFORMANCE.md) and [VERIFICATION](../VERIFICATION.md).

## Realtime optional dependency boundary

The `websocket` facade feature enables Axum 0.8's native `ws` support.
The CLI/dev client shares the upstream-selected `tokio-tungstenite 0.29` line
with connect/handshake features and no added TLS provider. It only contacts
owned plaintext loopback listeners. SSE uses existing Axum/Tokio support;
optional futures-util supplies native stream/sink traits. No new default feature,
crypto implementation, registry source or license exception is added. Root,
benchmark and reference lock changes are generated by Cargo and checked by the
existing source/audit/MSRV gates. Test/development dependencies are not a claim
about the normal default-feature consumer binary.

## Events and webhook optional dependency boundary

The `events` feature uses the existing Tokio channels, Serde, UUID and task/
operation contracts. It installs no broker dependency or default worker.
`webhooks` explicitly enables events and the existing managed `http-client`
integration, plus the official
[Standard Webhooks Rust library](https://github.com/standard-webhooks/standard-webhooks/tree/main/libraries/rust)
for signing and verification. APIKit does not implement HMAC or constant-time
signature comparison. The v1 symmetric scheme is an API policy choice; upstream
library support for other algorithms does not mean APIKit enables them.

The new dependency remains optional, with native default features disabled
where supported. Cargo-generated lock changes are reviewed through the existing
source, audit, license and MSRV gates; the selected graph is evidence only after
those jobs run on the candidate commit. No registry source, license exception,
MSRV increase, advisory suppression or default facade feature is introduced.
Existing public Rust enum shapes are preserved; finite event/webhook metric
names reuse the current operation-kind contract. See
[ADR 0025](adr/0025-events-webhooks.md) for delivery and trust boundaries.

## gRPC optional dependency boundary

The default-disabled `grpc` feature uses native Tonic 0.14/Prost 0.14,
`tonic-prost` and `prost-types`. Tonic's default feature set is disabled;
facade registration uses generated/native codec types and the existing
Axum/Hyper HTTP/2 listener. Client channel support belongs to the optional CLI
and example consumers. The quickstart's `tonic-prost-build` and vendored protoc
are optional build dependencies; they are absent from normal default facade/CLI
consumer graphs. No system protoc installation is required for the example.

`scripts/check-grpc-feature-isolation.py` checks actual locked normal/build
dependency graphs for default facade/CLI consumers and explicit gRPC activation.
The existing independent feature, supported-platform/MSRV, advisory/license and
public-API gates remain applicable. The benchmark facade forwards `grpc`, and
the existing optional-feature workflow measures its enabled-unused cost.
Generated lockfiles and current-head execution remain required evidence;
neither source configuration nor an old successful audit proves the new graph.
Native public types/codegen must stay on compatible upstream lines. No advisory
ignore, license-policy exception or new default feature is introduced by this
transport. See [ADR 0023](adr/0023-grpc-transport.md).

## Static plugin dependency boundary

The default-disabled facade `plugins` feature adds only an optional direct
dependency on the existing mature `semver` crate for metadata parsing and
requirement matching. It adds no dynamic-library loader, build-time code
generator or new transport/crypto implementation. The CLI forwards this same
feature. Existing normal default facade consumers do not enable it through
the new feature declaration; application-level Cargo feature unification must
still be reviewed in the actual consumer graph.

The unpublished `apikit-external-plugins` workspace member is a downstream
consumer of public APIKit APIs. Its default catalog implementation uses the
existing resource lifecycle; its optional `cache` feature explicitly forwards
`apikit/cache-memory`. It shares the product lockfile and existing platform,
format/lint, dependency and MSRV gates. A plugin crate's own optional driver
features remain its responsibility; merely declaring a capability never loads
or installs a driver at runtime.

Statically linked plugins, their dependencies and build scripts are trusted
application build inputs. Identity/version metadata does not verify publisher
provenance or provide process isolation. Keep dependency source/license and
advisory review unchanged, pin tested unpublished revisions and exercise
downstream public compatibility. No default feature, package version, MSRV,
license exception, advisory ignore or publication decision changes here.
Actual candidate checks and feature-isolation results remain separate from
source assertions in [VERIFICATION](../VERIFICATION.md). See
[ADR 0028](adr/0028-static-plugin-interface.md).

## E2 byte transfer dependency boundary

The facade and CLI `byte-streams` features are disabled by default. The facade
uses the existing locked `http-body-util` crate for native body composition;
binary WebSocket support additionally requires the existing `websocket`
feature and uses Axum/Tungstenite framing. No codec runtime, compression or
payload-encryption dependency is introduced. The CLI's SHA-256 byte-fixture
assertions reuse the workspace's existing `sha2` line.

The quickstart byte reference, native client and matched measurement examples
share one explicit `byte-streams` example feature. Native Axum HTTP/2,
Hyper/Hyper-util, http-body-util, Tokio-Tungstenite, futures-util and sha2 dependencies remain
optional in that consumer. They do not enable the facade's byte feature in a
default application. The native client verifies HTTP/2 with that explicit
consumer selection; the standalone facade feature does not silently enable
Axum HTTP/2. All dependency versions remain under the existing lock,
advisory, source and license policy.

`scripts/check-grpc-feature-isolation.py` retains its established command path
and also checks actual default, byte-only and byte/WebSocket normal/build
graphs for both the facade and CLI. Stable Linux/Windows runtime gates exercise
the standalone byte fixtures and authorized binary WebSocket tests. The same
platforms retain explicit Rust 1.95.0 byte-only, composed and all-feature checks.
The benchmark facade forwards `byte-streams`; its enabled-unused HTTP and
byte/WebSocket combinations have separate cost jobs. These configured gates
are not execution or performance acceptance until they pass on the candidate.

The product and separate orders/inventory and developer-productivity locks
are generated and checked with Cargo resolution. An optional dependency absent
from a consumer's resolved feature graph must not be added to its package edge
list by hand. No default feature, MSRV increase, advisory exception, license or
publication decision changes as part of this work. See
[E2 acceptance](E2-BYTE-STREAMS.md) for the tested capabilities and remaining
deployment and measurement limits.

## Optional OIDC code-flow client extraction

`auth-oidc-client` reuses the E1 reference's Huskarl 0.11.11 and
huskarl-crypto-native 0.11.4 dependency line in the facade with default features
disabled. Its bounded native transport reuses the existing private reqwest 0.13,
Rustls/ring, root certificates and constant-time/zeroization dependencies. No
new cryptographic primitive or provider family is introduced. The root and
independent workspace locks are resolved by Cargo; existing advisory/license,
MSRV and actual-base public-API gates remain unchanged. Default/unrelated graphs
must exclude Huskarl; the independent feature row executes the provider's
negative and exchange-retry unit tests.
