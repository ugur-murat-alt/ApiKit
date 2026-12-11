# ADR 0020: Typed infrastructure composition and application ergonomics

Status: implemented bounded slice; exact candidate verification is recorded in
[VERIFICATION](../../VERIFICATION.md).
Date: 2026-12-10.
Baseline: `c59de8cda0474919a5ea8191118689716cd62321`, main after merged PR #20.

## Context

The reference application exposed repeated connection/provider wiring, string
resource names, callback error side channels and a temporary audit sink used only
to obtain a redacted record. APIKit should reduce infrastructure code in its
consumers. Reducing the framework's own source size is not the objective. A
solution must work for minimal, SQL and enterprise applications while retaining
native drivers and the existing ownership/security contracts.

## Decisions

1. Add a build-time `Infrastructure` context sharing an explicitly supplied
   `SecretProvider` and optional existing `Metrics`. Its methods construct the
   ordinary Api, native SQL/Redis adapters, API-key verifier, ResilienceResource
   and cache resource specs. It starts no I/O and retains no independent runtime
   registry, lifecycle, task, provider router or dependency injection engine.
   Minimal APIs continue to use `Api::new` without these options.
2. Add `ResourceKey<T>` to the existing core registry. A key is a typed name,
   not an owner. `key.spec(adapter)` checks the adapter output at compile time;
   `depends_on_key` records the expected handle TypeId for graph preflight before
   any resource starts. Dependencies remain explicit, and adapters receive only
   their declared registry subset. Dynamic names and legacy string APIs remain.
3. Bind CacheAside/LayeredCache through ordinary ResourceSpec dependencies. The
   same bounded cache implementation and native stores perform the work. L1/L2
   TTL checks and strict default failure policy remain. Stopping a CacheAside
   resource closes admission; accepted operations retain their caller's budget.
   No detached loaders, second drain owner or invented positive health probes.
4. Add `RoutePolicy` to reuse limits, typed authorization and optional traffic
   settings in one registration method. It fills the same `Registered` fields
   as the existing route methods. Explicit endpoint access, named profile limits,
   authorization before cache/replay and all validation remain authoritative.
   This is build-time reuse, not a new policy resolver on the request path.
5. Add defaulted `Resource::start_with_context` and `recover_with_context` hooks.
   The graph passes the same existing bounded operation deadline and a child
   cancellation signal. Legacy implementations delegate unchanged. Providers
   consume the remaining operation budget; native completion still transfers
   successful handles to the graph before cancellation/rollback decisions.
   A post-completion deadline check must not discard an unregistered handle.
6. SQL and Redis accept explicit `SecretRef`/provider constructors alongside the
   existing environment constructors. Resolution occurs at startup, and Redis
   resolves again during its existing in-place recovery. Pool credentials are
   not hot-swapped and published handles are not replaced. Errors are categorical;
   native driver copies remain outside SecretValue's zeroization guarantee.
   Existing environment-only Postgres/Mysql/RedisCacheResource concrete types
   retain their original auto-trait contracts. Provider/native-hook constructors
   return additive configured resource types, so arbitrary callback/provider
   state does not silently weaken an existing public type's unwind guarantees.
7. Expose trusted native SQL connection/pool customization. PostgreSQL/MySQL
   verified TLS, disabled SQL statement logging and PoolBudget are applied after
   hooks. SQLite memory lifetime and pool limits remain enforced. Native hooks
   are cooperative application code, not a sandbox: do not select tenants from
   requests in connection-global settings. Migration TLS and approval stay intact.
8. Add `transaction_*_typed` returning `TransactionError<E>` and extend
   `TransactionFuture` with a defaulted error parameter. The shared implementation
   returns `Body(E)` only after confirmed rollback. SQL acquisition/budget,
   `RollbackUnconfirmed` and `CommitOutcomeUnknown` retain their own variants and
   precedence. Old helpers preserve their return types and observation semantics.
   There is no blanket retry or claim of exactly-once execution.
9. Add `CacheAside::get_or_try_load` with `CacheLoadError<E>`. Cache infrastructure
   failures and loader errors remain distinct, loader errors are not stored, and
   strict cache-write failure after a successful load is still a cache error.
   Both old and new methods share one bounded engine, pin owner, original deadline
   and synchronization. Error formatting never exposes arbitrary domain payloads.
10. Add sink-free `AuditEvent::prepare` and policy-aware `AuditTrail::prepare`.
    They use the existing bounded event/record/redaction contracts, check the
    operation budget and produce no delivery receipt. The application persists
    the prepared record in its business transaction; only that transaction's
    confirmed commit establishes durability. Preparation does not acquire a sink
    permit, append independently, create a queue or claim atomicity by itself.

## Adoption and boundaries

The orders reference uses typed transaction/cache errors, prepared audit records,
typed resource dependencies, shared provider/metrics construction and graph-owned
cache composition. Its business SQL, tenant predicates, mandatory transactional
audit, fixed metadata-only cache scope, fixture cleanup fence and uncertain
idempotency records are preserved. The SQL and enterprise generators exercise
the general APIs; the minimal template remains independent of services.

REFERENCE-API findings 1, 3, 5 and 6 have general API solutions. Typed request
headers and referenced-query SDK export remain separate contract work. Fixture
schema ownership and disposable coordination cleanup remain explicit application
responsibilities. No new ORM, automatic migration, authorization default,
background worker, dependency, package version or license change is introduced.

## Verification and measurement

Focused regressions cover pre-I/O type mismatch, declared dependency visibility,
remaining startup/recovery budgets and completed-handle cleanup; shared builder
and policy failures; typed SQL rollback/unknown outcomes; cache loader/error/drop
and close semantics; prepared audit redaction/no-I/O/closed/deadline behavior.
Existing PostgreSQL/MySQL and Redis/Valkey service scenarios exercise the new
paths. Existing generated-project and complete reference/CLI/SDK gates remain.

Use the repository CI for default/all-feature, MSRV, feature isolation, platform,
Clippy, security/public API and real-service evidence. A configured gate or
regression source is not an executed success. Source measurement retains the
same per-file method and raw Axum/business baseline. The >=80% infrastructure
reduction and <3% throughput / <5% P99 targets remain open; this API increment
does not establish a performance win or production readiness.

## Integration with ADRs 0021 and 0022

The orders reference uses typed ResourceKey dependencies for the disposable PostgreSQL fixture owner and setup resource. The application depends on setup only in the isolated profile; the same graph owns cleanup and keeps the database alive until dependent resources stop. The shared Infrastructure still supplies SecretProvider and metrics. The application retains typed transaction/cache errors and prepared transactional audit. No new lifecycle manager or public reset endpoint is introduced. Combined execution and source formatting are subject to the existing CI gates.
