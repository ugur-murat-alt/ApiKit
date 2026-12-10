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

### Keep the optional schema compiler behind explicit installation

The first candidate's enabled-unused feature job reproduced the baseline's
7,167,720-byte stripped binary increment: 2,825,552 default bytes versus
9,993,272 with `schema-validation`. The always-linked `Api::check` and
`Api::build` paths directly referenced the schema compiler even when validation
was never installed. Retain a private construction-time compiler function
pointer only when `.schema_validation(policy)` is called. Prepared validators
and request dispatch remain concrete; there is no added request-time virtual
call, registry, global cache or lock.

This is a linker reachability change, not removal of validation capabilities.
Its binary effect requires a fresh feature measurement. Cargo still compiles
enabled dependencies, so it does not claim to remove the 40 additional packages
or establish a cold-build speedup. Offline references, supported formats and
patterns, schema metadata and body/node/depth budgets remain enforced.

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

The first active allocation profile, collected before the follow-up edits,
identifies nine schema-only allocations / 464 bytes per request: two media
normalizations (32 bytes), one response lookup-key clone (16 bytes), and six
document-traversal allocations (416 bytes). The unchanged main and first
candidate have the same costs. Use a borrowed `Cow<str>` for already lowercase
media, retain normalization for mixed case, and index response validators by
status then borrowed media. Check JSON documents with traversal bounded to the
same 64-depth / 16,384-node limits and saturating byte budget without a heap
worklist. No JSON parse, typed extractor, schema check or response buffering
boundary is removed.

Recorded constructor stacks also contain fixed 4,195 allocations / 438,435
bytes across both request counts; the problem-schema constructor accounts for
3,507 / 367,115 of those recorded stacks. These are observed call-stack
attributions, not all transitive compiler costs. Reuse successful preparations
inside `build` instead of compiling them again after its validation pass, and
share one immutable problem validator within that call. Standalone public
`check` still performs full validation, retains its error ordering and does not
cache results across later builder changes. All preparation still precedes
resource I/O. Per-route schemas remain isolated; explicitly declared status
alternatives continue to take precedence over the generic problem contract.

The active authentication profile separately attributes four allocations /
328 bytes to the coordinator's `PrincipalContext` clone. That private copy is
used only to recheck immutable expiration after waits. Capture its copied
expiration value instead and keep every existing recheck, error mapping and
strict expiration boundary. The complete verified principal remains in the
request extension; verifier ownership and application extractor copies remain
unchanged. Gated input/output-body regressions ensure an identity expiring
during an await cannot dispatch or return a protected success.

The verified active-profile artifact is
[16417710174](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648058/artifacts/16417710174),
ZIP SHA-256 `e6e00ae7d12465282fe93e715722f3804fb264e8e768666e404b635c6e7207bd`.
DHAT uses N=500 / 2N=1,000 with 100 identical warmup requests; separate
Callgrind profiles use N=250 / 2N=500. Fresh candidate results must verify the
allocation, startup, instruction and binary effects of these follow-ups.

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
