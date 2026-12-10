# Traffic, idempotency and HTTP cache

This is an optional implementation slice on PR #8's integrated main. It does
not establish production readiness or exactly-once execution. See
[ADR 0012](adr/0012-traffic-idempotency-http-cache.md),
[feature inventory](FEATURES.md) and [verification](../VERIFICATION.md).

## Features and ownership

| Feature | Capability | Concrete storage choices |
|---|---|---|
| `traffic` | Trusted scope, typed policy/resource binding, atomic coordination contract | No storage enabled automatically |
| `rate-limit` | Global/profile/endpoint/principal quotas | Add `cache-memory` or `cache-redis` |
| `idempotency` | Scoped atomic claim, bounded replay, reconciliation | Add `cache-memory` or `cache-redis` |
| `http-cache` | Explicit GET/HEAD representation policies and conditional responses | Existing `CacheStore`, normally `cache-memory` or `cache-redis` |

Enable only the features in use. All four are absent from default features.
An enabled Cargo feature alone installs no runtime policy. Coordination uses the
existing Moka engine or RedisCache's bounded connections. Do not substitute
ordinary MemoryCache, an evicting custom store, or LayeredCache for the stronger
CoordinationStore contract. L1/L2 remains usable for explicitly TTL-tolerant HTTP
representations with its documented cross-process stale/invalidation boundaries.

Register stores in ResourceGraph, then reference their concrete handle types:

```rust
use apikit::{Api, core::ResourceSpec};
use apikit::integrations::{
    coordination::CoordinationConfig,
    memory_coordination::{MemoryCoordinationResource, MemoryCoordinationStore},
    memory::{MemoryCacheConfig, MemoryCacheResource, MemoryCache},
};
use apikit::rate_limit::RatePolicy;
use apikit::traffic::{CoordinationBackend, CacheBackend, KeyScope, RateRule, TrafficConfig};
use std::time::Duration;

let quota_store = CoordinationBackend::resource::<MemoryCoordinationStore>("quota");
let response_store = CacheBackend::resource::<MemoryCache>("responses");
let api = Api::new("Orders")
    .resource(ResourceSpec::new("quota", MemoryCoordinationResource(CoordinationConfig::default())))
    .resource(ResourceSpec::new("responses", MemoryCacheResource(MemoryCacheConfig::default())))
    .traffic(TrafficConfig::new("orders-v1").global_rate_limit(RateRule::new(
        quota_store.clone(),
        RatePolicy::new(1000, Duration::from_secs(60))?,
        KeyScope::Shared,
    )));
```

Use separate coordination resources/namespaces for quotas and idempotency when
their capacity and retention budgets differ. API configuration checks precede
resource I/O; typed handle and actual backend-TTL compatibility are checked after
startup with cleanup ownership retained on failure. Store construction does not
implicitly connect to a remote service.

For distributed storage, register `RedisCacheResource`, then
`RedisCoordinationResource::new("redis", "orders-v1", config)
.acknowledge_noeviction()` in a resource spec with `.depends_on("redis")`.
The acknowledgement does not change Redis configuration. Configure a dedicated
namespace/ACL, `maxmemory-policy=noeviction` and appropriate persistence/failover
rules. Resource shutdown leaves coordinated records intact. Namespace settings
must agree across replicas. Missing initialized state markers or a missing value with a surviving live
admission record fail closed during ordinary operations; do not automatically bootstrap a replacement service after
losing business-operation records. See the existing [data guide](DATA-CACHE.md)
for TLS, bounded connections and explicit recovery.

## Trusted identity and the authentication integration

The configured Authenticator is the identity boundary. Managed ingress removes any existing PrincipalContext; when an Authenticator is configured it also removes existing TrustedScope, including on public and fallback routes. After verification and all route/access/Authorizer checks, `TrustedScope::from_principal(&principal)` installs the validated tenant and a canonical issuer/subject key. `PrincipalId::opaque_key()` uses the existing SHA-256 implementation with a versioned domain and length-delimited exact components; it never uses a credential or a subject alone. No tenant is fabricated when it is absent.

Legacy `from_verified_identity(tenant_id, principal_id)` and `from_verified_tenant(tenant_id)` remain for applications **without** an Authenticator that already own an explicit verified in-process adapter. Their constructors assert trust and validate shape; they do not verify credentials and a successful legacy Authorizer does not manufacture a principal. This compatibility path is never a fallback after failed configured authentication. Debug is redacted; there is no Deserialize or header constructor.

Each request authenticates and authorizes before scoped quotas, cache/304/HEAD or replay. Delayed store/singleflight paths recheck the same principal's lifetime before handler execution and before releasing protected responses. Claims and membership are not refreshed mid-request. `route_authorized_with_traffic` and its limits variant compose the existing AuthorizationPolicy with TrafficPolicy; domain/object checks must still precede sharing a representation.

Missing tenant/principal scope returns 401. A tenant-only assertion cannot satisfy
principal-scoped rules. Scope is not object-level authorization: the application
must still authorize the selected resource and tenant. Tenant-wide cache/replay
sharing is appropriate only when all authorized tenant members may receive the
same result. Use principal scope otherwise. Host and forwarded headers never
select identity; Host is merely a fingerprint/representation dimension.

## Quotas and HTTP responses

`TrafficConfig::global_rate_limit` applies one shared ingress bucket to all
managed traffic, including rejected credentials, health, 404 and 405.
`policy_rate_limit(name, rule)` adds a shared rule to a named PolicyProfile.
`TrafficPolicy::rate_limit(rule)` adds an endpoint rule; its KeyScope may be shared,
tenant or principal. `TrafficConfig::principal_rate_limit(rule)` adds a principal
bucket across registered endpoints; it requires verified identity on those
endpoints and deliberately excludes health/fallbacks. A public endpoint remains anonymous; configuring a principal quota for it therefore fails closed for missing scope.

Register per-route additions with `Api::route_with_traffic` or
`route_with_limits_and_traffic`. The latter retains restrictive RequestLimits.
Existing `route` and `route_with_limits` keep their behavior. Use `route_authorized_with_traffic` or `route_authorized_with_limits_and_traffic` to apply typed principal/tenant permissions and traffic together.

Order is request accounting/context → capacity admission → global quota → authentication and authorization → profile/endpoint/
principal quotas → cache/claim → handler/completion. Applicable quotas accumulate;
an endpoint cannot replace a global/profile rule. An attempt can consume earlier
quotas even when a later quota, authorization or storage operation rejects it.
There are no refunds or multi-bucket transactions that could accidentally replay
an ambiguous Redis mutation.

Each fixed window begins at the first admitted request. Backend TTL is
authoritative, and increments never renew it. The first request after expiry
starts the next window. This allows boundary bursts; it is not a sliding window
or a fairness guarantee. A full bucket returns RFC 9457 status 429,
`code=rate_limit_exceeded`, `Cache-Control: no-store` and `Retry-After` in rounded-up
seconds. The hint uses the full configured window as a conservative upper bound;
it is not an exact reset timestamp. Storage unavailability or cardinality/
concurrency exhaustion returns 503, not 429 or a fail-open success.

Only a definitive CAS conflict is retried, at most 32 comparisons under the same
budget. A timeout/connection failure can already have charged quota; it is never
retried automatically. New keys are rejected when the bounded namespace is full;
live quotas and idempotency claims are not evicted to make room.

## Idempotency and uncertain effects

Build an `IdempotencyRule` from a CoordinationBackend, IdempotencyPolicy and explicit
`IdempotencyScope::{Tenant,Principal}`. Attach it only to a mutating endpoint.
The route requires exactly one nonempty valid `Idempotency-Key`. Missing,
duplicated or malformed keys return 400 before claiming/executing. Body capture
is bounded by the smaller of request and idempotency limits and shares the
original deadline.

The stored key combines application version namespace, registered method/route
identity, trusted scope and a SHA-256 digest of the idempotency key. The fingerprint
includes the exact method, URI, bytes, Host, Content-Type, Content-Encoding and
configured relevant headers. Default extra headers cover Accept and its language/
encoding variants plus If-Match/If-None-Match. Absent and repeated values are
distinguished. Choose additional application-relevant headers explicitly; JSON
semantic equivalence is not inferred. Different fingerprints under one key return
409 without calling the handler.

| Stored state | Duplicate request behavior | Expiry / next action |
|---|---|---|
| Absent | Atomically claims, then one owner executes | Persistent pending claim installed first |
| Pending within processing interval | 409 `idempotency_in_progress`, Retry-After | No lease takeover or automatic release |
| Abandoned/late pending or Unknown | 409 `idempotency_outcome_unknown`, no retry hint | Authoritative application reconciliation required |
| Completed matching request | Replays stored status, allowlisted headers and body | Bounded replay TTL |
| Same key, different fingerprint | 409 fingerprint conflict | No execution |

Only bounded, replayable 2xx responses become completed records. Cookie,
authentication, correlation and framing headers cannot be replayed. Responses
are normalized before capture so an ApiError disguised as a success cannot be
stored. A replay receives the current request's correlation header and
`Idempotency-Replayed: true`; all managed idempotency results prohibit HTTP caching.

An unsuccessful handler response, dropped future, deadline, response-capture
failure or completion-write uncertainty never permits a fresh execution. An
external write may have committed even if the client sees 503/504. Pending and
unknown records do **not** expire automatically; `processing_timeout` only changes
their classification. Do not use TTL as evidence of rollback. Persistent records
can fill capacity and deliberately block new claims.

After authoritative investigation, obtain the same engine through
`state.traffic().idempotency(method, route_pattern)` (or `running.traffic()`). Its
`key(&trusted_scope, idempotency_key)` reproduces the dispatch key.
`engine().inspect` supplies a fence. `engine().reconcile` accepts either a known
completed response or `NoEffectAndExecutionStopped`. The latter is an explicit
application attestation, never inferred from timeout or an error. Protect these
administrative calls separately and keep them out of unauthenticated HTTP paths.

After **completed** replay TTL expires, the same key can represent new work.
Clients needing durable deduplication must use a business uniqueness constraint,
transactional command ledger/outbox or a longer authoritative record. A Moka
process restart loses records; Redis failover/persistence loss can do the same.
There is no atomic transaction with arbitrary application side effects and no
exactly-once guarantee.

## HTTP response cache

`HttpCacheRule::new(CacheBackend, HttpCachePolicy::new(scope, max_age))` attaches
explicit public, tenant or principal caching to GET; HEAD inherits GET policy.
`max_age` must not exceed the backend TTL. Only complete bounded 200 GET
representations with supported headers are stored. HEAD can reuse one but never
populates an empty GET representation. Policy and response freshness limits are
combined conservatively; Date/Age and residence time prevent stale reuse even if
backend retention lasts longer. Clock rollback fails freshness closed.

The key includes exact target, Host and all configured Vary headers, including
absent/repeated distinctions. Default Vary dimensions are Accept, Accept-Encoding
and Accept-Language. A response naming any additional Vary field or `Vary: *` is
not stored. Public cache is rejected for a protected route and bypassed for a
verified scope or Authorization/Cookie request; private caches require trusted
scope and emit `private`. Cookies bypass all scopes by default. Scope/body bypasses and responses containing Set-Cookie emit `private, no-store`,
retaining `no-transform` when present. This also prevents downstream caches from
reusing personalized responses even when a handler emitted `public`.

Cache-eligible responses receive or preserve a valid ETag, Date, Age,
Cache-Control and Vary. If-None-Match supports weak comparison, lists and `*`.
A matching GET/HEAD returns a bodyless 304 with relevant validator/cache metadata
and without Content-Length. On eligible HEAD hits, normal representation headers
remain while the body is empty. `only-if-cached` returns 504 on a miss or forced
bypass and never executes the origin.

No-store/no-cache, unsupported request freshness/precondition/range controls,
Set-Cookie, unsupported response headers, oversized/unknown-length representations
and streaming bodies bypass internal storage/reuse. A bypassed origin remains
responsible for conditional processing; APIKit synthesizes ETag/304 only for its
cache-eligible representations. This is a conservative origin-cache subset, not
a complete shared proxy cache. There is no heuristic freshness, background
revalidation or stale-while-revalidate task.

Invalidation is explicit. Obtain
`state.traffic().http_cache(route_pattern)`, compute its `key` using the concrete
GET URI, Vary/Host headers and trusted scope, then call
`handle.engine().invalidate(&key, &budget)` **after** the business mutation.
This is the same CacheAside instance as dispatch, so a concurrent loader cannot
repopulate an older value after that instance's invalidation completes. Every
representation variant requiring invalidation must be specified by the app;
a deliberately separate HTTP-cache storage namespace can provide deployment-wide
logical invalidation. Do not change the shared TrafficConfig namespace merely to
flush responses while idempotency operations or replay windows are live: that
would establish a new deduplication boundary. Drain/reconcile existing operations
and deliberately define an operation-version transition first. There is
no inferred entity mapping or cross-process invalidation lock. A failed
invalidation does not authorize retrying a completed mutation.

## Budgets, resilience and limits

All capture/store/claim/replay work uses the request's OperationBudget and
OperationContext. Optional `TrafficConfig::resilience(resource, dependency)`
uses the existing ResilienceManager for coordination I/O with **Once** execution.
Retries configured for another dependency cannot repeat a claim, quota charge,
completion or business handler. Plain HTTP-cache operations retain CacheAside's
explicit Strict/BypassUnavailable policy and the same request deadline; they are
not automatically wrapped in that coordination circuit.

No background task is introduced. Existing request capacity bounds concurrent
managed requests; coordination and cache-aside separately bound admitted store/
loader work. Logical key/value limits do not bound allocator RSS or arbitrary
app payloads. See [TESTING](TESTING.md) for concurrent/failure/service cases.

Declared endpoint response contracts remain application-owned. Add the relevant
429/409/503/504 problem contracts and conditional-response documentation to the
application OpenAPI contract. Complete automatic resolved traffic-policy export
is still a roadmap item; enabling a runtime policy alone is not full API schema
coverage.

## Observation and common budget

`Api::metrics` binds finite rate, idempotency and HTTP-cache series from configured policy/route names before resources start. Global rate rejection, credential failure and permission denial are included once in inbound request accounting; no tenant/principal/key/raw-URI label is registered. Native CORS preflights still terminate outside managed dispatch. Idempotency measures the logical claim/replay/handler/completion operation; failed authentication never starts it. Cache bypasses are uncached successful results rather than failed loads.

One request-owned OperationContext covers global storage, authentication, scoped admission, body capture, claim, handler and completion. OperationBudget clones that same context; all downstream limits can only shorten its deadline. Failed/cancelled response delivery cannot establish that the business operation rolled back. Explicit dependency APIs and operational limits are described in [OBSERVABILITY-OUTBOUND](OBSERVABILITY-OUTBOUND.md).
