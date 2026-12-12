# ADR 0029: Reduce measured request and buffer costs after PR #34

Status: implemented focused runtime changes; exact execution, measurements and
remaining acceptance limits are recorded separately in
[PERFORMANCE](../PERFORMANCE.md), the
[measurement evidence](../performance/runtime-cost-2026-12-12/README.md) and
[VERIFICATION](../../VERIFICATION.md).
Baseline: main `ee4dee40d00299459775b8f365f397d57842059f`, after merged PR #34.

## Context and observed costs

The combined product retains the lifecycle, authentication and schema work from
[ADR 0017](0017-runtime-cost-reduction.md). New optional modules share those
owners. Functional integration does not establish the CPU/request or RSS targets
in [PRODUCT-TARGETS](../PRODUCT-TARGETS.md). Another owner, cache or scheduler
would introduce costs and correctness obligations of its own.

Initial separate DHAT profiles of the unmodified baseline report approximately 52 allocation
blocks and 17,218 allocated bytes per resource request, at both zero and 32
registered handles. This is a marginal heap-allocation observation, not RSS per
request. The allocation stacks include a 3,728-byte `from_fn` future. Source
inspection also identifies nested erased service boundaries around the
coordinator and body-limit layers. These observations motivate removing
unnecessary wrappers while retaining every stage of managed dispatch.

Other concrete mechanisms are repeated cloning of immutable application handles
and verified claim strings/trees, temporary formatted trace headers, repeated
growth of encoded cache-key strings, and full-sized replacement buffers after
the final multipart part. Each mechanism has its own comparison scope. A lower
allocation count cannot by itself establish lower CPU, RSS, latency or binary
size. Exact candidate results, including regressions and uncertainty, belong in
the linked measurement record rather than being inferred from implementation.

## Decisions

### Share immutable identity and application state

Keep `PrincipalContext` as the existing public trusted-verifier boundary, with
an `Arc` to a private immutable payload. Issuer-qualified identity, optional
tenant, role and permission sets, authentication method and expiration remain
the same validated values. Existing borrowed getters, exact comparisons,
claim-input limits, JWT/OIDC expiration requirements and redacted `Debug`
behavior are retained. There is no public mutation, deserialization path,
credential cache or renewal on clone.

Construction now creates one shared payload allocation; subsequent clones
share that payload. This trades construction cost for less copying at request,
extractor and deferred-work boundaries. It does not establish that every
authentication mechanism or claim distribution becomes cheaper. Verification,
authorization and expiration checks still run at their existing boundaries.

Likewise, `AppState` holds one private shared payload containing its registry
snapshot and existing task and optional module handles. The registry is owned
directly inside that payload, replacing its former separate `Arc`; individual
typed resource handles remain ordinary `Arc<T>` values. State cloning does not
clone the registry map, repeatedly increment each optional handle, construct a
new module instance or activate outbox dispatch. Public getters retain their
return types. Retained state cannot reopen task admission after shutdown.

### Compose the coordinator through native Tower layers

Replace the private `from_fn_with_state` coordinator boundary with
`RequestLayer` / `RequestService`, sharing the already resolved request runtime.
`poll_ready` delegates to the inner service, and `call` moves that exact ready
instance into dispatch while leaving a clone for the next readiness cycle.
A new clone is never presumed to inherit a readiness reservation.

Apply one `ServiceBuilder` at each ordinary method route and managed fallback.
The effective order remains coordinator, native hard request-body limit,
extractor default-body limit, then the existing handler path. Pre-persistence
schema validation stays inside that composition when traffic capture requires
it. Native gRPC retains message limits without an aggregate HTTP body limit.
Axum still owns routing, method merging, HEAD and Allow; CORS preflight keeps
its existing outer boundary.

A private generic `Dispatch` continuation carries the concrete downstream
service through ordinary, cache and idempotency dispatch. Cache hits and replay
can return without polling the origin; miss/bypass work retains the immediate
pre-dispatch identity check. One boxed outer request future and native Axum
type erasure remain. This removes specific wrappers, not all allocations or
dynamic dispatch. Larger monomorphized futures and code size must be assessed
alongside runtime improvements.

### Keep trace and cache wire representations stable

Add `TraceContext::traceparent_bytes() -> [u8; 55]` for canonical lowercase v00
output; retain the existing `traceparent() -> String` method. Request
finalization and outbound header injection consume the bytes directly.
Identifier display uses the same bounded hex encoder. Parsing, nonzero-ID
validation, child-span generation, sampled flags and tracestate privacy remain
unchanged. This is not a new trace protocol or cryptographic implementation.

For `ScopedKey`, validate all components before reserving exact encoded
capacity. Preserve the `apikit:v1` prefix, scope spelling, component order,
UTF-8 byte lengths, delimiters and rejection of empty, oversized or
control-containing components. Construct the same externally stored key in one
reserved string. No key migration, TTL change or relaxation of scope separation
is introduced.

### Reserve only unfinished multipart assembly

After an uploaded full part, reserve at most the bytes still to assemble:
`content_length - received + current_chunk_remainder`, capped by `part_size`.
The current chunk has already been counted in `received`; including its
unconsumed remainder preserves data when a chunk crosses a part boundary.
An exact final part needs no replacement allocation, and a partial tail needs
only its remaining capacity.

The existing byte-budget reservation stays conservative and unchanged. It still
covers assembly, incoming chunks, retained native parts and receipts; smaller
actual allocation does not release admission credit early. The stream must
still reach EOF, surplus or missing bytes still fail, and all part/completion
receipts are validated. The same journal owns abort, uncertain completion and
cleanup. No file-sized buffering, detached cleanup or implicit retry is added.

## Ownership and compatibility requirements

The existing response body owns request permits, cancellation, deadline
observation and terminal metrics until EOF, error, cancellation or drop.
Rejection, timeout and future drop release only their owned work; pending
producers are dropped before the corresponding permit is released. Trusted
parent deadlines can tighten a request and never renew it. Verified principal
expiry is still checked after waits and before protected results. Resource
Lifecycle and TaskSupervisor remain the lifecycle/task owners.

Public constructible types, existing method signatures, Cargo feature/default
boundaries, product dependencies, package version and MSRV are preserved. The trace-byte
method is additive. HTTP, gRPC, cache persistence and CLI report contracts are
not versioned away to accommodate optimization. Existing security, native
compatibility, warning, feature-isolation and behavioral gates remain required;
unavailable execution is reported as unavailable.

Regressions cover a Tower service whose clones are not ready, body-held permits,
retained state admission after shutdown, retained principal claims and
tenant/owner/expiry/redaction, trace encoding, cache-key byte compatibility, and
multipart boundaries plus surplus-input abort/cleanup. Existing authentication,
schema, traffic, streaming, cancellation and composed-module suites still apply.

## Measurement lanes and limits

Use the same executable fixture/harness for prior APIKit and candidate. Retain
source, feature, dependency, compiler and binary identities. An uncommitted
product tree requires its own source digest rather than only its base commit.
Keep raw observations and failed attempts. Observed cached build duration is
not a controlled cold-build result; compiler-child peak RSS is not simultaneous
process-tree memory.

The HTTP harness compares equivalent public and active-adapter workloads with
direct Axum, separately from changes versus prior APIKit. Allocation/instruction
instrumentation stays separate from ordinary timing. Repeated paired
observations and confidence intervals determine applicable primary/advanced
verdicts; threshold overlap remains inconclusive. Client bottlenecks and short
shared-host trials cannot establish server capacity.

Additional owned probes expose fixed and advanced-module costs without claiming
behavior-equivalent direct-Axum implementations:

| Probe | Measured operation and scope |
|---|---|
| Registry, router and tasks | Bounded typed lookup/clone, task admission and completed work; fixed startup is separate from repeated operations. |
| Resources and static plugins | Managed startup/shutdown through the existing owners, including registered plugin resources; no independent plugin runtime. |
| Jobs and events | Successful terminal jobs and completed local handlers, distinct from queue admission. |
| Webhooks | Existing native signing/verification and process-local receipt handling; no remote delivery or durable receiver claim. |
| Managed storage | Upload/download through a bounded deterministic sink/source; not an S3 transport, provider-durability or provider-memory benchmark. |
| PostgreSQL outbox | Real business-plus-outbox transaction, claim/fence, committed local receiver ledger, fenced settlement and persisted status in an owned disposable schema. Database-server CPU/RAM are excluded from process samples; dispatcher, remote receiver and crash recovery are outside this operation. |
| gRPC | Generated native client and APIKit service over owned HTTP/2 loopback, validated unary responses or complete server streams and negative controls. Process CPU/RSS include client and server; they are not server-only CPU/request. |

Probe timing includes declared assertions/bookkeeping. Process ticks,
before/after RSS and process-lifetime high-water memory differ from request
allocation or sampled workload peak RSS. Short zero-tick observations do not
prove zero CPU cost. Successful cleanup is required for a valid result; leaked
or failed work cannot count as performance acceptance.

Disabled modules, compiled-but-unused features and active modules are separate
comparisons. Feature/dependency isolation supplies structural evidence; it does
not turn timing uncertainty into literal zero work. Enabled-unused binary,
startup and memory changes remain visible independently of active costs.

## Consequences and acceptance

This follow-up reduces specific implementation costs while preserving modular
scope and safety contracts. Exact gains, negative results, uncertainty and
artifact provenance are maintained in [PERFORMANCE](../PERFORMANCE.md) and the
[measurement evidence](../performance/runtime-cost-2026-12-12/README.md).
Earlier ADR 0017 and PR benchmark records remain historical and are not
relabelled as measurements of this candidate.

Primary and advanced targets are unchanged. Per-scenario successes do not close
whole-product runtime, production, feature-portfolio or developer/agent
productivity acceptance. Dedicated-host, representative TLS/proxy/services,
independent load generation, overload and long-duration resource accounting
remain separate acceptance work. No merge, publication, deployment or license
decision is part of this ADR.
