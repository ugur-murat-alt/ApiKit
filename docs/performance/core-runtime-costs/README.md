# Core runtime costs after the E1/Q1/E2 integration

Starting main: `048c72eb772340e30ffacb13a93f8cd639ad15c4`.
Branch: `perf/core-runtime-costs`. This is a new local campaign; historical
Q1 evidence and every primary/advanced threshold remain unchanged.
The tested product tree is published at
`67bc7b099f13803a6f3d57700a24cca8a6cba257`; its product files match the frozen
build inputs byte-for-byte. The first reporting commit, `53133fa`, changes
documentation only. The subsequent workspace-dependency normalization below
preserves all Rust sources, lockfiles and resolved Cargo metadata; it is not
a new performance campaign or a rewritten binary receipt.

## Outcome

The retained changes reduce requested allocation bytes and repeated Outbox
decoding. All nine local allocation-count comparisons meet both ceilings;
those counts were already below the native reference in the public cohort.
Public RSS remains **30.49–34.61% above direct Axum**, missing the primary 20%
and advanced 10% ceilings. Main/C CPU and RSS intervals all cross zero in
that cohort. A plaintext throughput regression is retained explicitly.
Idle RSS also increases versus main: +3.08% for default and +6.50% for all
features, with both intervals above zero. The historical Outbox duration
regression is not closed. Q1 remains open.

Local C/raw classifications across five public and four active scenarios:

| Metric | Primary ceiling | Primary result | Advanced ceiling | Advanced result |
| --- | ---: | --- | ---: | --- |
| Allocation count/request | +15% | 9 met | +5% | 9 met |
| CPU/request | +15% | 6 met, 3 inconclusive | +5% | 3 met, 6 inconclusive |
| Sampled peak RSS | +20% | 4 met, 5 missed | +10% | 9 missed |
| Throughput loss | 10% | 2 met, 7 inconclusive | 3% | 9 inconclusive |
| P99 increase | +15% | 2 met, 7 inconclusive | +5% | 9 inconclusive |

Allocation rows come from the separate DHAT cohorts. The remaining rows use
ordinary runs; their point estimates cannot override an interval crossing a
limit. These scoped observations are not production acceptance.

## Changes and measured mechanisms

1. `OperationContext::run` returns a private projected future containing one
   pinned operation slot. The previous async wrapper retained space for both
   its captured input and the pinned operation, multiplying nested future
   storage. It still uses native Tokio waiters and cooperative budget checks,
   cancellation before deadline before work, and a post-completion check.
   Ready work needs no timer driver. Completing or cancelling drops the
   producer and unregisters waiters before returning the result.
2. Explicit `.outbox(...)` registration stores the typed bind entry point,
   following existing health/jobs/events registration. An unused outbox no
   longer needs a direct startup reference to its delivery runtime. This is
   a link-reachability change: unregistered outboxes already started no workers.
3. Typed event creation and PostgreSQL lease decoding enter the same private
   byte decoder exactly once per durable boundary. Byte/metadata validation
   and removal of in-process publisher authority remain mandatory. SQL,
   namespace locking, snapshots, transactions, quotas, leases/fences, retries
   and uncertain side effects are unchanged.

The default JSON diagnostic identifies a coordinator allocation of
4,368 → 2,952 bytes/request (−32.42%). These are requested allocation bytes,
not allocator bucket capacity or RSS.
Final default executable `.text` is 1,942,124 → 1,948,044 bytes (+0.305%);
stripped executable size is 2,787,288 → 2,796,664 bytes (+0.336%).
The smaller runtime future has a small static-code cost; it does not establish
a total-RSS improvement. The original HTTP routing and fallback shapes remain.
Separate Outbox stack attribution removes 20 allocations / 3,686 bytes per
operation from repeated envelope decoding; each claim/settle future box is
26,768 → 13,504 bytes. Combined end-to-end changes must not all be attributed
to envelope decoding. Small-N Outbox totals are exploratory, not acceptance.

### Final public allocation observations

All 180 instrumented points / 90 N–2N pairs complete successfully. Each row
has six paired trials; percentages are medians of trial-level percentage
changes, not ratios of the displayed absolute medians. The count target is
distinct from allocated bytes and total resident memory.

| Workload | Allocations/request, main → C | Allocated bytes/request, main → C | Bytes change % [95% CI] | C/raw count change % [95% CI] |
| --- | ---: | ---: | ---: | ---: |
| Plaintext | 35 → 35 | 15,583 → 14,167 | −9.087 [−9.089, −9.087] | −16.667 [−16.669, −16.664] |
| JSON | 39 → 38.999 | 15,771 → 14,354.968 | −8.979 [−8.984, −8.979] | −15.221 [−15.224, −15.217] |
| Echo | 50.023 → 50.016 | 17,181.752 → 15,732.856 | −8.179 [−10.214, −6.669] | −12.335 [−12.486, −12.158] |
| Resources, 0 | 39 → 39 | 16,794 → 15,378 | −8.432 [−8.434, −8.429] | −15.217 [−15.217, −15.217] |
| Resources, 32 | 39 → 39 | 16,794 → 15,378 | −8.432 [−8.432, −8.431] | −15.217 [−15.226, −15.217] |

All five C/raw allocation-count comparisons meet both the primary 15% and
advanced 5% ceilings; counts were already below the native reference before
this change. The small fractional count differences are process/background
variation, not a new algorithmic count reduction. C still allocates roughly
15–19% more bytes than direct Axum in these workloads. All 30 main and 30 C
stack observations retain exactly one coordinator allocation and show the
same 4,368 → 2,952 byte change.

### Final active allocation observations

All 144 instrumented points / 72 N–2N pairs finish successfully, with complete
parity checks and verified cleanup. These are separate from ordinary timings.

| Workload | Allocations/request, main → C | Allocated bytes/request, main → C | Bytes change % [95% CI] | C/raw count change % [95% CI] |
| --- | ---: | ---: | ---: | ---: |
| API-key authentication | 44.996 → 45 | 17,318.520 → 15,645 | −9.695 [−9.706, −9.659] | −15.099 [−15.102, −15.083] |
| Warm memory cache | 37.081 → 37.080 | 18,247.608 → 15,870.792 | −13.032 [−13.055, −12.998] | −19.531 [−19.533, −19.521] |
| SQLite | 52.389 → 52.096 | 30,258.960 → 25,473.584 | −15.779 [−16.065, −15.712] | −15.257 [−16.671, −14.498] |
| Schema validation | 70.008 → 70.014 | 20,937.464 → 19,442.624 | −7.194 [−7.839, −5.711] | −26.349 [−26.462, −26.311] |

All four C/raw count comparisons meet both ceilings. Allocated bytes remain
5.8–17.7% above their native references; count acceptance does not certify
bytes, CPU, RSS or latency. Small count differences versus main remain noise.

### Outbox allocation attribution and ordinary timing

The final Outbox diagnostic uses N100/2N200 and two warmup operations per
process: 238.56 → 218.52 allocations/operation (−8.40%) and
157,456.18 → 126,400.43 allocated bytes/operation (−19.72%). Both owned
PostgreSQL clusters finish normal shutdown. This is one pair per variant,
so it attributes the mechanism without a repeated target-acceptance interval.

Ordinary timing completes 36 successful invocations: six same-binary A/A
pairs, then 12 main/C pairs, each with 1,000 measured operations and ten
warmups. The A/A paired median is −4.912% [−10.459%, +4.290%]. Main/C is
−0.562% [−8.699%, +3.604%], so a wall-time reduction is not demonstrated.
Absolute group medians are 5,959.245 → 5,653.658 microseconds/operation;
their ratio is not the paired estimate. Do not subtract the A/A estimate.

Every invocation verifies 1,010 committed business rows, receiver receipts
and delivered outbox rows, with zero failed or nonterminal rows. Schemas are
removed and both owned PostgreSQL clusters stop normally. Producer, claim,
native receiver, settlement and status phase intervals all cross zero.
The historical +6.19% regression remains causally unresolved; allocation
savings alone do not close it. This probe compares two APIKit revisions,
not a direct-Axum outbox implementation, and excludes database-server CPU.

### Rejected fallback experiments

Candidate A shared ordinary-route and fallback coordinator monomorphizations
through native MethodRouter handlers. It reduced default code size but added
approximately 18 allocations to every 404/405 response. Candidate B bound the
fallback handler's state during construction; approximately 10 extra allocations
remained. Both are rejected. Final candidate C restores the starting-main
fallback wiring/helper byte-for-byte and keeps the semantic regression tests.

The same isolated 8-point N200/2N400 diagnostic checks complete problem JSON,
unique correlation IDs, Content-Length and 405 Allow. C is 45→45 allocations
for 404 and approximately 49→49 for 405. Allocated bytes decrease by 1,176 per
request, matching the fallback coordinator box 3,888→2,712 bytes. These are
mechanism diagnostics, not repeated 95% target acceptance. A's complete public
allocation cohort, interrupted/incomplete active cohort, A/B builds, source
patches and diagnostics are retained. No A/B ordinary timing campaign ran.

## Ordinary public performance

All 90 measured runs and 93 recorded attempts pass, with zero request failures.
Each cell below is a paired median percentage change [95% CI]. Throughput is
reported as a rate change: positive is faster. The other columns are costs:
positive is higher. These are observed closed-loop rates, not server capacity;
client CPU medians are approximately 98–99% of the allocated client workers.

### Final C versus direct Axum

| Workload | CPU/request % | Peak RSS % | Throughput % | P99 % |
| --- | ---: | ---: | ---: | ---: |
| Plaintext | −4.91 [−14.49, +3.67] | +34.61 [+31.51, +38.62] | −0.18 [−9.33, +17.02] | +4.17 [−15.49, +26.34] |
| JSON | +0.84 [−15.90, +8.84] | +30.82 [+29.37, +32.99] | −0.77 [−14.55, +24.41] | −3.71 [−17.52, +8.60] |
| Echo | −1.88 [−16.52, +15.66] | +30.49 [+29.06, +34.77] | +2.75 [−15.45, +36.63] | −15.15 [−42.55, +14.85] |
| Resources, 0 | +1.73 [−11.82, +7.21] | +32.45 [+29.28, +36.35] | −3.61 [−18.76, +7.28] | +15.50 [−3.15, +70.39] |
| Resources, 32 | −1.85 [−7.22, +5.64] | +34.33 [+31.05, +35.78] | +0.06 [−13.68, +38.15] | +0.21 [−50.65, +17.46] |

Primary CPU passes in four scenarios; echo is inconclusive. Primary throughput
passes only for plaintext; primary P99 passes for JSON and echo. The other
throughput/P99 intervals cross their thresholds. Advanced CPU passes only for
plaintext; all other advanced CPU/throughput/P99 results are inconclusive.
Every public RSS comparison misses both ceilings. An inconclusive interval is
not a pass or an established miss.

### Final C versus starting main

| Workload | CPU/request % | Peak RSS % | Throughput % | P99 % |
| --- | ---: | ---: | ---: | ---: |
| Plaintext | +2.55 [−6.19, +8.63] | +1.52 [−0.03, +2.22] | **−2.37 [−8.27, −0.57]** | +7.78 [−8.96, +30.91] |
| JSON | +2.09 [−8.36, +12.17] | −0.58 [−2.80, +0.24] | +0.38 [−11.94, +18.69] | −3.09 [−49.17, +25.75] |
| Echo | +1.84 [−9.36, +11.19] | −0.34 [−2.63, +0.77] | −1.00 [−9.24, +13.65] | +4.89 [−23.23, +19.80] |
| Resources, 0 | +3.16 [−15.13, +12.00] | −0.53 [−3.97, +3.13] | +5.12 [−10.38, +9.04] | −2.41 [−8.77, +34.94] |
| Resources, 32 | −2.03 [−5.85, +0.67] | +0.14 [−1.76, +2.62] | +6.65 [−3.11, +23.97] | **−14.81 [−37.19, −1.23]** |

The plaintext throughput decline and resources-32 P99 improvement are both
retained. These exploratory intervals are not adjusted for multiple
comparisons; they do not establish a general speedup. CPU and total RSS show
no resolved change versus main in this cohort.

### Remaining resident-memory cost

The means of six existing post-window smaps snapshots show a C/raw RSS gap of
approximately 0.965–1.040 MiB. Executable file-backed mappings account for
832 KiB of that gap in each public scenario, approximately 78–84%. This class
includes shared libraries, not only the application's executable; it cannot
be attributed to one Rust object or the `.text` section alone. No component is
subtracted from RSS when deciding whether the target passes.

JSON snapshot means, KiB (separate from sampled peak-RSS target statistics):

| RSS mapping class | Direct Axum | Main | C |
| --- | ---: | ---: | ---: |
| Executable file-backed | 1,628.0 | 2,428.7 | 2,460.0 |
| Other file-backed | 718.7 | 777.3 | 782.0 |
| Named allocator heap | 179.3 | 186.0 | 185.3 |
| Anonymous | 572.0 | 702.0 | 614.7 |
| Named stack | 22.7 | 58.7 | 67.3 |
| Other | 8.0 | 8.0 | 8.0 |
| Total snapshot RSS | 3,128.7 | 4,160.7 | 4,117.3 |

## Ordinary active performance

All 72 measured runs and 75 recorded attempts pass. Effects use the same
percentage/rate direction as the public tables above. Each scenario has
six paired trials and the original complete-response/negative parity checks.

### Final C versus direct Axum

| Workload | CPU/request % | Peak RSS % | Throughput % | P99 % |
| --- | ---: | ---: | ---: | ---: |
| API-key authentication | +6.51 [−6.31, +15.70] | +12.93 [+11.78, +17.19] | −14.09 [−22.88, +13.59] | +10.49 [−28.59, +37.27] |
| Warm memory cache | −9.13 [−16.24, +4.01] | +13.36 [+11.73, +14.80] | −1.92 [−13.40, +20.50] | −1.76 [−31.36, +32.50] |
| SQLite | −6.38 [−36.75, +15.43] | +12.20 [+11.27, +15.34] | +21.94 [−15.86, +97.33] | −6.33 [−45.95, +213.78] |
| Schema validation | −0.88 [−7.80, +3.12] | +12.07 [+10.96, +14.62] | −2.53 [−9.79, +10.26] | +3.98 [−1.11, +26.92] |

### Final C versus starting main

| Workload | CPU/request % | Peak RSS % | Throughput % | P99 % |
| --- | ---: | ---: | ---: | ---: |
| API-key authentication | +8.65 [−0.54, +12.47] | +0.49 [−3.02, +2.99] | −9.21 [−13.87, +10.15] | +3.17 [−16.31, +23.39] |
| Warm memory cache | −4.57 [−17.96, +19.23] | +0.94 [−1.05, +2.40] | +2.96 [−15.31, +19.58] | −5.01 [−16.34, +25.19] |
| SQLite | +0.71 [−20.21, +31.63] | −0.85 [−2.97, +0.71] | +5.21 [−22.45, +30.89] | +22.73 [−18.73, +82.90] |
| Schema validation | −1.49 [−5.63, +6.54] | −0.62 [−1.21, +0.33] | −0.38 [−10.78, +6.45] | −3.72 [−11.67, +26.78] |

All four active RSS comparisons meet the primary 20% ceiling and miss the
advanced 10% ceiling. Cache and schema CPU meet both limits; authentication
and SQLite CPU remain inconclusive. Authentication is +6.513% with a
95% interval [−6.312%, +15.698%], which crosses the primary 15% ceiling.
Only schema throughput meets its primary limit; all other active throughput
and P99 results are inconclusive at both levels. Every main/C interval in
these four metrics crosses zero; no general active speedup is demonstrated.

## Enabled but unused features and idle cost

The separate JSON cohort completes 24 measured runs / 28 attempts. The final
all-feature executable is 16,465,176 → 16,309,784 stripped bytes (−0.944%);
its `.text` is 11,274,508 → 11,144,636 bytes (−1.152%). The explicit outbox
registration removes its direct unused startup bind reference. This static
linkage improvement does not establish lower resident memory.

Six paired ordinary trials, percentage change [95% CI]:

| Comparison | CPU/request % | Peak RSS % | Throughput % | P99 % |
| --- | ---: | ---: | ---: | ---: |
| Main all → C all | −4.45 [−9.00, +3.53] | −0.59 [−2.25, +3.73] | −6.88 [−24.66, +24.45] | +23.06 [−28.76, +269.00] |
| C default → C all | −5.07 [−10.35, +8.28] | **+88.24 [+84.65, +91.85]** | +10.29 [−17.54, +20.91] | −11.11 [−30.79, +240.97] |

The all-feature fixture's loaded RSS remains substantially above default.
Its main/C loaded-RSS interval crosses zero. The CPU/rate/latency intervals
also cross zero, so no ordinary runtime reduction is established here.

### Startup and three-second idle windows

All 24 startup/idle runs finish and validate the response after the idle
window. The ordinary loaded-RSS result must not conceal these idle regressions:

| Profile | Main idle peak RSS, MiB | C idle peak RSS, MiB | Paired change % [95% CI] |
| --- | ---: | ---: | ---: |
| Default | 3.289 | 3.412 | **+3.08 [+2.48, +4.22]** |
| All features | 6.182 | 6.596 | **+6.50 [+4.16, +11.47]** |

Absolute columns are group medians; their ratios are not the paired effects.
Within C, all/default idle RSS is +93.13% [+89.69%, +97.04%]. Process-to-listen
effects versus main are +23.12% [−21.18%, +121.08%] for default and +23.01%
[−43.70%, +170.22%] for all features. Application-startup intervals also cross
zero. A startup improvement is not demonstrated.

Existing all-feature idle smaps snapshots attribute a mean main/C increase
of 456 KiB: 448.67 KiB (98.39%) is executable file-backed mappings and 7.33 KiB
is other file-backed mappings. Named heap, anonymous, stack and special mapping
mean differences are zero. Default increases by a mean 110 KiB: executable
file-backed +76 KiB, other file-backed +25.33 KiB, named stack +8 KiB and
anonymous +0.67 KiB; named heap is unchanged. These descriptive mapping
means are separate from the paired sampled-peak percentages above.

All samples retain three kernel threads and ten file descriptors. Each
three-second idle interval records zero CPU ticks at 100 Hz resolution;
that does not prove literal zero work. Tokio task counts are not measured.
The observed resident-page set grows even though the all-feature file shrinks.
Aggregate smaps includes shared libraries and does not identify the responsible
symbols or isolate the loader/layout cause. The idle regression remains open.
The default lane, which does not compile outbox, also increases. The complete
all-feature regression therefore cannot be assigned to outbox registration alone.

This fixture retains dormant active-adapter branches in its executable.
Its compiled-unused observations do not establish zero work for cfg-disabled
modules or the cost of every minimal consumer. No new idle worker activation
is inferred from a smaller executable or unchanged kernel-thread count.

## Contract and dependencies

The public method implementation changes from `async fn` to a function
returning `impl Future<Output = Result<T, OperationError>>`. Calling
`.run(...).await`, its single output type parameter and borrowed input futures
are retained. Non-Send/non-Sync outputs remain supported without weakening
the future's auto traits. The implementation uses
safe `pin-project-lite`; it does not add unsafe code or box every operation.
Native actual-base API checks remain enabled and determine compatibility.

Rust 1.95 Clippy also rejects an unchanged CLI Boolean expression on starting
main. A behavior-equivalent De Morgan rewrite fixes that warning without
changing the isolated-resource/explicit-write permission requirement. The
baseline failure and subsequent successful checks remain in the evidence.

Core adds a direct edge to the already resolved `pin-project-lite` package.
Cargo generated the root, benchmark and three standalone consumer lockfile
updates; each adds that dependency edge only, with no package version or
checksum changes. Direct Axum is rebuilt with the current benchmark lock.
The untouched starting-main build retains its original lock: the strict
evaluator therefore does not automatically certify its Axum-overhead target
classification. Starting-main/candidate observations are a separate revision
comparison, not an exemption from the target rules.

The first PR CI run correctly rejects two inline `pin-project-lite`
declarations under the existing workspace-duplicate policy. The final manifests
declare `pin-project-lite = "0.2"` once in workspace dependencies; core and the
facade inherit it. The resolved package remains 0.2.19. Seven real locked Cargo
metadata comparisons are identical before/after: root and benchmark default/all,
plus orders-inventory, developer-productivity and identity-workflow. Rust files
and every lockfile are unchanged by this normalization. The same CI-pinned
`cargo-deny 0.22.3` passes the focused root all-feature bans check. The original
failure and complete equivalence records are retained; policy is unchanged.

The separate [E1 PR #47](https://github.com/ugur-murat-alt/ApiKit/pull/47)
changes contract-schema storage and consumer configuration. Those changes are
outside this candidate's measured tree. Combining the two requires a fresh
combined-source check; their independently measured RSS effects cannot be added.

## Measurement contract

All variants use Rust/Cargo 1.95.0 on the same Linux x86_64 host, release opt3,
debug1, no LTO or target-CPU override. Builds use isolated intermediate scopes;
complete executables and source/build/binary digests are retained before
compiler cache cleanup. Candidate builds record the dirty source tree's
per-file hashes, not merely the unchanged pre-commit Git revision.
Final C's product-source digest is
`7a316d8e62000e80b6734248f061f9fb31d0e5a0b299de720eaa86e5a920d5cb`.
The final build/allocation artifacts use the `v3` evidence suffix;
`ordinary-controller-v3.json` identifies the final ordinary report paths.
Direct Axum is
unchanged by the framework/CLI edits and retains the already verified current
lock, common sources, compiler, profile and feature selections.

- Ordinary HTTP: six balanced paired trials; two seconds warmup and five
  seconds measured, concurrency 16, two client workers. Five public and four
  active API-key/cache/SQLite/schema scenarios retain complete-response and
  negative/deadline/capacity parity. No build or profiler overlaps timing.
- Allocations: six independent N/2N pairs per variant/scenario, N500/2N1000
  complete keepalive requests after 100 warmup requests, external Valgrind
  DHAT 3.24. Instrumented processes may overlap builds/other instrumented
  cohorts; their timing and RSS are not ordinary performance evidence.
- Enabled-unused: original fixture, JSON only, default/all from both source
  revisions; six ordinary pairs plus six startup/three-second idle samples.
  The all-feature fixture still contains dormant active-adapter branches.
  It measures that executable's compiled-unused cost, not every minimal
  consumer or proof that cfg-disabled modules perform zero work.
- Outbox: owned PostgreSQL 17.12 with fsync/synchronous_commit/full_page_writes
  enabled. Same-binary A/A uses six pairs; starting-main/candidate uses 12
  pairs, each 1,000 operations plus 10 warmups. Every invocation owns and
  removes its schema. Probe CPU excludes PostgreSQL server CPU. The local
  receipt ledger is not a remote dispatcher or production receiver test.
- Unchanged 10,000-resample paired-trial median bootstrap, 95% intervals,
  seed 1729. Intervals crossing a threshold remain inconclusive. Shared-host
  loopback closed-loop traffic is not maximum-capacity or production evidence.

## Validation and evidence

Core tests: 151 passed; focused fallback tests: 2 passed. Outbox runtime: 14
passed. Native PostgreSQL: 19 passed, including malformed lease rollback and
three application/worker process-death tests. PostgreSQL process restart is
not covered by that suite. Core and Outbox suites ran before C restored the
original fallback; their tested core/Outbox files are byte-identical in C.
Final C fallback tests, facade/CLI Clippy and the real quickstart CLI
check/discover/HTTP smoke pass. Core Clippy and workspace rustfmt pass.
The later manifest-only inheritance fix passes the focused dependency gate
and seven locked metadata equivalence checks; existing CI runs again on that
final source. The recorded C timings and binary identities are left unchanged.
Early failed test/build attempts remain in the external evidence; no
assertion or gate is weakened to conceal them.

Raw trials, profiles, binaries, failed attempts and command receipts are in
the external evidence packages. The [compact index](evidence-index.json) binds
their relative paths, sizes and SHA256 digests. The measurement documentation
added to the source tree consists of this report and the index. All six
predeclared ordinary stages complete
successfully; numerical misses, adverse effects and inconclusive intervals
remain visible above. This does not establish Q1 closure or production acceptance.
