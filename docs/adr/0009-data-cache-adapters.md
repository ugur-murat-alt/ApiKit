# ADR 0009: Native data adapters and scoped application cache

Status: accepted implementation slice; source PR #5 passed CI. Combined-revision evidence is tracked separately in VERIFICATION.

## Decision

- Keep native SQLx PostgreSQL/SQLite/MySQL pools as typed Resource handles, with explicit registration, bounded native acquisition, verified network TLS by default and native driver recovery. Sum configured maximum connections before graph startup; the application owns the list, replica allocation and deployment database quotas.
- OperationBudget delegates to the same core OperationContext used by secrets/resilience. Existing constructors remain available; from_context reuses an owned operation context and from_request preserves RequestContext's absolute deadline and RequestCancellation. Adapter sub-budgets may only shorten it. No retry or mutation of core resilience, policy, lifecycle or procedural macros.
- Native transaction helpers accept a borrowed driver connection; body failure rolls back within remaining time, otherwise driver rollback-on-drop is the fallback. Commit uncertainty and unconfirmed rollback are distinct redacted errors. Do not retry uncertain commits or execute implicit-commit DDL inside a helper.
- Explicit opt-in sql-migrate feature and reviewed-target acknowledgement; use SQLx's native migrator, lock and checksum ledger. No automatic migrations at resource startup, destructive down operation or hidden CLI. PostgreSQL/MySQL migration sessions are closed on drop to prevent reusing a potentially locked session. SQLite uses its native migration semantics; use a disposable database for tests.
- CacheStore is an opt-in byte contract with fixed resource TTL, explicit namespace/scope and exact invalidation. Public, tenant and tenant+principal keys have disjoint encodings. Scope values must come from verified app authorization; cache does not authorize access. Existing Moka raw-key API is retained as a compatibility escape hatch.
- Standalone Redis/Valkey uses redis-rs; fixed connection slots, no waiting command queue, per-command/connect timeouts. Dropped/failed command drops its slot connection; core's explicit in-place recovery can reestablish slots, with no replay. TLS verified by default, no insecure URL fragment. Credentials resolved from env at startup/recovery, not included in errors.
- CacheAside bounds waiting callers with non-waiting admission and fixed lock stripes. Same-key loads and invalidations through the same instance serialize; Moka retains its native singleflight API. No distributed locking, detached tasks or caching algorithm replacement. Explicit Strict or BypassUnavailable policy; cancellation, invalid input, closure and invalidation failures never silently bypassed.
- Optional LayeredCache writes L2 then L1 after removing the old L1 value, invalidates both, requires L1 TTL no longer than L2, and never promotes L2 hits (remaining TTL is unknown). Multiple processes can see stale L1 data until local TTL. No linearizability, atomic cross-store write, or authorization-by-cache.
- Resource-specific errors contain static text only. The shared secret-provider/resilience engine may explicitly wrap these contracts using the same operation context. Native resource constructors remain env-backed; no provider is automatically installed. Do not retry ambiguous writes or a mutation after cache invalidation fails; do not log raw keys/DSNs/driver errors.

## Consequences

[ADR 0020](0020-typed-infrastructure-composition.md) adds provider-backed native
resources, controlled connection/pool hooks, typed transaction/cache errors and
graph-owned cache composition while retaining the low-level APIs below. It does
not change native drivers, transaction uncertainty, tenant scope or retry policy.

Application owns transactions' business semantics, mutation/invalidation ordering and decisions on unknown outcomes. Driver-native raw pools and legacy raw keys remain available; bypassing helpers bypasses their guarantees. Timeouts cancel waiting, not already accepted DB/Redis commands. L1/L2 is for TTL-tolerant reads, not permissions/revocation, balances or strict read-after-write across replicas. Cache TTL is not a distributed consistency protocol. Redis response size is checked after decoding, so use a trusted dedicated service with server memory and ACL limits; no cluster/Sentinel or Pub/Sub in this slice. This data-cache contract itself does not install HTTP middleware. Optional origin HTTP caching is now covered by [ADR 0012](0012-traffic-idempotency-http-cache.md); migration CLI remains separate.

Feature checks and actual disposable services must pass under the existing committed lock and formatting gates; no P1 or production-readiness claim.
