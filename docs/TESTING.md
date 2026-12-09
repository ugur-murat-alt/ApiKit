# Testing and benchmarks

## Core hardening verification

The core increment uses independent Linux/Windows CI jobs for
`cargo test --locked -p apikit-core --all-targets` and
`cargo clippy --locked -p apikit-core --all-targets -- -D warnings`.
`cargo fmt -p apikit-core --check` runs separately so unrelated formatting or
workspace compile errors do not hide core test outcomes. A failing format
check stays failed; its standard rustfmt output is uploaded for review.
The committed lockfile is Cargo-generated, and build/test/run jobs use `--locked`.

Failure tests cover dropped startup and queued delivery, successful sibling
rollback, actual bounded parallelism, whole-operation deadlines, dropped
shutdown, adapter panic/stop failure, recovery opt-in/timeout/cancellation,
stable published handles, terminal-state protection and unprobed failure
evidence. Task tests cover ownership, lost-report regressions, bounded records,
capacity, fail-fast, panic, escaped child-token cancellation, deadline ties,
scheduler delay and resumable shutdown. Use paused Tokio time and explicit
signals rather than wall-clock sleeps for timing assertions.

Workspace default/all-feature tests, CLI loopback smoke and isolated PostgreSQL
remain separate gates. Passing core tests does not complete them. Current
execution evidence and known blockers are in [VERIFICATION.md](../VERIFICATION.md).
The historical seed sections below describe original coverage and future work;
their old unverified-delivery notes are not current CI results.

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

`test --all` without `--allow-write` is intentionally incomplete (code 2) in the demo because it has a POST case. Tests are source files, not reported as passing: this delivery environment has no Cargo/rustc and DNS access to the Rust package/toolchain hosts failed. Run CI and fix failures before extending public API. Commit generated `Cargo.lock`; switch CI commands to `--locked` after that. Enable a blocking `cargo fmt --all -- --check` after actual rustfmt is run.

## Seed coverage

- Core: dependency ordering, typed registry, required failure rollback, optional degradation, dependency cycle and missing reference, stop order.
- Runtime: JSON validation + problem content type, request IDs, missing authorizer, denial, request timeout, conflicting route patterns.
- CLI: explicit dual opt-in for unsafe methods, reject absolute URLs in in-process mode; CI smoke tests using demo including 404 and 201.

## Next coverage (P0)

Timeout/stop-failure and cancellation tests for adapters; required dependent of failed optional; concurrent start rollback; GET+POST on same path with different access; HEAD authorization; limit paths with content length and streaming/chunked; fail-fast capacity and permit release; malformed JSON, method-not-allowed, path/query errors; request ID propagation; socket loopback test; shutdown and resource cleanup after bind failure; fixture shadowing and skipped-case nonzero status; CLI JSON validation and stable exit codes. Test all failure branches using fake resources before real adapters. Ensure no stdout credentials or raw connection details.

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
- CI invokes `cargo test --workspace --all-targets --all-features` as well as the minimal/default workspace. A separate Ubuntu service job sets a disposable PostgreSQL test URL. These workflows are shipped as source only and have not run.
- `--max-ms` measures HTTP request plus bounded body read, excludes resource startup; in-process includes opt-in trace overhead, loopback includes network and HTTP handling. Do not treat this as production benchmark.
- `--local` verifies real HTTP over 127.0.0.1, not TLS/proxy/public routing. `--all` retains shared app resources during one sequential suite. Protected smoke cases remain skipped, not passed. `--json` includes `report_version: 1`; transport failures use exit 3.
