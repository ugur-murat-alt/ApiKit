# APIKit roadmap

Living implementation contract. Status labels: `seed` = source implemented in initial scaffold but not build-verified; `partial` = limited working-design subset; `planned` = not implemented. No stage can be called complete until its acceptance tests run successfully. P0/P1/P2 refer to priority, not promised dates.

## 0.2.0 delivery and core-hardening checkpoints

This checkpoint supersedes old seed descriptions where they conflict. The original delivery was source-only. Current evidence and remaining CI blockers are recorded in [VERIFICATION.md](VERIFICATION.md); the broader acceptance gates remain unchecked intentionally.

| Workstream | New source | Next exit requirement |
|---|---|---|
| Resource lifecycle | Bounded waves, cancellation-safe coordinator/result handoff, deterministic sibling rollback, separate global startup/shutdown deadlines, panic isolation, current state/reasons, explicit bounded in-place recovery | Automatic recovery/backoff and transition events, facade-level budget configuration, broader soak/failure acceptance; no dynamic registry replacement |
| Policy & request | Named policy access/limits, stricter deadline, shared capacity, bounded trace, query/path validation | Prove concurrent policy behavior, cancellation, normalized protocol errors and streaming |
| Task supervision | Owned JoinSet, owner/task IDs, bounded completion reports with visible eviction, task deadlines, optional sibling cancellation, resumable absolute-deadline drain/abort | Application/resource integration and restart policy; no discovery of arbitrary spawned tasks or hard process-memory guarantee |
| Contract | OpenAPI 3.1 inventory + explicit schemas/operation IDs | Derive macros, full request/response schema conformance, auth schemes, breaking-change gate |
| CLI | Inferred status, JSON pointer assertions, loopback HTTP, duration limit, trace, health, openapi, report_version | Fixture auth/isolation, watch/changed, external live with explicit opt-in, generator and benchmarks |
| Integration | Optional PostgreSQL, SQLite, Moka and reqwest | Verify real adapter CI, SQL migration/transaction helpers, Redis/Valkey + HTTP cache, resilience and egress policies |
| CI | Cargo-generated committed lockfile, locked workspace/feature/CLI/PostgreSQL jobs, independent Linux/Windows core tests and strict Clippy, core rustfmt gate | All workspace gates green, whole-workspace formatting, individual feature matrix, MSRV and performance baseline |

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
- [ ] Harden core resource lifecycle (`partial`): unique names, typed immutable handles, validated DAG, bounded waves, optional degradation, cancellation-safe startup/result delivery, panic isolation, deterministic rollback and reverse shutdown with global budgets. Regression sources cover cancellation/deadline/stop failures. Explicit bounded in-place recovery is implemented; automatic recovery and transition event streams remain open. See [core lifecycle contract](docs/CORE-LIFECYCLE.md).
- [ ] Harden request lifecycle (`partial`): request IDs, deadline, handler concurrency cap, size limits, auth, JSON validation, error mapping, timings. Add validated query/path extractors, consistent 404/405/413/extractor errors, trace stages, request cancellation signals and stream-specific budget.
- [ ] API builder, explicit public/authenticated/permission policy (`seed`), route metadata + diagnostics. Add policy profiles with typed override precedence, fail closed, contract validation and route version/deprecation metadata. Support Axum escape hatch without bypassing mandatory checks silently.
- [ ] Configuration/secrets (`planned`): typed config schema, explicit env/file precedence, separate dev/test/prod, secret redaction and provider abstraction. No hot reload until semantics established.
- [ ] Task supervisor (`partial`): bounded spawning and completion history, named ownership/task IDs, explicit close/cancel, job deadlines, cumulative failure/panic/timeout reporting, optional sibling cancellation and resumable absolute-deadline drain/abort are implemented with Tokio primitives. Application/resource integration and restart semantics remain open; arbitrary detached app tasks are not discovered.
- [ ] Resource budget (`partial`): handler concurrency/timeout/body cap. Add pending request queue limits (if needed), dependency pools, CPU-bound isolation, per-policy budgets, bounded server drain; distinguish logical capacities from actual process memory.
- [ ] Health manager (`partial`): preserve startup evidence separately from current lifecycle snapshots/reasons; bounded on-demand probes and dependency propagation; explicit serialized in-place recovery with post-attempt health verification. Hysteresis, bounded polling, transition events and app-level startup gate remain open. Do not treat liveness as dependency health.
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
