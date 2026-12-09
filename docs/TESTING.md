# Testing and benchmarks

## Immediate first-commit verification

```sh
cargo fmt --all
cargo check --workspace --all-targets
cargo test --workspace --all-targets
cargo clippy --workspace --all-targets
cargo run -q -p quickstart -- check --json
cargo run -q -p quickstart -- test GET /v1/products/1 --expect 200 --json
cargo run -q -p quickstart -- test GET /v1/products/999 --expect 404 --json
cargo run -q -p quickstart -- test --all --allow-write --json
```

`test --all` without `--allow-write` is intentionally incomplete (code 2) in the demo because it has a POST case. The initial delivery had no Cargo/rustc, and its toolchain download attempt failed DNS resolution; that original report is retained in [VERIFICATION.md](../VERIFICATION.md). During the HTTP lifecycle change, Rust/Cargo/rustfmt also remain unavailable locally. Test sources are not passing-test evidence. Broad workspace/default/all-feature verification belongs in GitHub CI; only run a targeted local check when a concrete change warrants it and the toolchain is available. Commit generated `Cargo.lock`; switch CI commands to `--locked` after that. Enable a blocking `cargo fmt --all -- --check` after actual rustfmt is run.

## Seed coverage

- Core: dependency ordering, typed registry, required failure rollback, optional degradation, dependency cycle and missing reference, stop order.
- Runtime: JSON validation + problem content type, request IDs, missing authorizer, denial, request timeout, conflicting route patterns.
- CLI: explicit dual opt-in for unsafe methods, reject absolute URLs in in-process mode; CI smoke tests using demo including 404 and 201.

## Next coverage (P0)

Timeout/stop-failure and cancellation tests for adapters; required dependent of failed optional; concurrent start rollback; socket loopback cancellation/slow-client behavior; stream budgets; shutdown and resource cleanup after bind failure; fixture shadowing and skipped-case nonzero status; CLI JSON validation and stable exit codes. The HTTP source suites below cover managed request/error/admission cases; CI execution is still required. Test remaining failure branches using fake resources before real adapters. Ensure no stdout credentials or raw connection details.

## HTTP lifecycle regression checkpoint

The HTTP change keeps tests in `crates/apikit` and uses the actual Axum router via Tower `oneshot`. Test handlers/resources are in-process fixtures and do not call external targets. Existing `runtime.rs` covers validation, per-method access, missing/denying authorizers, request/profile deadlines and trace capture.

| Source suite | Behavioral checks |
|---|---|
| `src/policy.rs` unit tests | Inheritance, zero/widening rejection, invalid profile configuration and deterministic attribution for equal deadlines. |
| `tests/policy_budgets.rs` | Public registration rejects invalid overrides; access cannot be replaced by a limit; shared-profile and endpoint saturation shed requests; partial acquisition releases parent permits. |
| `tests/problem_details.rs` | 404/405 with `Allow`, 413 with/without declared length, raw JSON/query/path extractor failures, correlation and no reflected input, safe header preservation, final HTTP/problem status agreement, explicit app problem preservation, HEAD and readiness JSON compatibility. |
| `tests/request_lifecycle.rs` | Nested-router/per-method/HEAD access, authorization consuming endpoint time, timeout/drop/parent cancellation and permit recovery, trusted upstream deadlines/fresh IDs, bounded dependency futures, method-local body caps and single lifecycle/terminal trace events. |

Concurrency tests synchronize with notifications and bound their waits rather than depending on a request-rate benchmark. Lifecycle regression coverage should observe cancellation tokens, handler non-execution, future drop and permit release directly; a timeout status alone is insufficient. Test nested routers and HEAD through Axum so policy binding and native final response behavior stay covered. Exact source declarations and CI results are separate evidence: do not mark these suites passed until the corresponding workflow succeeds.

For a focused default-feature HTTP check on a machine with the toolchain, use one `cargo test -p apikit` invocation. Response-stream duration, wire-level disconnect detection, TLS/proxy behavior, CPU isolation and total process memory are not established by these in-process tests.

### CI scope and observed baseline

The new [HTTP runtime workflow](../.github/workflows/http-runtime.yml) runs independently of CLI compilation on `ubuntu-latest` and `windows-latest`. Path-filtered pull requests and pushes to `main` run `cargo test -p apikit --all-targets`, the same command with `--all-features`, and `cargo clippy -p apikit --all-targets --all-features`. [Run 48311467300](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48311467300) passed all three commands on both platforms for code commit `0ca63c72fc84a7d2d51b12623765f6698cae8c66`: 37 default-feature tests and 39 all-feature tests passed per platform. The all-feature suite deliberately ignores one PostgreSQL service test; [PR Rust CI run 48311467047](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48311467047) ran that test explicitly and it passed. Detailed scope and remaining blockers are recorded in [VERIFICATION.md](../VERIFICATION.md).

The existing [Rust CI workflow](../.github/workflows/ci.yml) retains broad default/all-feature workspace verification, loopback smoke and the isolated PostgreSQL service job. Its observed [baseline run 48293480828](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48293480828), on `be21686`, has a workspace compilation blocker: CLI code references `axum` without the required dependency (`E0433`, `crates/apikit-cli/src/lib.rs:238`). The baseline `postgres-integration` job passed. Later workspace test/smoke commands cannot be treated as verified when an earlier compile step fails. CLI correction belongs to the parallel CLI workstream; this HTTP change does not edit CLI code. Keep the independent HTTP result distinct from the broader workspace gate, and do not replace CI with repeated local build/check/test cycles.

## Test runner evolution

- In-process: use Tower ServiceExt with exact app middleware/state; no socket. Add assertions on JSON schema/fields, response headers, error codes, status and optional latency budgets. Existing seed only asserts HTTP status. An expected negative status is a passing test, not an HTTP success.
- Local: bind ephemeral localhost port, run real HTTP client, stop server deterministically. Confirm wire behavior. Never require an externally running service for minimal examples.
- Live: explicit authorized target, safe read-only by default; write only with separately verified test environment and explicit confirmation. TLS/proxy/client timeouts and non-destructive test fixtures. Never automatically probe third-party services.
- Watch/changed: debounced changes, bounded rebuilds, conservative fallback to full suite for shared changes. Cancel obsolete work and report compile failure, not stale green tests.
- Contract tests: generate positive and negative cases using schema + explicit semantic fixtures. Mark unsupported/skipped separately. Test valid authorization and isolation with fake identity provider; never infer a correct business result from HTTP 200 alone.
- Fault tests: deterministic failing/slow resources, connection drops, retry saturation and cancellation; local containers only for opt-in real DB/cache CI jobs. No uncontrolled remote fault injection.

## Benchmark design

Compare bare Axum vs APIKit with identical endpoint, payload, auth, logging, size/concurrency limits and workload. Separately measure minimal abstraction overhead. Use release builds with documented rustc/dependency versions, hardware and runtime threads; warm-up, multiple trials, p50/p95/p99, throughput, error rate, CPU, RSS/peak, allocation counts where practical, binary size, compile times and dependency graph. Repeat for cache hit/miss, DB pool pressure and failures. Control logging and HTTP connection reuse. Record raw results and uncertainty; no target is currently measured. Load tests are opt-in, target only local/authorized test instances, and bound concurrency and duration.

## 0.2 test additions

- Bounded-wave sibling rollback and probe failure/recovery/dependency propagation; task capacity/cancellation/abort; policy deadline and contract checks; query validation and pagination; real in-process stage capture; JSON equality vs missing pointer; loopback HTTP; cache load/invalidate; SQLite pool and ignored PostgreSQL service smoke.
- CI is configured for `cargo test --workspace --all-targets --all-features` as well as the minimal/default workspace. A separate Ubuntu service job sets a disposable PostgreSQL test URL. Baseline execution and its compilation blocker are recorded above; new HTTP workflow outcomes remain pending.
- `--max-ms` measures HTTP request plus bounded body read, excludes resource startup; in-process includes opt-in trace overhead, loopback includes network and HTTP handling. Do not treat this as production benchmark.
- `--local` verifies real HTTP over 127.0.0.1, not TLS/proxy/public routing. `--all` retains shared app resources during one sequential suite. Protected smoke cases remain skipped, not passed. `--json` includes `report_version: 1`; transport failures use exit 3.
