# Testing and benchmarks

## CI verification and targeted local checks

Broad workspace/default/all-feature verification belongs in GitHub CI. For CLI changes, one targeted `cargo test -p apikit-cli` run is sufficient locally when a toolchain is available; expand it only to resolve a concrete failure. Do not repeat check/test/clippy/build loops without new evidence.
The workspace commands below describe verification gates, not commands proven successful by this delivery:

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

`test --all` without `--allow-write` is intentionally incomplete (code 2) in the demo because it includes POST cases, including negative cases. The CLI work adds test source; Cargo/rustc/rustfmt were unavailable locally, so no local passing result is claimed. CI must establish compilation and execution results. Lockfile/toolchain verification is a separate shared workstream; do not invent a lockfile or successful result.

## Seed coverage

- Core: dependency ordering, typed registry, required failure rollback, optional degradation, dependency cycle and missing reference, stop order.
- Runtime: JSON validation + problem content type, request IDs, missing authorizer, denial, request timeout, conflicting route patterns.
- CLI foundation: explicit dual opt-in for unsafe methods, reject absolute URLs; demo exercises 404 and 201. The CLI runner additions below supersede the original status-only/shared-suite description.

## Next coverage (P0)

Timeout/stop-failure and cancellation tests for adapters; required dependent of failed optional; concurrent start rollback; GET+POST on same path with different access; HEAD authorization; limit paths with content length and streaming/chunked; fail-fast capacity and permit release; malformed JSON, method-not-allowed, path/query errors; request ID propagation; socket loopback test; shutdown and resource cleanup after bind failure; fixture shadowing and skipped-case nonzero status; CLI JSON validation and stable exit codes. Test all failure branches using fake resources before real adapters. Ensure no stdout credentials or raw connection details.

## Test runner evolution

- In-process: Tower ServiceExt executes the real application middleware/state without a socket. Tests assert status, JSON pointers, response headers, Content-Type, offline response schemas and optional latency budgets. An expected negative status may pass; it is not called an HTTP success.
- Local: each case owns an ephemeral loopback HTTP/1 connection, a real client and bounded cleanup. Deadline/cancellation regression tests verify pending handlers are dropped. TLS/proxy/external routing are outside this mode.
- Live: not implemented. No test command accepts an external URL or automatically probes third-party services.
- Watch/changed: explicit complete dependency maps may narrow one-shot runs; unknown/shared/deleted inputs fall back to all cases. Launcher watch polls/debounces, rebuilds fresh, runs the full suite and discards obsolete results. It finishes/reaps current work before replacement; process timeout is not rollback.
- Contract tests: registered positive success schemas and explicit negative response schemas are supported. Fixture inputs still reach real extractors and authorization middleware; request schemas must not preempt negative tests. Automatic property-based/schema-derived scenario generation remains planned.
- Fault tests: deterministic failing/slow resources, connection drops, retry saturation and cancellation; local containers only for opt-in real DB/cache CI jobs. No uncontrolled remote fault injection.

## Benchmark design

Compare bare Axum vs APIKit with identical endpoint, payload, auth, logging, size/concurrency limits and workload. Separately measure minimal abstraction overhead. Use release builds with documented rustc/dependency versions, hardware and runtime threads; warm-up, multiple trials, p50/p95/p99, throughput, error rate, CPU, RSS/peak, allocation counts where practical, binary size, compile times and dependency graph. Repeat for cache hit/miss, DB pool pressure and failures. Control logging and HTTP connection reuse. Record raw results and uncertainty; no target is currently measured. Load tests are opt-in, target only local/authorized test instances, and bound concurrency and duration.

## 0.2 test additions

- Bounded-wave sibling rollback and probe failure/recovery/dependency propagation; task capacity/cancellation/abort; policy deadline and contract checks; query validation and pagination; real in-process stage capture; JSON equality vs missing pointer; loopback HTTP; cache load/invalidate; SQLite pool and ignored PostgreSQL service smoke.
- CI defines `cargo test --workspace --all-targets --all-features` as well as the minimal/default workspace. A separate Ubuntu service job uses a disposable PostgreSQL test URL. Consult actual workflow results for execution evidence; source presence is not a green run.
- `--max-ms` measures HTTP request plus bounded body read, excludes resource startup; in-process includes opt-in trace overhead, loopback includes network and HTTP handling. Do not treat this as production benchmark.
- `--local` verifies real HTTP over 127.0.0.1. Legacy `run(api)` retains shared resources; `run_with_factory` creates a fresh lifecycle for each runnable case. Registered credential fixtures use the real authorizer; protected routes without positive fixtures remain skipped. `--json` retains `report_version: 1`; runtime failures use exit 3 and assertions survive simultaneous teardown errors.

## CLI runner regression coverage

The new CLI unit/integration sources cover:

- Fresh in-memory resources for two writes using the same ID; cleanup before the next case and rechecking each factory's isolation attestation.
- Real authorization middleware for valid/missing/rejected credentials in process and over loopback; denied requests do not enter the handler.
- Malformed JSON, semantic validation failures and explicit negative statuses reaching the actual router; registered success schemas do not apply to error responses or implicit HEAD bodies.
- Response-contract mismatches despite HTTP 200; simultaneous status/header/JSON/schema failures; runtime and cleanup error precedence with preserved `failures`/`lifecycle_errors` and overlapping `assertion_failed` count.
- Missing secret preflight before any writes; version/ID/schema errors before resource I/O; skipped/empty suites remaining nonzero; all runnable cases receiving startup-failure outcomes.
- Redaction and route-pattern reports, bounded response capture, unsupported header controls, explicit JSON null, invalid pointers, local schema references and schema size/depth limits; actual test report conformance to the committed [v1 schema](../crates/apikit-cli/schemas/report-v1.schema.json).
- Exact changed-file selection and conservative fallbacks; launcher argument/report/artifact validation and bounded file fingerprints, including same-size edits and deleted files.

Usage, supported JSON schemas, watch behavior and requested upstream contracts are specified in [CLI-RUNNER.md](CLI-RUNNER.md). No test count or pass rate is asserted until the relevant CI output is available.
