# APIKit 0.2.0 verification report

## HTTP lifecycle change — 2026-12-09

Starting repository commit: `be21686bed25dd8f0789d61ac8820a19632c25b9` (initial source import). Work is scoped to the HTTP facade and its regression/documentation changes; core resource management and CLI development are separate workstreams.

| Check | Current evidence |
|---|---|
| Source review | Repository contract, roadmap, security/architecture records and related HTTP code reviewed; configuration precedence, method/HEAD/nesting ownership, cancellation and error compatibility documented. |
| Documentation whitespace | `git diff --check` passed for the HTTP documentation edits. This does not validate Rust syntax or behavior. |
| Rust tooling | `rustc`, Cargo and rustfmt are unavailable in the current local environment. No local Cargo build/check/test/clippy or formatting pass is claimed. |
| Baseline CI | [Rust CI run 48293480828](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48293480828) on `be21686` reports workspace compilation failure: unresolved `axum` in `crates/apikit-cli/src/lib.rs:238` (`E0433`, missing CLI dependency). Its `postgres-integration` job passed. The failed compile step does not verify later workspace tests or smoke commands. |
| HTTP CI configuration | New `.github/workflows/http-runtime.yml`: path-filtered PR/main-push triggers; Ubuntu and Windows; `apikit` default/all-feature tests plus all-feature clippy. This runs independently of CLI compilation. |
| HTTP regression execution | [HTTP runtime run 48311467300](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48311467300) passed on Ubuntu and Windows for code commit `0ca63c72fc84a7d2d51b12623765f6698cae8c66`. Each platform: default features **37 passed / 0 failed**; all features **39 passed / 0 failed / 1 ignored**; all-feature clippy passed. This includes all 25 newly added regression tests. |
| PostgreSQL service | [PR Rust CI run 48311467047](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48311467047), job `postgres-integration`, explicitly ran the otherwise ignored `postgres_service_smoke`: **1 passed / 0 failed** against the disposable PostgreSQL service. |
| Broad verification | The same PR Rust CI run still fails workspace compilation on Ubuntu and Windows at the pre-existing CLI `E0433` error. Later workspace tests and CLI/loopback smoke did not run. CLI correction is a separate workstream; CLI source is unchanged by this HTTP task. |

The follow-up recording these results changes documentation only; the tested HTTP code remains the commit identified above. No performance benchmark, memory measurement, production-readiness claim, package publication or phase-0 completion follows from these checks. See [docs/TESTING.md](docs/TESTING.md) for the focused HTTP regression scope. The original delivery report below remains historical evidence; its inventory counts and absence of GitHub interaction describe that earlier delivery only.

## Original 0.2.0 delivery record

Delivery status at the time: **source-only pre-alpha; NOT build-verified**. That delivery was a local continuation of 0.1.0, not a remote repository update.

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
