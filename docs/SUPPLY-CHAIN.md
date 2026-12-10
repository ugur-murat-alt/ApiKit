# Dependency, compiler and CI policy

This policy applies to the six members of the product workspace and its committed
dependency resolution. It preserves the owner-selected `MIT OR Apache-2.0`
project license and `publish = false`. It does not authorize publication or
change the licenses or notice obligations of third-party code.

## Supported compiler

The product MSRV is **Rust 1.95.0**, inherited by every workspace member through
`rust-version.workspace = true`. The current implementation already uses
`AtomicU64::try_update` in the core metrics counters. That method was stabilized
in [Rust 1.95.0](https://doc.rust-lang.org/stable/core/sync/atomic/type.AtomicU64.html#method.try_update);
reverting to its deprecated alias simply to advertise an older compiler would
not improve the release baseline. The lockfile also includes dependencies with
their own minimum compiler requirements; the entire selected graph must compile.

The `Security and compatibility` workflow runs the minimal facade and the
all-target/all-feature workspace on **1.95.0** on Linux and Windows. The existing
Rust workflow continues testing the latest stable compiler, including its
independent feature matrix. Tests execute on stable; MSRV jobs check that all
test, example, binary and library targets compile. Other targets are not claimed
as supported by these checks.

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

- `cargo audit` checks every committed Rust lockfile: product, benchmark and Rust
  SDK acceptance. Vulnerabilities and informational warnings are blocking; there
  are no current advisory exceptions. The advisory database is fetched
  on every run and stale databases are rejected.
- `cargo deny` checks the product's all-feature dependency graph for both supported
  targets, including build and development dependencies. Unknown Git/registry
  sources, yanked crates, unmaintained/unsound advisories and unapproved licenses
  fail. Unpublished workspace members are still checked.
- A compatible fix for an ignored advisory, a new direct parent of an affected
  crate, an expired exception or an exception that is no longer needed fails the
  native deny check. The small `check-policy.py` guard additionally requires
  cargo-audit's exception list to match cargo-deny's dated, explained list, and
  rejects expired exceptions before either tool runs.
- The job uploads audit JSON for all lockfiles, the cargo-deny log, resolved Cargo
  metadata and the native license inventory. Failed checks keep their failure
  status when evidence is uploaded. These are per-commit results; the presence of
  a workflow or policy file alone is not evidence of a clean dependency audit.

Run the same checks locally when needed, using the pinned tool versions:

```sh
python3 scripts/security/check-policy.py
cargo audit --json
cargo deny --locked --all-features check advisories licenses bans sources
cargo deny --locked --all-features list --format json --layout crate
```

Use `cargo audit --file benchmarks/Cargo.lock` and
`cargo audit --file tests/sdk/rust/Cargo.lock` for the auxiliary locks. Their
full generated license graphs are outside the product inventory: benchmark
and generated SDK delivery must review their own artifacts before distribution.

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

Multiple upstream crypto/platform versions remain visible warnings: APIKit and
some dependencies use different digest generations, and platform libraries
bring separate Windows bindings. Deduplication is not itself a security fix and must
not force an incompatible upgrade. The product dependency policy additionally
rejects enabling `jsonschema` HTTP/file resolution, preserving offline schemas.
Consumer applications can unify additional dependency features in their own
graph and must apply equivalent controls there.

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
