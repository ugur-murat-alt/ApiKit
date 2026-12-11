# Observability, audit and outbound operations

This implementation slice follows [ADR 0013](adr/0013-observability-audit-outbound.md).
It adds no mandatory telemetry service, public diagnostics route, global provider,
exporter worker or queue. Source coverage and observed CI remain separate in
[VERIFICATION.md](../VERIFICATION.md).

## Request metrics and operational diagnostics

```rust
use apikit::{Api, telemetry::Metrics};

let metrics = Metrics::new(64)?;
let api = Api::new("orders").metrics(metrics.clone());
// Register the normal application routes, then build the API.
// Retain a clone for an authenticated diagnostics handler or application owner.
let snapshot = metrics.snapshot();
```

Registration is a finite deployment-time catalog, bounded to 1..=4096 operation
series and 256 ASCII bytes per name. A full catalog returns an error, without
eviction or creating a fallback label from request data. `Api::build` registers
all request names before resource I/O. Six fixed names cover health GET/HEAD and
404/405; each endpoint has its configured method and route pattern, with a
separate HEAD series for GET. Nesting a router does not create new metric names.
Repeated registration of the same kind/name returns the existing series.

`OperationMetrics::start()` returns an owning observation. Completing it records
one outcome and duration; dropping it records cancellation and decrements active
exactly once. HTTP starts before admission; admitted responses now finish at
body EOF/error/drop, cancellation or deadline (ADR 0016). Pre-dispatch capacity
rejections and generated terminal timeout/cancellation problems finish at headers
so their bounded error bodies remain readable. Header creation remains a separate
trace event. Retaining an unconsumed response retains active count and permits;
dropping it records cancellation. This measures body production/consumption by
the local transport, not remote receipt or TCP lifetime. Outbound metrics
finish after the bounded response body has been consumed. Observation guards
also work around application-owned dependency calls without spawning tasks.

| Measurement | Meaning |
|---|---|
| `started`, `completed`, `active` | Cumulative starts, terminal outcomes and current live observations |
| `Success`, `ClientError`, `ServerError` | Final normalized HTTP response classification; 3xx is a successful operation |
| `Cancelled`, `Deadline`, `Rejected`, `Failure` | Explicit lifecycle/dependency categories; a dropped future is cancellation |
| `errors` / `error_ratio()` | Server errors, deadlines, capacity/policy rejection and dependency failure divided by completed operations; 4xx and cancellation remain separate counters |
| Latency histogram | Fourteen finite second-based bucket boundaries plus `+Inf`, count, sum and observed maximum |
| P50/P95/P99 | Cumulative nearest-rank **bucket upper-bound estimates**, capped at the observed maximum; not exact samples or a sliding window |
| `sink_failures` | Failed or unwinding custom synchronous metric-sink calls; no retry queue |

Snapshots are coherent within each series, not an atomic sample of the whole
process. Counters saturate rather than wrapping. Interval RPS and windowed error
ratios require differences/rates of cumulative counters. There is no automatic
CPU/RAM collector and no performance or process-memory guarantee.

### Shared dependency contracts

`OperationKind` separates inbound, outbound, outbound attempt, SQL, cache,
resilience, resource, rate-limit and idempotency work. Managed authentication
and authorization failures participate in the same inbound request observation;
the authentication kind also remains available for explicit adapter observation.

| Contract | Explicit observation |
|---|---|
| SQL pool | `OperationBudget::with_sql_metrics` binds an existing SQL handle; native acquisition and transaction helpers record outcomes and point-in-time pool capacity/connection/idle samples |
| Cache | `CacheAside::with_metrics` records hit, miss, stored, invalidated, load failure, capacity rejection and operation outcomes; `HttpCache::with_metrics` uses that same instance |
| Resilience | `ResilienceManager::with_metrics` / `ResilienceResource::with_metrics` register configured dependency names and record actual attempts, retries, circuit/bulkhead rejection, attempt timeouts and native state samples |
| Traffic | `Api::metrics` registers configured global/principal/profile/endpoint rate series and route idempotency/cache series before resource I/O; no identity or key becomes a label |
| Resource lifecycle | `record_lifecycle_state` translates the existing lifecycle state; repeated samples do not fabricate transition events |

Dependency instrumentation is opt-in and uses the existing catalog. For example,
with SQL and cache features enabled:

```rust
use apikit::telemetry::OperationKind;

// Register once during application setup and retain these bounded handles.
let sql_metric = metrics.operation(OperationKind::Sql, "orders-db")?;
let cache_metric = metrics.operation(OperationKind::Cache, "orders-data")?;
let cache = cache.with_metrics(cache_metric)?;
let resilience = resilience.with_metrics(&metrics)?;

// Deriving and annotating a request budget never restarts its deadline.
let budget = apikit::integrations::OperationBudget::from_request(&context, &cancellation)
    .with_sql_metrics(sql_metric)?;
```

The SQL handle is preserved by budget cloning and `tightened`; only a SQL-kind
handle is accepted. Native acquisition ends when the connection is returned,
while a transaction observation includes begin, body and commit/rollback. Raw
driver calls and migrations are not automatically intercepted. SQLx exposes no
waiter count, so these samples retain `waiting: None`. Separate native counter
reads can race with pool changes; inconsistent samples are omitted, never
clamped into invented values. Samples are taken at helper boundaries and drop,
not by a poller, and do not measure how long a returned connection is retained.

Cache observation is similarly kind-checked. A normal HTTP cache bypass or
HEAD/cache-only miss is an optional non-stored loader result, not a fabricated
`LoadFailure`. Its cache lookup can succeed even when the enclosing HTTP result
is 504 for an `only-if-cached` miss; the inbound observation records that HTTP
outcome separately. Uncacheable requests that bypass lookup create no lookup
event. Dropping an in-flight helper releases active accounting exactly once.
Resilience retries count additional attempts actually admitted, and its
resource adapter closes/drains the same observed manager on shutdown. Reusing
one kind/name deliberately aggregates one logical dependency; no per-call
registration is performed.

Raw SQL, raw request URLs,
cache keys, request IDs, actor/tenant IDs, exception strings and arbitrary header
values are never labels. Observation does not change retry, quota, cache privacy,
deadline or cancellation policy. Unknown quantities stay unobserved. Resource
transition counts describe sampled changes and can miss transitions between
samples.

### Optional Prometheus

Enable `apikit/prometheus`; no additional server dependency is needed:

```rust
let exporter = apikit::telemetry::PrometheusExporter::new(metrics.clone());
let body = exporter.render();
let content_type = apikit::telemetry::PrometheusExporter::CONTENT_TYPE;
```

Expose that response only through an application-owned route and its existing
access policy, or a separately secured operational listener. APIKit does not
reserve `/metrics` or enable a public endpoint. Rendering is read-only and does
not reset/replay measurements. Representative PromQL:

```promql
# Inbound requests per second, including eventual cancellation/rejection.
sum(rate(apikit_operation_started_total{kind="inbound"}[5m]))

# Windowed service-error ratio; absent/zero traffic needs dashboard handling.
sum(rate(apikit_operation_errors_total{kind="inbound"}[5m]))
/
sum(rate(apikit_operation_completed_total{kind="inbound"}[5m]))

# Windowed P95 across registered inbound routes; use 0.50 or 0.99 as needed.
histogram_quantile(0.95,
  sum by (le) (rate(apikit_operation_duration_seconds_bucket{kind="inbound"}[5m])))
```

The exported `latency_upper_bound_seconds` gauges describe registry-lifetime
estimates. They are intentionally not named Prometheus summaries and must not be
averaged across instances. Aggregate histogram buckets for distributed quantiles.

### Optional OpenTelemetry

Enable `apikit/opentelemetry`. `OpenTelemetryMetrics::new(meter)` accepts an
application-supplied native OpenTelemetry `Meter`:

```rust
let sink = apikit::telemetry::OpenTelemetryMetrics::new(meter);
let metrics = apikit::telemetry::Metrics::with_sink(64, std::sync::Arc::new(sink))?;
```

The adapter records each event once through native counters, an up/down active
counter, histograms and gauges. It does not replay cumulative snapshots into
delta instruments. A native SDK may retain the last waiter gauge when a later
pool sample has unknown waiters: gate that value by
`apikit.pool.waiting.known == 1`; a value of zero marks it unobserved, not zero
waiters. Snapshot/Prometheus output omit the unknown waiter value. An application
must supply a real SDK provider to export;
the API's no-op provider is not proof of export. APIKit adds no SDK, OTLP endpoint,
global subscriber, automatic sampler or exporter task. The application chooses
bounded SDK queues, exporter timeouts, resource ownership and shutdown.
State samples carry internal monotonic revisions, never metric labels. The OTel
adapter rejects stale delivery and retains at most one pending latest sample per
registered series (maximum 4096 slots). Native callbacks run outside framework
locks; at most eight publish passes occur per call. Sustained gauge callback reentry
increments `sink_failures` and leaves the latest pending sample for a later sample
call, without starting a worker or an event queue. Resource transition counters
are not coalesced.

Custom metric sinks must be synchronous/nonblocking; APIKit isolates returned
errors/unwinding panics, but cannot bound blocking third-party sink code.

`opentelemetry_context` converts typed trace IDs, parent span IDs, flags and valid
tracestate into an explicit native context without baggage. The optional
`start_opentelemetry_span` helper starts an explicitly owned native span with the
propagation IDs and an optional parent plus remote/local flag. End it under its
owner. It does not automatically install tracing-subscriber integration; the
application owns recording/sampling choices and span lifecycle.

## W3C trace context and correlation

Every managed request has a generated `RequestContext.id` and a typed
`TraceContext` extension. A valid `traceparent` yields a new child span; a missing,
invalid, zero-ID or duplicate parent starts a new local trace. Lowercase hex,
version/length constraints, state key/value grammar, uniqueness, maximum 512-byte
headers and maximum 32 tracestate members are checked. Invalid tracestate is
discarded without discarding its otherwise valid parent. Future traceparent
versions retain only the understood prefix and are emitted as version 00.

The existing `tracing` request span includes trace/span/request IDs and the route
pattern. The response returns the local `traceparent` and generated
`x-request-id`, without reflecting tracestate, arbitrary baggage or a caller's
correlation header. Trace context is correlation data, never a principal, tenant,
authorization decision or trusted deadline. Existing public `RequestContext`
fields remain unchanged; extract `Extension<TraceContext>` separately.

## Typed audit delivery

`core::audit` supplies an opt-in schema, not a database. `AuditEvent` contains a
typed actor, static action code, typed resource, outcome and optional trace/span
correlation. It has a generated event ID and observation timestamp. There is no
free-form metadata/error/payload field. `AuditIdentifier` accepts bounded opaque
identifier syntax and always hides its value in Debug; syntax cannot determine
whether the application chose a credential as an identifier.

`AuditTrail::new(Arc<dyn AuditSink>, capacity)` defaults to redacting actor, tenant
and resource identifiers before a sink receives the serializable version-1
`AuditRecord`. `AuditRedaction::PreserveOpaqueIdentifiers` is an explicit choice
for application-vetted identifiers. Debug stays redacted in both modes.

Use `AuditActor::from_principal(kind, &principal)` for a managed authenticated
request. It rechecks validity and derives a bounded actor identifier from the
same issuer-qualified identity used by traffic, with the canonical tenant from
that verified context. It never copies credentials, roles or permission claims.
User/service actor classification remains an explicit application decision.
Default delivery still redacts those identifiers; the stable opaque actor key is
an identifier, not a promise of anonymity. Attach the request's `TraceContext`
for correlation and pass its existing `OperationContext` to `record`.

`record(event, &OperationContext)` uses fail-fast concurrency admission and the
existing absolute deadline/cancellation. There is no queue, implicit retry,
logging fallback or default persistence adapter. The application decides how
audit failure affects the business operation. `AuditSink::append` returns an
explicit `Buffered` or `Durable` receipt; `flush` belongs to shutdown. The sink
owns retention, access isolation, transaction boundaries, deduplication and
integrity. A durable receipt is the adapter's attestation, not a cryptographic
guarantee; timeout/cancellation after append begins can leave persistence unknown.

`AuditResource` optionally registers the trail in ResourceGraph. Declare storage
dependencies so reverse shutdown drains/flushes audit before storage. For
background delivery, use the existing bounded `TaskSupervisor::spawn_until`,
its cancellation token and the same deadline to construct `OperationContext`.
The caller owns and joins those tasks; APIKit adds no detached audit worker.

### Preparing audit for a business transaction

`AuditEvent::prepare(&operation)` returns a serializable `AuditRecord` with the
same default identifier redaction as `AuditTrail::record`. It is synchronous,
checks the existing operation deadline/cancellation before and after preparing
the bounded record, and performs no sink call. For explicit preservation of
application-vetted opaque identifiers, use
`event.prepare_with_redaction(AuditRedaction::PreserveOpaqueIdentifiers, &operation)`.
Typed actor/code/identifier constructors remain the validation boundary; neither
preparation method accepts arbitrary JSON, metadata or credential fields.

```rust
let actor = AuditActor::from_principal(AuditActorKind::Service, &principal)?;
let event = AuditEvent::new(
    actor,
    AuditCode::new("document.updated")?,
    AuditResourceRef::new(AuditCode::new("document")?),
    AuditOutcome::Succeeded,
).with_correlation(&trace);
let record = event.prepare(&operation)?;
// Serialize/bind record in the same transaction as the business change.
// The native INSERT and successful COMMIT establish persistence.
```

An existing trail also exposes `trail.prepare(event, &operation)` to apply that
trail's configured policy; it rejects a closed trail. It does not acquire a
delivery permit or reserve sink capacity. Preparation has no durability receipt,
does not append or flush, and creates no new resource owner. A prepared record
does not imply that the business operation succeeded or that any audit was
persisted. The caller supplies the truthful outcome and retains the original
transaction deadline, access isolation, rollback/unknown-commit handling and
shutdown ownership. Trail shutdown drains its accepted sink writes, not external
transactions using already prepared records.

The orders/inventory reference uses this boundary directly and persists the
redacted record with stock/order changes in one PostgreSQL transaction. Its
mandatory-audit failure case still requires all business changes to roll back;
there is no temporary buffering sink or fabricated delivery acknowledgment.

## Managed outbound HTTP

Enable `http-client`. Existing `HttpClient -> reqwest::Client` remains available
for compatibility; using that raw handle leaves egress/capacity/response policy
with the application. The managed path exposes no native-client escape hatch:

```rust
use apikit::core::ResourceSpec;
use apikit::integrations::http::{Destination, ManagedHttpClient, OutboundPolicy};

let dependency = Destination::https("payments", "https://payments.example.com", 8)?;
let adapter = ManagedHttpClient::new(OutboundPolicy::default(), vec![dependency])
    .metrics(metrics.clone());
let api = api.resource(ResourceSpec::new("outbound", adapter));
```

The example origin is configuration, not a test target. A handler retrieves
`OutboundClient` from the registry, extracts request context/cancellation/trace,
and sends an explicit request:

```rust
let operation = request_context.operation_context(&cancellation);
let request = apikit::integrations::http::OutboundRequest::new(
    "payments", apikit::integrations::http::reqwest::Method::GET, "/status",
).trace_context(trace_context.clone());
let response = client.execute(request, &operation).await?;
```

### Egress, capacity and response limits

- Only finite named exact origins (maximum 128) are configured. The default
  constructor permits public HTTPS origins without URL credentials, query,
  fragments or base paths. DNS answers are checked on every resolution; one
  vetted address is passed to the native connector. Special-use and tunnel
  address ranges are conservatively rejected. Public-address pinning preserves
  hostname/TLS verification.
- A trusted private/loopback service requires `Destination::private_service`
  and an explicit pinned IP. Plain HTTP is available only through this explicit
  constructor. Environment proxy settings are disabled. Deployment firewalls
  remain responsible for network-level egress controls and DNS/OS internals.
- Shared global and per-destination request permits cover a complete logical
  call, including retries/backoff. A separate connection slot covers each HTTP/1
  exchange through body consumption. Admission never waits. Managed transport
  uses HTTP/1, no idle pool, one resolved address and no native retry to keep
  these bounds meaningful. This trades connection reuse/HTTP2 throughput for
  explicit exchange capacity; it is not an OS file-descriptor or TIME_WAIT cap.
- Request bodies, headers and path/query lengths are bounded. Response size is
  checked against Content-Length and on every chunk, including unknown-length
  bodies. Header retention is bounded after native parsing. Automatic
  decompression is disabled; unsupported content encodings fail explicitly.
  Native parser/chunk allocation and caller-retained responses are not hard RSS
  bounds. Requests/responses omit payloads and credentials from Debug.
- Redirects default to disabled. Opt-in following has a maximum hop count,
  revalidates every exact origin, and only follows bodyless GET/HEAD. Cross-origin,
  credential-bearing and HTTPS-to-HTTP redirects fail. No automatic Referer,
  proxy credentials or arbitrary trace header is forwarded. Tracestate is
  stripped by default and requires explicit destination trust to forward.

### Deadline, retry and ownership

`execute` requires an existing `OperationContext`. The policy timeout can only
shorten it; connection, DNS, headers, body, redirect and resilience attempts use
the same parent budget. Timeout/cancellation/close drop cooperative work and
return permits. `ResourceGraph` owns managed close/drain; standalone callers must
bound drain explicitly and await their own futures/supervised tasks.

`Destination::resilience(dependency, RetryOn)` explicitly binds a manager policy.
Use `ManagedHttpClient::resilience_resource(name)` with `ResourceSpec::depends_on`
or pass a separately owned manager. Startup rejects missing bindings. A request
defaults to `OperationMode::Once`; `.repeatable()` asserts application knowledge,
not HTTP-method inference. `RetryOn` independently selects transport failures or
transport plus 502/503/504. Only the existing manager decides whether to retry;
capacity, policy, size and redirect failures do not become transient. Per-attempt
metrics are separate from logical-call metrics. If the manager drops an attempt
future for its timeout, that attempt guard records cancellation; the enclosing
logical call records the manager's deadline/timeout result. Cancellation/timeout does not
prove that an external write failed to commit.

Inbound `Access`, authorizer, request limits and policy profiles are independent
of outbound destination/redirect/resilience policy. None is used to authorize
the other. Inbound auth, traffic, cache/replay and dependency operations all
reuse the request's absolute deadline and cancellation rather than starting a
second lifecycle. Cache/replay/304 responses remain behind authorization.

## Remaining acceptance

Production TLS/DNS infrastructure behavior, exporter/SDK transport integration,
durable audit implementations, stress/soak and performance measurements remain
application/deployment acceptance work. HTTP/2 and connection reuse under an
auditable live-socket bound, automatic interception of raw SQL/cache handles, exact/windowed
in-process quantiles, inbound streaming budgets and automatic distributed tracing
export are not claimed by this slice. All new regressions are isolated in-process
or loopback; CI owns broad compilation, feature and platform verification.
