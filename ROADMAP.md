# APIKit roadmap

## Current CLI increment — ADR 0014

Base: main `6c45df0`, after PR #12. The existing launcher and embedded runner now cover project/module/endpoint generation, minimal/SQL/enterprise templates, explicit build and development reload, named authorized read-only live tests, shared SecretProvider credentials, isolated fixture setup/teardown and opt-in SQLx migration commands. [ADR 0014](docs/adr/0014-cli-development-workflows.md) records decisions and limits; [CLI-RUNNER](docs/CLI-RUNNER.md) documents use. Generated projects are compiled and executed in dedicated Linux/Windows CI jobs. Current-head results are separate from the successful PR #12 baseline and are recorded in [VERIFICATION.md](VERIFICATION.md).

SDK generation, contract compatibility and core performance are deliberately outside this increment. Production writes remain blocked by default; live writes and production migration apply are rejected. P0/P1 acceptance and package publication remain open.

## Historical integration — PRs #9, #10 and #11

The integration branch combines verified authentication (ADR 0011), traffic coordination (ADR 0012) and observability/audit/managed outbound (ADR 0013) on merged PR #8, main `82c80d3`. No new product workstream is introduced. PrincipalContext supplies traffic scope and audit identity; the existing request coordinator owns admission, global quota, verification, authorization, scoped quota, cache/idempotency and response accounting under one OperationContext. Same-request trace context reaches managed HTTP and OIDC without a second lifecycle.

SQL helpers, CacheAside/HttpCache and ResilienceManager now have explicit bindings to the existing finite observation contracts. Traffic bindings reuse `Api::metrics`; successful cache bypasses are not reported as load failures. Source tests and independent source-PR successes are distinct from the combined revision's CI evidence. See [the integration ledger](docs/INTEGRATION-PRS-9-10-11.md) and [VERIFICATION.md](VERIFICATION.md).

Living implementation contract. `Implemented` describes a bounded capability present in code; `partial` retains the listed gaps; `planned` means no implementation. Finishing this integration does not complete P0/P1 or establish production readiness.

## Historical 0.2 integration checkpoint — PRs #1–#7

The earlier integration combined PRs #5 (data/cache), #6 (configuration/secrets/resilience), and #7 (macros/contracts/CLI) on merged PR #4, `main` at `f2a9be8`. It adds no product workstream. All three source heads passed independent CI; the combined revision has its own checks. [VERIFICATION.md](VERIFICATION.md) records source evidence, current-head verification and the historical eight-job #1–#3 integration. The committed lockfile, optional features and all validation gates belong to one workspace. See the [integration ledger](docs/INTEGRATION-PRS-5-6-7.md).

| Workstream | Implemented slice | Still partial or pending |
|---|---|---|
| Resource lifecycle | Bounded DAG waves; required/optional behavior; cancellation-safe startup handoff and sibling rollback; separate global startup/cleanup deadlines; reverse shutdown; panic/stop-failure reporting; current state snapshots; explicit one-attempt in-place recovery | Automatic recovery/backoff, replacement of failed-start handles, transition-event stream, polling/hysteresis and stress/soak validation |
| HTTP lifecycle and policy | One coordinator for managed methods and 404/405 fallbacks; application → shared profile → endpoint admission; restrictive typed overrides; one absolute request deadline; cooperative cancellation; correlated 404/405/413/extractor problems; native HEAD semantics | Response-stream/connection/CPU budgets, bounded server drain, automatic propagation through raw driver escape hatches, complete policy inventory export and transport disconnect guarantees |
| Task supervision | Owned/named bounded tasks; stable IDs; bounded completion details and visible eviction; panic/timeout/abort distinction; opt-in sibling cancellation; resumable shutdown with absolute deadlines | Whole-application supervisor integration, restart policy, blocking-work isolation and process-memory bounds |
| CLI/test runner | One runner for in-process, owned loopback and named authorized read-only live targets; per-case factory with bounded setup/teardown requests; shared SecretProvider credentials; response assertions; additive v1 reports/stable exits; new/add/generate profiles, build/dev/watch and explicit SQLx migrate | Compiler-derived dependency maps, dependency-aware watch narrowing, production TLS/proxy acceptance, transactional fixtures, automatic property/fault generation and bench |
| Contract | Optional endpoint/model macros; typed Draft 2020-12 schemas and status/media registry; OpenAPI 3.1 security metadata; CLI registered response checks | Broader extractors, complete runtime schema enforcement and breaking-change gate |
| Optional adapters | Integrated PostgreSQL/SQLite/MySQL, SQLx migration/transactions, Moka/Redis/Valkey scoped cache-aside/L1-L2; legacy reqwest plus explicit managed outbound egress, body/capacity/deadline and resilience binding | Automatic native-resource provider adoption, production TLS/DNS/failure acceptance and HTTP2/live-socket pooling |
| Verification | Linux/Windows default/all-feature/no-default/Clippy gates; source formatting/locked solution; CLI scenarios; 31 feature combinations; isolated PostgreSQL/MySQL/Redis/Valkey jobs and trybuild | Current combined-head results in VERIFICATION; supported MSRV, dependency/license audit, benchmarks, memory measurements and package-name/publication decision |

### Completed implementation slices

These capabilities are implemented and have upstream regression evidence; their integration results are tracked separately in [VERIFICATION.md](VERIFICATION.md):

- [x] Combine all three increments and verify cross-crate cancellation/cleanup, protocol/schema inference, locked dependencies and existing regression suites in Linux/Windows CI. This closes the integration slice, not the wider P0 phase.

- Core startup cancellation/result ownership, global deadlines, successful-sibling rollback, shutdown continuation and state/recovery races; bounded task identities, outcomes and shutdown ownership. See [CORE-LIFECYCLE.md](docs/CORE-LIFECYCLE.md) and ADR 0006.
- Restrictive endpoint limits and shared profile capacity; method/HEAD/nested-router policy binding; request cancellation and dependency-future deadlines; safe RFC 9457 normalization. See [V0.2-GUIDE.md](docs/V0.2-GUIDE.md) and ADR 0007.
- Registered fixtures, isolated factory lifecycles, authenticated/negative requests through real middleware, offline response checks, report/exit contracts and fresh-build watch behavior. See [CLI-RUNNER.md](docs/CLI-RUNNER.md) and ADR 0003.

The integration additionally checks the boundaries between these capabilities: facade ownership after core startup, cancellation and cleanup ordering, CLI route/status/schema inference, and shared dependency/CI/documentation consistency. A task is not marked verified solely because a regression source exists.

## Product principles

1. API-first, contract-first, type-safe, explicit policies, automated checks, backward compatibility.
2. API developers describe behavior; shared standards are infrastructure. Domain rules are never inferred.
3. Start with REST/JSON; transport-neutral resource lifecycle and policy definitions must allow future transports.
4. Use Axum/Tower/Hyper/Tokio/Serde, SQLx, Moka, Redis/Valkey etc. rather than reimplementing proven drivers and algorithms.
5. Optional integrations are independently compiled/activated; no mandatory DB, cache, Redis, OIDC, metrics exporter or cloud service.
6. No hidden I/O on app construction, unbounded fan-out, blanket retries, blanket caches, implicit destructive migrations or background tasks without owners.
7. APIKit is not a full-stack framework, ORM, HTTP engine, crypto library, scheduler cluster or microservice orchestrator.

## Phase 0: foundation and verification (P0)

- [ ] Verification and release baseline (`partial`): combined Linux/Windows/default/all-feature/no-default checks, Clippy, locked resolution, formatting, CLI scenarios and PostgreSQL service tests passed. The independent optional-feature matrix and service gates are present; current combined-head results remain separate. Supported MSRV, dependency/license audit, performance baseline and package-name/publication decision remain open. Combined CI success does not establish release readiness.
- [ ] Resource lifecycle (`partial`): DAG validation, typed handles, bounded waves, cancellation-safe startup, global startup/shutdown budgets, deterministic rollback, failure-safe cleanup and state snapshots are implemented. Explicit in-place recovery is implemented; automatic recovery/restart, state event delivery and stress/soak gates remain open.
- [ ] Request lifecycle (`partial`): request IDs, single deadline, authorization, global/profile/endpoint capacity, body limits, validated JSON/query/path, normalized protocol errors, bounded traces and cooperative cancellation are implemented. Response-stream lifetime, network-disconnect coverage and blocking/CPU isolation remain open.
- [ ] API builder/policy (`partial`): explicit access, fail-closed missing-provider/profile checks, typed restrictive overrides, route inventory, version/deprecation and contract validation are implemented. Complete resolved-policy export and an audited Axum escape-hatch contract remain open; lower-scope limits never relax authorization.
- [ ] Configuration/secrets (`partial`): programmatic bounded `Config` and CLI environment credential references/redaction exist. Shared typed settings, explicit JSON file/profile/environment precedence, and a deadline-bound secret-provider contract with env implementation and opt-in redaction are implemented in source (ADR 0008); the CLI uses this provider contract (ADR 0014); rotation, additional providers and application-specific config schemas remain open. No hot reload.
- [ ] Task supervisor (`partial`): bounded ownership/admission, names/IDs, cancellation, deadlines, drain/abort and bounded outcome records are implemented. Whole-app ownership, resource-supervisor wiring and restart/blocking-work policy remain open; arbitrary spawned tasks are not discovered.
- [ ] Resource budget (`partial`): non-waiting global/profile/endpoint admission, request deadline/body cap and global resource startup/cleanup budgets exist. Opt-in dependency-operation capacity and load shedding are implemented in source (ADR 0008); driver capacity auto-sizing, CPU/stream limits and bounded server drain remain open. Request, secret, resilience and adapter operations share the same deadline/cancellation primitive; pool and logical-operation limits remain distinct. Logical capacities do not establish a process-memory limit.
- [ ] Health manager (`partial`): startup evidence, on-demand probes, dependency propagation, explicit unprobed status and bounded in-place recovery exist. Polling/hysteresis and automatic recovery policy remain open. Liveness is not dependency health; CLI unprobed evidence stays incomplete.
- [ ] Macros (`partial`): opt-in `#[endpoint]`, `ApiModel` + Schemars derive, explicit validation adapter, typed `routes!` and trybuild fixtures. Builder remains canonical; unsupported signatures use the builder. Richer extractor/response shapes and macro hygiene extensions remain open; current CI evidence is tracked separately.
- [ ] OpenAPI (`partial`): single route/schema inventory exports OpenAPI 3.1 with typed request/response schemas, named path and object-query metadata, explicit error/status/media and bearer/header-key schemes; CLI consumes standalone Draft 2020-12 schemas. Complete runtime schema enforcement, broader parameter encodings, auth schemes, linting and compatibility checks remain open.
- [ ] CLI/test runner (`partial`): `routes`, `check`, `doctor`, `health`, `call`, `test`, `trace`, `openapi`, `serve`, fixture inventory, per-case factory isolation, credential references, negative cases, body/header/schema checks and report/exit semantics are implemented. Loopback, conservative `--changed` selection and bounded serial launcher `watch` exist. ADR 0014 adds explicit read-only live transport, provider-backed credentials, bounded isolated setup/teardown requests, generators, `dev`, standalone `build` and `migrate`. Compiler-derived dependencies, transactional fixture adapters and `bench` remain planned. Skipped/empty/failed runs must remain non-green.

**Exit gate remains open:** combined builds, lifecycle/policy regressions, service-free quickstart, in-process/loopback checks and versioned JSON reports are now verified. The remaining P0 workstreams, MSRV/release decisions and benchmark acceptance still require completion. Source completeness, package count or CI success alone cannot substitute for the whole gate.

## Phase 1: integrations and production behavior (P1)

Adapter increment: see [ADR 0009](docs/adr/0009-data-cache-adapters.md) and [data/cache guide](docs/DATA-CACHE.md). Source heads passed their own committed-lock and service checks. The combined revision is checked separately; parent phase and remaining production acceptance boxes stay open.

- [ ] Resilience policy (`partial`): source includes explicit repeatability, bounded attempts, exponential equal jitter, absolute deadline/cancellation, per-dependency circuit breakers, fail-fast bulkheads, static dependency policies and resource-owned close/drain (ADR 0008). Adapters can explicitly reuse the same operation context. Automatic driver adoption/outbound propagation, degraded-mode policies, cross-process retry budgets and production stress/soak remain open.
- [ ] SQLx adapter: native PostgreSQL/SQLite/MySQL pools, bounded helpers and explicit programmatic migrations implemented (exact revision evidence in VERIFICATION); multiple named typed pools, acquisition and statement/transaction deadlines, lifecycle hooks, health, explicit migration CLI, transaction helpers, connection budgets. Use driver-native types; no generic query language or ORM.
- [ ] Authentication adapters (`partial`): ADR 0011 implements verified immutable PrincipalContext/tenant types, API key via SecretProvider, asymmetric JWT and pinned OIDC discovery/JWKS with explicit issuer/audience/expiry/algorithm/key-use validation and bounded rotation. All-of role/permission/tenant route policy and authoritative resource/owner checks, legacy Authorizer compatibility, exact allowlist CORS and runtime-derived OpenAPI are implemented. Provider rotation is observed per API-key resolution; OIDC key rotation obeys TTL/cooldown. Real issuer/TLS integration, online revocation/entitlement refresh, multiple issuers, opaque tokens, sessions/login/PKCE, audits and operational stress remain open. No custom crypto or identity server.
- [ ] HTTP client adapter (`partial`): native reqwest/rustls compatibility adapter retained; additive managed named destinations, validated DNS/pinned private services, independent request and HTTP/1 exchange capacities, bounded body/headers, explicit same-origin redirects, W3C propagation, shared deadline/cancellation and opt-in existing resilience are implemented (ADR 0013). Managed mode disables idle pooling/native retries; production network/TLS evidence, HTTP2 and reusable pools with auditable live-socket limits remain open. Inbound access and outbound egress are separate policies.
- [ ] Observability (`partial`): existing spans/stage traces now share typed bounded W3C context; finite operation catalogs provide count, active, outcomes, errors and latency histograms with cumulative P50/P95/P99 bucket estimates. SQL pool/cache/resilience/lifecycle observation contracts with explicit SQL/CacheAside/Resilience bindings, finite traffic outcomes, optional Prometheus exposition and native OpenTelemetry API instruments/context/span helpers are implemented (ADR 0013). Interval RPS/windowed quantiles use exported counters/buckets. No automatic exporter/provider/server, arbitrary identity labels or queues; automatic raw-driver instrumentation, CPU/RAM, SDK transport acceptance and measured overhead remain open.
- [ ] Cache modules (`partial`): Moka, scoped Redis/Valkey, optional L1/L2 and CacheAside remain the data foundation. ADR 0012 adds opt-in origin HTTP caching: bounded full-200 GET/HEAD, explicit public/tenant/principal scope, configured Vary, ETag/304, Date/Age freshness and exact invalidation. Unknown-length/no-cache/no-store/unsupported responses conservatively bypass; conditional handling on bypass paths remains application-owned. Proxy completeness, stale-while-revalidate, cross-process invalidation/coherence and production stress remain open.
- [ ] Rate limiting (`partial`): explicit global ingress, shared policy, endpoint and verified-principal fixed-lifetime quotas; bounded non-evicting coordination admission over Moka or optional Redis/Valkey, atomic CAS, 429/no-store/rounded conservative Retry-After and fail-closed failures (ADR 0012). Sliding-window fairness, distributed durability acceptance and proxy/IP-based policies remain open; headers never assert identity.
- [ ] Idempotency (`partial`): opt-in tenant/principal/operation-scoped atomic claim, SHA-256 exact request fingerprint, bounded completed replay with TTL, persistent pending/unknown state, fenced explicit reconciliation and request-budget/Once resilience integration (ADR 0012). No automatic handler replay, claim takeover or exactly-once claim. Transactional business-ledger/outbox coupling, durable failover acceptance and crash/restart reconciliation remain open.
- [ ] Standard data helpers: cursor and offset pagination, limits, stable order, typed filter/sort; query semantics remain app-owned.
- [ ] Contract compatibility: OpenAPI snapshots and breaking-change checks (evaluate oasdiff), CI gating, version/deprecation workflow.
- [ ] Audit trail (`partial`): typed actor/action/resource/outcome, issuer-safe verified-principal factory and trace correlation; bounded opaque identifiers and default delivery/Debug redaction; optional AuditSink append/flush contract with explicit buffered/durable receipts, fail-fast capacity, OperationContext, ResourceGraph shutdown and supervised-task usage are implemented (ADR 0013). No default store/queue/retry; persistence implementation, retention/access isolation, transactional coupling and integrity guarantees remain adapter/application work.
- [ ] Test harness (`partial`): per-case setup/teardown request sequences, fresh test resources, negative authorization/validation cases and replayable v1 reports are implemented. Real database fixture adapters, transactional isolation, property-based generation and fault injection remain broader work; do not treat OpenAPI success as domain correctness.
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
- [ ] Advanced tooling (`partial`): minimal/SQL/enterprise scaffold profiles and generated-project CI are implemented (ADR 0014). SDK integration, contract diff, JUnit, measured incremental/watch workflow and benchmark regression detection remain open.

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
