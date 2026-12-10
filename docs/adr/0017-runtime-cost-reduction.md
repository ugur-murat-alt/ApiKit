# ADR 0017: Measured request runtime cost reduction

Status: implemented and measured in source revision `9bb3ef4` and combined
revision `f9a826f`; roadmap throughput/P99 acceptance remains open.
Original integration main baseline: `c001c292b458a05eda96ca9e6a4959d29339b39d`.
Combined active security control: `f56a625a609195d864c7de05d15f1adadcfacfe2`.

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
The final feature measurement reduces the optional stripped increment from
7,167,720 to 528,992 bytes. Cargo still compiles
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
Callgrind profiles use N=250 / 2N=500. The final `9bb3ef4` profiles independently
verify the targeted schema allocation removal and coordinator clone removal;
startup, instruction, runtime and binary results are reported separately below.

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

## Measured consequences

The historical source-PR product revision `9bb3ef4` passed 61/61 CI jobs.
Same-job previous-main/head
public resource requests change from 62 allocations / 19,220 bytes to 52 /
16,922, and simulated instructions from 48,474.246 to 43,312.588. Active auth
changes from 82 to about 65 allocations/request and schema from about 100 to
81. The targeted schema nine allocations / 464 bytes and coordinator principal
four / 328 bytes are absent from their previous call sites. The body owner,
verifier/extractor ownership and necessary JSON/bounded buffering remain.

Reusing preparation reduces recorded constructor-stack bytes from 438,435 to
59,876; fixed startup groups overlap and are not total application memory.
The same active job's application initialization median changes from 2.142 to
1.648 ms. Enabled-unused schema's extra stripped bytes fall 92.62%, while the
40 additional normal/build packages remain. No controlled cold-build or total
compiler-memory improvement is established.

The strict Axum-relative targets remain open. Public plaintext/echo and active
auth/cache are outside them in the final sample; other workloads are
inconclusive. Cache and SQLite CPU/request intervals favor the candidate over
main, while authentication/schema CPU and all public throughput/P99 comparisons
remain inconclusive. Schema's negative throughput point estimate is retained
rather than hidden behind its allocation savings. Hosted-runner client CPU
saturation and individual exploratory intervals limit capacity/inference claims.
Exact tables, environments and verified artifacts are in
[PERFORMANCE](../PERFORMANCE.md#measured-follow-up--9bb3ef4).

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

## Integration with ADR 0018 and ADR 0019

The #17–#19 integration preserves these lifecycle and schema optimizations
alongside the APIKit 0.3.0, Rust 1.95.0 and SQLx 0.9.1 security boundary. The
request coordinator, verified principal, absolute operation budget and outgoing
body owner remain the existing owners. No security check or response/persistence
validation is removed to reproduce earlier measurements.

The combined public measurement compares PR #20's original main base
`c001c292`. The active SQLx benchmark uses immutable PR #17 security-only revision
`f56a625a609195d864c7de05d15f1adadcfacfe2` as the control only when the
requested base is `c001c292b458a05eda96ca9e6a4959d29339b39d`. This keeps
SQLx 0.9.1 and patched native SQLite identical across raw/control/head without
allowing active-pin drift or modifying the old product. It does not attribute
the security upgrade's performance effect. Later bases are used directly.

The copied baseline workspace excludes only its unmeasured raw member to
avoid an unused optional native SQLite link collision. The measured native
reference is built from the candidate workspace. Schema-4 audit evidence
archives both manifests, exact active pins and both directions of inactive
lock differences; source/checksum/active-pin checks remain fatal.

The actual Rust 1.95 composed reference exposed a large catalog cache-loader
poll stack. GDB identifies the cache-aside optional/load wrappers; no transport
or global stack-size change is retained. The existing miss/bypass paths now
share one load site whose lexical pin owner lends its future state to the
budgeted load. This introduces no heap allocation or new task, keeps hit loaders
unpolled, and drops a started loader before storage and stripe/admission release.
The custom !Unpin Drop-order regression and unchanged complete reference gate
protect these ownership semantics. General typed cache-loader errors remain an
open ergonomics issue; this repair does not add that API.

The combined measurement revision is
`f9a826f1b2bbada624464148f6eae1d681f0f933`.
[Run 48627550002](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002)
passes all nine performance jobs, including the 23 measurement tests and strict
lock/pin gates. These are new integrated-product results; the historical
61/61 source-PR results above are not substituted for them.

Against PR #20's original main base, public resource-request slopes change from
62 allocations /
19,220 bytes to 52 / 16,922 at both zero and 32 handles. Simulated instructions
change from 48,860.2 to 43,898.8 per request (10.15% lower). Against the patched
security control, auth allocations change from 81.992 to 65.000 and schema
from 100.000 to 80.992. The schema instruction slope changes from 77,112.0 to
72,182.6 (6.39% lower). These aggregate observations preserve the allocation
benefit; they do not assert newly inspected per-call-site counts or RSS savings.

The combined schema-versus-control sample improves P99 by 13.33%
[0.80%, 25.25%] and CPU/request by 9.06% [3.89%, 9.66%]. Nevertheless, four of
five public scenarios and active SQLite are outside the raw-Axum throughput/P99
bounds. Public echo and raw-relative active auth/cache/schema remain
inconclusive. Enabled-unused schema retains a nonzero 528,328-byte stripped
increment and 40 additional normal/build packages; its current sample is not
a universal zero-cost guarantee. Full paired tables, startup/build observations,
negative effects and all eleven GitHub-published artifact digests are in
[the combined PERFORMANCE section](../PERFORMANCE.md#combined-revision-measurement--f9a826f).

The throughput/P99 goals and the reference application's 80%
infrastructure-reduction target remain open. Composed real-reference acceptance,
earlier failed attempts and the current correctness gates are recorded separately
in [VERIFICATION](../../VERIFICATION.md). A documentation-only follow-up commit
does not change the measured product, test or benchmark source.
