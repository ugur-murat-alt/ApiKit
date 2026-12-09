# APIKit roadmap

Living implementation contract. Status labels: `seed` = source implemented in initial scaffold but not build-verified; `partial` = limited working-design subset; `planned` = not implemented. No stage can be called complete until its acceptance tests run successfully. P0/P1/P2 refer to priority, not promised dates.

## 0.2.0 delivery checkpoint (source implemented, build unverified)

This checkpoint supersedes old seed descriptions where they conflict. The original acceptance gates remain unchecked intentionally; no compiler/test execution is available in the delivery environment.

| Workstream | New source | Next exit requirement |
|---|---|---|
| Resource lifecycle | Bounded wave startup, sibling rollback, on-demand probes, propagated dependency health, probe/stop gate | Prove timeout/parallelism bounds, cancellation-safe full startup, driver recovery, global startup/drain deadlines |
| Policy & request | Named policy access/limits, stricter deadline, shared capacity, bounded trace, query/path validation | Prove concurrent policy behavior, cancellation, normalized protocol errors and streaming |
| Task supervision | Owned JoinSet/cancellation/reap/drain/abort | App integration, failure reporting hooks and supervised resource shutdown |
| Contract | OpenAPI 3.1 inventory + explicit schemas/operation IDs | Derive macros, full request/response schema conformance, auth schemes, breaking-change gate |
| CLI | Registered fixtures; per-case factory; env auth/headers; offline response schema; v1 reports; owned HTTP/1 loopback; conservative changed selection; supervised watch foundation | CI verification, automatic dependency analysis, lifecycle cancellation contract, external live opt-in, generator and benchmarks |
| Integration | Optional PostgreSQL, SQLite, Moka and reqwest | Verify real adapter CI, SQL migration/transaction helpers, Redis/Valkey + HTTP cache, resilience and egress policies |
| CI | Base and all-feature compilation/tests, loopback smoke, isolated PostgreSQL service smoke | First green run; lockfile, rustfmt, clippy, individual feature matrix and performance baseline |

## CLI/test runner scoped increment (2026-12-09)

Implementation stays in `crates/apikit-cli`, with a disposable quickstart demonstration. Existing core and HTTP public APIs are consumed without modification. `run_with_factory` owns a fresh lifecycle per case; legacy `run(Api)` remains explicitly shared. Missing coverage and disabled/write-gated cases remain non-green. Expected negative statuses use the actual router and middleware.

Response schemas use an offline Draft 2020-12 validator. The changed selector narrows only an explicitly complete map; watch rebuilds serially and uses full-suite fallback. This does not complete all P0 tooling or establish a performance result. Usage, report semantics, limitations and requested upstream contracts are in [docs/CLI-RUNNER.md](docs/CLI-RUNNER.md). Local Rust tools were unavailable; verification evidence belongs to the PR's CI results.

## Product principles

1. API-first, contract-first, type-safe, explicit policies, automated checks, backward compatibility.
2. API developers describe behavior; shared standards are infrastructure. Domain rules are never inferred.
3. Start with REST/JSON; transport-neutral resource lifecycle and policy definitions must allow future transports.
4. Use Axum/Tower/Hyper/Tokio/Serde, SQLx, Moka, Redis/Valkey etc. rather than reimplementing proven drivers and algorithms.
5. Optional integrations are independently compiled/activated; no mandatory DB, cache, Redis, OIDC, metrics exporter or cloud service.
6. No hidden I/O on app construction, unbounded fan-out, blanket retries, blanket caches, implicit destructive migrations or background tasks without owners.
7. APIKit is not a full-stack framework, ORM, HTTP engine, crypto library, scheduler cluster or microservice orchestrator.

## Phase 0: foundation and verification (P0)

- [ ] Verify all seed code with Cargo stable, fmt, clippy, unit/integration tests, Linux/Windows CI; commit lockfile; establish MSRV and license/name decision.
- [ ] Harden core resource lifecycle (`seed`): unique names, typed handles, dependency cycle/missing detection, deterministic order, optional degradation, startup rollback, reverse shutdown, bounded adapter operation. Add timeouts/cancellation and stop-failure tests. Bounded parallel startup and on-demand probes are now seeded. Add cancellation-safe coordination across the entire startup, automatic recovery and transition events.
- [ ] Harden request lifecycle (`partial`): request IDs, deadline, handler concurrency cap, size limits, auth, JSON validation, error mapping, timings. Add validated query/path extractors, consistent 404/405/413/extractor errors, trace stages, request cancellation signals and stream-specific budget.
- [ ] API builder, explicit public/authenticated/permission policy (`seed`), route metadata + diagnostics. Add policy profiles with typed override precedence, fail closed, contract validation and route version/deprecation metadata. Support Axum escape hatch without bypassing mandatory checks silently.
- [ ] Configuration/secrets (`planned`): typed config schema, explicit env/file precedence, separate dev/test/prod, secret redaction and provider abstraction. No hot reload until semantics established.
- [ ] Task supervisor (`partial`): bounded spawning, task ownership, cancellation, drain and failure reporting; use CancellationToken/TaskTracker or appropriate Tokio primitives; no detached tasks by default.
- [ ] Resource budget (`partial`): handler concurrency/timeout/body cap. Add pending request queue limits (if needed), dependency pools, CPU-bound isolation, per-policy budgets, bounded server drain; distinguish logical capacities from actual process memory.
- [ ] Health manager (`partial`): startup snapshot + liveness; on-demand readiness and per-resource probes are seeded; add startup gate, hysteresis, bounded polling, privacy. Do not treat liveness as dependency health.
- [ ] Macros (`planned`): `#[endpoint]`, `ApiModel`, validation derive/adapter, `routes!`, compile-time diagnostics for explicit access and incompatible definitions; use builder as canonical implementation. Macro tests (trybuild). No unstable compiler APIs.
- [ ] OpenAPI (`partial`): generate from single route/schema registry, use established generator/adapter (evaluate utoipa/aide); request/response/error schemas, auth, operation IDs, versioning; specification export and lint. No manual duplicate contract.
- [ ] CLI + test runner (`partial`): `routes`, `check`, `doctor`, `call`, `test`, `serve` seed. Test inventory, fixture registration, in-process path, status assertions, safe skip and JSON exit codes. Extend to local ephemeral server + live HTTP, request auth via secret references, headers, schema/body assertions, negative cases, fixture isolation, timing and coverage. Add `trace`, `health`, `dev`, `new`, `add`, `generate`, `watch` (including changed-route test selection with conservative full-test fallback), `openapi`, `build`, `bench`, `migrate`. No fake successes for skipped tests.

**Exit gate:** verified build, complete startup/shutdown/rollback and deny-by-default policy tests; reproducible quickstart with no external services; in-process plus real loopback test; versioned JSON reports; benchmark baseline; documented limitations. P0 acceptance is more important than crate count.

## Phase 1: integrations and production behavior (P1)

- [ ] Resilience policy: bounded retry only for explicitly repeatable operations, backoff+jitter, deadline propagation, circuit breakers per dependency, bulkheads, load shedding/backpressure, degraded mode; reuse Tower where appropriate. Test outages, retry budgets, no retry storms.
- [ ] SQLx adapter: PostgreSQL and SQLite seeded, MySQL next; multiple named typed pools, acquisition and statement/transaction deadlines, lifecycle hooks, health, explicit migration CLI, transaction helpers, connection budgets. Use driver-native types; no generic query language or ORM.
- [ ] Cache modules: HTTP caching (RFC 9111/ETag/304, Vary), memory Moka seeded (TTL/TTI, weighted capacity, singleflight), Redis/Valkey (shared cache, namespaced keys, pool/client), optional L1/L2 composition, cache-aside, invalidation, stale-while-revalidate. Disabled by default; explicit privacy/scope, freshness, invalidation and failure policy. Test authorization isolation and stampedes.
- [ ] HTTP client adapter: reqwest/rustls seed, connection reuse, deadlines, cancellation, controlled redirects/egress, request metadata propagation; separate inbound and outbound policy.
- [ ] Authentication adapters: verified identity/principal, API key and OIDC/JWT verification (issuer/audience/expiry/algorithms/key rotation), permission decisions, object/tenant authorization hooks, secret rotation, optional CORS. Do not write crypto.
- [ ] Rate limiting: bounded cardinality; per-principal/per-policy/global quota, local and distributed optional adapters, explicit overload response, trusted proxy rules.
- [ ] Idempotency: opt-in keys scoped by tenant/principal/operation, request fingerprint and collision handling, atomic claim/replay state, expiry, storage adapter; explicit handling of unknown outcome. No universal exactly-once claim.
- [ ] Observability: structured stage timings, tracing spans/context, metrics (RPS, P50/P95/P99, errors, CPU/RAM where observable, pool/cache counters), optional OpenTelemetry/Prometheus. Avoid raw secrets and unbounded labels.
- [ ] Standard data helpers: cursor and offset pagination, limits, stable order, typed filter/sort; query semantics remain app-owned.
- [ ] Contract compatibility: OpenAPI snapshots and breaking-change checks (evaluate oasdiff), CI gating, version/deprecation workflow.
- [ ] Audit trail: opt-in structured actor/action/outcome, redaction, persistence adapter, correlation. Integrity guarantees explicit; not regular debug logs.
- [ ] Test harness: per-case setup/teardown, fresh test resources, real database integration fixtures, negative authorization and validation cases, schema/property-based testing, fault injection and replayable reports; do not treat OpenAPI success as domain correctness.
- [ ] SDK generation for Rust/TypeScript and additional languages via existing tooling where feasible; validate generated client against contract.

**Exit gate:** real adapter integration tests in CI; bounded failure behavior; no hidden dependencies; resource budget/load tests; compatibility checks; audited auth/cache/idempotency decisions. Compare bare Axum and APIKit with equivalent behavior.

## Phase 2: optional advanced modules (P2)

- [ ] WebSocket/SSE: connection lifetime, per-client queue and slow consumer handling, cancellation, stream-specific auth/quotas, heartbeat, shutdown; no default caching.
- [ ] gRPC (Tonic): share resource lifecycle/policies, preserve transport-specific semantics. REST remains first-class.
- [ ] Background jobs: supervised bounded workers, scheduling semantics, retries/idempotency; optional persistent queue adapter only when justified.
- [ ] Event bus/webhook adapters: delivery verification, signing via proven crypto, retries/deadlines, event versioning; explicit delivery guarantees.
- [ ] Transactional outbox: atomically persist business change and outbox event in the same DB transaction, at-least-once dispatcher, deduplication.
- [ ] Object storage adapter with resource lifecycle, upload bounds and presigned access via existing clients.
- [ ] Plugin interface: Rust traits + explicit registration/feature flags first. No unstable Rust ABI dynamic libraries or arbitrary runtime code loading without a separately reviewed protocol.
- [ ] Advanced tooling: scaffold profiles, CI/SDK integration, contract diff, test reports (JSON/JUnit), measured incremental/watch workflow, benchmark regression detection.

## Phase 3: stable 1.0

- [ ] API/semver and MSRV policy, release automation, signed/reproducible artifacts where practical, license and name checks, changelog, migration guides and stable public docs.
- [ ] Security review and dependency audits; threat model, safe configuration examples, responsible disclosure channel.
- [ ] Stress/soak and dependency-failure scenarios; CPU/RAM/binary-size/dependency graph measurements. Publish raw benchmark methodology and results.
- [ ] Public APIs audited for explicit failure states and optional module isolation. Fix or document every known blocker before claiming production-ready.

## Performance acceptance targets (hypotheses, not measured)

- Reduce recurring infrastructure code by >=80% on comparable reference apps.
- <3% throughput loss and <5% P99 latency increase versus equivalent bare Axum; also publish minimal baseline overhead and confidence/variance. Do not compare feature-rich APIKit against a behaviorless handler as proof of equivalence.
- Disabled optional integrations have no runtime work; ensure feature-tree and binary-size measurements (Cargo feature unification may still bring dependencies transitively).
- No unbounded framework-owned queues, tasks, caches or retries. No universal guarantee about application code, OS or allocator RSS.
- Validate compiler diagnostics, latency and failure semantics, not just line counts. Reject abstraction that materially worsens reliability or cannot be measured.
