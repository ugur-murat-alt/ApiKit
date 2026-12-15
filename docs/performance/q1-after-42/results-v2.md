# Q1 after PR #42 — independent v2 campaign

**The local serial campaign completed all ten cohorts on 2026-12-13 at
22:08:18 UTC, with every cohort command successful. Q1 numerical acceptance
remains open.** The final retained tables, failures, archive identities and
acceptance boundaries distinguish completed experiments from unresolved goals.

## Source and experiment identity

The fixed starting main is `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`.
The reviewed PR head was `f2495714778da5ace2ce81af862b46f5587a6fdc`; the actual
entry head was `db05b74706f50e475b1c6de1755d905ca6cc5da3`, which already contains
the formatter-produced fix to `request.rs`. The entry CI passed all 87 jobs.

The measured product commit is
`df6272d8c067d55b8f639041c73cde991a88ea95`. Its product-source digest is
`15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545`.
The final all-feature artifact records the prepared local commit `146186ca...`;
that commit and the remote product commit have the exact same tree
`4c7b003654a0c8dc6d8116c6aee3edd3e14d2316` and sole parent `db05b747...`.
Their author/committer metadata differs because the authenticated GitHub Git API
transport created the remote commit. Original build metadata is not rewritten.
[Source/build identity](source-and-build-identity-v2.json) binds every binary to
the actual product files. A later evidence-only commit does not change this
measured source identity.

One retained evaluator label needs an explicit annotation: the loaded
`final-default` / `final-all` pair is labelled `apikit_revision_regression`
because that evaluator compares revision strings. Its full product-file
inventories and source hash are equal, while feature selections differ; the
verified scope is therefore compiled-unused features at fixed product source.
The idle evaluator already uses the product hash and labels it accordingly.
[The scope annotation](provenance-scope-notes-v2.json) preserves the original
JSON pointer and label, source equality and every unchanged verdict. The raw
report is not edited. All direct-Axum targets were `not_applicable` for this
managed/managed pair, so the label did not create a false target pass. Cross
pairs changing both source and features do not isolate either cause.

The campaign is `q1-after-42-2026-12-13-v2`, predeclared in
[campaign-v2.json](campaign-v2.json). The additional loaded compiled-unused
lane was declared in [its addendum](campaign-v2-unused-http-addendum.json)
before ordinary timing began. Public, active, compiled-unused, idle, fixed-work
memory snapshots, PostgreSQL and instrumented allocations retain separate
cohorts and output directories. Existing CI evidence has a separate
[import boundary](ci-evidence-import-v2.json); it is not pooled with local trials.

## Actual environment and controls

Local execution used Git 2.56.1, Rust/Cargo 1.100.1, rustfmt 1.11.0, Clippy,
GCC 14.2, OpenSSL 3.5.10, native PostgreSQL 17.12 and psycopg 3.3.10. The
native database was exercised over loopback TCP with SCRAM authentication;
`fsync`, `synchronous_commit` and `full_page_writes` were enabled. Valgrind
3.24 DHAT, Massif and Callgrind were actually smoke-tested; heaptrack recording
and decoding also worked. Hardware `perf` sampling did not yield usable
samples, so no hardware-sampled CPU call-stack claim is made.

Within each local HTTP cohort, variants share the host, release opt-level 3,
debug info 1, dependency lock, common workload source and required
security/body-validation contracts. Native Axum and managed APIKit retain
distinct fixture identities; the managed fixture is identical across the
compared product revisions.
No LTO or target-CPU override is introduced. HTTP builds use three Cargo jobs;
module probes use two. Each measured binary is an immutable snapshot, separate
from the compiler cache. All builds and instrumented mechanism pilots completed
before serial ordinary timing. There are six paired trials per local HTTP
scenario, with fresh server processes for each run, five measured seconds
after two warmup seconds, concurrency 16 and two client workers. The existing
bootstrap uses 10,000 resamples, seed 1729 and 95% intervals of paired trial
effects. It assumes independent trial-level effects; shared-host temporal
correlation is not separately estimated.

Percent changes are medians of paired trial changes, **not ratios of separate
medians**. Descriptive medians are explicitly labelled. A confidence interval
that overlaps a threshold remains inconclusive. Intervals are exploratory and
not adjusted for multiple comparisons. The shared host and loopback load
generator limit timing precision and maximum-capacity conclusions. Every
completed response and parity check is required; no slow trial, outlier or
failed attempt is silently removed or replaced.

The primary/advanced targets stay unchanged: throughput and P50 10%/3%, P99
15%/5%, CPU/request 15%/5%, total sampled peak RSS 20%/10%, and allocation
count/request 15%/5%. Disabled-work acceptance is distinct from compiled-unused
cost. Instrumented timings and mapping snapshots do not replace ordinary
CPU/latency/peak-RSS evidence.

## Product changes and preserved behavior

The existing schema passthrough optimization remains in this PR. Shared no-op
eligibility predicates avoid constructing the request/response validator
futures only when the validator itself would return the original value.
Explicit schemas, missing required media, invalid optional media/JSON,
unexpected status retain their validation paths. GET/HEAD 304 keeps its existing
no-body passthrough rule.
Response normalization stays before the decision. Authentication, body/permit
ownership, absolute deadline, cancellation and dispatch order are unchanged.
The active comparison retains native Axum, starting main, entry schema
candidate and final candidate separately; typed `/schema` is a separate
workload from the no-op `/auth`, `/cache` and `/sql` cases.

This increment changes only `crates/apikit/src/app.rs` after the entry head:

- Route metric labels are formatted only when metrics are configured.
- The additional jobs/outbox admission cancellation token is created at the
  first consumer under the existing mutex. First access after close or
  supervisor transfer returns an already-cancelled token. Existing consumers
  still receive cancellation; the supervisor's own token and shutdown order
  remain intact.
- A private `InstalledCors` function pointer is installed by the explicit CORS
  setter. Validation and layer preparation still happen before resource I/O,
  and CORS retains its original outer router-layer position. Native unused
  CORS service instantiations no longer remain reachable from the default
  build path.

There is no public API, dependency, feature, benchmark fixture, threshold,
workflow, E1/E2 or persisted-data change. No safety test was weakened.
Actual local rustfmt succeeds. The focused jobs/outbox/schema feature suite
passes **83 tests, zero failed/ignored/filtered**, including schema and body
ownership, CORS, application shutdown, jobs, Outbox and observability paths.
`cargo check --lib` and Clippy with `-D warnings` pass for that feature set.
The three new token tests cover first access after close, a genuinely pending
waiter waking across handles, and first access after supervisor transfer.

At measured product commit `df6272d8...`, all **87 CI jobs pass**: Rust 69,
performance 10, security/compatibility 4, reference application 3, and contract
SDK 1. This includes the actual 1.95 MSRV and supported-platform checks.
The retained `preflight/product-ci-completed.json` identifies every run/job;
[Rust](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49161212049) and
[performance](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49161212074)
are the product-commit results, not an inference from a previous green head.
Numerical performance targets remain independent of workflow success.

The local 83-test selection does not include every schema integration target.
The product Linux CI's actual all-features execution separately passes
`runtime_schema` (10 tests), `schema_traffic` (8) and
`authentication_runtime` (17), with zero ignored tests in these three targets.
This includes optional JSON/HEAD behavior, authorization before body reads,
reuse of the existing deadline, fresh authentication on cache/HEAD/304 and
credential expiry during schema reads. [Exact test/log receipts](schema-ci-coverage-v2.json)
preserve the executed test names and raw log hash. Other service tests marked
ignored elsewhere in the workspace remain explicitly ignored; 87 successful
jobs does not turn them into executed passes.

## Source-attributed startup and linkage effects

[The mechanism audit](startup-mechanisms-v2.md) and
[machine-readable receipts](startup-mechanisms-v2.json) retain exact DHAT
points, full stack hashes, ELF sections and symbol-line hashes. In the matched
all-feature diagnostic fixture, metrics-off label work changes from 16 blocks /
200 bytes to no allocation at those sites; the unused extra admission token
changes from one 112-byte block to no allocation at that site. The independent
112-byte supervisor token and 296-byte task state are retained. These are
startup events in a particular fixture, not per-request allocation savings.

Default `.text` decreases from 1,899,100 to 1,862,684 bytes; stripped file size
decreases from 2,742,648 to 2,695,792 bytes. The matched all-feature `.text`
decreases from 11,105,340 to 11,065,916 bytes; stripped size decreases from
16,251,928 to 16,191,128 bytes. These are whole-patch static differences,
not byte-exact attribution to CORS alone and not an RSS adjustment. Some CORS
policy/layer/drop glue remains linked. The existing all-feature fixture also
links dormant active adapter setup, so its entire size is not classified as
framework-only unused work.

## Historical evidence boundary

[The historical audit](historical-outbox-v2.md) recovers and byte-verifies the
original integration Outbox report, all twelve raw process results, build
metadata and the archive manifests. Its original +6.191464206% observation
and 95% interval [+0.921534806%, +13.742290265%] are exactly reproduced without
changing any historical result. The native receiver phase also slowed, while
the relevant Outbox/SQL/context sources were unchanged. This does not identify
the old machine's causal mechanism.

PR #39's final local raw archive remains unavailable. Its exploratory archive
contains 16 binaries and no final raw trials. The recovered earlier PR #37
Outbox cohort is a different observation and is not substituted for +6.19%.
V2 is a new campaign, not reconstruction of missing PR #39 trial arrays.

The new database comparisons use twelve balanced pairs of 1,000 measured
operations plus ten warmups in separate owned clusters: same-binary A/A,
historical source pair and starting main/final candidate. PostgreSQL 17.12 is
distinct from the old 16.4 host. Database durability, quota/locking, fencing,
receipt verification, deadlines and schema cleanup remain unchanged. No A/A
subtraction or historical/current pooling is permitted. The current product
changes do not change the Outbox SQL scenario; any measured change in this
lane is not automatically a causal benefit of schema or startup changes.

## Acceptance boundaries established by the completed ordinary cohorts

All five local public scenarios miss both the 20% primary and 10% advanced
**unadjusted peak-RSS** targets. Candidate/native effects are +30.374% to
+35.926%, and every lower confidence bound exceeds 20%. Public throughput,
P50 and P99 remain inconclusive at both levels. Public CPU is also mostly
inconclusive; only `/resources` with 0 resources meets the primary CPU ceiling,
which is not a directional speedup claim because that interval includes zero.

In the separate active cohort, API-key auth CPU/request is +0.937% versus native Axum,
95% interval [-8.405%, +12.283%]: primary met, advanced inconclusive. All four
active CPU primary ceilings are met; SQL and typed-schema CPU advanced ceilings
are also met in that cohort. These observations do not establish a universal
CPU gain from schema passthrough. The full prior-source comparisons preserve
the entry schema candidate separately from the final app.rs patch.

Compiled-unused all-feature loaded RSS falls 12.814% versus entry, with interval
[-15.621%, -11.473%], but final all/default RSS still rises 91.301%, with
interval [+88.963%, +95.309%]. Its CPU/request change versus entry includes
zero. The idle experiment retains an adverse app-startup interval; that timer
includes runtime creation, route/resource setup, Api::build and listener bind,
not Api::build CPU alone. Startup causality and general unused-feature cost
are not closed. The observed closed-loop throughput gain does not prove
maximum server capacity; the client is heavily utilized.

Public repeated allocations meet all five direct-Axum count targets at both
levels, while allocated bytes remain about 27–31% above native. Public JSON
medians are 46 → 39 allocations/request and 12,073 → 15,731 allocated
bytes/request for native → candidate. Starting APIKit and candidate both have
39 allocations and 15,731 bytes/request. The remaining default JSON coordinator
box is exactly one 4,328-byte marginal allocation in each of the six trials
for both source revisions; [stack receipts](public-coordinator-allocation-v2.json)
identify it without treating it as a native RSS component.

All four active allocation-count comparisons also meet both direct-Axum
ceilings. The API-key auth medians are 47 allocations / 18,293 bytes per request
at starting main and 45 / 17,125 at both entry and final source. The paired
main/final effects are -4.255% count [-4.255%, -4.239%] and -6.383% allocated
bytes [-6.385%, -6.316%]. Cache and SQL no-op paths also reduce counts and
allocated bytes versus main; typed schema's main/final intervals include zero.
[The independent stack audit](active-schema-mechanisms-v2.md) verifies every
one of the 192 raw DHAT profiles and every marginal stack slope. Across all six
trials, auth/cache/SQL each avoid the 728-byte request and 440-byte response
schema allocations in entry and final source; typed schema retains both.
The managed coordinator remains exactly one 4,424-byte allocation per request
in all four active scenarios and all three APIKit revisions. Those counts
identify the mechanism; background allocator variability in total slopes is
not reclassified as coordinator growth.

Entry/final intervals for all four active allocation scenarios include zero,
so the app.rs increment is not credited with a new per-request allocation gain.
Final/native allocated bytes remain about 14.5–29.9% higher in these active
workloads. The raw samples retain requested live heap at process peak and exit;
they do not establish native allocator arena shrinkage or long-duration leaks.

The three new PostgreSQL total-time intervals all include zero: same-binary
A/A +8.351% [-9.708%, +22.896%], historical pair +1.670% [-9.526%, +7.892%],
and main/final -2.642% [-14.891%, +8.933%]. All 72 invocations satisfy complete
business/receipt/delivery counts, schema cleanup and normal cluster shutdown.
These results leave the old +6.19% causal question open. The broad A/A interval
shows that this environment does not resolve an effect of that size precisely;
it neither cancels nor disproves the old observation.

Q1 remains open. Global disabled-runtime absence, dedicated-host latency and
capacity, native allocator arena/fragmentation attribution and historical
Outbox causality are not completed by these bounded shared-host experiments.
No production, E1/E2 or publication acceptance follows from them.

## Completed local cohort results

Every interval below is the retained 95% paired-trial interval. Negative CPU, RSS, allocation or wall-time changes mean lower observed cost. A met overhead ceiling does not establish improvement when the interval includes zero.

| Cohort | Complete | Rows | Failure |
|---|---|---|---|
| http-public | True | 90 | none |
| http-active | True | 96 | none |
| http-unused-json | True | 24 | none |
| feature-idle | True | 24 | none |
| memory-mappings | True | 18 | none |
| outbox-aa-previous38 | True | 24 | none |
| outbox-historical-repeat | True | 24 | none |
| outbox-main-final | True | 24 | none |
| allocations-public | True | 90 | none |
| allocations-active | True | 96 | none |

### Public ordinary HTTP

90 complete runs, 13,158,029 measured successful responses, 0 failures. Descriptive medians are:

| Scenario | Variant | CPU us/request | Peak RSS MiB | Requests/s | P50 ms | P99 ms |
|---|---|---|---|---|---|---|
| `/plaintext` | raw | 27.713 | 3.084 | 31930.7 | 0.3454 | 4.2794 |
| `/plaintext` | base | 30.576 | 4.037 | 24940.1 | 0.3891 | 4.6545 |
| `/plaintext` | head | 27.219 | 3.996 | 22193.1 | 0.4165 | 5.2909 |
| `/json` | raw | 27.539 | 3.064 | 32019.0 | 0.3071 | 4.3148 |
| `/json` | base | 26.632 | 4.117 | 36101.5 | 0.3029 | 2.5740 |
| `/json` | head | 26.443 | 4.012 | 35566.5 | 0.3299 | 3.0379 |
| `/echo` | raw | 40.553 | 3.074 | 20100.5 | 0.4329 | 7.1040 |
| `/echo` | base | 36.349 | 4.107 | 30238.7 | 0.3478 | 3.9118 |
| `/echo` | head | 35.836 | 4.082 | 19427.0 | 0.4148 | 6.2810 |
| `/resources`, 0 resources | raw | 26.997 | 3.090 | 33213.7 | 0.3201 | 3.4923 |
| `/resources`, 0 resources | base | 26.081 | 4.102 | 29208.3 | 0.3201 | 4.5579 |
| `/resources`, 0 resources | head | 26.646 | 4.064 | 32802.1 | 0.3342 | 2.9220 |
| `/resources`, 32 resources | raw | 26.232 | 3.014 | 33993.6 | 0.3498 | 2.5412 |
| `/resources`, 32 resources | base | 30.080 | 4.102 | 26399.4 | 0.4253 | 5.0005 |
| `/resources`, 32 resources | head | 28.096 | 4.084 | 28583.0 | 0.3589 | 4.0288 |

Candidate relative to native Axum; target columns are primary / advanced:

| Scenario | CPU/request effect | CPU target | Total peak RSS effect | RSS target |
|---|---|---|---|---|
| `/plaintext` | -1.825% [-22.498, +28.629] | inconclusive / inconclusive | +30.374% [+26.165, +31.992] | missed / missed |
| `/json` | -0.736% [-29.972, +47.827] | inconclusive / inconclusive | +30.463% [+28.789, +36.938] | missed / missed |
| `/echo` | -19.862% [-39.280, +17.362] | inconclusive / inconclusive | +31.931% [+28.829, +37.573] | missed / missed |
| `/resources`, 0 resources | -5.234% [-22.746, +10.764] | met / inconclusive | +30.416% [+28.882, +36.896] | missed / missed |
| `/resources`, 32 resources | -0.014% [-10.292, +20.055] | inconclusive / inconclusive | +35.926% [+28.869, +39.542] | missed / missed |

| Scenario | Throughput change | P50 change | P99 change |
|---|---|---|---|
| `/plaintext` | -3.012% [-45.444, +29.601] | +13.212% [-3.532, +36.054] | +11.421% [-42.165, +148.265] |
| `/json` | -0.950% [-51.849, +84.613] | +8.921% [-35.045, +54.160] | -14.387% [-54.398, +99.478] |
| `/echo` | +35.835% [-32.383, +152.362] | +0.700% [-35.564, +13.807] | -10.906% [-75.632, +54.028] |
| `/resources`, 0 resources | -2.319% [-27.462, +97.116] | +2.953% [-17.999, +27.116] | +5.640% [-64.896, +72.744] |
| `/resources`, 32 resources | +0.671% [-46.458, +15.503] | -0.587% [-15.584, +38.826] | +37.110% [-4.956, +199.771] |

Previous-source comparisons retain their own denominators:

| Scenario | Reference → candidate | CPU/request effect | Total peak RSS effect |
|---|---|---|---|
| `/plaintext` | base → head | -6.557% [-20.572, -1.832] | -1.597% [-3.782, +1.426] |
| `/json` | base → head | +4.660% [-11.992, +24.352] | -1.814% [-3.627, -0.380] |
| `/echo` | base → head | -9.209% [-17.631, +19.373] | -0.897% [-3.396, +2.507] |
| `/resources`, 0 resources | base → head | +5.288% [-18.102, +10.737] | -0.870% [-3.452, +0.483] |
| `/resources`, 32 resources | base → head | -6.723% [-27.486, +4.424] | +0.518% [-3.986, +3.048] |

### Active ordinary HTTP

96 complete runs, 13,728,419 measured successful responses, 0 failures. Descriptive medians are:

| Scenario | Variant | CPU us/request | Peak RSS MiB | Requests/s | P50 ms | P99 ms |
|---|---|---|---|---|---|---|
| `/auth` | raw | 26.741 | 9.934 | 38092.6 | 0.3029 | 2.0191 |
| `/auth` | base | 26.838 | 11.811 | 39183.2 | 0.3014 | 1.9842 |
| `/auth` | entry | 28.573 | 11.912 | 33219.9 | 0.3348 | 2.5193 |
| `/auth` | head | 27.034 | 11.035 | 38742.5 | 0.3162 | 1.9251 |
| `/cache` | raw | 28.564 | 10.102 | 38415.3 | 0.2913 | 2.4280 |
| `/cache` | base | 26.202 | 11.848 | 33737.0 | 0.3410 | 1.8605 |
| `/cache` | entry | 25.577 | 11.834 | 34115.3 | 0.3439 | 2.7016 |
| `/cache` | head | 26.047 | 11.066 | 38696.5 | 0.3006 | 2.6364 |
| `/sql` | raw | 199.186 | 10.838 | 3786.9 | 3.1268 | 20.8994 |
| `/sql` | base | 176.427 | 12.330 | 5464.3 | 2.7169 | 13.6412 |
| `/sql` | entry | 122.107 | 12.453 | 6593.8 | 1.1342 | 12.7290 |
| `/sql` | head | 142.056 | 12.055 | 5584.3 | 2.0738 | 14.2167 |
| `/schema` | raw | 38.950 | 10.033 | 33492.8 | 0.3435 | 1.9403 |
| `/schema` | base | 34.286 | 11.945 | 42788.8 | 0.2905 | 1.5482 |
| `/schema` | entry | 35.425 | 12.078 | 38703.1 | 0.2964 | 2.7326 |
| `/schema` | head | 36.685 | 11.111 | 36374.3 | 0.3189 | 2.3561 |

Candidate relative to native Axum; target columns are primary / advanced:

| Scenario | CPU/request effect | CPU target | Total peak RSS effect | RSS target |
|---|---|---|---|---|
| `/auth` | +0.937% [-8.405, +12.283] | met / inconclusive | +11.455% [+10.433, +12.692] | met / missed |
| `/cache` | -8.263% [-19.822, +6.949] | met / inconclusive | +10.680% [+9.111, +12.462] | met / inconclusive |
| `/sql` | -24.729% [-34.829, -4.441] | met / met | +11.518% [+9.883, +12.467] | met / inconclusive |
| `/schema` | -3.888% [-12.394, -0.193] | met / met | +10.833% [+8.939, +11.971] | met / inconclusive |

| Scenario | Throughput change | P50 change | P99 change |
|---|---|---|---|
| `/auth` | +6.434% [-19.498, +20.478] | -5.567% [-12.308, +21.866] | -16.840% [-36.087, +33.087] |
| `/cache` | +8.290% [-27.613, +60.830] | -2.758% [-21.587, +36.074] | -12.159% [-44.838, +111.531] |
| `/sql` | +34.706% [+6.483, +76.788] | -17.678% [-62.845, +13.160] | -19.225% [-38.058, -0.908] |
| `/schema` | +5.167% [-8.004, +10.720] | +0.242% [-13.886, +14.158] | +5.697% [-35.443, +33.526] |

Previous-source comparisons retain their own denominators:

| Scenario | Reference → candidate | CPU/request effect | Total peak RSS effect |
|---|---|---|---|
| `/auth` | base → entry | +10.016% [-3.766, +16.833] | +0.314% [-1.233, +2.624] |
| `/auth` | base → head | +1.531% [-9.079, +8.711] | -6.164% [-7.471, -4.707] |
| `/auth` | entry → head | -3.237% [-15.125, -0.927] | -6.755% [-8.129, -4.997] |
| `/cache` | base → entry | -6.459% [-13.233, +9.593] | +0.801% [-2.787, +2.530] |
| `/cache` | base → head | -0.371% [-5.652, +15.692] | -5.805% [-7.904, -4.369] |
| `/cache` | entry → head | +14.642% [-12.944, +23.586] | -5.407% [-8.497, -4.599] |
| `/sql` | base → entry | -22.467% [-46.366, -1.909] | +1.160% [-0.717, +2.707] |
| `/sql` | base → head | -18.213% [-28.875, -0.540] | -2.513% [-3.541, -1.037] |
| `/sql` | entry → head | +21.165% [-15.875, +41.999] | -3.765% [-4.301, -2.027] |
| `/schema` | base → entry | +6.489% [-6.660, +21.138] | +1.153% [-1.275, +2.460] |
| `/schema` | base → head | +2.571% [-0.003, +19.383] | -6.840% [-7.514, -2.627] |
| `/schema` | entry → head | +3.627% [-16.405, +17.482] | -7.093% [-8.914, -3.082] |

### Compiled-unused loaded HTTP

The first two rows compare revisions at fixed features; the last two compare feature configurations at fixed product source. Mixed revision/feature pairs remain in JSON but do not isolate either cause.

| Reference → candidate | CPU/request effect | Total peak RSS effect | Throughput change | P99 change |
|---|---|---|---|---|
| entry-default → final-default | -0.196% [-3.064, +7.634] | -2.027% [-3.921, -0.532] | +8.776% [-15.198, +23.295] | -8.969% [-46.301, +38.487] |
| entry-all → final-all | -4.401% [-17.733, +6.056] | -12.814% [-15.621, -11.473] | +20.959% [+0.344, +24.943] | -0.567% [-53.582, +21.158] |
| entry-default → entry-all | +7.781% [-5.314, +15.634] | +114.659% [+111.465, +123.741] | -5.139% [-16.975, +17.272] | -12.514% [-28.806, +73.805] |
| final-default → final-all | -1.354% [-10.010, +6.629] | +91.301% [+88.963, +95.309] | +6.185% [-5.960, +22.362] | -0.248% [-31.921, +26.801] |

Retained post-work map snapshots provide this separate descriptive attribution (KiB):

| Variant | Total | Executable files | Other files | Anonymous | Named heap | Stack |
|---|---|---|---|---|---|---|
| entry-default | 4156.0 | 2420.0 | 798.0 | 708.0 | 184.0 | 48.0 |
| final-default | 4086.0 | 2384.0 | 766.0 | 680.0 | 184.0 | 56.0 |
| entry-all | 8916.0 | 5668.0 | 2200.0 | 812.0 | 216.0 | 68.0 |
| final-all | 7790.0 | 4600.0 | 2174.0 | 716.0 | 220.0 | 68.0 |

The `other_special` class is omitted from this display; its median is 8 KiB for each variant. Even after including it, each cell is a separate median, so component medians need not sum to the displayed total median; every individual raw snapshot reconciles exactly. These snapshots locate residency differences but do not identify the allocator arena layout or assign the whole observed difference to one CORS function. The named heap includes only its labelled map.

### Startup and idle observations

The first table reports descriptive medians across six trials for each variant.

| Variant | Process→listen ms | App setup ms | Startup RSS MiB | Idle peak RSS MiB | Idle CPU ticks | Startup CPU ticks | Kernel threads | FDs |
|---|---|---|---|---|---|---|---|---|
| entry-default | 5.878 | 1.167 | 3.365 | 3.367 | 0.0 | 0.0 | 3.0 | 10.0 |
| final-default | 5.341 | 1.419 | 3.285 | 3.285 | 0.0 | 0.0 | 3.0 | 10.0 |
| entry-all | 5.480 | 1.325 | 6.711 | 6.715 | 0.0 | 0.0 | 3.0 | 10.0 |
| final-all | 8.507 | 2.358 | 6.490 | 6.490 | 0.0 | 0.0 | 3.0 | 10.0 |

| Reference → candidate | Process→listen effect | App setup effect | Idle peak RSS effect |
|---|---|---|---|
| entry-default → final-default | -8.876% [-54.640, +53.238] | +8.611% [-69.344, +157.842] | -1.910% [-2.665, -0.295] |
| entry-all → final-all | +28.788% [-6.201, +87.911] | +46.987% [+2.618, +133.051] | -2.867% [-4.633, +2.474] |
| entry-default → entry-all | -14.967% [-52.467, +62.668] | +45.564% [-67.315, +109.067] | +100.351% [+89.277, +101.678] |
| final-default → final-all | +33.793% [-9.922, +103.199] | +60.374% [-8.267, +136.577] | +97.265% [+93.867, +99.403] |

The all-feature app-setup change versus entry in this cohort is **+46.987% [+2.618, +133.051]**. Its interval is adverse and is retained as a regression. The absolute duration is short and the process-to-listen interval is separate. Reduced startup allocation events do not establish reduced startup wall time.

The application timer starts after argument parsing and includes Tokio runtime creation, route/resource setup, Api::build and loopback bind. It is not a timer around Api::build alone.

Nonzero idle CPU observations are retained explicitly:

| Variant | Trial | Idle ticks | CPU ms |
|---|---|---|---|
| final-default | 1 | 5 | 50.0 |

Nonzero startup CPU observations are also retained: `entry-default`, trial 2, and `final-default`, trial 5, each recorded 1 tick (10 ms).

CPU resolution is 100 ticks/second. Zero observed ticks does not establish zero work; kernel threads do not count Tokio tasks. Global disabled-runtime acceptance remains **unverified**. Fixed-feature/fixed-source effect intervals are retained in results-v2.json.

### Fixed-work memory attribution

| Variant | Total KiB | Main exe KiB | Executable files KiB | Other files KiB | Named heap KiB | Anonymous KiB | Stack KiB |
|---|---|---|---|---|---|---|---|
| raw | 2572.0 | 1410.0 | 1608.0 | 718.0 | 72.0 | 144.0 | 24.0 |
| base | 3508.0 | 2302.0 | 2420.0 | 798.0 | 80.0 | 152.0 | 52.0 |
| head | 3452.0 | 2240.0 | 2384.0 | 772.0 | 80.0 | 152.0 | 56.0 |

These are medians of six fresh-process snapshots after 100 warmup and 500 fully consumed JSON responses. The omitted `other_special` class is 8 KiB for each variant; each single snapshot includes it and reconciles. The main-executable column is a subset of the file classes and must not be added again. All map totals reconcile in the retained smaps records. Anonymous mappings can contain allocator arenas, stacks and other native runtime state; the named heap is not the whole allocator. This is not a disjoint Rust-object census or the ordinary sampled peak. **No component is subtracted from total RSS acceptance.**

### PostgreSQL controlled pairs

| Cohort | Base us/completed operation | Head us/completed operation | Paired wall-time effect |
|---|---|---|---|
| outbox-aa-previous38 | 8688.525 | 9390.781 | +8.351% [-9.708, +22.896] |
| outbox-historical-repeat | 8072.843 | 8211.037 | +1.670% [-9.526, +7.892] |
| outbox-main-final | 8803.888 | 8451.952 | -2.642% [-14.891, +8.933] |

The operation includes producer commit, claim checks, receiver receipt commit, fenced delivery settlement and status readback. Each successful invocation must retain exactly 1,010 business rows, receipts and delivered Outbox rows including warmup, with zero failed/nonterminal rows, independent schema cleanup and normal database shutdown. AB/BA/BA/AB ordering repeats three times. Per-phase wall effects remain in JSON; PostgreSQL server CPU is not sampled. A/A is neither subtracted nor used to relabel a candidate interval.

### Public repeated allocations

Each trial uses independent N=500 and 2N=1,000 DHAT processes after 100 warmups; the table gives descriptive medians of marginal per-request slopes.

| Scenario | Variant | Allocations/request | Allocated bytes/request |
|---|---|---|---|
| `/plaintext` | raw | 42.0000 | 11885.000 |
| `/plaintext` | base | 35.0000 | 15543.000 |
| `/plaintext` | head | 35.0000 | 15543.000 |
| `/json` | raw | 46.0000 | 12073.000 |
| `/json` | base | 39.0000 | 15731.000 |
| `/json` | head | 39.0000 | 15731.000 |
| `/echo` | raw | 57.0000 | 13385.000 |
| `/echo` | base | 50.0160 | 17108.856 |
| `/echo` | head | 50.0170 | 17117.056 |
| `/resources`, 0 resources | raw | 46.0000 | 13096.000 |
| `/resources`, 0 resources | base | 39.0000 | 16754.000 |
| `/resources`, 0 resources | head | 39.0000 | 16754.000 |
| `/resources`, 32 resources | raw | 46.0000 | 13096.000 |
| `/resources`, 32 resources | base | 39.0000 | 16754.000 |
| `/resources`, 32 resources | head | 39.0000 | 16754.000 |

| Scenario | Reference → candidate | Allocation count effect | Allocated bytes effect | Count target primary / advanced |
|---|---|---|---|---|
| `/plaintext` | raw → head | -16.667% [-16.667, -16.667] | +30.778% [+30.778, +30.778] | met / met |
| `/plaintext` | base → head | +0.000% [-0.006, +0.000] | +0.000% [-0.003, +0.000] | not_applicable / not_applicable |
| `/json` | raw → head | -15.217% [-15.217, -15.217] | +30.299% [+30.299, +30.299] | met / met |
| `/json` | base → head | +0.000% [-0.005, +0.000] | +0.000% [-0.003, +0.000] | not_applicable / not_applicable |
| `/echo` | raw → head | -12.263% [-12.318, -12.228] | +27.419% [+26.528, +28.276] | met / met |
| `/echo` | base → head | -0.046% [-0.144, +0.082] | -0.526% [-1.702, +0.964] | not_applicable / not_applicable |
| `/resources`, 0 resources | raw → head | -15.217% [-15.222, -15.217] | +27.932% [+27.929, +27.932] | met / met |
| `/resources`, 0 resources | base → head | +0.000% [-0.005, +0.000] | +0.000% [-0.002, +0.000] | not_applicable / not_applicable |
| `/resources`, 32 resources | raw → head | -15.217% [-15.222, -15.213] | +27.932% [+27.929, +27.935] | met / met |
| `/resources`, 32 resources | base → head | +0.000% [-0.005, +0.010] | +0.000% [-0.002, +0.005] | not_applicable / not_applicable |

Whole-process peak/exit-live allocation quantities remain per process in the raw samples; they are not differenced into per-request peaks. Instrumented timing is not ordinary CPU evidence.

Whole-process DHAT peak and exit-live medians from processes that completed 1,000 measured requests after 100 warmups are:

| Scenario | Variant | Peak requested live bytes | Peak blocks | Exit-live bytes | Exit-live blocks |
|---|---|---|---|---|---|
| `/json` | raw | 108047.0 | 267.0 | 25900.0 | 75.0 |
| `/json` | base | 117720.0 | 287.0 | 25900.0 | 75.0 |
| `/json` | head | 117720.0 | 287.0 | 25900.0 | 75.0 |

DHAT describes requested allocator blocks under instrumentation. Native arena reserve, allocator metadata and fragmentation are not isolated by this table. These finite workloads do not establish long-duration leak or production acceptance.

### Active repeated allocations

Each trial uses independent N=500 and 2N=1,000 DHAT processes after 100 warmups; the table gives descriptive medians of marginal per-request slopes.

| Scenario | Variant | Allocations/request | Allocated bytes/request |
|---|---|---|---|
| `/auth` | raw | 53.0030 | 13271.686 |
| `/auth` | base | 47.0000 | 18293.000 |
| `/auth` | entry | 45.0000 | 17125.000 |
| `/auth` | head | 45.0000 | 17125.000 |
| `/cache` | raw | 46.0810 | 14056.387 |
| `/cache` | base | 39.0800 | 18938.760 |
| `/cache` | entry | 37.0810 | 17770.936 |
| `/cache` | head | 37.0810 | 17770.784 |
| `/sql` | raw | 61.3120 | 22588.519 |
| `/sql` | base | 54.5620 | 30476.048 |
| `/sql` | entry | 52.8020 | 29333.856 |
| `/sql` | head | 52.7310 | 29331.584 |
| `/schema` | raw | 95.0260 | 18226.727 |
| `/schema` | base | 70.0280 | 20818.208 |
| `/schema` | entry | 70.0380 | 20889.144 |
| `/schema` | head | 70.0400 | 20865.672 |

| Scenario | Reference → candidate | Allocation count effect | Allocated bytes effect | Count target primary / advanced |
|---|---|---|---|---|
| `/auth` | base → entry | -4.255% [-4.272, -4.237] | -6.385% [-6.457, -6.317] | not_applicable / not_applicable |
| `/auth` | raw → head | -15.094% [-15.106, -15.081] | +29.046% [+29.025, +29.133] | met / met |
| `/auth` | base → head | -4.255% [-4.255, -4.239] | -6.383% [-6.385, -6.316] | not_applicable / not_applicable |
| `/auth` | entry → head | +0.000% [-0.011, +0.027] | +0.002% [-0.037, +0.115] | not_applicable / not_applicable |
| `/cache` | base → entry | -5.118% [-5.120, -5.107] | -6.167% [-6.179, -6.164] | not_applicable / not_applicable |
| `/cache` | raw → head | -19.531% [-19.533, -19.530] | +26.423% [+26.421, +26.460] | met / met |
| `/cache` | base → head | -5.118% [-5.120, -5.110] | -6.169% [-6.188, -6.133] | not_applicable / not_applicable |
| `/cache` | entry → head | -0.003% [-0.008, +0.008] | +0.000% [-0.014, +0.036] | not_applicable / not_applicable |
| `/sql` | base → entry | -3.056% [-4.173, -2.131] | -3.745% [-3.912, -3.574] | not_applicable / not_applicable |
| `/sql` | raw → head | -13.869% [-14.665, -12.854] | +29.870% [+29.641, +30.161] | met / met |
| `/sql` | base → head | -3.234% [-4.267, -2.048] | -3.741% [-3.900, -3.580] | not_applicable / not_applicable |
| `/sql` | entry → head | +0.035% [-0.599, +0.371] | -0.009% [-0.077, +0.097] | not_applicable / not_applicable |
| `/schema` | base → entry | +0.020% [-0.000, +0.080] | +0.327% [-0.010, +1.288] | not_applicable / not_applicable |
| `/schema` | raw → head | -26.296% [-26.365, -26.213] | +14.480% [+12.998, +16.248] | met / met |
| `/schema` | base → head | +0.044% [-0.066, +0.144] | +0.539% [-0.958, +1.968] | not_applicable / not_applicable |
| `/schema` | entry → head | +0.033% [-0.120, +0.110] | +0.296% [-1.785, +1.443] | not_applicable / not_applicable |

Whole-process peak/exit-live allocation quantities remain per process in the raw samples; they are not differenced into per-request peaks. Instrumented timing is not ordinary CPU evidence.

Whole-process DHAT peak and exit-live medians from processes that completed 1,000 measured requests after 100 warmups are:

| Scenario | Variant | Peak requested live bytes | Peak blocks | Exit-live bytes | Exit-live blocks |
|---|---|---|---|---|---|
| `/auth` | raw | 400066.5 | 2120.0 | 206680.0 | 1620.0 |
| `/auth` | base | 437867.0 | 2407.0 | 213128.0 | 1623.0 |
| `/auth` | entry | 437763.0 | 2408.0 | 209904.0 | 1621.5 |
| `/auth` | head | 437763.0 | 2408.0 | 213128.0 | 1623.0 |
| `/cache` | raw | 405842.5 | 2131.0 | 215432.0 | 1624.0 |
| `/cache` | base | 442154.0 | 2420.0 | 213128.0 | 1623.0 |
| `/cache` | entry | 442154.0 | 2420.0 | 211056.0 | 1622.0 |
| `/cache` | head | 442154.0 | 2420.0 | 212092.0 | 1622.5 |
| `/sql` | raw | 415116.0 | 2155.5 | 206680.0 | 1620.0 |
| `/sql` | base | 454852.0 | 2444.0 | 209904.0 | 1621.5 |
| `/sql` | entry | 456428.0 | 2445.0 | 209904.0 | 1621.5 |
| `/sql` | head | 454852.0 | 2444.0 | 213128.0 | 1623.0 |
| `/schema` | raw | 402576.5 | 2131.0 | 206680.0 | 1620.0 |
| `/schema` | base | 438553.0 | 2413.0 | 206680.0 | 1620.0 |
| `/schema` | entry | 438553.0 | 2413.0 | 206680.0 | 1620.0 |
| `/schema` | head | 438553.0 | 2413.0 | 213128.0 | 1623.0 |

DHAT describes requested allocator blocks under instrumentation. Native arena reserve, allocator metadata and fragmentation are not isolated by this table. These finite workloads do not establish long-duration leak or production acceptance.

The machine-readable [results-v2.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/performance/q1-after-42/results-v2.json) retains all selected effects, unchanged primary/advanced verdicts, trial values and SHA-256 identities of the underlying raw reports.


## Hosted evidence interpretation and provenance

Three preselected existing artifacts from product workflow
[49161212074](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49161212074)
were downloaded byte-for-byte and every ZIP member was read and hashed. They
contain four separate complete cohorts: 135 public ordinary runs, 108 active
runs, 16 explicit-metrics runs and 16 all-unused runs. Each cohort has zero
failed measured responses and retains its own host/compiler/settings. Public
and active use nine paired trials; metrics and all-unused use eight. These are
standing CI experiments, not reruns requested after seeing the local outcomes.
[The CI summary](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/performance/q1-after-42/ci-results-v2.json) retains all selected results, per-trial
values, source/binary identities and unchanged target decisions.

The artifact filename suffix `32b37d67...` is the workflow merge identity.
Actual embedded source inventories identify product `df6272d8...` and the
requested starting main `b95b3f43...`. The CI source comparisons do not contain
the intermediate entry candidate, so they do not isolate the final app.rs patch
from the earlier schema change. Native and managed fixtures remain distinct;
no source or native baseline identity is inferred from a ZIP filename.

The standing CI baseline preparer removes only the unmeasured `raw` workspace
member. Its baseline manifest and lock therefore have different literal hashes
from head. The import independently verifies the actual archived manifests,
lock rows and cargo-tree output: the sole workspace line change and sole
`apikit-bench-raw` path-package removal are exact, all 388 registry package rows
are equal, and the measured managed dependency inventories match within each
feature cohort. No product or managed-fixture source changes occur in this
reconciliation. The summary retains both differing hashes and a separate
receipt. Strict raw/head equality remains required. The original evaluator's
raw/baseline incomparability is preserved; this explanation does not promote
an existing unverified verdict or change any threshold.

Hosted public JSON total RSS misses the primary and advanced targets:
+24.088% [21.422%, 25.982%]. The other four public primary RSS results are
inconclusive; all five advanced RSS targets are missed. This does not override
the five local primary misses. Every hosted public CPU primary ceiling is met,
but echo still has an observed CPU increase of +6.061% [0.232%, 14.901%] and a
throughput decrease of -6.401% [-13.737%, -2.107%] versus native. Echo P50's
advanced ceiling is missed. A met overhead ceiling is not a speedup claim.

Hosted API-key auth CPU/request is +3.064% [-2.918%, 8.089%] versus native:
primary met, advanced inconclusive, consistent with the local acceptance
boundary. All four hosted active CPU primary ceilings are met. Cache/SQL also
meet the advanced CPU ceiling; auth/typed-schema remain inconclusive there.
Hosted SQL CPU is +2.536% [1.506%, 3.879%], whereas the separate local SQL cohort
observes a decrease. The host-dependent observations stay separate and do not
support a universal SQL CPU improvement. Hosted active RSS meets both ceilings
in this cohort; local active advanced RSS results remain missed/inconclusive.

Hosted all-unused/default total RSS is +68.485% [66.619%, 70.630%]. Its CPU
change is +0.513% [-2.848%, 2.412%]; the separate explicit-metrics CPU change is
-0.052% [-4.809%, 1.077%]. Neither interval establishes a CPU benefit. These
configuration pairs are not direct-Axum acceptance comparisons. No local/CI
values are pooled or selected to erase an adverse or inconclusive outcome.

## Retained CI cohort results

Each cohort below retains its own host, compiler, workload, source roles and denominators. No local or cross-host values are pooled. Effects, confidence intervals and target decisions are copied from the audited summary; no statistics, resampling or acceptance thresholds are recomputed.

| Workflow run | Product commit | All selected cohorts verified |
|---|---|---|
| 49161212074 | df6272d8c067d55b8f639041c73cde991a88ea95 | true |

| Cohort | Complete | Measured runs | Successful complete responses | Failed responses | Attempts | Parity records |
|---|---|---|---|---|---|---|
| public-ordinary | true | 135 | 38592075 | 0 | 138 | 18 |
| active-ordinary | true | 108 | 11979842 | 0 | 111 | 27 |
| public-metrics | true | 16 | 4627766 | 0 | 18 | 4 |
| all-unused-ordinary | true | 16 | 4171298 | 0 | 18 | 4 |

### Imported artifact identity

| Lane | Archive filename | Bytes | SHA-256 | Members verified | CRC reads complete |
|---|---|---|---|---|---|
| public | performance-paired-32b37d67ef5fd36fbd91f108d2e754ec81714b75.zip | 194589307 | 50db7dd8a9b02f1773a34ba91d5f84e01c3629b623d4a273d29523e75be7c632 | 1412 | true |
| active | performance-active-32b37d67ef5fd36fbd91f108d2e754ec81714b75.zip | 158684030 | 042a10bd04c79921120c7d0d12afe1380f54ee828a963d1a5bf5e148321b4fa3 | 1014 | true |
| all-unused | performance-feature-all-32b37d67ef5fd36fbd91f108d2e754ec81714b75.zip | 85432556 | fe8853fd744f8fa8a8beeb490239a07814f8c1dea3bcaf32203671bea3022ad2 | 168 | true |

Percentage entries are retained paired median changes with their 95% intervals, not ratios of the descriptive medians. Negative CPU, RSS or latency changes mean lower observed cost; positive throughput changes mean higher observed throughput. A stored `met` ceiling does not establish improvement when an interval includes zero. Total RSS is unadjusted.

### Public ordinary HTTP — `public-ordinary`

| Host / report identity | Retained value |
|---|---|
| platform | Linux-7.0.0-1020-azure-x86_64-with-glibc2.43 |
| machine | x86_64 |
| cpu_count | 4 |
| run_id | 49161212074 |
| run_attempt | 1 |
| python | 3.14.4 |
| CPU model(s) | AMD EPYC 9V74 80-Core Processor |
| Report member | measurements/report.json |
| Report SHA-256 | 27c155b8e6e28509f22b171f8d031282f1429416045585f7c0bd4f4cd630f6d9 |

Source roles and binary identities:

| Role | Package | Product revision | Product inventory SHA-256 | Features | Binary SHA-256 |
|---|---|---|---|---|---|
| raw | apikit-bench-raw | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | none | 561133ada57ca4722706306d844cb44eea39775598a474c3f944a06f20aeb593 |
| base | apikit-bench-managed | b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163 | eff4bc93ac002e375b8cd5b5d8589fb6de82a9ce67e89257c9654e0de06e6b7d | none | d8a01baf0ee064482fa53ec4462013ad526bd1faa7adc40978d51a5208ec3d32 |
| head | apikit-bench-managed | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | none | aa7d9975cc8ba59bc42244b9f8779717b774f4662547ba763bc6994a0120448d |

Within-cohort compiler, profile, lock and build-environment identity:

```json
{
  "rustc": "rustc 1.100.1 (20ddd0171 2026-11-25)\nbinary: rustc\ncommit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf\ncommit-date: 2026-11-25\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\nLLVM version: 23.1.5",
  "cargo": "cargo 1.100.1 (3acc79c0c 2026-11-05)",
  "profile": "release; debug=1; default opt-level=3; no target-cpu override; no LTO override",
  "common_source_sha256": "52f3f3146808f8716f91c016e60dceb3386d52e5e302b55ac511224b7a90ee74",
  "build_environment": {
    "RUSTFLAGS": null,
    "CARGO_ENCODED_RUSTFLAGS": null,
    "CARGO_BUILD_JOBS": null,
    "CARGO_PROFILE_RELEASE_OPT_LEVEL": null,
    "CARGO_PROFILE_RELEASE_DEBUG": null,
    "CARGO_PROFILE_RELEASE_LTO": null,
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": null
  }
}
```

Workload settings for this cohort only:

```json
{
  "trials": 9,
  "seconds": 5.0,
  "warmup_seconds": 2.0,
  "concurrency": 16,
  "client_workers": 2,
  "active_adapters": false,
  "ordering": "rotate variants/scenarios; reverse each complete rotation block"
}
```

| Retained audit check | Verified |
|---|---|
| ordinary_and_active_parity_signatures_verified | true |
| cached_trial_effects_match_raw_samples | true |
| unchanged_target_decisions_verified | true |

135 completed measured runs; 38,592,075 successful complete responses; 0 failed responses; 138 retained attempts; 18 parity records.

Descriptive medians already stored by the audit (unit conversion and display rounding only):

| Scenario | Variant | Trials | CPU µs/request | Total peak RSS MiB | Requests/s | P50 ms | P99 ms |
|---|---|---|---|---|---|---|---|
| `/plaintext`; resources=0 | raw | 9 | 24.119 | 4.422 | 58939.7 | 0.2570 | 0.4709 |
| `/plaintext`; resources=0 | base | 9 | 23.076 | 5.391 | 58085.0 | 0.2582 | 0.4920 |
| `/plaintext`; resources=0 | head | 9 | 23.446 | 5.352 | 58484.5 | 0.2602 | 0.4679 |
| `/json`; resources=0 | raw | 9 | 24.617 | 4.375 | 58387.7 | 0.2580 | 0.4746 |
| `/json`; resources=0 | base | 9 | 23.809 | 5.387 | 58208.1 | 0.2596 | 0.4751 |
| `/json`; resources=0 | head | 9 | 23.837 | 5.332 | 57553.1 | 0.2614 | 0.4818 |
| `/echo`; resources=0 | raw | 9 | 28.715 | 4.383 | 55436.5 | 0.2702 | 0.5259 |
| `/echo`; resources=0 | base | 9 | 29.759 | 5.359 | 52376.2 | 0.2856 | 0.5515 |
| `/echo`; resources=0 | head | 9 | 30.828 | 5.270 | 50959.8 | 0.2886 | 0.5563 |
| `/resources`; resources=0 | raw | 9 | 24.908 | 4.379 | 57918.3 | 0.2596 | 0.4870 |
| `/resources`; resources=0 | base | 9 | 24.294 | 5.391 | 57617.4 | 0.2622 | 0.4775 |
| `/resources`; resources=0 | head | 9 | 24.054 | 5.312 | 57394.6 | 0.2617 | 0.4843 |
| `/resources`; resources=32 | raw | 9 | 24.558 | 4.410 | 58553.1 | 0.2578 | 0.4753 |
| `/resources`; resources=32 | base | 9 | 24.202 | 5.391 | 57826.7 | 0.2607 | 0.4772 |
| `/resources`; resources=32 | head | 9 | 23.817 | 5.316 | 57348.9 | 0.2607 | 0.5029 |

Retained paired-effect method metadata:

| Confidence | Paired trials | Method | Resamples | Seed |
|---|---|---|---|---|
| 0.95 | 9 | percentile bootstrap of paired trial median percent changes | 10000 | 1729 |

#### Candidate relative to native Axum — `raw → head`

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/plaintext`; resources=0 | raw → head | -0.834% [-1.995, +0.324] | +1.220% [+0.428, +2.253] | -0.963% [-1.863, +3.836] | -2.078% [-4.510, -1.647] | +19.346% [+16.838, +23.758] |
| `/json`; resources=0 | raw → head | -1.668% [-2.726, +1.177] | +2.298% [-0.071, +4.976] | +3.123% [-6.853, +4.680] | -2.126% [-3.773, +5.469] | +24.088% [+21.422, +25.982] |
| `/echo`; resources=0 | raw → head | -6.401% [-13.737, -2.107] | +5.901% [+4.376, +19.165] | +3.558% [+0.956, +9.614] | +6.061% [+0.232, +14.901] | +20.017% [+18.182, +22.674] |
| `/resources`; resources=0 | raw → head | -1.096% [-1.946, +0.776] | +1.226% [+0.149, +2.659] | +0.029% [-3.333, +3.105] | -1.759% [-6.320, -0.334] | +19.982% [+17.938, +23.503] |
| `/resources`; resources=32 | raw → head | -1.046% [-3.507, -0.370] | +1.115% [-0.332, +1.530] | +5.468% [-0.065, +13.482] | -3.038% [-3.599, +0.770] | +21.953% [+18.619, +26.230] |

Stored CPU/RSS target verdicts; limits and statuses are copied without reevaluation:

| Scenario | Metric | Effect [95% CI] | Primary | Advanced | Applicable | Comparable | Retained reason |
|---|---|---|---|---|---|---|---|
| `/plaintext`; resources=0 | CPU/request | -2.078% [-4.510, -1.647] | met (stored limit 15%; inclusive=true) | met (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/plaintext`; resources=0 | Total peak RSS | +19.346% [+16.838, +23.758] | inconclusive (stored limit 20%; inclusive=true) | missed (stored limit 10%; inclusive=true) | true | true | not recorded |
| `/json`; resources=0 | CPU/request | -2.126% [-3.773, +5.469] | met (stored limit 15%; inclusive=true) | inconclusive (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/json`; resources=0 | Total peak RSS | +24.088% [+21.422, +25.982] | missed (stored limit 20%; inclusive=true) | missed (stored limit 10%; inclusive=true) | true | true | not recorded |
| `/echo`; resources=0 | CPU/request | +6.061% [+0.232, +14.901] | met (stored limit 15%; inclusive=true) | inconclusive (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/echo`; resources=0 | Total peak RSS | +20.017% [+18.182, +22.674] | inconclusive (stored limit 20%; inclusive=true) | missed (stored limit 10%; inclusive=true) | true | true | not recorded |
| `/resources`; resources=0 | CPU/request | -1.759% [-6.320, -0.334] | met (stored limit 15%; inclusive=true) | met (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/resources`; resources=0 | Total peak RSS | +19.982% [+17.938, +23.503] | inconclusive (stored limit 20%; inclusive=true) | missed (stored limit 10%; inclusive=true) | true | true | not recorded |
| `/resources`; resources=32 | CPU/request | -3.038% [-3.599, +0.770] | met (stored limit 15%; inclusive=true) | met (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/resources`; resources=32 | Total peak RSS | +21.953% [+18.619, +26.230] | inconclusive (stored limit 20%; inclusive=true) | missed (stored limit 10%; inclusive=true) | true | true | not recorded |

#### Previous APIKit source — `base → head`

This comparison keeps its previous-APIKit denominator; it is separate from native-Axum acceptance.

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/plaintext`; resources=0 | base → head | +0.734% [-0.032, +1.535] | +0.136% [-0.543, +1.819] | -3.857% [-10.027, +1.371] | +0.767% [-0.242, +3.828] | -1.522% [-1.888, +0.724] |
| `/json`; resources=0 | base → head | -1.128% [-2.287, +0.024] | +1.151% [-0.492, +2.357] | +0.199% [-7.119, +6.717] | +0.665% [-0.803, +3.493] | -1.176% [-2.168, +3.370] |
| `/echo`; resources=0 | base → head | -1.371% [-3.643, +2.516] | +1.140% [-0.655, +1.890] | +1.738% [-6.521, +6.204] | +2.173% [-1.204, +4.447] | -1.529% [-3.353, +1.033] |
| `/resources`; resources=0 | base → head | -0.097% [-1.434, +0.710] | +0.570% [-1.231, +2.665] | +0.031% [-1.411, +4.175] | -0.244% [-3.904, +4.912] | -1.845% [-4.127, +1.478] |
| `/resources`; resources=32 | base → head | -0.445% [-3.387, -0.011] | -0.167% [-1.393, +1.546] | +5.923% [+1.796, +6.768] | -0.600% [-2.724, +4.254] | -0.367% [-2.547, +1.244] |

#### Other retained pairs within this cohort

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/plaintext`; resources=0 | raw → base | -1.556% [-3.122, +0.356] | +0.936% [-0.728, +2.141] | +4.306% [+1.174, +10.148] | -2.922% [-8.031, -0.387] | +21.643% [+17.678, +24.661] |
| `/json`; resources=0 | raw → base | -0.449% [-2.637, +1.828] | +1.099% [-0.691, +3.782] | -1.456% [-7.783, +1.744] | -2.896% [-4.594, +4.772] | +23.974% [+21.728, +26.825] |
| `/echo`; resources=0 | raw → base | -5.460% [-10.617, -2.528] | +4.707% [+3.693, +11.689] | +4.834% [-1.584, +15.000] | +3.424% [+0.170, +11.751] | +22.282% [+20.444, +25.274] |
| `/resources`; resources=0 | raw → base | -0.725% [-0.943, +1.655] | +1.009% [-1.433, +2.101] | -1.854% [-3.590, +3.697] | -2.696% [-5.037, -0.575] | +22.172% [+19.064, +27.248] |
| `/resources`; resources=32 | raw → base | -0.122% [-2.842, +1.852] | +1.099% [-0.277, +2.338] | -0.162% [-6.221, +7.136] | -1.681% [-4.967, -0.341] | +22.813% [+18.772, +24.775] |

### Active ordinary HTTP — `active-ordinary`

| Host / report identity | Retained value |
|---|---|
| platform | Linux-7.0.0-1020-azure-x86_64-with-glibc2.43 |
| machine | x86_64 |
| cpu_count | 4 |
| run_id | 49161212074 |
| run_attempt | 1 |
| python | 3.14.4 |
| CPU model(s) | AMD EPYC 7763 64-Core Processor |
| Report member | measurements/report.json |
| Report SHA-256 | 75979bd15052c9d1ece1b5478d7538fa752588f326bae37e7f0f938e70531f9e |

Source roles and binary identities:

| Role | Package | Product revision | Product inventory SHA-256 | Features | Binary SHA-256 |
|---|---|---|---|---|---|
| raw | apikit-bench-raw | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | auth-api-key,cache-memory,sqlite,schema-validation | e637341cbcd8a1618d25128922690e62e3b44dd4a09744eae724e731c9a9dbf3 |
| control | apikit-bench-managed | b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163 | eff4bc93ac002e375b8cd5b5d8589fb6de82a9ce67e89257c9654e0de06e6b7d | auth-api-key,cache-memory,sqlite,schema-validation | cccd79edcdb99d3b420ad1d13e778ab03c0fb1ea4d59784b8bc1340bb5978802 |
| head | apikit-bench-managed | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | auth-api-key,cache-memory,sqlite,schema-validation | 9b8018a971f202f8330caa81d341eefc7d59b8c41791f44f7c2cdaf90f75f8a0 |

Within-cohort compiler, profile, lock and build-environment identity:

```json
{
  "rustc": "rustc 1.100.1 (20ddd0171 2026-11-25)\nbinary: rustc\ncommit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf\ncommit-date: 2026-11-25\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\nLLVM version: 23.1.5",
  "cargo": "cargo 1.100.1 (3acc79c0c 2026-11-05)",
  "profile": "release; debug=1; default opt-level=3; no target-cpu override; no LTO override",
  "common_source_sha256": "52f3f3146808f8716f91c016e60dceb3386d52e5e302b55ac511224b7a90ee74",
  "build_environment": {
    "RUSTFLAGS": null,
    "CARGO_ENCODED_RUSTFLAGS": null,
    "CARGO_BUILD_JOBS": null,
    "CARGO_PROFILE_RELEASE_OPT_LEVEL": null,
    "CARGO_PROFILE_RELEASE_DEBUG": null,
    "CARGO_PROFILE_RELEASE_LTO": null,
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": null
  }
}
```

Workload settings for this cohort only:

```json
{
  "trials": 9,
  "seconds": 5.0,
  "warmup_seconds": 2.0,
  "concurrency": 16,
  "client_workers": 2,
  "active_adapters": true,
  "ordering": "rotate variants/scenarios; reverse each complete rotation block"
}
```

| Retained audit check | Verified |
|---|---|
| ordinary_and_active_parity_signatures_verified | true |
| cached_trial_effects_match_raw_samples | true |
| unchanged_target_decisions_verified | true |

108 completed measured runs; 11,979,842 successful complete responses; 0 failed responses; 111 retained attempts; 27 parity records.

Descriptive medians already stored by the audit (unit conversion and display rounding only):

| Scenario | Variant | Trials | CPU µs/request | Total peak RSS MiB | Requests/s | P50 ms | P99 ms |
|---|---|---|---|---|---|---|---|
| `/auth`; resources=0 | raw | 9 | 48.789 | 11.867 | 27542.7 | 0.5463 | 0.8915 |
| `/auth`; resources=0 | control | 9 | 50.040 | 12.992 | 27574.3 | 0.5424 | 0.9366 |
| `/auth`; resources=0 | head | 9 | 49.319 | 12.867 | 27965.7 | 0.5436 | 0.8813 |
| `/cache`; resources=0 | raw | 9 | 48.744 | 11.973 | 27982.3 | 0.5410 | 0.8989 |
| `/cache`; resources=0 | control | 9 | 47.513 | 12.938 | 28026.3 | 0.5431 | 0.9248 |
| `/cache`; resources=0 | head | 9 | 47.863 | 12.734 | 27789.8 | 0.5420 | 0.9115 |
| `/sql`; resources=0 | raw | 9 | 179.242 | 12.699 | 6869.5 | 2.2765 | 3.1282 |
| `/sql`; resources=0 | control | 9 | 185.202 | 13.902 | 6696.8 | 2.3451 | 3.1046 |
| `/sql`; resources=0 | head | 9 | 183.525 | 13.613 | 6686.1 | 2.3503 | 3.1346 |
| `/schema`; resources=0 | raw | 9 | 61.199 | 11.961 | 26579.2 | 0.5736 | 1.0017 |
| `/schema`; resources=0 | control | 9 | 62.988 | 12.949 | 24858.3 | 0.5950 | 1.0608 |
| `/schema`; resources=0 | head | 9 | 60.998 | 12.945 | 26185.0 | 0.5840 | 1.0302 |

Retained paired-effect method metadata:

| Confidence | Paired trials | Method | Resamples | Seed |
|---|---|---|---|---|
| 0.95 | 9 | percentile bootstrap of paired trial median percent changes | 10000 | 1729 |

#### Candidate relative to native Axum — `raw → head`

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/auth`; resources=0 | raw → head | +1.722% [-1.436, +7.169] | +0.246% [-5.494, +2.570] | -1.071% [-24.385, +0.886] | +3.064% [-2.918, +8.089] | +7.532% [+6.331, +8.624] |
| `/cache`; resources=0 | raw → head | -0.508% [-3.091, +0.947] | +0.187% [-0.156, +2.457] | +1.614% [-8.925, +8.337] | -1.387% [-2.507, +3.697] | +6.352% [+5.186, +6.780] |
| `/sql`; resources=0 | raw → head | -2.765% [-4.514, -1.479] | +3.260% [+1.927, +4.318] | +2.937% [-2.952, +8.735] | +2.536% [+1.506, +3.879] | +7.605% [+6.321, +7.933] |
| `/schema`; resources=0 | raw → head | -1.415% [-18.098, +11.080] | +1.916% [-12.352, +17.450] | +3.891% [-10.408, +22.103] | +0.721% [-11.619, +12.919] | +7.086% [+5.585, +9.040] |

Stored CPU/RSS target verdicts; limits and statuses are copied without reevaluation:

| Scenario | Metric | Effect [95% CI] | Primary | Advanced | Applicable | Comparable | Retained reason |
|---|---|---|---|---|---|---|---|
| `/auth`; resources=0 | CPU/request | +3.064% [-2.918, +8.089] | met (stored limit 15%; inclusive=true) | inconclusive (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/auth`; resources=0 | Total peak RSS | +7.532% [+6.331, +8.624] | met (stored limit 20%; inclusive=true) | met (stored limit 10%; inclusive=true) | true | true | not recorded |
| `/cache`; resources=0 | CPU/request | -1.387% [-2.507, +3.697] | met (stored limit 15%; inclusive=true) | met (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/cache`; resources=0 | Total peak RSS | +6.352% [+5.186, +6.780] | met (stored limit 20%; inclusive=true) | met (stored limit 10%; inclusive=true) | true | true | not recorded |
| `/sql`; resources=0 | CPU/request | +2.536% [+1.506, +3.879] | met (stored limit 15%; inclusive=true) | met (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/sql`; resources=0 | Total peak RSS | +7.605% [+6.321, +7.933] | met (stored limit 20%; inclusive=true) | met (stored limit 10%; inclusive=true) | true | true | not recorded |
| `/schema`; resources=0 | CPU/request | +0.721% [-11.619, +12.919] | met (stored limit 15%; inclusive=true) | inconclusive (stored limit 5%; inclusive=true) | true | true | not recorded |
| `/schema`; resources=0 | Total peak RSS | +7.086% [+5.585, +9.040] | met (stored limit 20%; inclusive=true) | met (stored limit 10%; inclusive=true) | true | true | not recorded |

#### Previous APIKit source — `control → head`

This comparison keeps its previous-APIKit denominator; it is separate from native-Axum acceptance.

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/auth`; resources=0 | control → head | +2.558% [-2.093, +4.643] | -0.499% [-4.348, +2.466] | -6.196% [-9.013, +0.939] | -1.506% [-3.712, +5.778] | -2.222% [-3.278, -0.483] |
| `/cache`; resources=0 | control → head | -0.828% [-2.497, +4.943] | +0.169% [-3.333, +10.353] | -1.447% [-9.698, +3.672] | +0.380% [-2.477, +7.119] | -1.528% [-2.992, -1.217] |
| `/sql`; resources=0 | control → head | -0.159% [-1.026, +0.675] | +0.239% [-0.520, +1.112] | +1.689% [-3.616, +4.129] | -0.905% [-1.315, -0.118] | -1.887% [-3.654, -0.314] |
| `/schema`; resources=0 | control → head | +6.367% [-2.898, +8.902] | -2.928% [-15.774, +1.906] | -0.241% [-10.458, +2.506] | -4.290% [-8.448, +1.627] | -1.275% [-2.202, +0.242] |

#### Other retained pairs within this cohort

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/auth`; resources=0 | raw → control | +1.344% [-3.894, +9.459] | +1.063% [-3.854, +2.156] | +3.738% [-24.424, +8.283] | +4.460% [-5.295, +12.256] | +9.409% [+7.756, +11.093] |
| `/cache`; resources=0 | raw → control | +0.322% [-3.807, +3.687] | +0.531% [-9.445, +2.284] | +0.407% [-4.833, +28.527] | -1.684% [-7.829, +1.118] | +8.059% [+7.516, +10.239] |
| `/sql`; resources=0 | raw → control | -2.547% [-3.989, -1.465] | +2.778% [+2.146, +4.423] | -0.754% [-4.564, +5.778] | +3.325% [+2.964, +4.002] | +9.609% [+7.905, +11.073] |
| `/schema`; resources=0 | raw → control | -4.113% [-15.654, +1.456] | +3.744% [-0.008, +17.542] | +2.436% [+0.056, +42.026] | +2.740% [-1.811, +13.555] | +8.306% [+7.012, +9.830] |

### Explicit metrics configuration — `public-metrics`

| Host / report identity | Retained value |
|---|---|
| platform | Linux-7.0.0-1020-azure-x86_64-with-glibc2.43 |
| machine | x86_64 |
| cpu_count | 4 |
| run_id | 49161212074 |
| run_attempt | 1 |
| python | 3.14.4 |
| CPU model(s) | AMD EPYC 9V74 80-Core Processor |
| Report member | metrics/report.json |
| Report SHA-256 | 1c7b171b820a7ea7a414eb5ce17cb4abcdd6a8320315bc9a49051342e89aa2f3 |

Source roles and binary identities:

| Role | Package | Product revision | Product inventory SHA-256 | Features | Binary SHA-256 |
|---|---|---|---|---|---|
| head | apikit-bench-managed | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | none | aa7d9975cc8ba59bc42244b9f8779717b774f4662547ba763bc6994a0120448d |
| head-metrics | apikit-bench-managed | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | none | aa7d9975cc8ba59bc42244b9f8779717b774f4662547ba763bc6994a0120448d |

Within-cohort compiler, profile, lock and build-environment identity:

```json
{
  "rustc": "rustc 1.100.1 (20ddd0171 2026-11-25)\nbinary: rustc\ncommit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf\ncommit-date: 2026-11-25\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\nLLVM version: 23.1.5",
  "cargo": "cargo 1.100.1 (3acc79c0c 2026-11-05)",
  "profile": "release; debug=1; default opt-level=3; no target-cpu override; no LTO override",
  "common_source_sha256": "52f3f3146808f8716f91c016e60dceb3386d52e5e302b55ac511224b7a90ee74",
  "build_environment": {
    "RUSTFLAGS": null,
    "CARGO_ENCODED_RUSTFLAGS": null,
    "CARGO_BUILD_JOBS": null,
    "CARGO_PROFILE_RELEASE_OPT_LEVEL": null,
    "CARGO_PROFILE_RELEASE_DEBUG": null,
    "CARGO_PROFILE_RELEASE_LTO": null,
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": null
  }
}
```

Workload settings for this cohort only:

```json
{
  "trials": 8,
  "seconds": 5.0,
  "warmup_seconds": 2.0,
  "concurrency": 16,
  "client_workers": 2,
  "active_adapters": false,
  "ordering": "rotate variants/scenarios; reverse each complete rotation block"
}
```

| Retained audit check | Verified |
|---|---|
| ordinary_and_active_parity_signatures_verified | true |
| cached_trial_effects_match_raw_samples | true |
| unchanged_target_decisions_verified | true |

16 completed measured runs; 4,627,766 successful complete responses; 0 failed responses; 18 retained attempts; 4 parity records.

Descriptive medians already stored by the audit (unit conversion and display rounding only):

| Scenario | Variant | Trials | CPU µs/request | Total peak RSS MiB | Requests/s | P50 ms | P99 ms |
|---|---|---|---|---|---|---|---|
| `/json`; resources=0 | head | 8 | 24.171 | 5.322 | 58050.6 | 0.2628 | 0.4716 |
| `/json`; resources=0 | head-metrics | 8 | 24.232 | 5.295 | 57711.6 | 0.2635 | 0.4728 |

Retained paired-effect method metadata:

| Confidence | Paired trials | Method | Resamples | Seed |
|---|---|---|---|---|
| 0.95 | 8 | percentile bootstrap of paired trial median percent changes | 10000 | 1729 |

#### Configuration comparison — `head → head-metrics`

All five retained paired metrics are shown. This is a configuration comparison at fixed product source, not a native-Axum or previous-source denominator.

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/json`; resources=0 | head → head-metrics | -0.156% [-1.229, +0.760] | -0.222% [-2.252, +0.727] | +2.403% [-6.348, +7.336] | -0.052% [-4.809, +1.077] | -0.218% [-1.901, +0.894] |

### Default versus compiled-unused optional features — `all-unused-ordinary`

| Host / report identity | Retained value |
|---|---|
| platform | Linux-7.0.0-1020-azure-x86_64-with-glibc2.43 |
| machine | x86_64 |
| cpu_count | 4 |
| run_id | 49161212074 |
| run_attempt | 1 |
| python | 3.14.4 |
| CPU model(s) | INTEL(R) XEON(R) PLATINUM 8573C |
| Report member | measurements/report.json |
| Report SHA-256 | 7bafa8c1038a09dcded882b6228461ccc4292aef0411164863392aa34185420e |

Source roles and binary identities:

| Role | Package | Product revision | Product inventory SHA-256 | Features | Binary SHA-256 |
|---|---|---|---|---|---|
| default | apikit-bench-managed | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | none | 9aa5279977b239dbaa10748cfa30723ac6096b48a1dea3e28093322dca92110e |
| optional | apikit-bench-managed | df6272d8c067d55b8f639041c73cde991a88ea95 | 15d2081c08f00bb9d82c77e5403a5e9a1b9913a1e2a0390296bf5b2c954be545 | all | e3e52ca41543b15c1ad41d8a777eccee4b09d6197e057f8d40743e9900fd8e70 |

Within-cohort compiler, profile, lock and build-environment identity:

```json
{
  "rustc": "rustc 1.100.1 (20ddd0171 2026-11-25)\nbinary: rustc\ncommit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf\ncommit-date: 2026-11-25\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\nLLVM version: 23.1.5",
  "cargo": "cargo 1.100.1 (3acc79c0c 2026-11-05)",
  "profile": "release; debug=1; default opt-level=3; no target-cpu override; no LTO override",
  "common_source_sha256": "52f3f3146808f8716f91c016e60dceb3386d52e5e302b55ac511224b7a90ee74",
  "build_environment": {
    "RUSTFLAGS": null,
    "CARGO_ENCODED_RUSTFLAGS": null,
    "CARGO_BUILD_JOBS": null,
    "CARGO_PROFILE_RELEASE_OPT_LEVEL": null,
    "CARGO_PROFILE_RELEASE_DEBUG": null,
    "CARGO_PROFILE_RELEASE_LTO": null,
    "CARGO_PROFILE_RELEASE_CODEGEN_UNITS": null
  }
}
```

Workload settings for this cohort only:

```json
{
  "trials": 8,
  "seconds": 5.0,
  "warmup_seconds": 2.0,
  "concurrency": 16,
  "client_workers": 2,
  "active_adapters": false,
  "ordering": "rotate variants/scenarios; reverse each complete rotation block"
}
```

| Retained audit check | Verified |
|---|---|
| ordinary_and_active_parity_signatures_verified | true |
| cached_trial_effects_match_raw_samples | true |
| unchanged_target_decisions_verified | true |

16 completed measured runs; 4,171,298 successful complete responses; 0 failed responses; 18 retained attempts; 4 parity records.

Descriptive medians already stored by the audit (unit conversion and display rounding only):

| Scenario | Variant | Trials | CPU µs/request | Total peak RSS MiB | Requests/s | P50 ms | P99 ms |
|---|---|---|---|---|---|---|---|
| `/json`; resources=0 | default | 8 | 22.691 | 5.387 | 53175.6 | 0.2848 | 0.4929 |
| `/json`; resources=0 | optional | 8 | 22.775 | 9.059 | 52228.2 | 0.2872 | 0.5326 |

Retained paired-effect method metadata:

| Confidence | Paired trials | Method | Resamples | Seed |
|---|---|---|---|---|
| 0.95 | 8 | percentile bootstrap of paired trial median percent changes | 10000 | 1729 |

#### Configuration comparison — `default → optional`

All five retained paired metrics are shown. This is a configuration comparison at fixed product source, not a native-Axum or previous-source denominator.

| Scenario | Reference → candidate | Throughput change | P50 change | P99 change | CPU/request change | Total peak RSS change |
|---|---|---|---|---|---|---|
| `/json`; resources=0 | default → optional | -1.560% [-8.530, +3.297] | +0.938% [-0.022, +3.162] | +11.448% [-10.520, +30.812] | +0.513% [-2.848, +2.412] | +68.485% [+66.619, +70.630] |

Full CPU-info text, per-trial values, all selected comparison pairs, source inventories and retained target assessments remain in `ci-results-v2.json` and the underlying reports. Archive filenames alone are not evidence of measured source identity.

## Evidence delivery and reproduction

[The complete archive catalog](evidence-catalog-v2.json) records byte lengths,
SHA-256 values, the reconstructed local archive identity and all three original
CI artifact identities. All three delivery ZIPs were successfully delivered to
the task owner. Private delivery identifiers are intentionally absent from Git.

The local archive has 6,710 independently hashed payloads, including immutable
binary snapshots and all ten completed cohorts. Its 716,304,241 bytes have
SHA-256 `5143334c659be6879f0c376612a7dd9de8427f1d7e24f3dd6ddd3f0dc6a6768a`.
It is delivered as two ZIP parts. Extract both into the same directory and run
the included `reassemble_q1_evidence.py`; it verifies each part and the whole
archive before creating the final `.tar.gz`, and refuses to overwrite an
existing output. Concatenation directly from the delivered ZIP payloads was
verified to reproduce the exact original archive. Each part includes the full
per-file manifest and archive receipt.

The separate CI ZIP preserves the three original GitHub artifact ZIPs unchanged,
complete member manifests, all four cohort summaries, import receipts and the
relevant audit/rendering recipes. Its 52 payloads and all original artifact
members were hash/CRC verified. A temporary download reference expired during
the deliberately deferred transfer; the failure receipt is retained and fresh
references returned exactly the same predeclared bytes. No experiment rerun or
trial replacement was involved. The initial literal-baseline-hash importer
rejection and the exact dependency reconciliation are also retained.

The recipes contain actual execution paths. Adapt paths to rebuilt immutable
snapshots when reproducing the work; do not treat old binaries as new builds.
The published report adds presentation clarifications to the frozen table
output (omitted `other_special` maps, startup tick examples and scope wording);
raw reports, trial values, intervals and target decisions are unchanged.

## Remaining Q1 acceptance

| Area | Status after this campaign |
| --- | --- |
| Public total RSS | Open: all five local primary and advanced targets missed; hosted JSON also misses primary, the other hosted primary results remain inconclusive. No mapping is subtracted. |
| Compiled-unused overhead | Reduced loaded RSS at fixed all-features versus entry, but large all/default residency remains; idle startup has an adverse interval. General disabled-work absence is unverified. |
| Active allocations | No-op schema cost is reduced with repeated stack proof; all nine public/active count ceilings are met locally. Allocated bytes remain above native and the large coordinator box remains. |
| Authentication CPU | API-key primary ceiling met in local and hosted cohorts; advanced remains inconclusive. This is not a claim about every authentication backend. |
| CPU and latency overall | Per-scenario/host verdicts remain distinct. Shared-host variability, client contention and adverse/inconclusive cases prevent a universal runtime gain or maximum-capacity claim. |
| Outbox historical regression | Original +6.19% raw observation recovered; new controlled A/A and source-pair intervals do not establish its cause or a correction. No Outbox SQL source change is claimed. |
| RSS allocator/live attribution | Mapping accounting and DHAT requested live blocks retained; native arena reserve, metadata, fragmentation and long-duration ownership census are not fully isolated. |
| Missing PR #39 final evidence | Not recovered or reconstructed; this v2 campaign is independently identified and its raw delivery is complete. |

The measured product commit has 87 successful CI jobs. A later evidence-only
head carries the same product inventory; its own workflow statuses must still
be read separately rather than inherited from this product-commit result.
