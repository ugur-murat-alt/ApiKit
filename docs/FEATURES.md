# Feature inventory

## Current integration and planned evolution

HTTP methods, health checks and fallbacks share the same private handler
adapter. The [request path](ARCHITECTURE.md#request-path) retains extractor
limits, policy checks, per-request cancellation and managed byte ownership.
The [E2 follow-up](../ROADMAP.md#http-dispatch-after-pr-51) tracks the remaining
transfer allocation gap.

Byte uploads combine the frame limiter and byte window in one native body.
Downloads keep the quota adapter inside the existing response owner.
WebSocket reads register their own wake signal so unrelated queue activity
can leave a pending socket read asleep. See [E2 ownership](E2-BYTE-STREAMS.md).

The [Q1 follow-up](../ROADMAP.md#q1-and-e2-after-pr-50) shares application
cleanup across shutdown and drop. Validated empty resource graphs skip the
startup worker. Linux benchmark snapshots split executable RSS by server
image and other files when the process executable path is available.

The [#47–#49 integration](INTEGRATION-PRS-47-48-49.md) combines the E1 consumer,
E2 transfer and Q1 allocation changes below. Its source reduction, shared-runtime
experiment and combined verification are distinct from the original PR results.
Historical raw evidence has [immutable access and external restoration](evidence/README.md).

[PRs #39–#41](INTEGRATION-PRS-39-40-41.md) combine the implemented changes below.
Integration also checks the original CLI deadline during SDK manifest/spec
finalization and publication; a late successful rename reports
`sdk_published_after_deadline` and retains the complete output. Candidate tests
and outstanding acceptance remain in [VERIFICATION](../VERIFICATION.md).

[ADR 0035](adr/0035-product-evolution-and-data-flows.md) remains the product
direction. E1 implements the scoped real provider/session reference; full E1
source-cost and runtime acceptance remains open. Compression and payload
encryption remain planned. E2 implements optional managed HTTP byte transfer and an
explicit binary WebSocket codec under the existing owners; JSON WebSocket,
textual SSE and native gRPC retain their representations.

## E2 managed byte and live data

The default-disabled `byte-streams` feature exposes `ByteUpload`,
`Api::route_upload` for synchronous slice consumers, `ByteDownload`,
known/unknown length, directional total/chunk/buffer limits and shared
issuer-qualified tenant/global admission. Upload and download retain independent
semaphores in a single shared window. A retained slice holds byte capacity
until the last view drops, independently of the request slot. With `websocket` it adds explicit
opaque binary messages, unchanged same-connection forwarding and
connection/global/tenant byte limits. Discovery,
OpenAPI binary metadata, bounded CLI fixtures and the real authorized Rust
HTTP/1.1, HTTP/2 and WS reference client are implemented. Configuration rejects
cache/idempotency and incompatible schema combinations rather than collecting
streams. Generated streaming SDKs, online revocation and content transforms
are explicitly unsupported. [E2 guide](E2-BYTE-STREAMS.md) and
[executed evidence](verification/e2/README.md) distinguish implementation,
acceptance, shared-host cost observations and remaining deployment work.

The [post-integration transfer cost report](performance/e2-transfer-costs/README.md)
records bounded buffer reuse, listener and WebSocket waiter changes, matched
before/after measurements and the throughput/CPU/allocation targets still open.

## Core runtime cost follow-up

The [measured follow-up](performance/core-runtime-costs/README.md) reduces
operation-future storage, makes outbox binding reachable through explicit registration,
and removes repeated decoding at durable outbox boundaries. No feature or
new runtime owner is added. Core directly uses the already locked
`pin-project-lite` version for safe projection; optional feature selections
and public `.run(...).await` usage remain unchanged. Numerical acceptance and
unmet targets are recorded independently of these implementation facts.

## Q1 after PR #42 (partial candidate)

The request coordinator avoids allocating schema futures for the validator's
existing passthrough cases (untyped request, absent optional body, status-only
success and conditional GET/HEAD 304). Explicit schemas, error validation,
normalization and request/body ownership remain in the existing paths.
No public API or feature is added. [Source and evidence boundary](performance/q1-after-42/README.md);
numerical and correctness acceptance of the candidate remains open.

## Verified performance gaps after PR #38 (ADR 0032)

Ready operations avoid registering unused timer/cancellation waiters; pending
work keeps its original pinned future, deadline and cancellation. Public
requests no longer carry the largest inactive auth/traffic/schema future state.
Health, job and event workers install their private entry point only through
the existing explicit builders. Fallback and cleanup code share concrete types
without changing their policies or owners. PostgreSQL new-event insert and
quota accounting share one statement inside the existing business transaction;
namespace serialization and the post-lock duplicate snapshot remain separate.

No public feature or dependency is added. [ADR 0032](adr/0032-verified-performance-gaps.md),
[performance evidence](performance/verified-gaps-pr38/README.md) and the
[target inventory](verification/verified-gaps-pr38-targets.json) distinguish
verified behavior from numerical targets that remain open.

## Production reliability after PR #38 (ADR 0034)

The CLI's private semantic classifiers retain report-v1/error behavior without
making their unit tests depend on filesystem/process timing. An expired command
budget now prevents another child from starting or late collected output from
being accepted; the existing deadline/output limits and actual native
compatibility gate remain enforced. Native WebSocket write timeouts retain
their terminal `Backpressure` reason through escaped connection contexts.

New owned HTTPS rotation/revocation, actual application/outbox-worker process
death and durable receiver reconciliation, native S3 orphan-state, encrypted
WS/SSE/gRPC and independent-process network-soak acceptance reuse the existing
public extension points and runtime owners. They add no runtime integration,
default feature, dependency, storage format or automatic cleanup/retry behavior.
[ADR 0034](adr/0034-production-acceptance-recovery.md) records exact boundaries;
the [production matrix](PRODUCTION-READINESS.md) and [verification ledger](../VERIFICATION.md)
keep fixture evidence, deployment acceptance and release authority separate.

## E1 identity reference and composition

The optional `auth-oidc-client` feature exposes
`auth::oidc_client::{Config, OidcClient}` for confidential authorization-code
and refresh exchanges. Huskarl and its native verifier retain OAuth/OIDC,
RS256 and S256 responsibilities; the adapter supplies bounded HTTPS discovery
and exchanges, fixed issuer/origin/redirect configuration and redacted errors.
It installs no session store, local membership authority, task, automatic
refresh retry or key-rotation worker. Call futures under the existing resource/
request operation owner. This client is distinct from the `auth-oidc` bearer
verifier and remains absent from default and unrelated feature graphs.

The endpoint macro accepts an explicit `#[api_context]` parameter for a custom
protected `FromRequestParts<AppState>` context. It declares verified context
requirements in the canonical contract and rejects built-in wire extractors,
optional contexts and body-only types;
the marker adds no verifier, I/O or permission inference. Custom extraction
must consume verified state; wire inputs remain explicit handler parameters.

Context-providing authenticators may implement `authenticate_request` once;
the ordinary and CSRF entry points delegate only when the corresponding
capabilities are explicitly declared. Missing implementations fail closed.
The E1 application has an optional default `cli` feature. Building its serving
binary with `--no-default-features` retains the same routes, policies and
workers; a separate default-feature binary supplies development tooling.
Both build modes have distinct measured provenance, not interchangeable results.

`AuthenticatedRequest` reads the verified principal, operation context and trace.
`AuthenticatedContext<T>` reads one sealed, typed payload supplied by the same
successful verifier; extracting either performs no database I/O. Endpoint
macros reject public authenticated extractors and mark their requirements in the
canonical contract. Raw builders can declare those requirements explicitly for
offline checks; an undeclared invalid handler still fails closed at runtime.
`Api::authenticator_resource` binds the existing typed resource handle after
startup and validates scheme/capabilities before serving, using ordinary cleanup
on failure. It adds no pool, dependency container or lifecycle owner.

Contracts now support explicit bodyless 302/303 redirects, cookie security,
CSRF verification capability, protocol-transition exclusion from generic live
scanning, required bounded response headers and private/no-store finalization.
The ordinary bearer path retains its verifier call without allocating an
application-context payload. The v1 CLI HTTP result still treats non-2xx as a
nonzero result; declared redirect success is additional metadata, not a changed
meaning of an old report.

The [14-operation reference](../examples/identity-workflow/README.md) and direct
Axum comparator use mature OAuth/OIDC and server-session libraries, actual
Keycloak, PostgreSQL, local session/membership revocation and atomic profile/
outbox writes. Browser/SDK acceptance, measured costs and independent trials
have distinct results in [E1 execution](E1-IDENTITY-EXECUTION.md). This bounded
reference is not a general identity server, multi-issuer adapter or proof of
online revocation for existing realtime streams. Full E1 remains open.

## Consumer cost and independent task experiments (ADR 0033)

`Endpoint::map_contract` extends the existing canonical contract without
repeating operation/response metadata. `RedisCoordinationResource::into_spec`
records the adapter's actual Redis dependency with native handle typing and
retains explicit noeviction acknowledgement. `OperationError` and `SqlError`
gain safe HTTP conversions; `TransactionError::into_api_error` retains explicit
domain mapping and conservative unknown-outcome precedence. Original manual
APIs, feature gates, native handles and lifecycle owners remain available.

The SQLite and enterprise references consume these APIs, with unchanged domain,
comparator and configuration inputs. Both meet the independent 20% source
arithmetic target, including authored configuration; this is not measured
human/agent task productivity or whole-product equivalence. Versioned independent
maintenance tasks, frozen executable acceptance and a stdlib experiment recorder
support reproducible trials with missing telemetry kept unknown.
[Decision](adr/0033-consumer-cost-and-productivity-experiments.md),
[usage](COMPOSITION.md), [source results and limits](DEVELOPER-PRODUCTIVITY.md),
[experiment protocol](../examples/developer-productivity/experiments/README.md).

## Combined PR #35 / #36 / #37 integration

The ergonomic typed APIs, shared immutable runtime state and production
hardening retain one set of resource/request/task owners. Added integration
regressions exercise typed handle identity, verified principal data, restrictive
route policy, cancellation/re-admission, worker-before-resource shutdown and
multipart tail cleanup after the buffer optimization. No new module or public
API is introduced by this integration. [Candidate verification and remaining
acceptance](INTEGRATION-PRS-35-36-37.md) are separate from the historical source
PR reports. Fresh productivity/performance evidence keeps unmet targets visible.

## Consumer ergonomics after PR #34 (ADR 0030)

Additive `routes_with_policy!` and generated `register_with_policy` reuse the
existing RoutePolicy with inferred contracts/typed headers. `Infrastructure`
adds managed HTTP, PostgreSQL outbox and S3 helpers returning ordinary resource
specs. Fluent request/check/fixture methods preserve original public fields,
validators, isolation and lifecycle behavior.
`AppState::require` provides typed handler lookup with the existing safe internal
error mapping; native and optional registry access remain available.

`discover --section` selects output only after full validation; schema selection
retains its OpenAPI root. Additive guide metadata connects current features to
their public documentation. Existing minimal/SQL/enterprise templates consume
the APIs and emit project-local `AGENTS.md` plus Rust 1.95.0 metadata. Optional
services are still explicitly selected. [Module-by-module audit](ERGONOMICS-AUDIT.md),
[usage](AGENT-GUIDE.md), [ADR 0030](adr/0030-developer-agent-ergonomics.md) and
[measured reference scope](DEVELOPER-PRODUCTIVITY.md) distinguish implementation,
executed acceptance and remaining numerical targets. No new runtime owner,
default dependency, source compatibility waiver or product-wide efficiency
claim is introduced.

## Production acceptance after PR #34 (ADR 0031)

[Production readiness](PRODUCTION-READINESS.md) maps every open P0–P3 criterion
to evidence and unresolved acceptance. Added native socket disconnect/restart,
owned TLS proxy and uncertain storage/outbox settlement regressions reuse
existing runtime owners. A small PUT's invalid post-dispatch receipt now stays
`OutcomeUnknown`, matching multipart behavior; it is not retried automatically.

Actual-base native protobuf compatibility complements current descriptor drift.
Unpublished source-candidate preparation verifies a clean exact Git tree,
normalized metadata and SHA-256 inventory; registry release, native binary
reproducibility and signing remain open. Feature defaults, public signatures,
dependency pins and CLI report v1 are unchanged. Execution is recorded in
[VERIFICATION](../VERIFICATION.md); no phase or production gate is closed.

## Runtime cost follow-up after PR #34 (ADR 0029)

The Tower request coordinator limits inbound HTTP frames before extraction, including
native consumers that bypass buffered extractors. The optional `byte-streams`
API shares the same `http-body-util` dependency already used by Axum.
Private immutable application state and verified principals share their payload;
public accessors and existing authorization/lifecycle behavior are retained.
`TraceContext::traceparent_bytes` adds fixed-width output while preserving the
String API. Scoped cache keys preserve their byte representation, and managed
multipart uploads avoid reserving a full extra buffer after the last part.

The [measurement record](performance/runtime-cost-2026-12-12/README.md) contains
matched HTTP fixtures and separate bounded probes for registry/router/tasks,
jobs/events, resource/plugin lifecycle, storage, signed-webhook verification,
native PostgreSQL outbox operations and native gRPC. These are benchmark tools,
not new production transports or owners. Storage probe data is a deterministic
sink/source, and probe CPU scopes differ from server-only HTTP CPU/request.
See [ADR 0029](adr/0029-runtime-cost-followup.md),
[probe reproduction](RUNTIME-COST-PROBES.md) and
[verification](../VERIFICATION.md) for exact scope and outstanding acceptance.

## Transactional outbox after PR #30 (ADR 0026)

Default-disabled `outbox` and `outbox-postgres` add typed delivery records, an
explicit storage protocol and native PostgreSQL implementation. The business
change and outbox row share one SQLx transaction. Bounded workers use the
existing TaskSupervisor, database leases/fences, persisted retry/outcome state
and recovery. Dispatch requires explicit activation after build; discovery,
health and bounded persisted status do not deliver work. Local queue admission
is never promoted to durable acknowledgement. [OUTBOX](OUTBOX.md) and
[ADR 0026](adr/0026-transactional-outbox.md) define conditional at-least-once
delivery, duplicate/unknown outcomes and the receiver's idempotency boundary.
Current-candidate verification remains separate from implementation status.

## Optional object storage after PR #30

[ADR 0027](adr/0027-object-storage.md) and [OBJECT-STORAGE](OBJECT-STORAGE.md)
describe the default-disabled provider-neutral contract and native OpenDAL S3 adapter.
The managed handle applies verified tenant scope, explicit permissions,
streamed byte limits, finite concurrency/memory, sequential multipart cleanup,
the existing resource/operation lifecycle and safe GET capability issuance.
S3 presigned PUT fails closed because no exact-length native capability contract
is verified. The working file API and disposable native-service runner use
the existing CLI and verification semantics; static discovery is not a service
probe. Current execution evidence and unavailable checks remain in VERIFICATION,
separately from unmeasured productivity/runtime targets.

## Static plugin interface after PR #30

[ADR 0028](adr/0028-static-plugin-interface.md) adds the optional `plugins`
feature and typed static registration over the existing API builder. Public
metadata describes identity, semantic versions, capabilities, prerequisite
plugins and required features; invalid combinations fail before resource I/O.
Resource Lifecycle and TaskSupervisor remain the owners. Additive CLI plugin
inventory and safe diagnostics support downstream developers and coding
agents; [the guide](PLUGINS.md) and
[external examples](../examples/external-plugins/README.md) describe real use.
Exact-head execution remains separate in [VERIFICATION](../VERIFICATION.md).

## Combined ADR 0023 / 0024 / 0025 candidate

Native gRPC, jobs, events and signed webhooks share the existing resource/task
owners and are composed in real isolated acceptance scenarios. Static capacity
preflight adds job workers, event consumers and the optional health worker
before resource startup. Default features remain unchanged. Existing CLI and
legacy Rust report contracts are retained. [Integration details](INTEGRATION-PRS-27-28-29.md)
separate source CI, combined execution and versioned primary/advanced product
measurements; current results are in [VERIFICATION](../VERIFICATION.md).

Combined product `a3a70ec` passed **82/82 GitHub CI jobs**, including five new
composition regressions on Linux and Windows and the separate `grpc,jobs` CLI
feature job. This is functional/compatibility evidence, not whole-product
performance or productivity acceptance; [measured costs](PERFORMANCE.md)
retain missed, inconclusive and unverified target outcomes.

## Supervised background jobs after PR #25

[ADR 0024](adr/0024-supervised-background-jobs.md) adds optional typed jobs over
the existing application TaskSupervisor. Queue, workers, schedules and retained
outcomes are bounded; registrations do not execute jobs. Delivery is volatile
and process-local. Persistence is a separate explicit adapter boundary; no
durable job backend is supplied. The separate ADR 0026 outbox does not change
that volatile job contract. The Event Bus composes
through ADR 0025. [JOBS](JOBS.md)
defines scheduling, failure, overlap and CLI guarantees. Exact-head evidence
remains in VERIFICATION, separately from capability implementation.

## Optional events and webhooks (ADR 0025)

The post-PR-25 slice adds typed event envelopes, bounded local subscriptions and
managed signed webhooks under the existing task/resource/operation owners.
[EVENTS-WEBHOOKS](EVENTS-WEBHOOKS.md) distinguishes admission, processing and
receiver acknowledgement. External messaging is an explicit adapter contract;
no bundled broker, durable dispatcher or exactly-once guarantee is implied.
Current-head CI and product-target measurements remain separate evidence.

## Historical ADR 0020 / 0021 / 0022 candidate

Typed infrastructure and disposable fixture ownership share the ResourceGraph; realtime route declarations use RoutePolicy and typed headers, the existing authentication and connection/task lifecycle. Static discovery and CLI check/doctor report registered realtime contracts; doctor does not perform a message exchange. Existing HTTP SDK contracts remain separate from the realtime message schema gap. The combined product revision `d0d37ec` passed all 72 CI jobs; independent results remain historical. The subsequent target-policy integration requires its own exact-head verification.

`Implemented` means the stated bounded capability exists. `Partial` means the broader area has the explicit gaps in the last column. `Planned` means roadmap only. Implementation status and CI verification are separate: see [VERIFICATION.md](../VERIFICATION.md) for exact commits and results, and [ROADMAP.md](../ROADMAP.md) for phase acceptance gates. No production-readiness or performance claim follows from this inventory.

## Developer and agent tooling after PR #20

ADR [0021](adr/0021-developer-agent-discovery.md) adds `discover --json` from the
existing registry and runner, diagnostic codes with contract/fix guidance,
additive typed header registration/OpenAPI/SDK, finite referenced query
scalar/enum export, explicit disposable PostgreSQL fixture resources, conservative
incremental watch and CLI bench over the existing harness. Exact-head execution
remains separate in VERIFICATION. [AGENT-GUIDE](AGENT-GUIDE.md) links real examples;
no broader roadmap item is claimed implemented.

## Typed infrastructure composition after PR #20

[ADR 0020](adr/0020-typed-infrastructure-composition.md) adds build-time shared
provider/metrics configuration, typed resource keys, reusable route policies,
typed transaction/cache errors, safe audit preparation and controlled native SQL
options. Existing low-level APIs and runtime owners remain. The reference and
SQL/enterprise templates use these mechanisms; [COMPOSITION](COMPOSITION.md)
documents use and limits. Candidate CI evidence remains separate in VERIFICATION.

## PR #17–#19 integration

At this historical integration the product and its benchmark/reference consumers
used the unpublished development label 0.3.0, SQLx 0.9.1, patched SQLite and
Rust 1.95.0. The private lifecycle/schema optimizations retain
all existing policy and ownership gates. Local fixture setup/main/teardown use
one owned loopback address per case, with Host and tenant replay isolation intact.
At recorded product revision `f9a826f`, the real Redis and Valkey reference
profiles each passed all 20 in-process and all 20 local fixtures, with 201 replay,
one stock effect and zero fixture skips/failures/runtime errors. Each passed
the same 33 scenario groups; historical 19/19 supported-subset success does not
satisfy this integrated gate. Five committed
lockfiles, reference dependency licenses and Linux/Windows MSRV are included in
the compatibility evidence. Exact results are in VERIFICATION; target completion
is not implied by source integration. The native cache loader retains one
lexical pin owner through its existing budget; started loaders drop before cache
storage and serialization release. Redis/Valkey index pruning matches the native
strict expiry boundary while missing-state checks still fail closed. These
repairs do not close the typed loader-error or other general API ergonomics gaps.
The measured 7.43% infrastructure-code reduction at that checkpoint did not meet the former 80% hypothesis, now historical.

| Area | Status | Current behavior | Remaining work / limits |
|---|---|---|---|
| Infrastructure composition | Implemented bounded slice | Shared explicit provider/optional Metrics, type-checked ResourceKey registration and dependency preflight, existing lifecycle contexts passed to adapters, graph-owned cache composition, reusable RoutePolicy (ADR 0020) | No DI container, automatic dependency discovery, secret rotation, policy inference or new runtime owner; source-reduction/performance acceptance remains measured separately |
| Orders/inventory reference | Implemented example; CI evidence separate | Isolated APIKit/raw Axum apps share real PostgreSQL business rules; verified tenant grants, transaction-atomic stock/order/audit, durable order key, Redis/Valkey replay/quota and metadata cache, typed pagination, registry/SDK and existing CLI acceptance | See ADR 0019 and REFERENCE-API for error/header/audit/fixture ergonomics; source-size ratio is not whole-product parity, current [20% minimum target](PRODUCT-TARGETS.md) acceptance, production readiness or runtime performance |
| HTTP runtime | Partial | Axum/Tower/Tokio managed GET/POST/PUT/PATCH/DELETE; per-method access/budgets; native HEAD and 404/405; connection capacity, timeouts for unfinished request heads and unused connections, bounded graceful/forced server drain, also for a program with its own server (`RunningApi::listener`, [guide](OPERATIONS.md#inside-another-program)); optional list of host names against DNS rebinding (`allowed_hosts`, [guide](AUTHENTICATION.md#which-names-a-server-answers-for)) | CPU isolation, limits for each client address, complete disconnect coverage and protocol-specific stream policies |
| Resource DAG / registry | Partial | Bounded startup waves, immutable typed registry, required/optional behavior, sibling rollback, cancellation-safe ownership, global startup/shutdown budgets and reverse cleanup | Failed-start handle replacement and production-scale stress/soak |
| Resource state / recovery | Partial | Historical startup versus current state; explicit in-place recovery; opt-in finite automatic attempts, capped backoff, consecutive-observation hysteresis and inspectable exhaustion (ADR 0016) | Event streaming, failed-start replacement and distributed retry coordination |
| Request lifecycle | Partial | Request ID, one absolute deadline/cancellation and permits through response-body EOF/error/drop; ordered capacity/global quota/verification/authorization/scoped traffic/extraction/response and operation trace inheritance | Complete wire-disconnect detection, detached/blocking-work ownership; post-header failures terminate the body |
| Error handling | Partial | Correlated RFC 9457 `ApiError`; normalized 404/405/413/raw extractor errors; semantic headers preserved; readiness and explicit app problems retained; opt-in `OwnError` for one answer and `ErrorFormat` per route or application, also in OpenAPI and CLI checks ([guide](ERRORS.md)) | App-owned error validation/redaction and failures after response headers remain outside normalization |
| Validation | Partial | `Validate`, `ValidatedJson/Query/Path`, explicit model validator adapter; CLI offline Draft 2020-12 response schemas, JSON-pointer/header/content-type assertions and registered JSON/text decoding; opt-in bounded runtime request/response checks under the same lease, including cache/replay and pre-304/HEAD representations | Declared byte contracts avoid JSON collection; arbitrary stream/query schema validation and external/dynamic references remain unsupported |
| Auth / authorization | Partial; E1 reference implemented | Verified immutable principal/tenant, native API-key/JWT/OIDC adapters and typed policy; canonical cookie/redirect/CSRF contracts, resource-backed verifier and sealed request context; 14-operation real Keycloak/PostgreSQL session reference with local membership/session revocation and fenced refresh | Full E1 evidence is tracked separately; deployment issuer/TLS, online open-stream revocation, multi-issuer/opaque-token adapters, transparent session-provider JWKS rotation and production stress remain open |
| CORS | Implemented bounded slice | Disabled by default; explicit exact HTTPS/loopback origins, concrete methods/headers, credential opt-in, bounded preflight lifetime via Tower | Application CSRF/cookie/session policy and deployment validation |
| Policy profiles / endpoint limits | Partial | Shared named-profile capacity/deadline/access; typed application → profile → endpoint tightening with widening rejection; route version/deprecation metadata | Resolved-policy inventory is implemented (ADR 0021); richer policy tiers and route versioning remain |
| Configuration / secrets | Partial | Typed JSON settings and explicit dev/test/prod selection; defaults → base → selected profile → allowlisted env; secret references, deadline-bound provider contract, env provider, non-serializable zeroizing values and explicit literal redaction (ADR 0008) | Rotation, additional providers, application-specific schemas; CLI explicitly consumes the shared provider (ADR 0014); no hot reload |
| Resource budgets | Partial | Non-waiting scoped admission through response bodies; absolute deadline/request-body cap; resource/application startup, shutdown and server drain bounds; connection/task capacity; shared OperationContext | Automatic driver capacity sizing, CPU isolation and hard process-RSS bounds; response byte quotas apply to declared E2 routes |
| Health manager | Partial | Bounded probes/dependency readiness, truthful unprobed evidence, terminal-state protection; opt-in one supervised poller with cycle budget and recovery hysteresis | Public on-demand whole-probe deadline, process restart and adaptive/distributed scheduling |
| Task supervisor | Partial | Existing named JoinSet owner, bounded admission/completion records, outcomes and resumable drain; facade shares that owner with application tasks/health polling and optional job workers, joining before resource stop | Automatic arbitrary-task discovery, arbitrary-task restart and blocking-work isolation |
| Resilience | Partial | Opt-in per-dependency manager; bounded repeatable retry, exponential equal jitter, single half-open probe, generation-safe completion, fail-fast bulkheads, deadline/cancellation, resource-owned close/drain (ADR 0008) | Automatic adapter adoption, distributed retry budgets, degraded mode, operational stress/soak |
| Macros | Partial | Opt-in endpoint/model derives, typed routes!, named path models, optional JSON/extensions, HTTP parts, HTML/text/header tuples, major-version metadata, Cargo alias resolver and real renamed dependency fixture (ADR 0015) | Multipart/custom extractors, arbitrary response wrappers; unsupported signatures use builder |
| OpenAPI / compatibility | Partial | OpenAPI 3.1 inventory; Schemars type schemas, status/media alternatives, problem contracts, bearer/header-key/OIDC declarations derived from registered verifier with mismatch rejection, typed auth extensions, path/query metadata; CLI status/media validation | ADR 0015 adds deterministic snapshot/base-diff gates, URL major/deprecation policy and optional offline body checks; E2 adds declared HTTP binary metadata; broader parameters, arbitrary stream schemas, semantic linting and legacy custom-authorizer proof remain open |
| SQLx | Partial | SQLx 0.9 PostgreSQL/SQLite/MySQL native pools, patched SQLite floor; aggregate configured connection allowance, bounded acquisition and typed domain-error transactions, provider-backed startup and native options with enforced TLS/pool budgets, opt-in native migrations | Production TLS evidence pending; driver statement-server deadlines and cluster-wide allocation remain open; trusted hooks must be safe to repeat and avoid sensitive diagnostics |
| HTTP cache | Partial | Opt-in bounded complete 200 GET/HEAD; explicit public/tenant/principal scope, configured Vary, ETag/304, Date/Age freshness, CacheAside singleflight/exact invalidation (ADR 0012) | Conservative RFC 9111 origin subset; unsupported/no-cache/streaming paths bypass, conditional processing there remains app-owned; no background revalidation/distributed coherence |
| Memory cache | Partial | Moka TTL/TTI, weighted capacity, legacy raw API and shared scoped CacheStore; bounded cache-aside with typed loader errors, same-instance load/invalidation serialization and closed admission | Weights are not RSS; verified scope and mutation ordering remain app-owned |
| Distributed cache | Partial | Optional Redis/Valkey standalone RESP, bounded socket slots, explicit lifecycle health/recovery, TTL, exact-key invalidation, optional L1/L2 and failure policy | Production TLS pending; no distributed lock/coherence, cluster/Sentinel, or L2-hit promotion |
| HTTP client | Partial | Legacy native reqwest/rustls preserved; additive named-destination managed HTTP/1 client with public/pinned egress, logical-call and exchange slots, bounded bodies/headers, controlled redirects, W3C propagation, same deadline/cancellation and explicit resilience binding and reuse by default OIDC transport (ADR 0013) | Managed mode has no idle pooling/HTTP2; OS closing sockets/RSS, production TLS/DNS acceptance and automatic request-context discovery remain outside its bounds |
| Rate limiting | Partial | Optional global ingress/profile/endpoint/principal fixed-lifetime quotas; bounded Moka/Redis coordination, 429/no-store/Retry-After, fail-closed capacity/outage | Conservative full-window retry hint; no sliding fairness, automatic refunds, proxy identity or production stress proof |
| Idempotency | Partial | Optional scoped atomic claim, SHA-256 fingerprint, bounded 2xx replay TTL, persistent uncertain outcomes, fenced reconciliation and Once-only resilience | Local restart/Redis state loss not durable business transactions; no automatic uncertain-claim expiry/takeover or exactly-once guarantee |
| Pagination / filtering / sorting | Implemented bounded slice | Compatible offset helpers; typed bounded cursors with scope/version/order, unique final sort field, strict overfetch progress and typed filter validators (ADR 0015) | Application owns SQL, authorization, collation, comparator correctness and snapshot isolation; unsigned cursors are not trusted identity |
| Observability | Partial | Managed request projections via [FromScope](AGENT-GUIDE.md#managed-request-data), bounded request/dependency catalogs, counters/active/outcomes/errors, histograms and cumulative P50/P95/P99 upper-bound estimates; SQL acquisition/transaction/pool, CacheAside hit/miss/store/invalidation, resilience attempts/state and finite traffic observations; optional Prometheus and OTel API instruments, shared OperationContext W3C context and explicit native span helper (ADR 0013) | No metrics server/global provider/exporter worker; raw-driver calls require explicit instrumentation; no exact rolling percentiles, CPU/RAM collector or performance claim |
| Audit trail | Partial | Verified-principal actor factory preserving issuer/tenant boundaries, bounded vocabulary, default redaction/trace, v1 record/persistence contract, sink-free or trail-policy preparation (ADR 0020), fail-fast delivery and existing deadline/lifecycle ownership | Preparation is not delivery/durability; app persists inside its business transaction; retention, isolation and integrity remain app-owned; no default store, queue or retries |
| Discovery / agent workflow | Implemented bounded slice | Versioned `Api::inventory` and `discover --json`: resources, actual compiled features, resolved policies, headers/OpenAPI schemas, typed jobs, outbox definitions, optional static plugins and runner fixtures; actionable check/doctor diagnostics | Static metadata is not health/coverage evidence; no runtime credentials or concrete test payloads; see ADRs 0021/0024/0028 |
| Embedded CLI / reports | Partial | `contract snapshot/breaking/sdk`, `discover/routes/check/doctor/health/openapi/call/trace/test/serve/migrate`, optional `jobs list/test/status` and `outbox list/status`; additive v1 envelopes, stable exits, phase evidence; skipped/empty/unprobed outcomes stay incomplete | Business-rule correctness is not implied by status/schema checks; saved job status is explicitly non-live; outbox status reads a bounded persisted snapshot without activating dispatch |
| Fixture / response runner | Partial | Strict fixture v1, shared SecretProvider and legacy env flags, negative requests through real middleware, per-case factory, bounded isolated setup/teardown request steps, schema/header/JSON assertions and retained phase/cleanup evidence | Factory must select disposable resources; ADR 0021 supplies explicit PostgreSQL schema owner/setup with commit fencing; SQLite uses existing in-memory resources; arbitrary hooks/all-backend rollback are not supplied |
| Local / live / changed / watch modes | Partial | Owned loopback; named authorized read-only live HTTP(S) with origin/path bounds, no redirect/proxy/retry; in-process trace; explicit complete changed map with full fallback; serial fresh-build watch/dev; accumulated content changes reuse the conservative selector | Production TLS/provider acceptance, remote writes, native file events, compiler-derived maps and outside-workspace watching |
| CLI generator / build / dev / migrate | Implemented bounded slice | `new/add/generate`; minimal/SQL/enterprise profiles; exact Cargo-artifact build and owned dev reload; offline migration plan, read-only ledger status and explicitly confirmed dev/test apply via native SQLx | Generated-project customization beyond managed module files is app-owned; no production apply, down/reset or process-tree containment; bench delegates to the existing local harness |
| Performance measurement | Implemented bounded slice | Existing isolated Axum/APIKit workspace and paired base/head CI; balanced repeated trials and paired effect intervals, full-body latency/throughput/errors, CPU/RSS, DHAT and separate instruction profiles, build/binary/dependency provenance; active API-key, Moka data-cache, private SQLite and bounded schema fixtures (ADR 0017) | Dedicated-runner acceptance, remote DB/cache and JWT/OIDC operational scenarios, open-loop overload and production-duration soak; exact executed results in PERFORMANCE/VERIFICATION |
| Test harness / fault simulation | Partial | Deterministic resource/request/CLI and data/resilience regressions; SQLite, explicit PostgreSQL/MySQL/Redis/Valkey service jobs, 49 facade feature configurations, three CLI driver checks and Linux/Windows generated-project acceptance, plus bounded lifecycle soak and dedicated contract/SDK and performance CI, cross-module identity/traffic/deadline/metrics, isolated authentication/telemetry regressions and trybuild | Automatic property/fault generation, transactional fixtures, comprehensive stress/soak |
| SDK generation | Partial | Contract-scoped pinned OpenAPI Generator Rust/TypeScript adapters; CI compiles and exercises actual generated clients against owned quickstart, including IDs above i32, typed headers and referenced optional scalar/enum queries (ADRs 0015/0021) | Full OpenAPI 3.1 shapes, other languages, publication and consumer acceptance; TypeScript number cannot represent all u64 values |
| Security / release stability | Implemented bounded slice | Defensive owned-source threat model; raw-JSON known-secret redaction; production live HTTPS; native TLS provider ownership; Rust 1.95.0/MSRV inheritance, strict warnings, audit/deny and Rust API compatibility CI; SemVer/deprecation/disclosure policy and explicit unpublished 0.3 native SQLx boundary (ADR 0018) | Current-head evidence in VERIFICATION; documented advisory exceptions, real TLS/issuer/proxy acceptance, behavioral compatibility and actual beta candidate verification remain open |
| Release preflight | Implemented bounded slice | CLI `preflight`: one verdict from the existing application, resource, test, contract, client-type and migration checks; incomplete checks are never green; `--fix` writes only the snapshot, client types and empty cases; a breaking change needs approval of exactly that change ([ADR 0037](adr/0037-release-preflight.md)) | Proof that the program was built from the named commit; protobuf descriptors and generated OpenAPI SDKs are not part of the verdict |
| Managed HTTP bytes | Implemented bounded E2 scope | Optional `byte-streams`, known/unknown length, total/chunk/retained-buffer quotas, global/tenant slots and windows, original operation ownership, discovery/OpenAPI, CLI and native clients | No compression/encryption/range, generated streaming SDK, online revocation or hard RSS guarantee; [E2](E2-BYTE-STREAMS.md) |
| Resumable uploads | Implemented bounded slice | Optional `uploads`: tus 1.0 (creation, expiration, termination) to files on disk, bound to an owner, with reserved room, one writer, confirmation after the disk has it, continuation after a restart, one last word of the application that is remembered for an hour ([guide](UPLOADS.md), [ADR 0041](adr/0041-resumable-uploads.md)) | One process for each folder; sizes must be known; no checksums, no parallel parts, not the IETF draft yet; not into object storage |
| Files | Implemented bounded slice | Optional `files`: a file or any source read by position as an answer, with ranges, `If-Range`, versions, 304/412/416 and `HEAD`; constant memory, a place of its own instead of one among requests, broken off when the content changes, bounded for clients that stand still; folders for web interfaces; short-lived read addresses for elements that cannot send a credential ([guide](FILES.md)) | One range each; no compression; object storage has no positioned read |
| Typed operations | Partial | Optional `operations`: one definition (name, input, output, access, deadline, limits) and one function, called in process, as a managed HTTP endpoint with OpenAPI and, with `websocket`, over one connection with concurrent calls, cancellation, bounded memory, long replies in parts, a replaceable message envelope, a per-connection rule, calls of a lane in their order of arrival (`in_order`), a call that ends its connection after its reply (`end_connection`) and a caller who proves their identity in the first message (`sign_in`) or in the handshake; an application object that gets all calls of unregistered names in order and is the one ordered source of their answers and events and may hold the client back (`relay`, [ADR 0040](adr/0040-ordered-relay.md)), a bound on bytes the client has not confirmed (`max_in_flight`), and word of how each connection ended (`on_end`); with `websocket-compression`, `permessage-deflate` for the operations, feeds and relay texts the application names, compressed once for all receivers and inflated within the message and memory limits ([ADR 0039](adr/0039-websocket-compression.md)); declared input rules always run, panic isolation, private error causes, public error data, call observer, error presenter and one fallback for unregistered names; begun work that completes without its caller (`Call::finish`), bounded blocking functions and a shared default deadline; discovery, calls and test cases by name, missing coverage, contract snapshot and compatibility of socket operations, generated TypeScript types and client ([guide](OPERATIONS.md), [ADR 0036](adr/0036-typed-operations.md)) | Live targets for calls by name; generated clients in other languages; integers above 2^53 in TypeScript |
| Live streams | Implemented bounded slice | Optional `live`: a numbered feed encodes an event once for all followers; a live operation replies and is then followed by events over the operation WebSocket or as server-sent events; resumption by position with a stated reason when impossible, snapshots tied to a position, per-feed and total byte bounds, a rule for slow followers (end, newest per key, join, close), revocation, fair sharing with replies, shutdown, bounded metrics; test cases that expect events, contract comparison of event types, TypeScript `follow`; for servers with their own distribution a numbered log of application values on the same ground: atomic batches, bounded reads with a stated reason, optional reservation; event bound and optional oldest-first rule for all together ([guide](LIVE.md), [ADR 0038](adr/0038-live-streams.md), [ADR 0042](adr/0042-numbered-log.md)) | One process only: no broker adapter; kept events do not survive a restart; server-sent events are not compressed |
| WebSocket / SSE | Implemented bounded first slice; broader area partial | Independent opt-in features, typed JSON and explicit opaque binary callbacks, verified tenant context, separate handshake/session budgets, memory charged as it is used within connection, tenant and total bounds, open connections of a caller ended with a reason (`AppState::connections`), native heartbeat, idle/expiry, supervised shutdown, finite metrics and real local CLI exchanges (ADR 0022) | HTTP/1 WS only; revocation reaches one process; WebSocket compression only on operation sockets and without a context between messages ([ADR 0039](adr/0039-websocket-compression.md)); production TLS/proxy/load, per-message domain quotas, replay and message schema/SDK export remain open; [guide](REALTIME.md) |
| gRPC | Implemented bounded first slice; broader area partial | Opt-in Tonic/Prost native generated services and all four RPC forms, existing verified principal/authz/budgets/resource lifecycle/task owner, bounded message/stream handling, gRPC statuses/trailers, descriptor discovery/export, real local CLI calls and shared REST/gRPC domain example (ADR 0023) | Production TLS/proxy/load, online revocation, reflection, additional generated languages and matched productivity/runtime acceptance; [guide](GRPC.md) |
| Background jobs | Implemented bounded first slice; broader area partial | Optional typed definitions/registration, bounded volatile queues and workers, one-off/delayed/fixed-delay execution, explicit retry policy, cancellation/deadline/outcomes, overlap control, static discovery and isolated CLI tests under the existing TaskSupervisor (ADR 0024) | No durable backend, restart recovery, cluster scheduler or exactly-once guarantee; persistence contract is an extension boundary; see [JOBS](JOBS.md) |
| Events / local publish-subscribe | Implemented bounded first slice; broader area partial | Opt-in typed versioned envelopes, explicit registered subscriptions, bounded atomic local fan-out admission, finite queue/consumer budgets, shared OperationContext/PrincipalContext and application TaskSupervisor; static discovery (ADR 0025) | Process-local queues; acceptance is not handler success; no automatic local retry/deduplication, durable replay, transaction coupling or exactly-once guarantee |
| Webhooks | Implemented bounded first slice; broader area partial | Optional proven-library signing/raw-body verification, SecretProvider, existing managed HTTP egress and ResilienceManager, delivery outcomes and bounded receiver deduplication (ADR 0025) | Process-local delivery/dedup state; remote effects can be uncertain after timeout; production TLS/interoperability, persisted delivery ledger and transactional completion remain open |
| External messaging adapters | Contract implemented; native adapters planned | Transport-neutral versioned event/envelope and explicit delivery contract reusable by optional integrations | No Kafka/NATS/RabbitMQ/Redis Streams driver, broker, consumer-offset store or distributed delivery guarantee is installed |
| Transactional outbox | Implemented bounded first slice; broader area partial | Optional typed records/storage contract, same-transaction native PostgreSQL insertion, bounded supervised consumers, lease/fencing, persisted delivery/retry/unknown state, restart recovery and completion-aware local/webhook destinations; static discovery and read-only persisted CLI status (ADR 0026) | Conditional at-least-once delivery; duplicates and uncertain effects possible; no exactly-once, global ordering, automatic retention/reconciliation or durable job scheduler; production HA/soak and matched performance/productivity remain unverified; [guide](OUTBOX.md) |
| Object storage | Implemented bounded first slice; broader area partial | Optional neutral adapter contract and native OpenDAL S3 client, verified tenant/permission scope, streaming exact byte limits, finite operation/buffer/list/multipart budgets, owned native-writer abort cleanup, shared resource/secret/deadline/resilience/metrics, GET presigning, CLI discovery and file API example (ADR 0027) | S3 presigned PUT unsupported until exact-length enforcement is verified; direct URLs bypass process quotas; bucket lifecycle required for crash/unknown-ID cleanup; no durable journal, ownership database or exactly-once writes; production IAM/TLS/provider/load and measured efficiency remain open |
| Plugin interface | Implemented bounded first slice; broader area partial | Default-disabled `plugins`; typed Rust Plugin/PluginRegistrar, explicit identity/version/capability metadata, dependency-first compatibility and feature checks, typed outbox and managed object storage registration, existing resource/route/policy/adapter composition, shared lifecycle/task ownership, CLI inventory/diagnostics and external consumer examples (ADR 0028) | Trusted compiled application code; no sandbox, dynamic loading, stable binary ABI, hot replacement or remote installation; behavioral compatibility and candidate execution require tests; runtime/productivity measurements remain unverified |

## Workspace boundary

Private runtime cost reductions share the already resolved route runtime and
pin native deadline/cancellation futures inside the existing response owner.
Correlation formatting reserves its known size, and the coordinator reuses its
already isolated cancellation child. These changes retain public context
shapes, the full response lifetime and all security/ownership checks; measured
allocation and timing effects are separate from source implementation status.
The measured schema follow-up keeps compiler reachability behind explicit
installation, reuses preparation within `build`, shares one immutable fallback
problem validator per check/build pass, and removes media-key/traversal heap
work on the request path. Deferred identity checks carry only the verified
expiration value while retaining the complete principal extension. Public
check freshness, document limits, explicit route schemas and expiry-after-wait
behavior have focused regressions; measured effects remain in PERFORMANCE.

`examples/orders-inventory` is a separate unpublished workspace with its own
lockfile. It adds no root workspace member or default feature dependency. Its
shared domain crate exists specifically to hold business logic identical for
the APIKit and raw Axum consumers; generated SDK consumers remain separate.

Current members: `apikit-core`, `apikit`, `apikit-cli`, `apikit-macros`, the `quickstart` example, an actual renamed-dependency macro fixture (`renamed-macro-fixture`) and the downstream `apikit-external-plugins` example. The plugin example uses public APIKit contracts and optional native cache composition; it adds no default facade dependency. Core stays transport-independent; optional facade adapters use feature flags; CLI is an optional consumer of the same public app/router/lifecycle. Prefer modules before crates. Split only for feature isolation, compile-time macros, public API or clear ownership; do not add empty crates to match future roadmap names.
