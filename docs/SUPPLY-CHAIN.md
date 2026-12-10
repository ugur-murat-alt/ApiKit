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
  SDK acceptance. Vulnerabilities and informational warnings are blocking except
  for the narrowly documented exception below. The advisory database is fetched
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

## Scoped SQLx/RSA advisory exception

| Field | Reviewed decision |
|---|---|
| Advisory | [RUSTSEC-2023-0071 / CVE-2023-49092](https://rustsec.org/advisories/RUSTSEC-2023-0071.html) |
| Affected locked dependency | `rsa 0.9.10`, with the single direct parent `sqlx-mysql 0.8.6` |
| Fixed upstream line | `rsa >= 0.10.0`; the JWT verification dependency already resolves to `rsa 0.10.0` |
| Relevant operation | SQLx's client authenticates using a server **public** key and OAEP encryption; no application RSA private-key operation is introduced |
| Expiration | **2027-03-10**, rejected on and after that date by the policy guard |
| Required review | Any parent/version change, a compatible upstream fix, an added affected dependency or the expiration date |

The advisory concerns timing leakage from private-key operations. The pinned
[SQLx authentication implementation](https://docs.rs/crate/sqlx-mysql/0.8.6/source/src/connection/auth.rs)
uses `RsaPublicKey::encrypt`; an established TLS connection does not enter that
RSA fallback at all. APIKit's production MySQL adapter requires verified TLS
unless an isolated-test opt-out is explicitly selected. This source-level
reachability assessment does **not** declare `rsa 0.9.10` fixed or generally safe.
Do not reuse the exception for an application signing/decryption service.

SQLx 0.8.6 constrains this dependency to the 0.9 line. Changing its crypto code,
forcing an incompatible dependency override or replacing the SQL driver is not
part of this security increment. `deny.toml` permits only the exact existing
parent, makes compatible fixes blocking and expires the exception. A future
SQLx upgrade must remove or reassess it, with native service tests. The audit
report therefore contains an explained exception rather than a zero-advisory
claim. The project maintainer owns its review and removal.

## License and dependency review

`deny.toml` explicitly permits the permissive license families needed by this
ecosystem, including certificate/Unicode data and compiler-runtime exceptions.
Everything else fails unless reviewed and recorded as a narrow per-crate
exception. Unknown licenses fail; private workspace metadata is not exempt.
The inventory records the resolved packages and their SPDX expressions. A
distribution still needs the appropriate license texts and notices, including
native/bundled sources; a passing SPDX check is not a legal distribution opinion.

Direct dependencies were reviewed against current use. APIKit still delegates
HTTP, crypto, schema validation and data access to the existing mature libraries.
The two direct SHA-256 declarations now inherit one workspace constraint without
changing resolved packages. No speculative dependency removal or broad version
refresh was made. `sha2`, `httpdate`, `base64` and the explicit TLS/crypto feature
selections have current contract or validation uses. Cargo-deny rejects unused
workspace dependency declarations and duplicate constraints. The existing
independent feature matrix checks optional-adapter boundaries.

Multiple upstream crypto/platform versions remain visible warnings: SQLx and JWT
currently use different RSA/digest generations, and platform libraries bring
separate Windows bindings. Deduplication is not itself a security fix and must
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
enforcing patch-compatible public Rust signatures even while the project remains
pre-alpha. Tool/rustdoc pins must be updated together. Procedural macro expansion,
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
