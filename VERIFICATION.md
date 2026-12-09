# APIKit 0.2.0 verification report

Delivery status: **source-only pre-alpha; NOT build-verified**. This is a local continuation of 0.1.0, not a remote repository update.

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

## Not performed

- `cargo`, `rustc`, `rustfmt`, `clippy`: not installed in this environment. Download attempt to static.rust-lang.org failed DNS resolution.
- Cargo dependency resolution, Rust parser/type checks, executable builds, runtime tests, adapter integration tests, performance and memory benchmarks, CI runs: NOT performed. No Cargo.lock generated.
- No independent security audit. No crates.io publishing or GitHub interaction. License and public package name remain undecided.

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
