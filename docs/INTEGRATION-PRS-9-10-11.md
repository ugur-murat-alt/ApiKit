# Integration ledger: PRs #9, #10 and #11

## Scope and provenance

Branch: `integration/pr-9-10-11`. Base: current main `82c80d3b99e07bc6f110a76e2e79f4282f157c5d` (merged PR #8). The source heads are direct parents of the integration merge commit, preserving all three histories. This branch does not merge to main or publish packages and introduces no new product workstream.

| Source | Included head | Independently successful workflow |
|---|---|---|
| [#9 authentication](https://github.com/ugur-murat-alt/ApiKit/pull/9) | `fa3354f567c0f75cd0ef19cc20e347569ff07f29` | [48441535028](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48441535028) |
| [#10 observability/audit/outbound](https://github.com/ugur-murat-alt/ApiKit/pull/10) | `9e7f4fe9a45ff48378eb02b1e171508d2d8478b3` | [48442427442](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48442427442) |
| [#11 traffic/idempotency/cache](https://github.com/ugur-murat-alt/ApiKit/pull/11) | `c0aa290335a48509632d8962b77ef3bc971d340e` | [48443324905](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48443324905) |

These successes verify their individual revisions. The [integration PR #12 checks](https://github.com/ugur-murat-alt/ApiKit/pull/12/checks) verifies the combined revision separately; consult its head and conclusion. [VERIFICATION](../VERIFICATION.md) distinguishes source review, corrections and completed CI results.

## One identity boundary

`PrincipalContext` remains the only verified identity contract. With a configured Authenticator the request coordinator removes supplied PrincipalContext and TrustedScope extensions before dispatch, including public and fallback routes. Successful verification, principal lifetime validation, declared Access, typed AuthorizationPolicy and optional Authorizer all precede derived scope installation. Public routes do not optionally authenticate; invalid verification never falls back to legacy identity.

`PrincipalId::opaque_key()` uses the already locked SHA-256 implementation with a versioned domain and length-delimited exact issuer/subject. The full canonical digest fits the existing 128-byte scope/audit identifier bound without truncating a long issuer. TrustedScope and AuditActor consume this same key. Tenant stays a separate exact TenantId. A missing tenant is not replaced with a public/default tenant and cannot satisfy tenant/principal traffic scopes. Tenant scope is an application-wide namespace, not issuer-prefixed automatically; custom multi-issuer verifiers must map it authoritatively or deliberately attest shared tenancy.

The explicit `TrustedScope::from_verified_identity`/`from_verified_tenant` constructors remain for legacy applications without a configured Authenticator. They are trusted in-process assertions, not verification. Legacy Authorizer success alone creates neither identity nor tenant membership. Applications migrating an existing traffic store should version its namespace if their old principal-key encoding differs; old records are not reinterpreted or silently migrated. Persistent uncertain records still require application reconciliation before a namespace rollover can safely permit repeated mutations.

`AuditActor::from_principal` validates lifetime, rejects anonymous kind and retains the exact tenant. Default redaction and the existing bounded sink contract remain intact. Verification does not imply authorization to every resource; application-owned authoritative object checks remain necessary.

## One managed request lifecycle

The ordered path is:

1. Create local request ID, validated child TraceContext and one OperationContext; start the inbound metric guard.
2. Check parent cancellation/deadline and acquire existing application/profile/endpoint capacity.
3. Charge configured global ingress quota, including requests whose credentials will later fail.
4. Authenticate, enforce Access and typed route policy, invoke optional Authorizer, recheck lifetime/budget and install the derived traffic scope.
5. Charge configured profile/endpoint/principal quotas.
6. Perform the selected idempotency claim/replay or HTTP cache lookup/304/HEAD logic; execute the handler only when required.
7. Capture/complete bounded results, normalize the response, preserve correlation and finish inbound observation once.

`route_authorized_with_traffic` and the limits variant compose the existing policies without a second policy/lifecycle. Cache hits, replay and 304 responses never skip step 4. Quota/store/singleflight waits can outlive a credential: the same checked principal is validated again immediately before handler dispatch and before releasing protected responses. This rechecks expiry, not remote entitlement changes.

Core `OperationContext::run` owns the outer awaited operation and performs a completion check, rejecting even a ready result when the original budget has expired or been cancelled. OperationBudget clones that same context. No layer renews the deadline. Unknown/pending idempotency claims remain fenced/persistent; cancellation or failed delivery cannot prove rollback. Native CORS preflight remains outside managed dispatch and therefore outside its quota/request metric scope.

## Shared trace, egress and dependency observations

OperationContext privately carries optional TraceContext; child budgets retain it. Managed outbound uses explicit request parent first, then the operation trace, then a fresh root. Raw headers never assert identity or deadline. Vendor state forwarding still requires destination trust; no baggage is forwarded.

Default OIDC discovery/JWKS now reuses ManagedHttpClient and its existing public HTTPS/DNS/egress, header/body, capacity, redirect and retry policies. The configured finite origin list, single refresh ownership, 256 KiB document bound, 3 s connection/5 s request caps and original operation budget all apply. No caller credentials are forwarded. `auth-oidc` includes `http-client`. Private literal default destinations are rejected; custom OidcDocumentSource remains the explicit enterprise transport boundary and must enforce equivalent ownership and bounds. No production TLS/issuer behavior is established by local fixtures.

`Api::metrics` binds static rate/idempotency/HTTP-cache handles before resource startup. Inbound accounting starts before rejection, while successful authentication is required before scoped operations. No identity, tenant, key, raw URI, SQL text or error payload is a metric label. Dependency adapters explicitly opt into the same observation types:

| Existing component | Integration |
|---|---|
| SQL acquire/transaction helpers | `OperationBudget::with_sql_metrics`; native pool samples, same context and typed outcomes; unknown waiters stay absent |
| CacheAside / HttpCache | `with_metrics`; hit/miss/store/invalidation/load/capacity and outcomes through the same cache instance |
| ResilienceManager / ResilienceResource | `with_metrics`; configured dependency names, attempts/retries/rejections/timeouts and native circuit samples |
| Traffic runtime | Static policy/route handles for global/scoped quota, logical idempotency and HTTP cache |

The HTTP cache formerly represented normal uncached origin results and HEAD/only-if-cached misses using `CacheError::Load`. That temporary signaling would falsely increase failures when observations were connected. An internal optional loader result now represents uncached success without changing the public CacheAside API or HTTP behavior. Raw SQL/cache/native HTTP escape hatches and migrations are not automatically instrumented. No collector, exporter, metrics server or second cache/pool is installed.

## Reconciliation and verification

`app.rs`, `request.rs`, core/facade exports, manifest features and Cargo.lock retain the source union. Existing package versions/checksums are retained; core's direct SHA-256 edge reuses the locked 0.10.9 package. There is no package upgrade or license change. Every original feature row and workflow job definition is preserved.

The combined matrix has 31 feature configurations and 42 jobs: one lock/fmt source gate, six Linux/Windows core/HTTP/workspace jobs, 31 independent/combined feature jobs and four real PostgreSQL/MySQL/Redis/Valkey service jobs. Two added combined rows cover API-key + local traffic + Prometheus and OIDC + distributed traffic + OpenTelemetry. Existing strict core Clippy, macro/trybuild, CLI smoke/fixture checks and explicitly opted-in disposable service tests remain.

New regression sources:

| Suite | Added cases / contract |
|---|---|
| `integration_identity_traffic` | 12; trusted scope replacement, missing tenant, issuer/subject/tenant cache and replay isolation, expiry during cache wait, public cleanup, typed-policy/Authorizer checks on cache/304/HEAD/replay, concurrent duplicate ownership, early rejection metrics, shared deadline and unknown claim, pre-I/O metric catalog failure, cancelled verifier result and verified/redacted audit correlation |
| `identity_audit_bridge` | 4; canonical identity boundaries, long identifiers, exact tenant, default redaction and invalid/expired actor |
| `operation_trace` | 1; trace inheritance with tightened deadline and cancellation |
| `resilience_observability` | 3; actual attempt/retry/state, capacity/drop and consumed deadline |
| `data_observability` | 6; SQL acquisition/transaction/pool, cache observations, normal bypass, consumed deadline/cancellation and kind validation |
| Existing `auth_oidc` / `outbound_http` | 3 / 1 additional cases; managed default policy and shared trace/deadline, loopback inherited/explicit trace and vendor-state exclusion |

Source count is not execution evidence. The authoring environment has no Cargo/rustfmt; no repeated local build/check/test/clippy cycle was run. Local checks cover source contracts, merged TOML/YAML/lock consistency, source-history ancestry and diff cleanliness. CI failures, skipped jobs and correction artifacts never count as passing tests.

## Remaining acceptance limits

Production identity/TLS/DNS integration, security/dependency audit, supported MSRV, stress/soak and performance evidence remain open. Audit durable storage/retention/isolation/integrity and business transaction coupling are application-owned. Idempotency is not an exactly-once guarantee; local process loss or distributed persistence/failover can require operator reconciliation. HTTP cache remains the conservative RFC 9111 origin subset, and managed HTTP still uses HTTP/1 without idle pooling. Streaming response/disconnect/server-drain limits, online permission revocation and automatic raw-driver observation are unchanged roadmap work.
