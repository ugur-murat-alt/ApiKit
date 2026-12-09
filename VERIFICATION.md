# APIKit 0.2.0 verification report

Delivery status: **pre-alpha; local build and tests verified on 2026-12-09, and remote CI passed on `8e11dc5` (see the last section)**. This report describes the original source-only delivery of 0.2.0 and the verification that followed it.

## Performed checks

- 6 TOML files parsed; workspace members and local dependency paths exist.
- 13 local Markdown links resolved.
- CI YAML parsed; two expected jobs present.
- JSON fixtures parsed.
- Four optional facade feature declarations and three adapter module files present.

## Source inventory

| Metric | 0.1.0 | 0.2.0 |
|---|---:|---:|
| Files | 35 | 45 |
| Rust source files | 12 | 21 |
| Rust source lines (including comments/blank lines) | 1189 | 2265 |
| Declared Rust test functions | 14 | 27 |

Test declarations are not passing tests. The PostgreSQL smoke is ignored by default and explicitly invoked by the CI service job.

## Not performed (as of 2026-12-09)

- MSRV (the minimum supported Rust version).
- Performance and memory benchmarks.
- Independent security audit. No crates.io publishing. Public package name remains undecided. License: MIT OR Apache-2.0.

## Known boundaries

- Cancellation of the entire startup future is not a universal rollback guarantee. No autonomous failed-resource replacement, poller, or global drain deadline. Resource and handler deadlines require cooperative async operations.
- TaskSupervisor must be explicitly owned/drained; it does not discover arbitrary spawned work.
- OpenAPI export is a metadata subset; no automatic model reflection/security schemes/full schema validation.
- Local HTTP tests are loopback-only and do not exercise TLS/proxy or remote deployment. No protected positive fixture support, per-case resource isolation, watcher or live remote test.
- Moka weights are not hard RAM limits; no distributed cache/HTTP cache yet. PostgreSQL default TCP TLS verification is configured but not tested. Native driver behavior and feature compatibility require real Cargo verification.
- CLI JSON report shape gained a version and new fields; readiness/doctor semantics changed. Pre-alpha public Endpoint fields expanded.

## First verification locally

```sh
cargo fmt --all
cargo check --workspace --all-targets
cargo test --workspace --all-targets
cargo check --workspace --all-targets --all-features
cargo test --workspace --all-targets --all-features
cargo clippy --workspace --all-targets --all-features
```

Then run the CLI examples in [docs/V0.2-GUIDE.md](docs/V0.2-GUIDE.md) and isolated PostgreSQL smoke. Commit generated Cargo.lock after success; enable blocking formatting/locked CI after the first verified pass. All remaining gates in ROADMAP intentionally stay open.

## Local verification, 2026-12-09

Environment: Linux, the stable toolchain pinned in `rust-toolchain.toml` (cargo and rustc 1.100.1), 16 CPUs, Docker 29.1.3 for the PostgreSQL smoke. Commands ran from the repository root.

| Check | Result |
|-|-|
| `cargo fmt --all` | 20 files changed by formatting; `apikit-cli/src/lib.rs` also carries the fix below |
| `cargo check --workspace --all-targets` | First run failed: `apikit-cli` called `axum::serve` with no `axum` name in scope. Fixed by calling `apikit::axum::serve` (no new dependency); then passed with no warnings |
| `cargo check -p apikit --no-default-features` | Passed |
| `cargo check --workspace --all-targets --all-features` | Passed, no warnings |
| `cargo test --workspace --all-targets` | 24 passed, 0 failed |
| `cargo test --workspace --all-targets --all-features` | 26 passed, 0 failed, 1 ignored (the PostgreSQL smoke, next row) |
| `postgres_service_smoke` (`--features postgres`, `-- --ignored`) | Passed against a disposable `postgres:16` container started with the CI settings |
| `cargo clippy --workspace --all-targets --all-features` | No warnings |
| The 8 quickstart commands from `ci.yml` | All returned `ok: true`; the `test` reports show `exit_code` 0; `test --all --allow-write` passed 3 of 3 |
| `cargo tree -e features -p apikit --no-default-features` | No `sqlx`, `moka` or `reqwest` in the minimal graph |

`Cargo.lock` came from the first resolution (260 packages) and is committed on its own.

Remote CI run [48293480828](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48293480828) on `be21686` (before the fix above): the `verify` jobs on Ubuntu and Windows failed at `cargo check`, so their later steps were skipped; `postgres-integration` passed.

Remote CI run [48313631227](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48313631227) on `8e11dc5` (the fix above): `verify` on Ubuntu and Windows and `postgres-integration` all succeeded.
