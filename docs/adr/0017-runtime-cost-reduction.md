# ADR 0017: Measured request runtime cost reduction

Status: implementation and measured verification in progress after merged PR #16.
Baseline: `c001c292b458a05eda96ca9e6a4959d29339b39d`.

## Problem and evidence

The PR #16 merge has exactly the same product tree (`8015fe796b6af307a4579371a2bbc29444af217b`)
as its measured head, `d4188c07b6eb8f18c0bcafe7468239bd751e65d5`. Its
[last completed performance run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48555753983)
therefore supplies allocation evidence before this increment's product changes.
The zero-resource workload allocated about 62 blocks / 19,220 bytes per request;
the earlier main allocated 58 / 17,300. The resource-registry clone slope was
already removed and must not be reintroduced.

The two independent DHAT processes used 100 warmup requests followed by 2,000
and 4,000 measured requests. Subtracting totals and dividing by 2,000 attributes
one allocation / 112 bytes to a boxed response timer and two allocations / 144
bytes to boxed owned cancellation futures. The outer response body itself costs
one allocation / 280 bytes. Trace-parent formatting has four allocations / 150
bytes from String growth. These are allocation counts, not time percentages,
resident bytes or a claim that all body storage can disappear.

Enabled-but-unused schema validation previously added 40 normal/build packages
and 7,167,720 stripped bytes. The validator already disables default features.
Its offline reference, pattern, format and metadata checks remain requirements;
removing them to obtain a smaller binary is not an accepted optimization.

The existing three short trials and compile-only feature profiles cannot assess
active authentication, cache, SQL or schema costs reliably. Both better
measurement and narrowly justified implementation changes are needed.

## Decisions

### Retain the existing lifecycle and immutable route policy

- Bind each already resolved private `RequestRuntime` behind one `Arc` when
  constructing its method router. Native Tower/Axum service clones share the
  immutable access, limit, metric and optional traffic configuration. There is
  no per-request policy cache, lookup lock, second router or policy bypass.
- Keep the response body's single ownership allocation. Store Tokio's `Sleep`
  and two concrete `WaitForCancellationFutureOwned` values inside it using the
  existing small `pin-project-lite` ecosystem dependency. This removes three
  separate allocation sites and two dynamic future polls without removing
  either cancellation source or the absolute timer.
- Preserve pre-poll and post-ready-poll interruption checks, pending-waiter
  wakeups, data/trailer forwarding, size hints and native HEAD behavior. Drop
  the application producer before releasing its lease. Completion of the
  request child never cancels its supplied parent.
- Retain only the settlement notification needed by the response guard instead
  of cloning the whole admission control. Notify once after release, including
  partial admission rejection that may have released the last global permit.
- Reserve the exact 55-byte emitted W3C v00 trace-parent representation before
  formatting, then transfer that String into the checked HeaderValue conversion
  instead of copying it into another 55-byte allocation. Preserve the existing
  identifier Display, header validation and sampling semantics.
- Reuse the request's already isolated cancellation token in the private
  OperationContext rather than creating another child/tree link. Public child
  helpers are unchanged. Stack-encode the UUID and allocate only the owned
  public RequestContext ID and transport header.

Public `RequestContext`, `PrincipalContext`, resource and router APIs remain
unchanged. Request IDs, verified identity, resource limits and successful
response validation are not disabled to improve benchmark numbers.

### Measure active work before extending optimization

The existing isolated benchmark workspace gains explicit active fixtures using
the real API-key authenticator/secret boundary, Moka data cache, private
single-connection SQLite pool, and registered bounded JSON request/response
validation. Each workload has a corresponding native Axum configuration with
the same data, successful behavior, bounds and required negative preflight.
The raw package does not depend on APIKit. Only disposable loopback processes
and in-memory resources are used.

Compile-only feature costs, active workload costs, startup, allocation and
instruction profiles remain separate. New active profiles establish the
baseline for any subsequent schema or identity optimization. Generic typed
JSON extraction and origin/cache/replay validation cannot be removed without
preserving their distinct semantics and ownership guarantees.

### Improve inference without declaring noisy shared-runner acceptance

Copy exactly the candidate executable harness into the immutable base checkout.
Keep common dependency versions, sources and checksums pinned, while retaining
actual active graph differences and both lockfiles. Compare raw/base/head
serially on one runner with balanced variant ordering, warmups and repeated
trials. Bootstrap paired trial-level throughput/P99 ratios, not individual
requests pretending to be independent experiments. Retain raw observations,
uncertainty intervals and the reproducible bootstrap seed.

Report the roadmap's throughput loss below 3% and P99 increase below 5% against
the equivalent Axum workload as met, missed or inconclusive under this sample.
Compare with previous main separately. A sample classification does not close
dedicated-hardware, overload, production-duration soak or release gates.
Instrumented DHAT/Callgrind timings are never presented as normal latency.
Allocation call stacks and instruction attribution describe observed mechanisms;
they do not invent exact Arc/lock/dynamic-dispatch event counts.

## Verification and limits

Existing default/all-feature, platform, authentication, authorization, cache,
schema, cancellation, response-stream and drain CI gates remain required.
New regressions cover pending producers awakened by parent cancellation or
forced drain, exactly-once metrics/lease release, and fixed-width trace output.
The measurement parser and statistical calculations have deterministic tests.

CI owns Cargo compilation and benchmark execution. Exact candidate commits,
failures/corrections, artifact digests and measured deltas are recorded in
[PERFORMANCE](../PERFORMANCE.md) and [VERIFICATION](../../VERIFICATION.md).
No package publication, merge, custom allocator, custom crypto, replacement
validator or new runtime manager is part of this decision.
