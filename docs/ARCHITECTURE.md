# Architecture

This document describes the integrated code. Verification of a particular revision is recorded in [VERIFICATION.md](../VERIFICATION.md); broader incomplete work remains in [ROADMAP.md](../ROADMAP.md).

The owner-approved next direction is [ADR 0035](adr/0035-product-evolution-and-data-flows.md).
It permits replacing inadequate unpublished APIs while retaining the existing
resource/request/connection/task ownership guarantees. E1's scoped identity
reference and E2's optional HTTP bytes/binary WebSocket codec use those owners, and
so does the compression of operation sockets
([ADR 0039](adr/0039-websocket-compression.md)); other compression and payload
encryption remain planned. Ordinary HTTP body frames,
storage ByteStream, textual SSE and native gRPC retain distinct contracts.
The [#43–#45 integration record](INTEGRATION-PRS-43-44-45.md) separates source
acceptance from verification of their combined candidate.

## Layers and public boundaries

The [#47–#49 integration](INTEGRATION-PRS-47-48-49.md) keeps one pinned producer
slot in `OperationContext::run`. A private pinned waiter value contains the same
native cancellation and timer futures; its pending polling and terminal cleanup
are shared independently of producer type. This adds no allocation or lifecycle
owner. Ready work still avoids waiter registration, while pending work keeps
cancellation/deadline priority, cooperative polling and producer drop before a
terminal result. Static code size and measured runtime effects remain separate.

ADR 0032 keeps these owners while reducing measured cost. Immediately ready
operations complete before waiters are registered; pending operations keep the
same pinned future and absolute budget. Optional request-state boxes exist only
on selected branches. Explicit health/jobs/events setters retain typed worker
entry points, so unused startup branches need not link their worker machinery.
Shutdown and Drop use one cleanup-worker type, still independent of a dropped
waiter. PostgreSQL outbox insert/quota work shares one statement after the
existing namespace lock and fresh duplicate lookup. See
[the decision](adr/0032-verified-performance-gaps.md) for tradeoffs and preserved
security, ownership and uncertain-outcome semantics.

The [core runtime cost follow-up](performance/core-runtime-costs/README.md)
keeps each operation in one projected pinned slot, rather than reserving space
for both the captured input and a second pinned slot in an async wrapper. Native Tokio
cancellation/deadline waiters are still lazy; terminal completion drops the
producer before publishing its result. Original HTTP route/fallback dispatch,
HEAD/Allow behavior and response-body ownership are retained. The outbox setter now
retains its typed bind entry point, following health/jobs/events registration;
this changes link reachability, not worker activation or resource ownership.
Outbox durable boundaries validate and strip process-local authority once.
SQL locking, snapshots, transactions, quotas, fencing and unknown outcomes are
unchanged. The report separates allocated bytes, code size and observed RSS.

ADR 0026 adds optional transactional outbox contracts and a native PostgreSQL
adapter over the existing SQLx pool. Business SQL and typed event staging share
the existing transaction owner; namespace quotas, leases, scope-bound fencing,
attempts and acknowledgements are stored in PostgreSQL. Explicitly activated
workers use the same AppTasks/TaskSupervisor, and join before resource cleanup.
Build/doctor/status never dispatch retained records. Local delivery awaits
handler completion; webhook delivery awaits the existing managed transport's
HTTP acknowledgement. See [OUTBOX](OUTBOX.md) for conditional at-least-once,
unknown outcomes, durable consumer deduplication and recovery limits.

```mermaid
flowchart TD
    App[Application domain and resources] --> Kit[apikit facade]
    CLI[Embedded CLI and fixture runner] --> Kit
    Kit --> HTTP[Axum and Tower request lifecycle]
    Kit --> Core[apikit-core lifecycle and task ownership]
    Kit --> Adapters[Optional native driver adapters]
    Core --> Tokio[Tokio]
    HTTP --> Tokio
```

`apikit-core` has no Axum dependency. The facade owns the router, HTTP policy and integration with managed resources. `apikit-cli` is an optional consumer of those public contracts; deployed APIs may call `Api::build()` and `RunningApi::serve()` directly. Optional `postgres`, `sqlite`, `mysql`, `cache-memory`, `cache-redis` and `http-client` features expose native SQLx/Moka/reqwest types rather than a parallel ORM, cache or HTTP implementation. The CLI's loopback transport uses Hyper; it does not make optional facade adapters mandatory.

Optional `object-storage` supplies the tenant-aware managed contract;
`object-storage-s3` delegates provider protocol/signing to Apache OpenDAL
and transport to native reqwest. Its ResourceGraph-owned handle retains finite
operation/buffer admission and download stream leases. Sequential multipart
uses a bounded cleanup journal owning opaque local native-writer handles,
explicit abort and shutdown; native OpenDAL retains provider IDs. Memory
reservation includes both assembly and native retained parts. Drop
never starts a detached transfer/cleanup task. Bucket lifecycle handles
process-death/unknown-ID recovery. This adds neither a storage server nor a
second task owner. S3 presigned access is GET-only until an exact-length native
PUT capability contract is verified. See [OBJECT-STORAGE](OBJECT-STORAGE.md)
and [ADR 0027](adr/0027-object-storage.md) for capability and accounting limits.

## Static plugin composition (ADR 0028)

The optional facade `plugins` feature is a build-time composition boundary over
the existing API builder. `Plugin` supplies bounded public metadata and a typed
synchronous registration callback. `Api::plugin` checks identity, semantic
version/interface compatibility, required features and already-registered
prerequisites before calling the registrar. Dependency-first registration
rejects forward/cyclic references without adding another runtime DAG or
scheduler. Invalid registration is latched and rejects check/build before I/O.

`PluginRegistrar` delegates resource, route, policy and optional adapter
contributions to their existing registration paths. Singleton conflicts fail
instead of replacing a previously installed mechanism. Runtime resources still
use `ResourceSpec`, typed registry handles and explicit resource dependency
edges; plugin prerequisites do not establish resource start/stop order. Tasks
still use the application TaskSupervisor. Plugin traits have no separate
start/stop hooks, runtime state machine or request-path dispatch.

Discovery exposes the successful public manifests and interface version
without configuration or secrets. Doctor reports existing resource health,
not a parallel plugin health result. The statically linked implementation is
trusted application code; capabilities do not sandbox Rust or grant route/
tenant authority. Cargo features control compilation, while registration
controls actual contributions. See [PLUGINS](PLUGINS.md) and
[ADR 0028](adr/0028-static-plugin-interface.md).

## Resource graph, health and task lifecycle

The public async `Api::build` keeps its setup state machine behind one
boxed future per build. This limits duplication in downstream executors.
The caller still owns cancellation. Policy and route shape maps are private
lookup tables, and contract ordering remains independent of hash iteration.
An empty graph validates budgets, cancellation and the deadline before
returning directly. A graph with resources retains the startup coordinator
for rollback and ownership transfer.

Graph validation borrows names. Inspection chooses the first eligible name
in lexical order. Startup takes a complete bounded wave from the reverse-sorted
spec list before processing its results. Dependency lookups and probe results
use private hash tables. Snapshots stay in a fixed name-sorted vector, and
shutdown still visits successful starts in reverse order.

Explicit shutdown and drop take the resource owner once and close admission
before spawning the same cleanup worker. Only explicit shutdown waits for
its result. Dropping that waiter leaves the worker responsible for cleanup.

ADR 0020 adds build-time `Infrastructure` composition over the existing Api and
graph, sharing an explicitly supplied SecretProvider and optional Metrics.
ResourceKey binds names to native handle types; typed dependency mismatches fail
graph preflight before I/O. Cache composition creates ordinary graph resources,
and RoutePolicy fills the existing route registration. Neither adds a runtime
registry, lookup resolver, owner or task. Context-aware start/recovery hooks pass
the graph's existing deadline/cancellation to native adapter setup and providers;
successful handle handoff remains ahead of cleanup decisions. See [COMPOSITION](COMPOSITION.md).

Graph validation precedes I/O: names, dependency references/cycles, parallelism and timeouts must be valid. Stable topological waves start at bounded parallelism (default four, configurable 1..=64); adapters receive only declared dependencies. Registry handles are named `Arc<T>` values with checked downcasts and remain immutable during an instance.

ADR 0029 gives `AppState` one private immutable shared payload containing that
registry snapshot and the existing task/optional-module handles. State clones
share the payload; the registry no longer needs its former separate outer
`Arc`. Typed resource handles and explicit outbox activation are unchanged.
Retaining state does not reopen admission or replace resource cleanup ownership.

Required failure aborts startup; optional failure is recorded and propagates unavailable dependencies. A required dependent of a failed optional resource still aborts. The startup coordinator records every successfully completed sibling before reverse rollback and owns successful resources through result delivery. Dropping the startup waiter or losing the receiver triggers cleanup; it cannot discard a successfully returned handle without scheduling rollback.

Separate global startup and shutdown budgets default to 30 seconds. Per-adapter budgets only tighten remaining time. One startup deadline covers all waves; rollback gets its own cleanup budget. Shutdown includes the health/recovery gate and reverse stop calls in one deadline. Stop errors/panics do not prevent further attempts while time remains; stops not attempted by the cutoff are reported as timeouts. After first polling, the core shutdown worker retains ownership if its caller drops the wait. Raw `RunningResources` direct drop or an unpolled raw shutdown future still requires an explicit cleanup owner.

Startup reports remain historical evidence. Current state snapshots add previous state, stable reason and a saturating transition count without unbounded event history. On-demand probes have bounded concurrency and propagate dependency health. `Unprobed` means no current positive observation; it must not erase known failure evidence. Shutdown closes the common probe/recovery gate and late results cannot restore terminal resource states.

Explicit recovery remains opt-in, single-attempt and in-place. The gate, pre-probe, adapter hook and post-health proof share one budget; a hook's success alone is insufficient. ADR 0016 adds opt-in finite automatic attempts, capped exponential backoff and consecutive-observation hysteresis. A single named job in the supplied TaskSupervisor polls with an OperationContext cycle deadline and skipped missed ticks. On-demand readiness still reports actual observations. Published handles are never replaced; failed-start resources cannot be recovered. Whole-graph pre/post probes can spend the target's budget on unrelated resources. No application-write replay is introduced.

`TaskSupervisor` retains bounded task admission/recent completion details, IDs, owner/task names and success/failure/panic/timeout/abort outcomes. Detail eviction is visible while aggregate counters remain. The facade now supplies shared submission handles to this same owner; health polling consumes one of its task slots. Closing the app closes submission, cancels/joins owned jobs, then stops resources. Core callers can still own a supervisor directly. Failure policy defaults to continuing independent work, with explicit sibling cancellation available. Absolute job/shutdown deadlines remain resumable. Arbitrary spawned tasks and application payload memory are not discovered or bounded. See [CORE-LIFECYCLE.md](CORE-LIFECYCLE.md) and [ADR 0016](adr/0016-performance-lifecycle.md).

### Optional background jobs

ADR 0024 adds a typed job registry and bounded volatile queue over this same
application task owner. `Api::jobs` installs a fixed worker count; each worker
is an ordinary AppTasks submission. Pending/delayed/periodic entries are data
inside the finite queue, with no detached timer or per-job task. Per-definition
concurrency, serialized payload/result budgets and terminal retention are
explicit. Runtime handles observe the owning process and cannot reopen a closed
queue. Shutdown closes/cancels jobs and joins workers before resource stop.

Immediate, monotonic delayed and fixed-delay periodic submissions are explicit
after build. Registration, discovery and factory construction do not submit
business work. Handler contexts carry the existing Registry and OperationContext;
retry uses the existing ResilienceManager with explicit repeatability. Fixed
delay avoids overlapping copies/catch-up for one schedule; per-definition limits
govern independent submissions. Worker capacity is shared with health polling,
realtime sessions and other supervised tasks.

Queue/state/results are process-local and non-durable. The `JobStore` trait is a
separate protocol boundary with durable receipts, bounded documents, leases and
fenced settlement; it is not attached to this executor and has no supplied
backend. The Event Bus composes through ADR 0025; ADR 0026 adds separately activated transactional delivery.

In the combined ADR 0023/0024/0025 application, startup preflight sums job
workers, event consumers and the optional health worker against the same task
capacity before starting resources. Native gRPC producers and submitted app
tasks use the remaining slots at runtime. Existing close semantics remain
distinct: jobs cancel and join; already accepted events drain under their own
deadline and the supervisor cutoff. Resources stop only after that common task
owner completes. See [the integration contract](INTEGRATION-PRS-27-28-29.md).
See [JOBS](JOBS.md) for actual guarantees, state/retention, CLI and resource usage.

### Ownership across Core, Runtime and CLI

| Boundary | Owner and cleanup contract |
|---|---|
| Pending resource startup | Core coordinator owns successful handles until the receiver takes the result; cancellation or undelivered results trigger rollback. Partial adapter initialization remains the adapter's responsibility. |
| Built application | A private facade owner takes resources immediately after core handoff. Normal `shutdown` returns cleanup failures; dropping the facade owner schedules the existing bounded core cleanup while Tokio is alive. This does not change raw core direct-drop semantics. |
| HTTP serving | The existing owner retains resources through bounded graceful/forced HTTP drain, including a cancelled `serve` waiter. Native Axum connections use a bounded listener/I/O lease; force cancellation wakes pending socket operations. Unfinished drain is an explicit error. Task cleanup precedes resource cleanup. |
| CLI case / call / health command | CLI owns the running app, request/body work and explicit shutdown. Factory cases stop before the next case; assertion and cleanup errors are both retained. Dropped waiters rely on the same facade ownership, not a separate resource implementation. |
| Application tasks and external handles | Tasks submitted through the facade share its existing TaskSupervisor and close before resource stop. Arbitrary independent supervisors and router/registry/driver clones remain caller-owned; retained handles can keep allocations alive. Timeouts never reverse committed effects. |

All cleanup guarantees require a live Tokio runtime and cooperative async code. Runtime/process destruction, aborting panics, blocking work and non-yielding futures are outside them. Await explicit shutdown whenever its result matters; automatic cleanup cannot report a failure back to an abandoned caller. `Api::lifecycle` configures facade resource/server/task bounds, and `Api::health_polling` explicitly installs the monitor. These do not impose a total CLI suite-duration limit.

## Request path

The [E2 HTTP byte candidate](E2-BYTE-STREAMS.md) uses the installed request
operation and the existing response owner; it adds no stream scheduler.
Its byte limits are logical payload limits, not process-memory guarantees.

The same request coordinator owns admission, authorization, deadline/cancellation and response completion for each Axum method handler and the routing fallbacks. The selected policy/runtime is bound to the method router at construction; `MatchedPath` is used only for sanitized tracing. Axum remains responsible for path/method matching, HEAD, nesting and protocol routing behavior; APIKit does not implement a second router or resolve security policy from URL text. Built-in health routes and unmatched-path/method fallbacks use the application budget; only a matched endpoint adds its profile/endpoint budgets and access checks.

ADR 0017 shares that private immutable runtime through `Arc<RequestRuntime>` so
service clones do not copy its optional policy/identity configuration. The
existing response-body allocation contains pinned concrete Tokio timer and
cancellation futures; no separate boxed dynamic waiter or request queue is
introduced. The coordinator's OperationContext shares the already isolated
request cancellation child. Public child-context helpers retain their existing
semantics. All pre/post-poll interruption checks, pending wakeups and producer
drop before permit release remain part of the ownership contract.
Deferred identity checks retain only the immutable verified expiration value;
the full principal stays in the request extension. Expiration is still checked
after scoped waits, request validation and outgoing response validation.

[ADR 0029](adr/0029-runtime-cost-followup.md) composes that coordinator through a
native Tower `RequestLayer` and one `ServiceBuilder` application per method or
fallback. Readiness belongs to the same inner service passed into dispatch.
HTTP registrations retain one shared handler. Applying those layers to
the handler before Axum constructs its method route avoids cloning a nested
boxed service during dispatch. Function handlers reuse their native boxed
response future. Custom handlers with concrete futures are boxed at the same
boundary. Traffic that needs origin validation before persistence keeps the
inner validation layer, and gRPC retains its native service router.
The coordinator checks declared lengths before extraction. Registered uploads
install the limiter during byte admission, before erasing the body type.
Ordinary routes and download-only endpoints install it at native dispatch.
For nonempty or pending HTTP bodies, `http_body_util::Limited` bounds the
cumulative frame bytes by the smaller of the route and declared lengths.
Axum's extractor limit remains in place. No inbound limit wrapper is carried
on successful responses. Tonic retains its native per-message limits. A concrete private continuation
also serves cache/idempotency miss paths, with the same pre-dispatch identity
checks. The outer request future remains boxed. Response-body ownership and
interruption semantics above are unchanged.

The verified `PrincipalContext` payload is also privately shared and immutable.
Cloning does not copy claims or renew expiration; public borrowed getters,
claim bounds, issuer/tenant/owner comparison and redacted diagnostics retain
their contracts. Trace headers use fixed-width canonical bytes while the public
String API remains available. Actual runtime and memory effects, including
unfavorable or inconclusive results, remain separate measurement evidence.

| Stage | Managed behavior |
|---|---|
| Context and policy | Generate a request ID and use the selected method's prevalidated limits. HEAD uses the GET declaration. A missing policy is rejected during configuration, never treated as implicit public access. |
| Admission | Try global, shared-profile and explicit endpoint permits in that order. Reject immediately with 503 when a scope is full; previously acquired permits are released. There is no pending queue. |
| Authorization | Evaluate the declared access before extraction/handler execution. Protected routes require an authenticator or legacy authorizer at configuration time. The verified path establishes PrincipalContext, evaluates declared permissions and typed policy, then optionally invokes the compatible authorizer; errors deny the request. |
| Body and handler | Use the native HTTP frame limit and Axum extractors. Authorization, reading, validation and handler execution consume the same absolute deadline. |
| Completion | Normalize/correlate headers, then transfer guards and permits to the response body. EOF, body failure, cancellation, deadline or body drop records one terminal outcome and releases capacity; trailers and backpressure are preserved. |

The absolute deadline starts when the managed middleware receives the routed request, not when a socket first accepts bytes. The effective duration is selected before authorization; moving to a later stage never renews it. `RequestContext` retains its public `id`/`deadline` fields and `remaining()` method. `RequestContext::run(&cancellation, future)` lets app-owned dependency work observe that same deadline and the `FromScope<RequestCancellation>` view. A trusted in-process context may shorten the deadline, and a supplied cancellation parent is linked through a child token. Completion of the child does not cancel the parent. HTTP request headers cannot supply or widen these trusted controls.

Admission bounds managed request futures and response bodies until EOF/error/drop. The original absolute deadline includes body production; retaining an unconsumed in-process response retains its permit until consumed/dropped or shutdown reports the unfinished work. Connections have a separate explicit bound. Blocking work and hard process memory are outside these semaphores. Timeout cannot roll back committed effects, discover detached jobs or prove remote receipt/disconnect detection. Default request body is 2 MiB, request/body deadline 10 s, concurrency 128; tune development defaults with measurements.

### Policy precedence

`Config` > optional named `PolicyProfile` > endpoint `RequestLimits`. `Api::check()` validates declared policies and resource names before starting resources; typed traffic handle and actual backend-TTL compatibility are then resolved with cleanup ownership retained. A post-start binding error awaits resource shutdown and preserves a cleanup failure alongside the original error. An unset endpoint value inherits the parent limit; zero or an explicit increase over its parent is rejected. Profile timeout/concurrency cannot exceed the application; endpoint timeout/concurrency cannot exceed its selected profile or application. Body limits inherit directly from the application because `PolicyProfile` keeps its existing public fields.

Every request uses the global capacity pool. All routes naming a profile also use the same profile pool; an explicit endpoint concurrency setting adds a per-endpoint pool even when numerically equal to its parent. Deadline ties retain the higher-priority scope for error attribution; only a strictly shorter budget changes the deadline error code. Endpoint overrides cannot change access, and profile access must exactly match the endpoint declaration. These rules preserve the existing `Config`, `Endpoint` and `PolicyProfile` struct shapes; `Api::route_with_limits` is additive.

Environment/resource policy tiers, response byte quotas and protocol-specific streaming policies remain roadmap work. Optional scoped idempotency, quotas and HTTP caching are implemented in the ADR 0012 slice below. Explicit dependency retry/bulkheads and scoped data caches never install themselves as request middleware. Cache follows identity and authorization; public/private scopes stay explicit. CORS is opt-in with exact allowlists; TLS termination remains deployment policy.

### Error and observability boundary

`ApiError` supplies RFC 9457 problem data with the actual HTTP status, `code`, controlled `detail`, `request_id` and a non-dereferenceable `urn:uuid:` instance. A finalizer uses typed response metadata to add correlation without parsing response bodies. Unmanaged 4xx/5xx bodies, including Axum 404/405/413 and extractor rejections, become generic safe problems with their original status. Relevant headers such as `Allow`, `WWW-Authenticate` and `Retry-After` survive; stale body/framing metadata is removed. Axum's native final response handling supplies `Allow` and removes HEAD bodies, including early rejection and deadline paths; APIKit does not implement separate HEAD body stripping.

This intentionally changes custom non-problem error bodies. Use `ApiError` for managed detail, `OwnError` for one answer whose form somebody else decided, an `ErrorFormat` to give managed errors another form ([guide](ERRORS.md)), or explicitly return `application/problem+json` when the app owns the full error representation. Explicit app problem bodies are preserved without inspection: the app owns their validity, redaction and body correlation; APIKit still adds the request-ID header. Built-in readiness JSON is preserved through a private marker, including its 503 status representation. Ordinary success and redirect bodies are untouched. An `ApiError` disguised as 1xx/2xx/3xx by a status tuple or middleware becomes a generic correlated 500; its original detail/code are discarded. Failures after response headers and arbitrary handler panics are outside this normalization contract.

Request spans/logs use the route pattern, method, ID, outcome, status and elapsed time. `TraceCapture` remains an opt-in bounded in-process event list with static labels. Header creation and terminal body completion are separate events. Inbound metric activity/latency now extends to EOF, body error/drop, cancellation or deadline (ADR 0016); this is not remote-client receipt or TCP lifetime. Finite build-time operation names, RAII accounting, cumulative histograms and typed W3C context remain. Invalid remote context becomes a new local trace; identities/paths/vendor state do not enter labels. Optional Prometheus/OTel adapters install no global provider/server/exporter. See [ADR 0013](adr/0013-observability-audit-outbound.md), the [operational guide](OBSERVABILITY-OUTBOUND.md) and [ADR 0007](adr/0007-http-request-lifecycle.md).

## Contract registry and route identity

`Endpoint` stores method/path, explicit access, declared success, optional smoke input and contract/version/deprecation metadata. `Contract` adds explicit JSON schemas, operation IDs and path metadata for OpenAPI 3.1 export. Smoke data is not serialized by route listings. Success status is an assertion target, not a runtime rewrite. The opt-in procedural macro emits ordinary Endpoint/Contract metadata and calls Api::route; Schemars generates standalone request/response schemas using distinct Serde directions. The route registry remains canonical. See [endpoint macros](ENDPOINT-MACROS.md).

The CLI uses registered metadata to infer status and successful response schemas, but the real Axum router chooses execution. Static paths take precedence over parameter paths and HEAD may use GET. Built-in `/health/live` and `/health/ready` are reserved before user-endpoint inference: testing them with an explicit expected status cannot count as coverage of a parameterized user route or inherit its schema. The contract registry now stores status/media-indexed responses and explicit problem schemas. CLI negative cases select only their declared status/media; fixtures may override body schemas. A shared canonical public route resolver remains a gap.

## CLI execution and fixture ownership

The standalone launcher performs a bounded Cargo build and launches the exact emitted executable only after success. The embedded `run(Api)` entry point retains a shared lifecycle; `run_with_factory(factory, suite)` builds an inventory-only app, preflights runnable inputs/secrets/checks, then creates a fresh app and resource lifecycle per selected case. Factory code must select disposable resources: a new app pointing at a shared production database is not isolation. Unsafe methods, including negative tests, require both application isolation attestation and `--allow-write`.

`check` and `routes` validate metadata without resource I/O. `doctor`/`health` start resources, observe live health and shut down; unprobed evidence is incomplete. Tests execute the real authorizer, extractors and handler; request-schema prevalidation must not prevent intentionally invalid input from reaching them. HTTP error normalization applies identically to CLI and served requests. Registered schemas are selected by expected status and declared media, never inherited from another status or automatically applied to HEAD. Explicit fixture schemas override the body assertion. Legacy response_json retains its JSON media behavior when no status/media alternatives exist.

In-process dispatch owns the Tower `oneshot` and body future. Local transport retains one ephemeral 127.0.0.1 listener for the fixture case, so setup/main/teardown use the same authority. Each phase still owns a bounded Hyper HTTP/1 exchange and ends its connection before resource cleanup. The listener is released with its case; caller-supplied Host overrides remain forbidden. Neither mode is a remote scanner, TLS/proxy check or guarantee of complete business-rule correctness. Response assertions use offline Draft 2020-12 validation without fetching network/filesystem schema references. Captured inputs, bodies and reports are bounded; credentials explicitly use the shared SecretProvider through RunnerServices, retaining environment aliases and redacted diagnostics. Named authorized read-only live targets reuse the same runner and assertions without starting local resources (ADR 0014).

Normal machine commands emit one additive version-1 JSON envelope; continuous watch emits NDJSON. Exit precedence is runtime failure (3), assertion failure (1), incomplete/invalid scope (2), success (0). Skipped/empty tests cannot become a green result, and cleanup failures preserve prior assertion evidence. The launcher checks the report against process exit status and rejects polluted stdout.

Watch belongs to the launcher because Rust handlers require recompilation. It debounces observed changes, serializes owned build/app processes, suppresses obsolete reports and uses full-suite fallback. One-shot `--changed` only narrows a dependency map whose completeness the app explicitly attests; unknown/shared/deleted input selects all cases. Native file events, compiler dependency analysis and arbitrary descendant-process cleanup remain outside this foundation. See [CLI-RUNNER.md](CLI-RUNNER.md) and [ADR 0003](adr/0003-cli-runner.md).

### Daily development increment (ADR 0014)

The launcher owns bundled project/module/endpoint generation, explicit Cargo build and development reload using its existing artifact/snapshot/process owners. Minimal, SQL and enterprise profiles embed the existing API/runner; generated modules participate in real registration and unimplemented domain handlers return 501. Source dependencies are explicit local checkouts or immutable official Git commits, with no publication assumption.

RunnerServices adds an application-supplied shared SecretProvider and an optional named authorized live transport. Live tests preserve selection/assertions/reports, require explicit target configuration and remain read-only; they do not start local resources or claim remote isolation. Bounded fixture setup/teardown requests run inside the existing per-case Resource lifecycle. All selected credentials are preflighted before execution; phase and shutdown errors remain visible.

The embedded migrate command resolves an explicit target under the shared operation budget and native SQLx migration helpers. Offline plan is the default; status never creates a ledger; dev/test apply needs independent configuration and CLI acknowledgements, and production apply is rejected. No second runner, migration engine, router, Resource manager or SDK/contract generator is introduced. See [ADR 0014](adr/0014-cli-development-workflows.md).

## Verification and remaining boundaries

The integrated CI runs committed-lock/source gates before core, HTTP and workspace jobs on Linux/Windows, disposable PostgreSQL/MySQL/Redis/Valkey services, 34 facade feature configurations, three isolated CLI migration-driver checks, Linux/Windows generated-project acceptance and macros-only trybuild/runtime checks. A dedicated job explicitly runs the bounded lifecycle soak; the separate performance workflow retains measurement provenance. Failed/skipped jobs are not success evidence. [TESTING.md](TESTING.md) maps behaviors; [VERIFICATION.md](../VERIFICATION.md) separates exact revisions and historical results.

P0 remains incomplete. The bounded stream/drain, supervised health/recovery and measurement slice is described by ADR 0016; protocol-specific stream policies, failed-start replacement, task/process restart, production identity-provider/revocation, automatic provider adoption by native resource constructors, complete contract tooling, publication decisions, real deployment security and dedicated performance/production stress acceptance remain open. ADR 0018 adds the threat model, Rust 1.95.0 MSRV, audit/deny and public API release gates; candidate CI evidence and documented advisory exceptions remain separate. Logical concurrency/cache weights are not hard process-memory limits. Route access does not replace application-specific object authorization.

## Data and cache adapter boundary

Driver-native SQLx pools and Moka/Redis/Valkey handles remain registered resources; `OperationBudget` delegates to core `OperationContext`; `from_request` and `from_context` preserve the same absolute deadline/cancellation and sub-budgets only tighten it. `RequestContext::run` uses that same primitive and retains existing HTTP error codes. All three reject a ready result if cancellation/deadline occurs before its completion check. Explicit migrations, scoped CacheStore and bounded cache-aside live in the facade, not the transport-independent core. See [ADR 0009](adr/0009-data-cache-adapters.md) and [DATA-CACHE.md](DATA-CACHE.md) for failure, freshness and isolation boundaries. No automatic retry, migration, cache or auth is added to request handling.

## Explicit configuration, secret resolution and resilience (ADR 0008)

Core owns typed settings, safe secret references and the dependency-operation manager; the facade adapts settings to the existing HTTP Config and RequestContext to the same absolute OperationContext. The manager does not own driver pools, spawn background tasks or infer repeatability. Its finite named dependency registry holds one semaphore and one optional circuit state machine per dependency. Capacity is held across the entire logical operation, including backoff. ResourceGraph may own a ResilienceResource with explicit driver dependencies so reverse shutdown first closes the manager and drains cooperative operations. Supervisor jobs pass their own cancellation token and absolute deadline. Secret resolution uses the same context without implicit retries or caching. See [the guide](CONFIGURATION-RESILIENCE.md) and [ADR 0008](adr/0008-configuration-secrets-resilience.md). Native SQL/cache resources retain explicit startup resolution; the CLI uses RunnerServices and SecretProvider. A configured SecretRef does not automatically install a native driver provider. OperationBudget can consume the same context after bounded provider resolution. Logical-operation bulkheads and physical pool/socket limits are separate controls; validate both. Mutation plus cache invalidation uses Once unless the entire sequence is demonstrably repeatable. A failed invalidation never proves transaction rollback.

## Verified identity and authorization (ADR 0011)

Core identity types carry exact issuer/subject, validated tenant, bounded role/permission claims and credential lifetime without HTTP or credential-verifier dependencies. Facade Authenticator verifies credentials under the same OperationContext; runtime discards earlier principal extensions, enforces declared Access and typed policies, calls the backward-compatible Authorizer hook if configured, and checks completion before handler dispatch. Public/legacy-only paths do not synthesize principals. API-key secrets use the existing provider contract; optional JWT uses jsonwebtoken/RustCrypto, and optional OIDC adds bounded request-owned managed HTTP discovery/key refresh with hard TTL/cooldown and no background worker. Object policies require authoritative application-loaded ResourceContext; route registration rejects object rules that cannot be evaluated before domain lookup.

OpenAPI resolves the actual registered verifier and rejects incompatible credential declarations; a generic bearer declaration can resolve to the actual OIDC metadata. Fixed tenant identities stay private. Tower CORS is enabled only by explicit bounded allowlists and stays outside preflight dispatch; actual requests still follow the verified lifecycle. The same verified principal now supplies canonical traffic scope and redacted audit actor identity; cache/replay/304 stay behind authorization and delayed lifetime checks. See [AUTHENTICATION](AUTHENTICATION.md) and [ADR 0011](adr/0011-authentication-authorization.md) for consumer contracts, compatibility and limits.

The E1 reference binds a session verifier through `Api::authenticator_resource`:
offline checks validate its existing typed resource key, while startup binds that
same managed Arc and checks scheme/CSRF/context capability before serving. A
failure takes the ordinary awaited cleanup path. There is no second pool, global
cell or lifecycle. An opt-in combined verification returns a principal and one
sealed optional typed request payload; policy checks precede attachment.
`AuthenticatedContext<T>` and `AuthenticatedRequest` read existing extensions
without I/O, renewing no deadline and replacing no managed extension. Ordinary
authenticators retain their existing path without that payload allocation.

The same registry describes cookie security, required CSRF/header contracts,
bodyless redirects and protocol transitions. A transition GET is excluded from
generic read-only tools; a real isolated browser/provider driver owns its flow.
Private/no-store finalization also covers failures and deadlines. The concrete
14-operation [reference](../examples/identity-workflow/README.md) persists local
session/membership authority in PostgreSQL, retains uncertain refresh outcomes
and stages profile events in the existing outbox transaction. Its separate
[acceptance record](E1-IDENTITY-EXECUTION.md) does not extend REST revocation claims
to already-open streams or turn a startup JWKS snapshot into live key rotation.
## Observability, audit and outbound ownership (ADR 0013)

Core owns typed metrics/trace/audit contracts without an HTTP dependency. The facade binds request metric handles during router construction, before resource I/O; request guards account exactly once through rejection, timeout or future drop. SQL helpers, CacheAside/HttpCache and ResilienceManager explicitly bind those observation handles; traffic uses static route/policy bindings and no identity labels. Prometheus is a read-only renderer; OpenTelemetry accepts application-owned native API meters/tracers. No exporter, background sampler or public diagnostics endpoint is installed.

AuditTrail bounds concurrent direct sink appends and uses the caller's OperationContext; raw events are not serializable, and only policy-redacted versioned records reach a sink. Optional AuditResource drains/flushes under lifecycle bounds. Applications using background work pass their existing TaskSupervisor deadline/token and own any bounded queue. Storage durability, retention/isolation and transactional coupling remain explicit adapter responsibilities.

ADR 0020 exposes that same redaction boundary as AuditEvent/AuditTrail preparation,
without sink I/O, admission or a delivery receipt. Applications can persist a
prepared record in a native business transaction. Typed SQL transaction errors
release a domain error only after confirmed rollback; typed cache errors keep
loader/domain failures distinct from strict cache infrastructure failures. Old
methods delegate to the shared implementations and preserve their public results.

ManagedHttpClient keeps configured exact origins, validated DNS/pins, global/per-destination logical-call permits and separate HTTP/1 exchange slots. Body consumption, redirects and explicitly bound ResilienceManager attempts share the original deadline; native retries, automatic redirect/proxy/decompression and idle pooling are disabled. Drop/close releases cooperative work; OS closing sockets and DNS runtime internals are not controlled. Legacy raw HttpClient remains available with caller-owned policies. Inbound Access/Authorizer and outbound destination/redirect policies are independent.
## Traffic coordination and response policy (ADR 0012)

Optional facade traffic policies bind typed CacheStore/CoordinationStore resource
handles without changing Endpoint, Config, PolicyProfile or Authorizer fields.
Global ingress quota precedes authorization; all scoped quota, cache and replay
work follows the declared access decision. TrustedScope is derived from the successful configured verifier; legacy applications without a verifier may retain their explicit trusted adapter. No HTTP-header identity fallback.

Coordination adds atomic CAS and explicit expiry to CacheStore; Moka manages local
records/expiry and RedisCache owns remote sockets. Admission rejects new keys
instead of evicting live quota/claim state. Pending/unknown idempotency records
persist until fenced reconciliation; completed replay alone receives TTL.
OperationBudget preserves request deadlines throughout capture and completion.
Optional resilience uses Once and never retries business handlers.

HTTP representations use the existing CacheAside and conservative RFC 9111
freshness/privacy rules. AppState/RunningApi TrafficHandles expose the same
instance for exact invalidation and authoritative idempotency reconciliation.
Typed binding errors after resource startup await shutdown; AppError::BuildCleanup
retains both the original error and failed cleanup. Cancellation still has the
existing fallback cleanup owner. Details and limits: [TRAFFIC](TRAFFIC.md).

## PR #9–#11 integration boundary

The existing coordinator creates one OperationContext, carries validated TraceContext inside it, and installs both through a single private request scope. Managed outbound and OIDC retain that context. Inbound observation starts before admission/rejection; ADR 0016 extends its terminal event from headers to body completion/error/drop. Native CORS preflight remains outside this scope.

Metric names and request policies resolve before resource I/O; later typed backend binding failures await the existing cleanup owner. No second lifecycle, identity contract, pool, registry, task supervisor or cache engine is added. See [the integration ledger](INTEGRATION-PRS-9-10-11.md).

## Contract evolution integration (ADR 0015)

The canonical Endpoint/Contract inventory also feeds deterministic snapshots and
pinned oasdiff/OpenAPI Generator adapters in the isolated CLI contract namespace.
URL-major/deprecation metadata is checked before resources start; the request
finalizer adds matching announcement headers without changing dispatch. The
optional schema-validation feature compiles offline validators at construction,
reads authorized request bodies inside the existing OperationContext, validates
origin responses before traffic persistence and checks returned cache/replay
bodies. No second lifecycle or background task is introduced. Typed cursor/filter/
sort helpers stop at application-owned query semantics. See [ADR 0015](adr/0015-contract-evolution-sdk-pagination.md) and [contract guide](CONTRACTS.md).

ADR 0017 keeps the private compiler entry point behind explicit validation
installation so enabled-unused binaries can discard compiler code. `build`
reuses the validators produced by its validation pass, and one immutable
canonical problem validator is shared within that pass. Public `check` still
validates fresh builder contents without retaining route validators or starting
resources. Status/media-specific schemas remain route-local; borrowed media
lookup and bounded document traversal do not remove body/schema checks.

## PR #13–#15 integration boundary

Schema buffering is request work and keeps the same operation/capacity owner; rebuilding a validated body must not complete the request before its final response is consumed. Cache representations are checked before conditional HEAD/304 conversion and before replay delivery, behind the existing authorization/scope path. Persistence still validates origin responses before a successful record can be committed. The private immutable registry is shared with `Arc<Registry>`; `resources() -> &Registry` and core snapshots retain their public behavior.

The launcher retains all embedded contract/SDK and migration commands while using explicit owned shutdown for development servers. Generated templates and generated clients are exercised against the integration checkout. See [the integration ledger](INTEGRATION-PRS-13-14-15.md) for exact tests, CI and remaining limits.

## Realtime ownership (ADR 0022)

Optional WS/SSE stays in the canonical Registered route and existing request
coordinator. After verified auth and final completion checks, a private marker
commits the supervised worker and ends the HTTP lease. ConnectionContext keeps
separate lifetime/cancellation and immutable principal/trace; native Axum sockets
or SSE bodies retain bounded transport ownership. Application drain signals the
same supervised work before resource shutdown. No additional event bus,
connection manager or protocol engine is introduced. [Realtime guide](REALTIME.md)
and [ADR 0022](adr/0022-realtime-transports.md) detail the budgets and limits.

## Events and webhooks ownership (ADR 0025)

Optional `events` adds transport-neutral typed/versioned envelope contracts in
core and local subscription registration in the facade. `Api::events` binds the
local bus to the existing application AppTasks/TaskSupervisor after resource
startup. Handler code receives those same resource handles. A finite set of
bounded Tokio queues and consumers provides publish/subscribe; no broker,
scheduler, parallel lifecycle or default background service is created.

Publish reserves all matching subscription slots before admission, so a full
recipient does not create partial local fan-out. The caller's OperationContext
bounds admission only. Accepted events receive a supervised absolute handler
deadline from acceptance time, including queue wait; caller cancellation after
acceptance does not remove them. Principal validity is checked at delivery and
its expiry tightens execution. Serialized actor/tenant attribution cannot
restore a trusted PrincipalContext. Close rejects new publications and drains
accepted work; forced cutoff remains visible as cancellation, not success.

Optional `webhooks` composes the same events with SecretProvider, official
Standard Webhooks signing/verification and the existing managed HTTP client.
Named destination/egress and native connection bounds remain with that client;
explicit repeatable delivery and its ResilienceManager binding are required
for retry. No independent retry loop or persistent queue is installed. Receiver
verification uses raw bytes before typed decoding and a bounded instance-local
deduplication claim; explicit completion follows domain success. Claim release,
retention expiry, process loss or another replica can allow redelivery.

Static event/webhook contracts extend the current discovery/check path; local
queue acceptance, callback completion and observed remote 2xx remain separate.
Metrics/tracing reuse existing finite operation catalogs without identity or
payload labels. Durable broker adapters remain
future work. The ADR 0026 outbox and Background Jobs share the task owner. See
[EVENTS-WEBHOOKS](EVENTS-WEBHOOKS.md) and
[ADR 0025](adr/0025-events-webhooks.md).

## Native gRPC boundary (ADR 0023)

The default-disabled `grpc` facade feature registers generated Tonic services
and their Prost descriptor sets with the same application. Each RPC has its
canonical POST path and explicit access/policy metadata. Native generated code
owns gRPC framing, protobuf encoding/decoding, four RPC forms and status/trailer
semantics. APIKit retains the shared request admission, authentication,
PrincipalContext, authorization, OperationContext and resource/task ownership.
HTTP JSON normalization, JSON-schema buffering and HTTP response reuse are not
applied to protobuf streams.

Native service factories receive the built AppState, so REST and gRPC can use
one resource registry and domain implementation. Descriptor discovery/export is
static and starts no resources. The CLI's optional typed exchanges use existing
fixture selection, credentials, write/isolation gates, report envelope and
cleanup through an owned HTTP/2 loopback connection. Native gRPC status remains
distinct from HTTP status in reports. `tonic-prost-build` generates Rust source;
APIKit does not implement a protocol engine, separate lifecycle or SDK compiler.
See [GRPC](GRPC.md) and [ADR 0023](adr/0023-grpc-transport.md).

## Managed byte composition (E2)

The optional HTTP byte path uses the canonical route Contract and the existing
request coordinator. After verified auth/authz, one shared ByteCapacity admits
the full declared request/response buffer windows and transfer slots against
global and issuer-qualified tenant budgets. Directional native body wrappers
reserve before polling and couple compact Bytes ownership to those windows.
The installed OperationContext remains authoritative even for a native request
Body that escapes its handler. ManagedBody alone owns response completion and
the original lease; no detached stream worker or second runtime exists.

Schema validation recognizes only declared managed byte success responses and
still validates ordinary problem envelopes. Configuration rejects replay/cache
policies and conflicting representation metadata. The existing realtime owner
adds explicit JSON/opaque-binary codecs and a separate shared connection/byte
pool. Native HTTP chunks, WebSocket messages, textual SSE and protobuf/gRPC
remain distinct framing contracts. Logical quotas are not OS/native/allocator
RSS bounds. [E2](E2-BYTE-STREAMS.md) specifies exact ownership, slow-peer limits,
identity lifetime and future transform boundaries.
