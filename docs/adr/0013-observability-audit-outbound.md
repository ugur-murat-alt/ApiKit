# ADR 0013: Bounded observability, typed audit and explicit outbound policy

Status: implemented slice; exact-head CI evidence is tracked separately in
[VERIFICATION.md](../../VERIFICATION.md). Based on merged PR #8, main
`82c80d3b99e07bc6f110a76e2e79f4282f157c5d`. Complements ADRs 0006, 0007 and 0008.
Numbers 0011/0012 are not used or renumbered by this work.

## Context

**ADR 0016 amendment:** inbound accounting now remains active through admitted
response-body EOF/error/drop, cancellation or the original deadline. Header
creation stays a separate trace event. Early admission rejection and generated
terminal deadline/cancellation problem bodies complete at the terminal decision
so they remain readable. This supersedes the original header-only boundary below;
it does not measure remote receipt or TCP lifetime. Optional metrics remain
opt-in, and their exercised overhead is measured separately from feature-enabled
but unused binaries. See [ADR 0016](0016-performance-lifecycle.md).

Request spans and bounded stage capture already exist, as do ResourceGraph,
TaskSupervisor, OperationContext and explicit dependency resilience. The native
reqwest resource has safe seed defaults but cannot enforce application egress,
active-call or response limits when callers own raw native requests. Operational
metrics and durable audit delivery need explicit contracts without coupling
core to HTTP, forcing an exporter, or changing parallel auth/cache/quota work.

## Decisions

1. Keep core transport-independent. A finite catalog returns reusable typed
   operation handles. Fixed kinds/outcomes, cumulative counters, bounded
   histograms, active observations and typed dependency samples replace dynamic
   arbitrary labels. Drop records cancellation and releases active accounting.
   Request names are bound from the endpoint registry at build time, not from
   incoming paths, identities or headers. Record final normalized status, and
   distinguish availability failures from client errors and cancellation.
2. Histograms have fixed bounded storage. In-process P50/P95/P99 are cumulative
   nearest-rank bucket upper-bound estimates; interval rates and windowed
   percentiles belong to a consumer such as Prometheus. SQL pool/cache/resilience
   and lifecycle samples share the contract; unknown values are omitted. No
   engine is changed to infer cache/privacy or retry semantics.
3. Prometheus text exposition and OpenTelemetry API instruments are independent
   optional features. Install no diagnostics endpoint, global provider,
   subscriber, collector or exporter worker. SDK queues/timeouts and exporter
   shutdown stay application-owned. Sink callbacks are nonblocking by contract,
   invoked outside locks, with visible isolated failures and no retry queue.
   Internal sample revisions reject stale OTel gauge delivery; one bounded latest
   value per series and at most eight publish passes avoid callback deadlock or
   unbounded gauge reentry. Transition counters remain independent of coalescing.
4. Validate W3C traceparent/tracestate into typed IDs; create a child context for
   managed requests and outbound hops. Keep request IDs generated locally.
   Malformed context cannot become identity, policy, sampling authority or a
   deadline. Tracestate has strict bounds and is not logged/echoed; destination
   trust explicitly controls outbound forwarding. No arbitrary baggage copying.
   Preserve existing RequestContext and TraceCapture public contracts.
5. Audit is an explicit typed event and asynchronous persistence trait. Static
   action/resource vocabulary, bounded opaque identifiers, typed outcomes,
   versioned redacted records and safe errors avoid arbitrary payload retention.
   Default delivery redacts identifiers; preservation requires explicit policy.
   Admission is fail-fast and append uses the caller's OperationContext. No
   default store, hidden retry, logging fallback, worker or queue. ResourceGraph
   can own drain/flush; optional background work uses existing TaskSupervisor.
   Durability, isolation, integrity, retention and transactional coupling belong
   to the actual adapter/application and must not be implied by a receipt name.
6. Preserve legacy HttpClient's native handle, and add ManagedHttpClient with a
   managed-only handle. Finite exact destinations, public HTTPS by default,
   validated DNS results, explicit pinned private services, separate logical-call
   and connection-exchange permits, bounded bodies, safe errors and per-hop
   redirect checks are outbound policy. HTTP/1/no idle pool/one vetted address
   avoids disguising an establishment-only semaphore as a live connection cap.
   OS closing sockets and resolver internals remain outside that claim.
7. Reuse OperationContext without resetting deadlines. Resilience adoption is
   explicit; repeatability and transient classification are separate choices.
   Disable reqwest's native retries and automatic redirects/proxies/decompression
   in the managed path. Permits survive body reads and logical retry/backoff.
   Timeout/cancellation never establishes rollback of remote effects. Existing
   request Access/Authorizer and outbound egress never authorize each other.

## Consequences and alternatives

A mandatory metrics SDK/server and per-principal labels would create unwanted
dependencies, queues and cardinality. A general string metadata map for audit
would make redaction unreviewable. Reusing the raw reqwest handle as a managed
facade would allow every bound to be bypassed. Inferring retry from GET or a
status code would conflict with the existing explicit resilience contract.

The managed connection policy sacrifices keep-alive/HTTP2 benefits; the raw
adapter remains available with explicit caller responsibility. Metrics are
cumulative estimates, not exact rolling quantiles. SDK export, durable audit
storage, automatic raw-driver instrumentation, inbound streaming, production
network/TLS evidence and performance/stress gates remain open. No new workspace
crate, mandatory external service, publication or license change is introduced.

## Verification

Add deterministic accounting/histogram/cardinality tests, real-router status and
drop/capacity tests, W3C parsing/propagation tests, redaction/persistence-failure
and supervised shutdown tests, and loopback outbound body/redirect/deadline/
retry/close tests. Preserve all existing CI gates; independently compile optional
Prometheus, OpenTelemetry and combined HTTP features. Source code/tests alone do
not imply a passing build. [Operational guide](../OBSERVABILITY-OUTBOUND.md).

## Integration with ADRs 0011 and 0012

The shared contracts are now explicitly wired into native SQL acquisition/transactions/pool samples, CacheAside/HttpCache outcomes and cache events, and ResilienceManager attempts/retries/rejections/state. Traffic registers finite route/policy series before resources start. Inbound guards begin before global quota/authentication and count early rejection once; normal cache bypass is an uncached result rather than an error sentinel. Raw-driver escape hatches still require explicit observation.

AuditActor derives identity from the existing checked PrincipalContext through its canonical issuer/subject key and exact tenant, retaining default redaction. OperationContext privately carries optional existing TraceContext; child contexts inherit it and only shorten deadlines. Managed outbound selects explicit request parent, otherwise operation trace, otherwise a new root. Default OIDC reuses managed public-HTTPS/DNS/egress/capacity/body/header controls and the same caller deadline/trace; no second client lifecycle, trait or credential-forwarding path is introduced. [Integration ledger](../INTEGRATION-PRS-9-10-11.md) records compatibility and remaining limits.

## References

- [W3C Trace Context](https://www.w3.org/TR/trace-context/)
- [Prometheus exposition formats](https://prometheus.io/docs/instrumenting/exposition_formats/)
- [Prometheus histograms and quantile semantics](https://prometheus.io/docs/practices/histograms/)
- [OpenTelemetry Rust API](https://docs.rs/opentelemetry/0.31.0/opentelemetry/)
- [reqwest 0.12 ClientBuilder](https://docs.rs/reqwest/0.12.28/reqwest/struct.ClientBuilder.html)
- [reqwest DNS resolver contract](https://docs.rs/reqwest/0.12.28/reqwest/dns/trait.Resolve.html)
