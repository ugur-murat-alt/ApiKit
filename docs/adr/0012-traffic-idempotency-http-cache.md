# ADR 0012: Explicit traffic quotas, idempotency and HTTP caching

Status: implemented slice on post-PR #8 main (`82c80d3`); exact verification is
tracked in [VERIFICATION](../../VERIFICATION.md). The broader P1 acceptance gate
remains open. ADR 0011 supplies verified authentication; the integration amendment below connects the contracts.

## Context

Request concurrency limits bound active work, but do not impose a time-window
quota. An evicting data cache's get/put pair cannot atomically claim an operation
or preserve evidence of an uncertain write. HTTP representations also need
privacy, freshness and conditional-request rules beyond byte caching.

The existing Moka/Redis/Valkey resources, CacheStore, OperationContext,
OperationBudget, ResilienceManager and managed request lifecycle remain the
foundation. Authentication is defined by ADR 0011; these mechanisms
must not invent verified identities from request headers.

## Decisions

1. Add optional facade features `traffic`, `rate-limit`, `idempotency` and
   `http-cache`. Defaults stay empty. Configuration is explicit through
   `TrafficConfig`, `TrafficPolicy` and typed resource references. No replacement
   HTTP stack, cache engine, resource manager or mandatory external service.
   Existing Config, Endpoint, PolicyProfile and Authorizer contracts are retained.

2. Introduce `TrustedScope`, a private-field, validated, non-deserializable,
   redacted in-process assertion. Applications construct it only after verifying
   principal identity, issuer and tenant membership, and install it before the
   managed lifecycle. No header/IP/forwarded-host fallback. Missing required scope
   fails closed. The integrated coordinator maps its verified
   PrincipalContext here; route/object authorization must precede cache lookup
   and idempotency replay on every request, including conditional GET/HEAD.

3. Extend CacheStore with `CoordinationStore::compare_exchange`. Ordinary
   evicting caches and L1/L2 are not coordination implementations. Explicit
   `After`, `Persistent` and `Keep` expiry distinguish expiring quota/replay
   records from evidence that must survive until reconciliation. Exact-byte CAS
   returns a definitive conflict or an applied mutation; other errors can be
   ambiguous and never authorize automatic mutation retries.

4. Moka remains the local storage/expiry engine. Native entries retain bounded
   admission permits and live entries are never evicted to admit a new key. Redis
   coordination shares the existing RedisCache socket, timeout and lifecycle
   owner; Lua atomically applies CAS, native TTL and a bounded admission index.
   The namespace is fixed and its settings are pinned. Applications explicitly
   attest `noeviction`, namespace ACL ownership and appropriate persistence/loss
   handling. Ordinary operations fail closed if an initialized namespace marker
   disappears or a live admission member loses its value. No new connection pool,
   automatic recovery or command replay.

5. Quotas are fixed lifetimes anchored at the first accepted request. Backend
   expiry alone refills a bucket; increments retain that expiry. Global ingress
   quota runs before authorization and also covers health/fallbacks; shared
   profile, endpoint and principal quotas follow authorization. Lower scopes add
   limits without replacing higher ones. Earlier charges are not refunded when a
   later scope rejects. A full bucket returns a correlated 429 with `no-store` and
   integer Retry-After, rounded up from a conservative full-window upper bound.
   Storage/capacity failures return 503, not success or a fictitious quota reset.
   Definite CAS contention is bounded; uncertain mutations are not retried.

6. Idempotency is an explicit mutating-route policy and requires one valid
   Idempotency-Key plus verified tenant/principal scope. SHA-256 from the existing
   RustCrypto dependency hashes length-delimited method, exact target, body and
   relevant request headers. Atomic claims precede handler execution. Matching
   completed records replay bounded 2xx snapshots; mismatched fingerprints fail
   with 409; concurrent pending operations return 409 with a retry hint.

7. Pending and unknown outcomes are persistent tombstones, including dropped
   futures and failed acknowledgements. Processing timeout changes the reported
   state to unknown, never ownership or eligibility to execute again. Unknown
   responses require application reconciliation and have no automatic retry
   hint. Successful completion alone installs replay TTL. Errors, response capture
   failure and completion uncertainty never release a claim or rerun the handler.
   Administrative reconciliation uses a fence and authoritative business evidence;
   releasing a claim requires both no effect and stopped execution. Completion
   expiry bounds the deduplication window; there is no exactly-once guarantee.

8. Reuse the absolute request OperationBudget through body capture, storage and
   completion. Optional ResilienceManager dependency capacity/circuit controls
   wrap coordination operations with mandatory `OperationMode::Once`, even if a
   dependency has a retry policy. They never wrap/repeat the business handler.
   No detached cleanup/loader task or renewed deadline is introduced.

9. HTTP caching uses CacheStore and the existing bounded CacheAside for the
   supported conservative RFC 9111 subset: fresh complete 200 GET responses,
   explicit public/tenant/principal scope, configured Vary dimensions and
   GET/HEAD conditional ETag handling. HEAD can reuse GET but cannot populate it.
   Date/Age and the stricter configured/origin freshness limit govern reuse;
   stale records are misses even if backend TTL is longer. 304 preserves required
   validators/cache metadata and has no body or Content-Length. Public protected
   routes are invalid configuration. Credentials/cookies, unknown Vary, Set-Cookie,
   no-store/no-cache and unsupported/streaming representations conservatively
   bypass. Private/binding-level bypasses prohibit downstream shared caching.
   `only-if-cached` never executes the origin on a miss or a forced bypass.

10. `AppState::traffic()` and `RunningApi::traffic()` expose the same engine
    handles for exact-key invalidation and fenced idempotency reconciliation.
    Invalidation serializes with loaders through that cache-aside instance.
    Applications own mutation targets, variants, ordering and failure decisions;
    a failed invalidation is not evidence of transaction rollback. No automatic
    route-to-entity inference, blanket invalidation or side-effect retry.

## Consequences and limits

Local process restart loses local records. Redis acknowledgements, persistence,
failover and application side effects are not one transaction; partial state loss
and a newly initialized deployment need an operator-owned reconciliation policy.
Persistent uncertain claims can exhaust admission capacity; rejecting new work is
intentional. Logical record/byte/concurrency limits are not an RSS guarantee.

Scopes isolate keys, not business permissions. Tenant-wide response reuse or
idempotency requires an explicit application guarantee that all authorized tenant
actors may share the representation/result. Stable issuer-qualified IDs and
versioned application namespaces are application contracts.

HTTP cache is an origin middleware subset, not a general shared proxy cache.
Range combination, background revalidation, stale serving, distributed L1
coherence, conditional processing of bypassed responses and heuristic freshness
remain outside this slice. Fixed-window quotas are not sliding-window fairness
or a cross-region rate service. Redis Cluster/Sentinel, durable outbox coupling,
performance/stress acceptance and complete resolved-policy export remain open.

## Integration with ADRs 0011 and 0013

The final PrincipalContext bridge is implemented inside the existing coordinator after successful authentication, declared access, typed policy and Authorizer checks. Existing scope is removed whenever a verifier is configured. TrustedScope is a derived storage-key view, not a second identity contract. Issuer/subject uses the shared canonical principal key; tenant is preserved exactly and missing tenants fail closed for scoped traffic. Legacy trusted constructors remain only for explicitly owned adapters without an Authenticator. New combined route builders preserve both authorization and traffic policies.

The order is inbound accounting/context, existing capacity, global ingress quota, authentication/authorization, scoped quotas, selected idempotency/cache and response completion. Reuse never bypasses authorization; delayed principal lifetime is checked before handler execution and before releasing protected responses. All stages share OperationContext; request cancellation/deadline does not free unknown claims. Static traffic metric handles are registered before resource startup, using existing SQL/cache/resilience observation contracts. HTTP cache's temporary error sentinels for normal uncached results are removed so successful bypass does not become a load-failure metric. See [integration decisions and regressions](../INTEGRATION-PRS-9-10-11.md).

## References

- [RFC 6585 §4: 429 and non-cacheability](https://www.rfc-editor.org/rfc/rfc6585.html#section-4)
- [RFC 9110 §8.8.3, §13.1.2, §15.4.5: ETag, If-None-Match and 304](https://www.rfc-editor.org/rfc/rfc9110.html)
- [RFC 9111 §3–5: storage, freshness, validation and cache controls](https://www.rfc-editor.org/rfc/rfc9111.html)
- [ADR 0007](0007-http-request-lifecycle.md), [ADR 0008](0008-configuration-secrets-resilience.md), [ADR 0009](0009-data-cache-adapters.md)
