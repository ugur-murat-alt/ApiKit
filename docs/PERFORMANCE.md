# Performance baseline and measurement contract

## Typed operations

[Runtime and compile-time cost](performance/typed-operations/README.md) of the
operation layer beside a hand-written Axum WebSocket server, of unused
operations on ordinary routes, and of 350 operations in one crate.

## Live streams

[Broadcast cost, memory and a slow link](performance/live-streams/README.md):
one, 100 and 1000 receivers beside a server that encodes per connection and one
that encodes once, and events beside large replies on one and two connections. Also
[what an append to a log costs](performance/live-streams/README.md#what-an-append-to-a-log-costs)
when 256 logs have used up the shared memory.

## Core runtime costs after the E1/Q1/E2 integration

The [core runtime follow-up](performance/core-runtime-costs/README.md) starts
from main `048c72e` and records the final candidate's smaller operation-future
storage, explicit outbox bind registration and single durable-envelope decode.
It separates allocation counts/bytes, ordinary paired timings, total RSS,
compiled-unused costs and static code size. Rejected fallback experiments and
failed or incomplete attempts remain in external evidence, outside the source
tree. Historical cohorts and primary/advanced thresholds are unchanged;
Q1 closure requires the applicable numerical gates, not only passing CI.

## Q1 after PR #42 — independent v2 campaign

The [v2 measurement record](performance/q1-after-42/results-v2.md) retains
native Axum, starting main, entry schema candidate and final product source
separately. It includes actual Rust/PostgreSQL/profiler execution, repeated
paired trials, 95% intervals, unchanged targets and complete raw provenance.
The measured product is `df6272d8c067d55b8f639041c73cde991a88ea95`; its 87 CI
jobs pass. CI success is not numerical performance acceptance.

Local public total peak RSS still misses both targets in all five scenarios.
Auth CPU/request meets the primary ceiling but not a conclusive advanced
result. Compiled-unused all-feature loaded RSS decreases versus entry, while
the final all/default cost remains large and the idle cohort retains an
adverse startup-time interval. Repeated allocation counts and allocated bytes
are reported separately. No executable component is subtracted from RSS.

The original historical +6.19% Outbox report and raw invocations were recovered
and byte-verified; PR #39's final raw campaign remains unavailable. New A/A,
historical-pair and main/final experiments have intervals including zero and
do not establish historical causality. Q1 remains open. Existing historical
results and all primary/advanced gates below remain unchanged.

## Verified gaps after PR #38 — ADR 0032

[ADR 0032](adr/0032-verified-performance-gaps.md) records the measured-source
implementation at `302cfb063aa7a09c63cb8f5f836a00b42d31b2e4`. The
[observed results](performance/verified-gaps-pr38/README.md) and
[scoped inventory](verification/verified-gaps-pr38-targets.json) retain separate
direct-Axum, previous-APIKit, disabled, enabled-unused and active comparisons.
Primary and advanced thresholds and the historical results below are unchanged.

API-key CPU/request meets the primary 15% limit locally (-0.76%, interval
[-8.68,+7.10]) and on hosted Linux (+2.23%, [-3.42,+6.92]); the advanced
5% result remains inconclusive. Public local RSS remains +31.61–35.93%:
all five workloads miss 20%. Final per-file snapshots attribute most of the
remaining difference to executable-file residency, not request heap alone.

Candidate all-feature unused versus previous all-feature reduces CPU/request
37.86%, RSS 6.37% and allocated bytes/request 67.02%; candidate all/default still
adds 93.68% RSS, and startup improvement is not established. Repeated DHAT
completes all nine direct-Axum count comparisons at both target levels, while
active allocation counts/bytes regress versus previous APIKit. The 30-file
disabled sentinel scope is met; universal disabled runtime work remains unverified.
The Outbox producer round-trip improvement does not establish historical +6.19%
causal closure because the long A/A control also drifts.

**Evidence delivery is incomplete:** the execution environment disconnected
during final packaging. The linked recovery files preserve results observed
before the outage and accessible hosted checks; they do not reconstruct missing
trial arrays or claim the original raw archives were uploaded. See the
[delivery/failure catalog](performance/verified-gaps-pr38/evidence-recovery.json).
Observed passes are scoped; complete replay, production and phase acceptance
remain blocked.

## Combined PR #35 / #36 / #37 evidence

The [combined-candidate measurement record](performance/integration-pr-35-36-37/README.md)
is separate from ADR 0029's historical source-PR measurements below. It retains
the exact main baseline, current product file hashes, rebuilt binaries, paired
trials and separate instrumentation/module/service scopes. The [integration
assessment](INTEGRATION-PRS-35-36-37.md) and [target inventory](verification/integration-pr-35-36-37-targets.json)
keep each workload's primary and advanced verdicts separate. Shared-host timing,
cache-dependent build costs and native loopback probes do not complete production
performance acceptance.

## Runtime cost follow-up after PR #34 — ADR 0029

This section retains PR #37's source-candidate observations at
`303c27ebc2986545c0a7f829a3ab21cd7a2f5cd1`. References to the candidate within
this historical section refer to that source PR, not the combined integration.

The current candidate is compared with main
`ee4dee40d00299459775b8f365f397d57842059f` and, separately, with the existing
behavior-equivalent direct-Axum fixtures. See the complete
[measurement record](performance/runtime-cost-2026-12-12/README.md), its
machine-readable trials/provenance, [ADR 0029](adr/0029-runtime-cost-followup.md),
and [verification ledger](../VERIFICATION.md). Product-source hashes bind the
pre-publication measurements to the committed implementation. Historical
results below retain their original scope.

The latest preceding [PR #34 performance run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48900967660)
was inspected to identify outstanding CPU/RSS costs. Its hosted-runner values
are historical context, not a before/after baseline across different hosts.
Both baseline and candidate were rebuilt locally with the same declared
configuration for this comparison.

Six balanced paired trials per scenario, with complete response validation,
produce the following CPU/request effects against previous APIKit. Intervals
are 95% paired bootstrap intervals; an interval spanning zero does not establish
a directional improvement. No failed or slower valid scenario was removed.

| Scenario | Candidate / previous CPU/request change [95% interval] |
|---|---|
| `/plaintext` | -6.10% [-11.74, +13.39] |
| `/json` | -3.45% [-15.23, +8.26] |
| `/echo` | -2.35% [-12.83, +16.53] |
| `/resources`, 0 resources | **-12.04% [-27.34, -7.21]** |
| `/resources`, 32 resources | -9.52% [-18.87, +1.19] |
| `/auth` | +0.64% [-8.09, +8.39] |
| `/cache` | -6.88% [-17.22, +2.28] |
| `/sql` | +4.77% [-1.09, +16.10] |
| `/schema` | **-14.43% [-17.41, -8.08]** |

Only the zero-resource and schema CPU intervals exclude zero in the improving
direction. General CPU or throughput superiority is not established. The
direct-Axum CPU primary target is met for schema, missed for JSON, 32 resources
and auth, and inconclusive elsewhere. Full throughput/P50/P99 assessments and
absolute server/load-generator CPU are retained per scenario.

**RSS acceptance remains open:** all five public scenarios miss both RSS
limits against direct Axum. All four active scenarios meet the primary RSS
limit but miss the advanced limit. Previous-version RSS has no clear reduction;
auth, cache and SQL instead show small positive RSS intervals. A reduction in
allocation calls must not be presented as the same reduction in RAM.

Separate DHAT N/2N observations show allocation count reductions of
**16.03–32.32%**, and allocated-byte reductions of **1.44–8.92%**, versus previous
APIKit across six scenarios. Public counts change **52 → 39**; auth
**65 → 43.994**; cache **50.084 → 37.080**. The public outer request future grows
by 824 bytes while other allocation sites shrink by 1,072 bytes, leaving only
248 bytes/request net savings. Traceparent still allocates its 55 header bytes.
The cache fixture does not execute `ScopedKey::encode`, so no measured gain is
assigned to that independent encoding change. Single N/2N pairs do not provide
repeated allocation acceptance.

Multipart DHAT observes **61 → 53 allocation blocks per complete operation**.
For 5 MiB + 17-byte and 10 MiB payloads, allocated bytes fall respectively
**49.99% and 33.33%** in the bounded sink/source fixture. The preserved operation
includes upload, validated download/EOF and deletion. These single-pair
allocation observations are not S3, sampled RSS or throughput claims; ordinary
storage timing intervals still span zero.

Separate Callgrind profiles observe **21.95%, 18.79% and 15.53% fewer simulated
instructions** on public/auth/cache versus previous APIKit. These are not
hardware-cycle or ordinary-release CPU claims. Source-level allocator,
formatting and ownership attributions retain their caveats in the full record.

Compiled-but-unused and activated features are measured separately. The
all-feature unused fixture still costs **+27.02% CPU/request
[+13.54, +43.47]** and **+100.05% RSS [+97.09, +106.30]** versus minimal in its
paired group. Thus enabled-unused isolation is not solved. The 23 passing
dependency-graph checks establish structural feature isolation only.
Stripped public/active binary sizes fall by 10,144/22,272 bytes; observed build
times have evolving caches and establish no cold-build speedup.

The record additionally covers fixed registry/router operations, managed
tasks/jobs/events/resources/plugins, bounded storage streaming, webhook
sign/verify/dedup, native gRPC unary/server streams, and real PostgreSQL outbox
transactions. Their operation boundaries and cleanup are explicit. These
module probes do not have direct-Axum equivalents and do not replace production
services, TLS/proxy/fault tests, repeated allocation intervals or long soaks.
The event completed-operation wall-time effect is -9.51% [-13.98, -4.89]; the
other 15 module intervals span zero. Real outbox wall time is +7.59%
[-10.48, +25.77], also inconclusive. No CPU improvement is inferred from their
coarse probe-process ticks.
No product target, CI gate, safety policy or lifecycle guarantee is relaxed.

## Additive primary and advanced assessments

The #27–#29 integration adds `product_targets` to the existing timing,
allocation and reference-source reports. Target set
`product-targets-2026-12-11-v1` uses evaluation schema 1 and the inclusive
thresholds in PRODUCT-TARGETS. Existing report versions, strict legacy
`targets` classifications and previously recorded results retain their meaning.
This is reporting, not a new hosted-runner performance merge gate.

Timing assessments cover successful complete-response throughput, P50, P99,
CPU per completed request and sampled peak RSS. They require matching recorded
binary/build/fixture inputs, complete behavior-parity checks, all declared
successful trials and at least six paired observations with a 95% interval.
An interval crossing the threshold is inconclusive; missing, failed, stale or
unequal evidence is unverified. Previous-APIKit regression, active-feature and
enabled-unused comparisons remain distinct from direct-Axum acceptance.

The existing allocation N/2N observations remain visible, but one process pair
provides no independent repeated interval and cannot establish full primary or
advanced acceptance. Disabled-module work, active gRPC/jobs/events/webhooks and
unmeasured developer/agent metrics remain unverified. The source report adds
combined authored infrastructure/configuration burden without overwriting its
historical snapshot or treating the unequal reference profile as a pass.
See [the integration ledger](INTEGRATION-PRS-27-28-29.md) for current scope.

## Combined PR #27–#29 measurements — a3a70ec

Exact product revision: `a3a70ecacd9dd861a54966d7991fc91b50e45ab8`; previous
main: `b6eeae77c85f192439965b034d48ddf2de820f8a`. The
[performance workflow](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691)
completed **10/10 jobs**. Downloaded archives were SHA-256 verified, and inner
build revisions were checked before reading the generated assessments. These
are observations of this product revision; later documentation commits do not
change the measured product source and have separate CI evidence.

Public fixtures executed **135 successful runs** (five scenarios, raw Axum /
previous main / head, nine paired trials); active auth/cache/SQLite/schema
fixtures executed **108 successful runs** (four scenarios, three variants, nine
paired trials). Both reports were complete with zero failed responses. The
public, active and optional-feature profiles are distinct; their dependencies,
binary hashes and behavior-parity transcripts remain in the artifacts. Release
measurements used Rust 1.100.1; the separate compatibility jobs actually tested
MSRV 1.95.0.

Runtime comparison percentages below are medians of paired trial effects with their **95%
intervals**, not ratios of independently aggregated medians. Positive throughput
loss and positive cost/latency increases are worse. Verdicts are copied from
`product-targets-2026-12-11-v1`, evaluation schema 1; they are not reclassified
from rounded display values. A successful measurement job is not target
acceptance. No scenario average replaces a missed or unverified metric.

### Direct-Axum primary and advanced assessments

Primary/advanced inclusive limits are respectively: throughput loss 10%/3%,
P50 10%/3%, P99 15%/5%, CPU/request 15%/5%, and peak RSS 20%/10%.
`met`, `missed` and `inconclusive` retain their generated meaning. Allocation
acceptance and disabled-module runtime-work evidence are **unverified** in every
row group below; successful timing observations do not fill those gaps.

#### Public endpoints

| Scenario | Metric | Median and 95% interval | Primary | Advanced |
|---|---|---|---|---|
| /plaintext | Throughput loss | +4.24% [+2.30, +8.22] | met | inconclusive |
| /plaintext | P50 increase | +1.42% [-0.95, +2.28] | met | met |
| /plaintext | P99 increase | +21.52% [-3.41, +45.37] | inconclusive | inconclusive |
| /plaintext | CPU/request increase | +22.89% [+19.21, +25.63] | missed | missed |
| /plaintext | Peak RSS increase | +23.61% [+21.52, +25.36] | missed | missed |
| /json | Throughput loss | +3.41% [+1.42, +4.30] | met | inconclusive |
| /json | P50 increase | +2.70% [-0.78, +4.37] | met | inconclusive |
| /json | P99 increase | +5.26% [-3.67, +10.52] | met | inconclusive |
| /json | CPU/request increase | +22.21% [+18.91, +25.47] | missed | missed |
| /json | Peak RSS increase | +23.27% [+20.57, +24.78] | missed | missed |
| /echo | Throughput loss | +2.37% [-1.00, +5.32] | met | inconclusive |
| /echo | P50 increase | -0.68% [-1.44, +2.60] | met | met |
| /echo | P99 increase | +8.86% [+5.53, +13.53] | met | missed |
| /echo | CPU/request increase | +9.61% [+7.80, +11.66] | met | missed |
| /echo | Peak RSS increase | +24.80% [+21.25, +26.36] | missed | missed |
| /resources (0 handles) | Throughput loss | +3.40% [+0.39, +4.75] | met | inconclusive |
| /resources (0 handles) | P50 increase | +2.34% [-0.76, +4.17] | met | inconclusive |
| /resources (0 handles) | P99 increase | +2.08% [-0.17, +17.22] | inconclusive | inconclusive |
| /resources (0 handles) | CPU/request increase | +23.34% [+20.89, +25.17] | missed | missed |
| /resources (0 handles) | Peak RSS increase | +24.93% [+23.05, +25.86] | missed | missed |
| /resources (32 handles) | Throughput loss | +3.38% [-1.55, +6.43] | met | inconclusive |
| /resources (32 handles) | P50 increase | +1.84% [-0.50, +4.23] | met | inconclusive |
| /resources (32 handles) | P99 increase | +0.99% [-5.28, +22.87] | inconclusive | inconclusive |
| /resources (32 handles) | CPU/request increase | +21.94% [+16.99, +23.99] | missed | missed |
| /resources (32 handles) | Peak RSS increase | +25.50% [+22.93, +30.09] | missed | missed |

#### Active adapters

| Scenario | Metric | Median and 95% interval | Primary | Advanced |
|---|---|---|---|---|
| /auth | Throughput loss | +5.96% [-4.59, +17.80] | inconclusive | inconclusive |
| /auth | P50 increase | +5.55% [-7.63, +13.71] | inconclusive | inconclusive |
| /auth | P99 increase | +9.68% [+6.65, +40.87] | inconclusive | missed |
| /auth | CPU/request increase | +38.49% [+25.53, +51.45] | missed | missed |
| /auth | Peak RSS increase | +10.08% [+8.31, +10.77] | met | inconclusive |
| /cache | Throughput loss | +6.58% [+4.10, +13.95] | inconclusive | missed |
| /cache | P50 increase | +10.18% [-5.36, +13.29] | inconclusive | inconclusive |
| /cache | P99 increase | +18.31% [+1.83, +20.78] | inconclusive | inconclusive |
| /cache | CPU/request increase | +30.16% [+20.08, +34.33] | missed | missed |
| /cache | Peak RSS increase | +9.21% [+7.92, +10.01] | met | inconclusive |
| /sql | Throughput loss | +4.62% [+0.58, +7.63] | met | inconclusive |
| /sql | P50 increase | +5.16% [+0.50, +8.02] | met | inconclusive |
| /sql | P99 increase | +4.09% [-2.34, +13.98] | met | inconclusive |
| /sql | CPU/request increase | +10.08% [+6.23, +15.03] | inconclusive | missed |
| /sql | Peak RSS increase | +10.09% [+8.97, +10.97] | met | inconclusive |
| /schema | Throughput loss | +0.69% [-2.20, +8.44] | met | inconclusive |
| /schema | P50 increase | +3.59% [-5.94, +6.86] | met | inconclusive |
| /schema | P99 increase | +12.92% [-1.47, +18.91] | inconclusive | inconclusive |
| /schema | CPU/request increase | +6.17% [-0.09, +12.92] | met | inconclusive |
| /schema | Peak RSS increase | +9.41% [+8.66, +11.48] | met | inconclusive |

The public primary throughput and P50 limits are met in all five measured
scenarios, but primary RSS misses in all five, and CPU/request misses in four.
Active authentication and cache each miss both CPU target levels. SQL and schema contain
met and inconclusive primary metrics. These mixed results do not establish
whole-product runtime acceptance; advanced acceptance also remains open.

### Separate comparison with previous APIKit main

This lane records regression against the previous framework revision, not
direct-Axum overhead. Its new primary/advanced direct-Axum verdicts are
`not_applicable`; original strict `<3%` throughput / `<5%` P99 fields are kept.
The table includes every measured main-regression scenario, including the
negative cache result.

| Scenario | Throughput loss, median [95% interval] | CPU/request increase, median [95% interval] | Legacy strict status |
|---|---|---|---|
| /plaintext | +2.17% [-1.38, +3.18] | +0.21% [-1.68, +2.38] | inconclusive |
| /json | -0.08% [-1.98, +2.17] | +0.07% [-2.88, +2.14] | within_targets |
| /echo | +0.83% [-1.36, +4.44] | +1.01% [-0.33, +4.35] | inconclusive |
| /resources (0 handles) | +0.23% [-2.58, +3.02] | +0.94% [-0.17, +2.07] | inconclusive |
| /resources (32 handles) | -0.56% [-1.90, +3.80] | +0.72% [-0.19, +2.37] | inconclusive |
| /auth | +3.65% [-6.24, +14.08] | -0.40% [-4.02, +11.42] | inconclusive |
| /cache | +8.91% [+4.01, +12.71] | +0.26% [-4.20, +8.31] | outside_targets |
| /sql | -0.64% [-5.39, +1.80] | -0.42% [-4.97, +4.48] | inconclusive |
| /schema | +0.89% [-14.16, +4.38] | -0.43% [-11.12, +4.60] | inconclusive |

Active cache throughput is **8.91% lower [4.01%, 12.71% loss]** than previous
main in this run. Its P99 increase is 8.92% [-1.92%, 31.09%], which is
inconclusive. Public and active CPU regression intervals include zero; the
direct-Axum CPU misses above must not be presented as CPU regressions introduced
by this integration. Hosted-runner measurements are evidence with stated
uncertainty, not a universal production speed claim.

### Enabled-unused features and exercised metrics

Each comparison used eight paired trials. Enabled-unused gRPC/all-feature
fixtures call the same HTTP JSON endpoint; they do not measure active RPC, job,
event or webhook throughput. Their direct-Axum primary/advanced targets are
`not_applicable`; both legacy strict classifications are `inconclusive`.

| Enabled-unused configuration | Throughput loss [95% interval] | P99 increase [95% interval] | CPU/request increase [95% interval] | RSS increase [95% interval] | Packages, default → optional | Stripped binary bytes, default → optional |
|---|---|---|---|---|---:|---:|
| grpc | +0.32% [-6.05, +4.09] | -0.40% [-7.73, +3.92] | +0.32% [-2.41, +2.22] | +12.12% [+10.82, +13.44] | 82 → 98 | 2,826,584 → 3,809,560 |
| all | +3.39% [-2.28, +17.66] | +10.83% [+4.16, +54.20] | +11.98% [+5.27, +20.71] | +79.85% [+78.33, +83.98] | 82 → 293 | 2,826,584 → 15,959,072 |

The all-feature RSS observation is **+79.85%**, so this integration makes no
zero-cost enabled-unused claim. Optional crates remain isolated from default
consumer dependency graphs; that structural property alone is not a runtime
cost measurement. The separately exercised in-process metrics on/off comparison
observed throughput change +2.25% [-0.83%, +5.49%] and CPU/request change
-0.54% [-1.37%, -0.08%], with legacy strict status inconclusive. It remains a
configuration comparison, not direct-Axum target acceptance.

### Allocation and instruction observations

DHAT used separate N/2N processes with equal warmup and one keepalive client.
The marginal count is an observation; one N/2N pair does not provide independent
repeated confidence and cannot mark primary/advanced allocation acceptance as
passed. No timing result is inferred from the instrumented runs.

| Scenario | Raw Axum allocations/request | Previous APIKit | Combined APIKit | Combined allocated bytes/request |
|---|---:|---:|---:|---:|
| /resources (0 handles) | 46.000 | 52.000 | 52.000 | 17,218.000 |
| /resources (32 handles) | 46.000 | 52.000 | 52.000 | 17,218.000 |
| /auth | 53.004 | 65.000 | 64.992 | 18,608.040 |
| /cache | 46.078 | 50.078 | 50.078 | 18,758.616 |
| /sql | 61.510 | 65.972 | 65.062 | 30,242.160 |
| /schema | 95.000 | 81.000 | 81.000 | 20,545.000 |

The 0/32-handle fixture retains a flat allocation-count slope, while combined
allocated bytes increase from 16,922 to 17,218 per request versus previous
main. Callgrind marginal simulated instructions were 27,739.432 / 43,767.740 /
43,516.700 for raw/main/head on the zero-handle fixture and 62,870.128 /
70,439.180 / 70,687.072 on schema. These are simulated instruction observations,
not CPU cycles, release latency or proof of dynamic-dispatch counts.

### Source burden and remaining evidence

The separate current reference snapshot records **1,198 / 1,440 runtime
infrastructure lines (16.81% reduction)**, **628 shared business lines**, and
**1,218 / 1,466 authored infrastructure plus Cargo configuration lines (16.92%)**.
Physical authored-scope lines are 1,340 / 1,524. Capability differences make the
whole counted scope non-equivalent: both primary and advanced acceptance remain
**unverified**, and its arithmetic does not reach 20%/40%. The old source
snapshot and historical 80% arithmetic field are unchanged.

Active gRPC/jobs/events/webhooks performance, disabled optional runtime work,
repeated allocation confidence, matched human/agent task time, token and tool
use, corrections and configuration operations remain unverified. Functional
composition tests and an emitted report are not substitutes for these trials.

### Artifact provenance

These SHA-256 values identify the verified ZIP archives; each report retains
its own binary/build/fixture identity. Source reports and the initial failed
formatting checkpoint are preserved separately in [VERIFICATION](../VERIFICATION.md).

| Evidence | Artifact | Archive SHA-256 |
|---|---|---|
| public | [16532442337](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691/artifacts/16532442337) | `4564c8415e7390fbca366b61981553c623111701b950a7e02df969388ba8acb2` |
| grpc | [16531180025](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691/artifacts/16531180025) | `dd2b9d32a3783095723ba52bf8f3035e762dc1498d92d15aa4c2f2636066b350` |
| all | [16531915080](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691/artifacts/16531915080) | `18a1678fe2af6d4ecea2a0aaef42452bb09e0a4b1235d71eb45de6283430b70b` |
| active | [16534190294](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691/artifacts/16534190294) | `66cf07a2c0fb6820f6c9c87d830b526c0dddd04eae566318f5fb0369b9393d2e` |
| allocations | [16532997184](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691/artifacts/16532997184) | `144b9205268ddc6c9441c892c50a351e8349d83baef6ff21160c1758d1232245` |
| instructions | [16531942850](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691/artifacts/16531942850) | `f31b9ce9a804ed9eff1e940bb70e5e750c89b013a0de54545f8a6b79fcdbee93` |
| active-profiles | [16533705672](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691/artifacts/16533705672) | `2b428bc731906cdd0bfc3d0745f2dac3dcbb458193fae6f16172c0053cdd5a74` |

## Existing measurement contract and historical evidence

Current primary and advanced product thresholds and comparison rules are in
[PRODUCT-TARGETS.md](PRODUCT-TARGETS.md). The existing harness and historical
artifacts use the original strict throughput/P99 observation thresholds; these
remain advanced evidence. A successful workflow or legacy target label is not
a verdict on the new primary metrics. These artifacts and integrity gates are
preserved; the integration above now adds explicit dual-level reporting.

This document records the measurement system and measured runtime work after
merged PR #16. Source changes alone do not establish a throughput target,
production readiness or a performance improvement. Exact executed revisions and observations belong in
[VERIFICATION.md](../VERIFICATION.md) and the PR's GitHub Actions artifacts.

The dedicated [workflow](../.github/workflows/performance.yml) complements the
existing correctness CI. It never replaces authorization, identity, traffic,
resource, cancellation or platform regression gates. See [ADR 0016](adr/0016-performance-lifecycle.md)
for the production design decisions and [ADR 0017](adr/0017-runtime-cost-reduction.md)
for the current measured optimization decisions.

## PR #17–#19 integration measurement boundary

The combined product contains APIKit 0.3.0, Rust 1.95.0 MSRV, the runtime/schema
optimizations and the security-required SQLx 0.9.1 update. The raw active SQLite
fixture also uses SQLx 0.9.1 and explicitly constrains libsqlite3-sys to the
patched 0.40 line. Benchmark member packages inherit the same MSRV; their
`0.0.0` versions identify unpublished measurement executables, while their
path dependencies resolve the combined APIKit 0.3.0 packages.

**The combined product is measured separately in the f9a826f section below.**
The later source-PR sections remain historical evidence, not substitutes for
the integrated measurement. The throughput/P99 acceptance targets remain open.

| Measurement | Reference product | Dependency interpretation |
|---|---|---|
| Public/no optional adapters | Original integration PR #20 main base, `c001c292b458a05eda96ca9e6a4959d29339b39d` | Both measured active graphs retain exact registry pins; the unused SQLx lock differences are recorded |
| Active auth/cache/SQLite/schema | Immutable security-only PR #17 head `f56a625a609195d864c7de05d15f1adadcfacfe2` when the requested base is exactly `c001c292` | Control and combined candidate both use the patched SQLx/SQLite graph; this is not a direct unchanged-main active comparison |
| Equivalent raw active reference | Same candidate workspace and locked SQLx 0.9.1/libsqlite3-sys 0.40.0 | Native Axum remains independent of APIKit; the same bounded workload/parity checks run |
| Enabled-unused optional features | Combined candidate default versus selected feature | Same-job feature cost; cross-job timings are not causal speedup evidence |

PR #17's control changes SQLx 0.8.6 to 0.9.1, libsqlite3-sys 0.30.1 to 0.40.0
and the affected dependency graph, including RSA 0.10.0 on the optional MySQL
line. The SQLx/SQLite security pins are identical in both active managed
variants and raw SQLite. The MySQL/RSA change belongs to all-feature build,
lock and audit coverage; the active SQLite workload does not exercise MySQL.
The security update's effect relative to old-main active SQL is **not measured**
by this comparison. The selection is limited to that exact historical base SHA;
later bases are used directly and unexpected active pin/source/checksum drift
still fails. The job summary, `comparison-basis.json`, baseline audit and each
`build.json` retain the requested and measured revisions.

Only the managed baseline package is built from the copied baseline harness.
The unmeasured copied raw workspace member is removed before Cargo resolution
because its new optional SQLite link cannot coexist with old main's optional
native SQLite link. The raw reference is still built and measured from the
candidate workspace. Both workspace manifests and the narrow reconciliation
are archived. No baseline product source or active dependency pin is rewritten.

## Combined revision measurement — f9a826f

The integrated product measured here is
`f9a826f1b2bbada624464148f6eae1d681f0f933`, from
[run 48627550002](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002).
All nine performance jobs passed, including 23 parser/math tests and the
unchanged locked-resolution and formatting gates. A successful performance
workflow establishes valid execution, not acceptance of the throughput/P99
goals. The allocation reduction is retained, but four of five public
scenarios and active SQLite are outside the raw-Axum bounds; the remaining
raw-relative scenarios are inconclusive.

The checked-out product revision is recorded in every `build.json`; artifact
names use GitHub's synthetic PR merge SHA. A later documentation-only commit
does not change this measured product, its tests, harness, manifests, locks or
workflow. The incomplete earlier integration runs are not substituted for this
run.

These public results compare PR #20's original main base `c001c292`; active results compare
the immutable security-only control `f56a625`. Both active managed variants
and the native SQLite fixture use SQLx 0.9.1 / libsqlite3-sys 0.40.0. The
security update's effect relative to unchanged main's SQLx 0.8.6 is not isolated
by these active results. The comparison boundaries and rejected dependency-drift
conditions above remain in force.

These are release-profile measurements with Rust/Cargo 1.100.1, LLVM 23.1.5
and the recorded Linux runner environment. Builds use `opt-level=3`,
`debug=1` and no target-CPU or LTO override. Rust 1.95.0 is the separately tested
MSRV, not the compiler used to produce these performance samples. Each public
or active comparison uses nine paired five-second trials after two-second
warmups, balanced variant/scenario ordering, two server workers, two client
workers and 16 clients. Optional-feature and runtime-metrics comparisons use
eight paired trials with the same durations. Startup/RSS figures are observed
medians; paired throughput/P99/CPU intervals resample complete trials with
10,000 bootstrap draws and seed 1729, rather than treating requests as
independent experiments. Effect point estimates are medians of paired trial
percentage changes, not ratios of the unpaired medians in the observation
tables.

The classification requires the complete throughput interval to stay above
−3% and the complete P99 interval below +5%. `outside_targets` means at least
one interval lies wholly beyond its limit; `inconclusive` preserves uncertainty.
These are individual exploratory intervals without a multiple-comparison
correction. A feature-versus-default classification does not close the
roadmap's equivalent-Axum performance gate.


### Public lifecycle, resources and runtime metrics

`base` is PR #20's original main revision `c001c292`; `head` is the combined
`f9a826f`. The public audit reports identical active registry graphs and
pins, with source/checksum integrity preserved. The full registry solutions
differ because inactive security-related packages differ: 18 candidate-only
inactive entries and 44 restored baseline inactive entries are recorded.
None of those inactive differences is presented as a measured SQLx effect.

| Variant | Scenario | RPS median [min, max] | P50 / P95 / P99 median ms | Server CPU us/request | Peak sampled RSS MiB | Client CPU % workers |
|---|---|---|---|---|---|---|
| raw | /plaintext, 0 resources | 37683 [34673, 39118] | 0.419 / 0.493 / 0.541 | 27.095 | 4.41 | 99.7 |
| base | /plaintext, 0 resources | 31650 [29928, 34572] | 0.501 / 0.597 / 0.642 | 41.400 | 5.62 | 99.6 |
| head | /plaintext, 0 resources | 33205 [30981, 35616] | 0.477 / 0.564 / 0.616 | 37.950 | 5.43 | 99.6 |
| raw | /json, 0 resources | 37032 [35034, 38906] | 0.430 / 0.496 / 0.544 | 27.865 | 4.39 | 99.8 |
| base | /json, 0 resources | 31584 [29633, 32581] | 0.503 / 0.587 / 0.654 | 42.626 | 5.61 | 99.7 |
| head | /json, 0 resources | 33437 [30517, 35125] | 0.475 / 0.559 / 0.613 | 38.203 | 5.47 | 99.6 |
| raw | /echo, 0 resources | 32802 [32279, 35358] | 0.485 / 0.566 / 0.618 | 36.588 | 4.38 | 99.7 |
| base | /echo, 0 resources | 29924 [28801, 32057] | 0.536 / 0.627 / 0.712 | 47.710 | 5.62 | 99.5 |
| head | /echo, 0 resources | 31586 [29142, 32508] | 0.504 / 0.599 / 0.665 | 45.046 | 5.39 | 99.6 |
| raw | /resources, 0 resources | 37814 [34531, 38904] | 0.422 / 0.494 / 0.547 | 27.700 | 4.39 | 99.7 |
| base | /resources, 0 resources | 31743 [29028, 40694] | 0.501 / 0.591 / 0.657 | 41.994 | 5.59 | 99.4 |
| head | /resources, 0 resources | 32872 [30522, 35531] | 0.482 / 0.565 / 0.619 | 38.995 | 5.46 | 99.7 |
| raw | /resources, 32 resources | 36472 [34639, 38397] | 0.439 / 0.503 / 0.548 | 28.147 | 4.39 | 99.7 |
| base | /resources, 32 resources | 33208 [29536, 34743] | 0.480 / 0.581 / 0.627 | 40.620 | 5.67 | 99.6 |
| head | /resources, 32 resources | 32089 [31195, 35433] | 0.493 / 0.575 / 0.623 | 39.635 | 5.48 | 99.7 |

**Paired candidate effects against main and raw Axum:**

| Candidate / reference | Scenario | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] | Target observation |
|---|---|---|---|---|---|
| head / raw | /plaintext, 0 resources | -12.10 [-15.04, -4.45] | +12.59 [+6.33, +19.97] | +42.02 [+31.48, +43.44] | outside_targets |
| head / base | /plaintext, 0 resources | +6.18 [-4.43, +9.89] | -4.59 [-10.84, +7.79] | -10.96 [-12.93, -1.49] | inconclusive |
| head / raw | /json, 0 resources | -7.91 [-15.08, -5.94] | +12.56 [+8.63, +17.43] | +36.21 [+32.28, +42.19] | outside_targets |
| head / base | /json, 0 resources | +8.45 [+3.39, +10.69] | -5.27 [-9.17, +1.97] | -10.89 [-13.59, -9.55] | within_targets |
| head / raw | /echo, 0 resources | -3.82 [-15.45, -2.97] | +8.11 [+3.69, +19.69] | +22.92 [+17.37, +33.95] | inconclusive |
| head / base | /echo, 0 resources | +4.03 [-1.47, +8.47] | -6.28 [-9.79, -1.76] | -7.31 [-9.41, +1.41] | within_targets |
| head / raw | /resources, 0 resources | -11.61 [-15.51, -9.79] | +11.68 [+9.70, +17.75] | +42.07 [+35.99, +45.89] | outside_targets |
| head / base | /resources, 0 resources | +4.44 [+0.19, +8.43] | -8.30 [-11.90, -1.67] | -7.49 [-9.74, -5.77] | within_targets |
| head / raw | /resources, 32 resources | -8.14 [-16.86, -4.12] | +9.63 [-0.39, +19.39] | +37.65 [+32.34, +48.05] | outside_targets |
| head / base | /resources, 32 resources | +1.28 [-6.06, +7.95] | -4.61 [-8.34, +4.63] | -3.20 [-9.54, -0.75] | inconclusive |

The main-relative `/json` and zero-resource throughput intervals favor the
candidate, and the zero-resource P99 and CPU/request intervals also favor it.
Against raw Axum, plaintext, JSON and both resource scenarios are outside the
strict target; echo remains inconclusive. These outcomes keep the overall
<3% throughput-loss / <5% P99-increase acceptance **open**.

**DHAT allocation slopes:**

| Variant | Path | Resources | Allocations/request | Allocated bytes/request |
|---|---|---|---|---|
| raw | /resources | 0 | 46.000 | 13096.000 |
| base | /resources | 0 | 62.000 | 19220.000 |
| head | /resources | 0 | 52.000 | 16922.000 |
| raw | /resources | 32 | 46.000 | 13096.000 |
| base | /resources | 32 | 62.000 | 19220.000 |
| head | /resources | 32 | 52.000 | 16922.000 |

The resource request removes 10 allocations (16.13%) and 2,298 allocated bytes
(11.96%) relative to main. The zero/32-resource slopes are identical, retaining
the earlier registry optimization. The combined 52 allocations / 16,922 bytes
still exceed raw Axum's 46 / 13,096, so the reductions do not imply zero
framework cost.

**Separate Callgrind instruction slopes, zero resources:**

| Variant | Path | Marginal instructions/request |
|---|---|---|
| raw | /resources | 27736.6 |
| base | /resources | 48860.2 |
| head | /resources | 43898.8 |

The current-head simulated-instruction slope is 10.15% below main. It remains
58.27% above raw Axum; this profile is not a CPU-cycle or latency estimate.

**Fresh-process startup observations:**

| Variant | Scenario | Process to listen median ms | Application initialization median ms | Ready RSS median MiB | Ready lifetime peak median MiB |
|---|---|---|---|---|---|
| raw | /plaintext, 0 resources | 1.326 | 0.220 | 3.73 | 3.73 |
| base | /plaintext, 0 resources | 1.482 | 0.351 | 4.72 | 4.72 |
| head | /plaintext, 0 resources | 1.475 | 0.329 | 4.70 | 4.70 |
| raw | /json, 0 resources | 1.332 | 0.221 | 3.72 | 3.72 |
| base | /json, 0 resources | 1.481 | 0.350 | 4.70 | 4.70 |
| head | /json, 0 resources | 1.474 | 0.338 | 4.68 | 4.68 |
| raw | /echo, 0 resources | 1.343 | 0.212 | 3.73 | 3.73 |
| base | /echo, 0 resources | 1.481 | 0.352 | 4.72 | 4.72 |
| head | /echo, 0 resources | 1.472 | 0.344 | 4.68 | 4.68 |
| raw | /resources, 0 resources | 1.322 | 0.215 | 3.72 | 3.72 |
| base | /resources, 0 resources | 1.486 | 0.350 | 4.70 | 4.70 |
| head | /resources, 0 resources | 1.461 | 0.337 | 4.68 | 4.68 |
| raw | /resources, 32 resources | 1.365 | 0.229 | 3.72 | 3.72 |
| base | /resources, 32 resources | 1.670 | 0.522 | 4.77 | 4.77 |
| head | /resources, 32 resources | 1.637 | 0.496 | 4.76 | 4.76 |

The paired job's raw/main/head stripped executables are 1,601,264 /
2,836,152 / 2,822,840 bytes, with 59 / 82 / 82 normal/build packages.
Independent optional-feature jobs record a 2,821,976-byte default executable;
both observations and their binary hashes are retained. Size deltas are
calculated within the corresponding job, not by mixing these build contexts.

**Exercised in-process metrics, separate eight-pair comparison:**

| Variant | Scenario | RPS median [min, max] | P50 / P95 / P99 median ms | Server CPU us/request | Peak sampled RSS MiB | Client CPU % workers |
|---|---|---|---|---|---|---|
| head | /json, 0 resources | 33420 [31794, 34733] | 0.476 / 0.559 / 0.601 | 38.485 | 5.41 | 99.7 |
| head-metrics | /json, 0 resources | 32202 [29843, 35241] | 0.495 / 0.586 / 0.622 | 39.801 | 5.48 | 99.7 |

| Candidate / reference | Scenario | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] | Target observation |
|---|---|---|---|---|---|
| head-metrics / head | /json, 0 resources | -3.49 [-6.14, +0.30] | +3.54 [-1.95, +8.04] | +4.03 [+2.06, +7.05] | inconclusive |

Metrics record a +4.03% CPU/request point effect with a positive interval;
throughput/P99 target classification remains inconclusive. This is exercised
in-process observation cost, separate from enabling a feature without using it.


### Active auth, cache, SQLite and schema

This job passed on the exact combined product and immutable PR #17 control.
The audit reports identical active registry graphs, registry releases,
sources and checksums, with no active additions, removals or pin drift.
The control/head package counts are both 189 (raw: 180). Their stripped
executables are 13,453,088 / 13,428,256 bytes; the raw executable is
11,773,056 bytes. Differing lock digests reflect the recorded path-package
and unmeasured-workspace reconciliation, not permitted active dependency drift.

| Variant | Scenario | RPS median [min, max] | P50 / P95 / P99 median ms | Server CPU us/request | Peak sampled RSS MiB | Client CPU % workers |
|---|---|---|---|---|---|---|
| raw | /auth, 0 resources | 55257 [48715, 62824] | 0.284 / 0.332 / 0.442 | 17.336 | 11.89 | 99.7 |
| control | /auth, 0 resources | 46965 [43664, 51452] | 0.337 / 0.387 / 0.446 | 27.745 | 13.38 | 99.5 |
| head | /auth, 0 resources | 48615 [47343, 51975] | 0.325 / 0.379 / 0.481 | 25.889 | 12.84 | 99.5 |
| raw | /cache, 0 resources | 54731 [53798, 62975] | 0.288 / 0.336 / 0.419 | 17.006 | 11.99 | 99.7 |
| control | /cache, 0 resources | 49646 [45519, 53144] | 0.314 / 0.378 / 0.452 | 25.518 | 13.43 | 99.6 |
| head | /cache, 0 resources | 50836 [47092, 55142] | 0.313 / 0.361 / 0.417 | 24.110 | 13.06 | 99.6 |
| raw | /sql, 0 resources | 13769 [13459, 14072] | 1.144 / 1.261 / 1.445 | 89.306 | 12.60 | 43.3 |
| control | /sql, 0 resources | 12540 [12123, 13184] | 1.269 / 1.422 / 1.635 | 101.810 | 14.25 | 40.5 |
| head | /sql, 0 resources | 12935 [12357, 13068] | 1.233 / 1.370 / 1.606 | 98.604 | 13.89 | 40.6 |
| raw | /schema, 0 resources | 51862 [46862, 55446] | 0.306 / 0.354 / 0.407 | 23.816 | 11.96 | 99.6 |
| control | /schema, 0 resources | 47801 [45548, 49997] | 0.331 / 0.388 / 0.489 | 28.998 | 13.30 | 99.5 |
| head | /schema, 0 resources | 49025 [45570, 53089] | 0.323 / 0.378 / 0.427 | 26.981 | 13.04 | 99.5 |

**Paired candidate effects, with the reference named explicitly:**

| Candidate / reference | Scenario | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] | Target observation |
|---|---|---|---|---|---|
| head / raw | /auth, 0 resources | -10.28 [-20.52, -0.57] | +7.49 [-21.28, +61.80] | +47.00 [+39.51, +56.98] | inconclusive |
| head / control | /auth, 0 resources | +3.63 [+0.01, +8.35] | +0.84 [-22.10, +20.47] | -6.69 [-7.86, -1.34] | inconclusive |
| head / raw | /cache, 0 resources | -9.43 [-15.96, -0.70] | +8.52 [-3.65, +20.97] | +44.01 [+37.62, +48.33] | inconclusive |
| head / control | /cache, 0 resources | +3.89 [-4.34, +19.78] | -8.74 [-23.48, +3.25] | -5.53 [-14.53, +0.33] | inconclusive |
| head / raw | /sql, 0 resources | -7.31 [-10.02, -5.13] | +3.96 [-22.98, +22.66] | +11.54 [+8.47, +14.01] | outside_targets |
| head / control | /sql, 0 resources | +0.78 [-0.29, +4.17] | -1.59 [-30.53, +10.84] | -1.41 [-4.49, +0.63] | inconclusive |
| head / raw | /schema, 0 resources | -4.25 [-7.39, -2.04] | +4.07 [-1.55, +10.36] | +12.10 [+9.67, +14.69] | inconclusive |
| head / control | /schema, 0 resources | +2.08 [-0.92, +10.86] | -13.33 [-25.25, -0.80] | -9.06 [-9.66, -3.89] | within_targets |

Schema's P99 and CPU/request intervals favor the combined product over the
patched control; authentication's CPU/request interval also favors it.
The schema-versus-control sample lies within the observational bounds.
Against equivalent raw Axum, SQLite throughput is outside the target and the
other three workloads remain inconclusive. In particular, the raw-relative
auth/cache throughput point losses are retained, not replaced by the favorable
control-relative points. None of these results measures the SQLx security
upgrade's cost against old main.

**Allocation slopes at zero registered resources:**

| Path | Raw allocations / bytes per request | Security control allocations / bytes per request | Combined allocations / bytes per request |
|---|---:|---:|---:|
| /auth | 52.998 / 13271.936 | 81.992 / 21264.040 | 65.000 / 18613.000 |
| /cache | 46.078 / 14056.690 | 60.082 / 21064.904 | 50.082 / 18758.904 |
| /sql | 61.964 / 22645.752 | 75.972 / 32621.840 | 66.010 / 30331.072 |
| /schema | 95.000 / 18110.360 | 100.000 / 23307.000 | 80.992 / 20524.040 |

**Separate schema Callgrind profile:**

| Variant | Path | Marginal instructions/request |
|---|---|---|
| raw | /schema | 63287.1 |
| control | /schema | 77112.0 |
| head | /schema | 72182.6 |

The schema instruction slope is 6.39% lower than the security control,
while remaining above raw Axum. Startup observations use a fresh process for
every trial and prepare the complete active route set:

| Variant | Scenario | Process to listen median ms | Application initialization median ms | Ready RSS median MiB | Ready lifetime peak median MiB |
|---|---|---|---|---|---|
| raw | /auth, 0 resources | 2.606 | 1.241 | 11.20 | 11.20 |
| control | /auth, 0 resources | 3.173 | 1.766 | 12.38 | 12.38 |
| head | /auth, 0 resources | 2.944 | 1.532 | 12.11 | 12.11 |
| raw | /cache, 0 resources | 2.668 | 1.246 | 11.20 | 11.20 |
| control | /cache, 0 resources | 3.150 | 1.770 | 12.40 | 12.40 |
| head | /cache, 0 resources | 2.866 | 1.506 | 12.18 | 12.18 |
| raw | /sql, 0 resources | 2.570 | 1.217 | 11.18 | 11.18 |
| control | /sql, 0 resources | 3.131 | 1.762 | 12.31 | 12.31 |
| head | /sql, 0 resources | 2.909 | 1.494 | 12.26 | 12.26 |
| raw | /schema, 0 resources | 2.612 | 1.233 | 11.22 | 11.22 |
| control | /schema, 0 resources | 3.172 | 1.764 | 12.21 | 12.21 |
| head | /schema, 0 resources | 2.923 | 1.481 | 12.15 | 12.15 |

For the schema trial group, observed application initialization changes from
1.764 to 1.481 ms and process-to-listen from 3.172 to 2.923 ms. These medians
support reporting the preparation cost separately; no confidence-qualified
startup or total-memory reduction is inferred from them.


### Enabled but unused features and build cost

Each row below comes from its own job's default/enabled pair. Cross-job
throughput, startup or build-time differences are not causal comparisons.
The schema-only fixture leaves schema compilation uninstalled on its public
routes, while the enabled dependency is still compiled. Its 528,328-byte
increment is nonzero. The all-feature executable also links the explicitly
supported active-adapter branch and its schema compiler, so its complete
11,817,416-byte increment is not an unused-only library cost.

| Feature | Normal/build packages | Stripped bytes | Extra stripped bytes versus default |
|---|---:|---:|---:|
| Default | 82 | 2,821,976 | — |
| prometheus | 82 | 2,826,112 | +4,136 |
| cache-memory | 97 | 2,839,824 | +17,848 |
| auth-jwt | 128 | 2,849,384 | +27,408 |
| http-client | 126 | 2,921,808 | +99,832 |
| schema-validation | 122 | 3,350,304 | +528,328 |
| all | 269 | 14,639,392 | +11,817,416 |

| Enabled feature / same-job default | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] | Sample classification |
|---|---:|---:|---:|---|
| prometheus | +0.39 [-5.82, +6.84] | -3.33 [-6.22, +12.04] | -2.49 [-9.00, +10.10] | inconclusive |
| cache-memory | +2.14 [-0.28, +6.16] | -1.42 [-6.92, +0.41] | +0.93 [-1.21, +6.25] | within_targets |
| auth-jwt | +5.08 [-9.26, +12.35] | -6.40 [-17.16, +12.25] | +1.43 [-6.92, +8.37] | inconclusive |
| http-client | -3.28 [-8.82, -0.14] | +5.46 [+1.02, +10.71] | +3.35 [+0.48, +5.73] | inconclusive |
| schema-validation | +1.40 [+0.11, +4.43] | -2.59 [-9.01, -0.80] | +0.73 [-2.37, +4.76] | within_targets |
| all | -1.16 [-6.82, +2.13] | +2.63 [-0.73, +14.91] | +4.84 [-0.85, +7.90] | inconclusive |

The HTTP-client sample retains its negative throughput and positive P99/CPU
effects. The cache-memory and schema-only samples lie within the observational
bounds against their own defaults; the other four remain inconclusive.
No universal optional-feature speedup or zero-cost claim follows. The clients
used about 99.5–99.7% of their assigned CPU budget in these jobs, which further
limits capacity claims.

| Enabled feature | Process-to-listen ms, default → enabled | Application initialization ms, default → enabled | Ready RSS MiB, default → enabled |
|---|---:|---:|---:|
| prometheus | 1.367 → 1.394 | 0.338 → 0.345 | 4.70 → 4.68 |
| cache-memory | 1.325 → 1.346 | 0.300 → 0.309 | 4.89 → 4.84 |
| auth-jwt | 1.422 → 1.435 | 0.373 → 0.373 | 4.70 → 4.65 |
| http-client | 1.467 → 1.502 | 0.379 → 0.380 | 4.67 → 4.66 |
| schema-validation | 1.324 → 1.357 | 0.323 → 0.315 | 4.90 → 4.95 |
| all | 1.529 → 1.911 | 0.357 → 0.407 | 4.64 → 7.29 |

The default/all-feature job observed loaded sampled RSS medians of 5.41 /
9.00 MiB, in addition to the readiness figures above. Build observations below
retain the cache and build-order effects: a default build happens before its
optional build and can populate artifacts that the second build reuses.
The RSS field is the maximum completed compiler child's usage, not the
concurrent process tree or total build memory. These numbers establish neither
a controlled cold-build improvement nor a cold-build regression.

| Feature | Cached build seconds, default → enabled | Maximum completed compiler-child RSS bytes, default → enabled |
|---|---:|---:|
| prometheus | 24.038 → 8.705 | 382,345,216 → 398,680,064 |
| cache-memory | 25.565 → 10.301 | 380,055,552 → 449,961,984 |
| auth-jwt | 23.026 → 16.025 | 381,091,840 → 445,575,168 |
| http-client | 24.761 → 14.793 | 381,181,952 → 421,285,888 |
| schema-validation | 25.519 → 20.164 | 379,502,592 → 629,239,808 |
| all | 25.331 → 53.088 | 381,730,816 → 1,189,556,224 |


### Current-run provenance and artifacts

The managed fixture source hash is
`73061a737d23a9341618a479f0ae2de958857de6fa95f1a6f136042bd2fc1f3d`
on both managed revisions; the native fixture source hash is
`50e9bb6013c800dfac38154365c9a023d4efa7dc3026dbc110890c7cf1653120`.
The managed/raw fixture manifest hashes are respectively
`f1539fa067bbe3fe02d20cf5f6a3e7594c727bff2e00186424f6d7dccfef2f53` /
`cf977fc75fd0d5c9f0fb273651f292011a17025a87077188b09ca4763a6ac503`.

| Executed graph | Cargo.lock SHA-256 |
|---|---|
| Candidate and native reference | `fbdd3c77478ef47e52b802d467e5e718b388f79af87dfc52fd632bf9a190e7f5` |
| Public main after recorded workspace reconciliation | `f89f1bfa800db3c540fc4a0c644030273a8d2444edae9f07c6127e924c6a76cc` |
| Active security control after recorded workspace reconciliation | `b168bbf80888a53f13e5eacf12cf05214b6c3e6d72b6714edd886471ce67f8ac` |

| Measured executable | Unstripped executable SHA-256 |
|---|---|
| Public raw | `561133ada57ca4722706306d844cb44eea39775598a474c3f944a06f20aeb593` |
| Public main | `98abe9b0fc14e2b2b35478d0d80a7729e54cadbba26c1804279439c44624d837` |
| Public combined | `d944bcbdeae4fd96eee17ab668677252373b3d196b589682079b2496a8afb87b` |
| Active raw | `e637341cbcd8a1618d25128922690e62e3b44dd4a09744eae724e731c9a9dbf3` |
| Active security control | `f330719706511c99ec8ef500844b6d4a856d52797574b3e64a3bdbea8c6cd63b` |
| Active combined | `196c27f621dfb8f3f61d302b2424f134324a54d6ab743c561ee8f18b3d8a54c1` |

All 11 upload-reported ZIP digests below match GitHub's artifact metadata
for run 48627550002 and head `f9a826f`. This is a log/metadata cross-check,
not a claim of separately downloading and rehashing the ZIP bytes.
The artifacts retain complete trial observations, environment records, exact
build commands and flags, dependency graphs, both baseline manifests/locks,
allocation stacks and instruction call trees. Current-head aggregate tables
above come from the completed job logs and generated summaries.

| Current-run evidence | Artifact | GitHub-published ZIP SHA-256 |
|---|---|---|
| Public runtime, metrics, startup and build | [16450040435](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16450040435) | `a1bc79bece2f6f67c1375bcb997c4e251434f9e6c8ed5804d71ca9d45d8bb840` |
| Public DHAT allocations and stacks | [16448932291](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16448932291) | `85ffa0dbe8bcff40d8859f05743956154f14f54a904fece021204e24204121a6` |
| Public Callgrind instructions and call trees | [16450250456](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16450250456) | `1bcf6d2dbdd63e92698d75715e6c2edcbbdf9341d831795251d8dcf544b18b09` |
| Active runtime, startup, build and baseline audit | [16448641890](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16448641890) | `707ce5772059c004a9cd2e436dfaddb93d7c05a4af9e1da2752eae3398469a65` |
| Active DHAT and Callgrind profiles | [16447497492](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16447497492) | `a15afcee79c6c22e6b62fd8e3cfb3bcd4d20404ffe565608728925665ca83dd6` |
| Optional Prometheus | [16445388973](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16445388973) | `1074d358a1428b6e6258e6be161436c041fc4720f9ca2ff80ab61552e608a417` |
| Optional memory cache | [16444719841](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16444719841) | `3124baaebf4d3f449312d90c0034d21a7c34daa788087f2f79385a043428908b` |
| Optional JWT | [16446237923](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16446237923) | `d934a6335d0669889b34287e00afb1e4fd454084601e377aa77c93bf4975b148` |
| Optional HTTP client | [16446830667](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16446830667) | `82b16bc709b369cbc835f8bf9c728d2e5015744eacb0c57397471d08c7b08ae5` |
| Optional schema validation | [16447475015](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16447475015) | `150a97da6340a4eacf1629bf1df37f0a47d557445eddc3bc3683ce7100e2fb7d` |
| All features | [16446830814](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002/artifacts/16446830814) | `b124b40bd57da63333caae73eb59cff11498d537b3fc1302efcd8f56f5c7f45e` |


### Interpretation and remaining acceptance

Allocation and simulated-instruction slopes are observations of the executed
profiles. They are not RSS, CPU cycles or uninstrumented request latency.
Public DHAT uses N=2,000 / 2N=4,000 requests; active DHAT uses N=500 /
2N=1,000. Public Callgrind uses N=500 / 2N=1,000, while the active quick
Callgrind profile covers `/schema` at N=250 / 2N=500. Every instrumented
process uses 100 identical warmup requests and one keepalive client. Fixed
startup allocations, cancellation-tree operations and per-stack attributions
remain in the archived raw profiles; earlier source-PR attributions are not
relabelled as freshly inspected current-head call graphs.

The shared-runner driver is closed-loop and can be client-limited; it has
coordinated-omission bias and does not establish an independent maximum server
capacity or an overload SLO. CPU models and complete environment records are
archived separately for each job. Individual intervals are exploratory, and
the fixed trial count is retained even when a sample is unfavorable.

The active performance fixture covers API-key authentication, a warmed memory
cache, native SQLite and request/response schema validation. It does not
benchmark the reference application's complete traffic/idempotency stack,
live PostgreSQL/Redis load, TLS, HTTP/2 or a telemetry exporter. The separate
real reference acceptance on this same product revision protects composed
correctness, including ordinary-worker cache-loader drop/stack behavior; it
does not extend these microbenchmarks' capacity claims.

Dedicated hardware, an independent-capacity/open-loop generator, longer runs
and production-duration soak remain open. Neither the combined performance
target nor the reference application's 80% infrastructure-code-reduction
target is declared complete. No security, cancellation, resource, schema or
lockfile gate was weakened to obtain these measurements.

The remaining sections preserve historical source-PR observations. They are
not additional measurements of `f9a826f`.

## Measured follow-up — 9bb3ef4

Candidate `9bb3ef4ac1071cfce33ff582c7285d3fcb7a40d6` adds only optimizations
supported by the first candidate's profiles below. The immutable previous main
remains `c001c292`; [performance run 48571747822](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822)
reuses the same executable harness and dependency pins for raw/main/head.

### Public request cost and runtime

The completed run passes all nine performance jobs. Together with 51 Rust jobs
and the Contract/SDK job, the measured product revision passes **61/61** checks.
The public allocation slopes are identical for zero and 32 registered handles:

| `/resources` measurement | Native Axum | Main c001c292 | Candidate 9bb3ef4 |
|---|---:|---:|---:|
| Allocations/request, 0 and 32 handles | 46 | 62 | 52 |
| Allocated bytes/request, 0 and 32 handles | 13,096 | 19,220 | 16,922 |
| Simulated instructions/request, 0 handles | 27,743.752 | 48,474.246 | 43,312.588 |

The candidate removes 10 allocations (16.13%) and 2,298 allocated bytes (11.96%)
per resource request. Separate Callgrind profiles show 10.65% fewer simulated
instructions than main. These are allocator/instruction observations, not RSS,
CPU cycles or release-latency estimates. The unchanged resource-count slope
confirms that the earlier registry optimization is retained.

Direct `FromFn` request-future allocation shrinks from 4,928 to 3,432 bytes in
the public fixture and from 5,840 to 4,344 bytes in the active fixture: one
allocation in each case. The inline managed body grows from 280 to 464 bytes
while removing its three separately allocated timer/waiter objects. Tower
`clone_box`-bearing stacks still account for 13 allocations/request, but their
allocated bytes fall from 704 to 304. Native service/body dispatch remains.
The named cancellation-tree handle increment/decrement call slopes change
9/11 to 6/7, child creation 1 to 0, while cancellation checks/calls remain 9/2.
These are specific call-target counts, not counts of all Arc/lock operations
or a contention measurement.

The public runtime job used AMD EPYC 9V45, four logical CPUs, two client and
two server workers, 16 clients, two-second warmup and nine five-second trials.
Every measured response passed validation. Maximum client-start lag was
1.286 ms; client workers used about 99.6–99.8% of their assigned CPU budget.
The closed-loop rates therefore do not establish maximum server capacity.
Tables use medians of paired trial percentage changes and individual 95%
bootstrap intervals; they are not ratios of unpaired medians.

**Candidate versus previous main:**

| Workload | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] |
|---|---:|---:|---:|
| `/plaintext` | -1.05 [-10.56, +5.82] | -2.63 [-21.26, +57.11] | -1.44 [-5.87, +5.16] |
| `/json` | -2.88 [-6.24, +1.32] | +8.20 [-2.89, +42.18] | -1.29 [-4.72, +2.02] |
| `/echo` | -1.02 [-4.40, +1.72] | +12.67 [-17.40, +17.01] | -2.42 [-5.80, -1.00] |
| `/resources`, 0 handles | -0.90 [-5.84, +9.30] | -3.66 [-15.74, +24.04] | -5.22 [-8.07, +4.81] |
| `/resources`, 32 handles | -2.68 [-7.11, +5.91] | +4.74 [-2.67, +19.53] | -2.63 [-6.87, +3.66] |

All public throughput/P99 target comparisons with main are inconclusive. Only
the echo CPU/request interval in this public sample lies wholly below zero.
Allocation reduction must not be presented as universal throughput improvement.

**Candidate versus equivalent native Axum:**

| Workload | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] | Target observation |
|---|---:|---:|---:|---|
| `/plaintext` | -12.66 [-18.56, -8.55] | +17.52 [-12.29, +68.47] | +46.73 [+37.60, +51.98] | outside targets |
| `/json` | -4.96 [-9.80, -1.18] | +7.18 [-20.08, +58.57] | +35.41 [+32.49, +41.66] | inconclusive |
| `/echo` | -6.68 [-12.00, -3.75] | +21.19 [-1.79, +37.84] | +17.67 [+13.93, +21.33] | outside targets |
| `/resources`, 0 handles | -10.90 [-19.47, -0.70] | +13.74 [-16.49, +35.71] | +38.26 [+35.67, +44.19] | inconclusive |
| `/resources`, 32 handles | -9.51 [-13.22, -2.43] | +9.41 [+0.62, +18.74] | +41.49 [+32.80, +44.91] | inconclusive |

Plaintext and echo miss the throughput target in this sample; the remaining
public results are inconclusive. None closes the roadmap acceptance gate.

### Active adapters, schema and application startup

The active job compared the same raw/main/head harness on one AMD EPYC 7763,
four-logical-CPU runner, with the same worker/client/trial settings as above.
The four routes exercise real API-key authentication, a Moka data-cache hit,
a private single-connection SQLite SELECT, and bounded JSON request/response
validation. All resources coexist; each route performs its named operation.
This is not a remote database, HTTP response cache, or JWT/OIDC benchmark.

Separate DHAT N=500 / 2N=1,000 processes, after 100 warmup requests, give:

| Active workload | Raw allocations / bytes per request | Main allocations / bytes per request | Candidate allocations / bytes per request |
|---|---:|---:|---:|
| API-key authentication | 52.996 / 13,272.740 | 82 / 21,277 | 64.990 / 18,599.992 |
| Moka data-cache hit | 46.076 / 14,058.374 | 60.082 / 21,064.904 | 50.082 / 18,758.904 |
| SQLite SELECT | 65.926 / 18,268.016 | 79.970 / 26,394.584 | 69.898 / 24,077.400 |
| JSON request/response validation | 94.998 / 18,110.942 | 99.992 / 23,294.040 | 81 / 20,537 |

Fractional differences retain background process noise rather than rounding it
away. Schema simulated instructions/request are 62,981.520 / 76,342.208 /
72,028.092 for raw/main/head: 5.65% below main, not a CPU-cycle measurement.

Independent recorded-stack inspection confirms the nine targeted schema
allocations / 464 bytes are gone for valid JSON with lowercase media: request
and response media normalization, the response lookup-key clone and both
heap document worklists. Mixed-case media still allocates when normalization
requires it. Bounded body reads, JSON parsing, typed extraction and rebuilt
response ownership remain. The coordinator's principal clone falls from four
allocations / 328 bytes to zero; the authenticator's owned return and native
Extension extractor each retain their four allocations / 328 bytes.

**Candidate versus previous main:**

| Workload | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] |
|---|---:|---:|---:|
| `/auth` | +2.58 [-2.35, +5.96] | -4.80 [-28.02, -1.59] | -5.07 [-8.51, +0.85] |
| `/cache` | +6.48 [+1.84, +14.64] | -6.22 [-16.83, -0.90] | -7.05 [-16.40, -5.42] |
| `/sql` | +1.45 [-1.30, +9.55] | -0.40 [-3.85, +3.97] | -2.33 [-9.89, -1.33] |
| `/schema` | -5.21 [-6.40, +8.04] | -5.50 [-39.42, -0.04] | +3.15 [-8.35, +7.93] |

The cache and SQLite CPU/request intervals favor the candidate. Authentication
and schema CPU effects remain inconclusive. Schema's throughput point estimate
is negative and its CPU/request point estimate positive; neither interval
establishes a regression or improvement. Heap savings do not justify a universal
schema speedup claim. All intervals are exploratory and are not corrected for
multiple comparisons.

**Candidate versus equivalent native Axum:**

| Workload | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] | Target observation |
|---|---:|---:|---:|---|
| `/auth` | -9.91 [-13.84, -7.20] | +12.05 [+8.02, +22.36] | +38.45 [+33.89, +44.83] | outside targets |
| `/cache` | -8.74 [-14.14, -5.04] | +10.34 [-0.71, +19.45] | +29.80 [+17.38, +35.38] | outside targets |
| `/sql` | -5.40 [-13.75, +7.37] | +1.26 [-23.30, +7.63] | +14.09 [+2.76, +25.11] | inconclusive |
| `/schema` | -2.26 [-12.45, +4.84] | +4.86 [-0.04, +13.33] | +14.76 [+5.22, +25.06] | inconclusive |

Authentication and cache remain outside the roadmap targets; SQLite and schema
are inconclusive. Main comparisons cannot substitute for Axum acceptance.
All measured responses passed validation. Maximum client-start lag was 1.281 ms;
non-SQL client workers used about 99.3–99.7% of their budget, versus about
42.5–42.9% for SQLite. The same capacity limitation applies here.

The active application is initialized 36 times per variant across the four
scenarios. Pooled initialization/ready medians and build measurements are:

| Active fixture measurement | Raw Axum | Main c001c292 | Candidate 9bb3ef4 |
|---|---:|---:|---:|
| Application initialization median, ms | 1.3624 | 2.1419 | 1.6481 |
| Process-to-listen median, ms | 2.8094 | 3.5987 | 3.1099 |
| Ready RSS median, bytes | 11,483,136 | 13,094,912 | 13,056,000 |
| Stripped binary, bytes | 11,765,376 | 13,387,168 | 13,372,384 |
| Normal/build package count | 175 | 184 | 184 |

The application initialization median is 23.05% below main in this same job;
there is no bootstrap startup claim. Recorded `PreparedValidation::new` stacks
fall from 4,195 allocations / 438,435 bytes to 521 / 59,876, unchanged between
the N and 2N processes. The canonical problem-validator initialization predicate
falls from 3,507 / 367,115 to 187 / 24,616. These fixed startup groups overlap
and must not be summed; recorded stack depth also limits transitive attribution.
They support the preparation-reuse mechanism without equating allocated bytes
with total startup RSS or all compiler work.

### Optional schema compiler reachability

The schema-only job excludes the active-fixture branch. The compiler is built
as an enabled Cargo dependency but is not installed on these public routes.

| Stripped binary measurement, bytes | Before factory, 6e2c7b9 | Follow-up, 9bb3ef4 |
|---|---:|---:|
| Default fixture | 2,825,552 | 2,821,960 |
| `schema-validation` enabled, unused | 9,993,272 | 3,350,952 |
| Same-job optional increment | 7,167,720 | 528,992 |

The optional increment is 6,638,728 bytes (92.62%) smaller. Normal/build package
counts remain 82 / 122 for default/schema. This is a measured linker-reachability
benefit, not removal of supported validation or evidence of less Cargo dependency
compilation. In the follow-up's same-job comparison, ready RSS is 4.711 / 4.801
MiB and loaded sampled peak RSS is 5.477 / 5.535 MiB. Application initialization
is 0.369 / 0.371 ms. Its throughput change is -1.11% [-4.35, +2.22] and P99 change
+1.93% [-19.43, +23.52], hence the runtime target observation is inconclusive.
Cross-run timing or RSS changes are not used as a causal speedup estimate.

Independent symbol inspection of the archived unstripped binaries corroborates
that mechanism: the first binary retains `PreparedValidation::new`, the local
schema compile entry, jsonschema's internal compiler and draft meta-validators;
those symbols are absent from the follow-up's enabled-unused binary. Runtime
validation/drop symbols remain. Its `.text` changes from 6,918,528 to 2,134,080
bytes and `.rodata` from 602,836 to 139,836. This is evidence about unused-feature
linking; active schema correctness is supplied by the separate regression and
active-fixture runs. Both builds have identical harness/lock hashes, toolchain
1.100.1/LLVM 23.1.5 and release flags.

The schema job's cached build times are 21.507 / 25.261 seconds and maximum
completed compiler-child RSS is 382,349,312 / 629,850,112 bytes. Those values
retain cache/order effects and are not whole-process-tree memory or a controlled
cold-build comparison. Cargo timing HTML and dependency graphs are archived.

All six optional feature jobs passed. Their stripped bytes and package counts
are listed independently; each job has its own default comparison and runner:

| Feature | Normal/build packages | Stripped binary bytes |
|---|---:|---:|
| Default | 82 | 2,821,960 |
| Prometheus | 82 | 2,825,248 |
| Memory cache | 97 | 2,839,840 |
| JWT | 128 | 2,849,384 |
| HTTP client | 126 | 2,921,808 |
| Schema validation | 122 | 3,350,952 |
| All features | 283 | 14,549,536 |

The all-feature fixture contains the explicit active-adapter branch, including
schema compiler installation, even when launched without `--active`; its full
size is not an unused-only library increment and is not expected to lose that
compiler. Full manifests, locks and hashes preserve this distinction.

[Schema-only artifact 16418496871](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16418496871)
matched ZIP SHA-256 `5ea32f8cba441f1ff549c0e0db7298cdea0d5931656be67c5741d93e09fccab2`.

### Final provenance and acceptance boundary

The managed active harness SHA-256 is
`73061a737d23a9341618a479f0ae2de958857de6fa95f1a6f136042bd2fc1f3d` on
both product revisions; raw harness SHA-256 is
`50e9bb6013c800dfac38154365c9a023d4efa7dc3026dbc110890c7cf1653120`.
The candidate/raw workspace lock is
`87bddfa0f7440c5c01e8678924ec2fbb50f34051c29c21be6562a95d353fa82e`,
and the baseline-reconciled lock is
`5776ba3502976300de844414a25d16e0bb51de7f238247ced2e865153b2ef7e3`.
Common registry versions, sources and checksums are unchanged. Both real locks,
active dependency graphs, source/binary hashes, complete samples and profiles
are archived; no earlier runner's timing is used to estimate this code change.

| Final evidence from run 48571747822 | Artifact |
|---|---|
| Public runtime, startup and build provenance | [16418809537](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16418809537) |
| Public allocation totals and stacks | [16419961504](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16419961504) |
| Public Callgrind instructions and call trees | [16420227188](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16420227188) |
| Active runtime, startup and build provenance | [16419630738](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16419630738) |
| Active allocation and instruction profiles | [16420200449](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16420200449) |

All eleven final ZIP digests, including the six feature jobs, were verified
against GitHub metadata and are recorded in [VERIFICATION](../VERIFICATION.md).
The measured allocation, startup and unused-feature linking reductions are
accepted for this bounded increment. The strict <3% throughput-loss / <5% P99
increase targets against Axum remain **open**: public plaintext/echo and active
auth/cache miss them; the remaining workloads are inconclusive. Dedicated
hardware, an independent-capacity/open-loop load generator and longer runs
remain necessary before a production performance acceptance claim. No gate,
authorization, cancellation check, response owner or resource limit was relaxed.

## Current runtime-cost increment — main baseline c001c292

The immutable baseline is `c001c292b458a05eda96ca9e6a4959d29339b39d`, the PR #16
merge. Its tree equals the already measured PR head `d4188c0`; allocation evidence
was available before this increment changed product code. The newer
[main performance run 48561074359](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48561074359)
also completed successfully on the exact baseline and confirms the same allocation
slopes. It used AMD EPYC 7763, four logical CPUs, two server workers, two client
processes, 16 clients, one-second warmup and three three-second trials. All
measured failures were zero; maximum client start lag was 1.302 ms.

| Latest baseline workload | Raw Axum | Main c001c292 |
|---|---:|---:|
| `/resources`, zero handles, RPS median | 22,318 | 20,348 |
| P50 / P95 / P99, ms | 0.712 / 0.859 / 0.938 | 0.788 / 0.948 / 1.123 |
| Server CPU, microseconds/request | 48.378 | 64.364 |
| Sampled peak RSS, MiB | 4.44 | 5.61 |
| Allocations / allocated bytes per request | 46 / 12,872 | 62 / 19,220 |
| `/resources`, 32 handles, RPS median | 21,553 | 19,556 |
| P50 / P95 / P99, ms | 0.739 / 0.882 / 0.999 | 0.805 / 0.955 / 1.065 |
| Server CPU, microseconds/request | 48.740 | 65.781 |
| Sampled peak RSS, MiB | 4.31 | 5.64 |
| Allocations / allocated bytes per request | 46 / 12,872 | 62 / 19,220 |

These are medians from this one historical baseline run, not confidence-qualified
candidate results. Its CPU differs from PR #16's last runner, so their timing
tables must not be compared as a product change. The current PR compares raw,
this immutable main and candidate again on the same runner and harness.

### Measured allocation sources before optimization

N=2,000 and 2N=4,000 DHAT process totals, after the same 100-request warmup,
give these exact marginal costs at both resource counts:

| Stack-attributed mechanism | Allocations/request | Allocated bytes/request | Narrow change |
|---|---:|---:|---|
| Boxed Tokio response timer | 1 | 112 | Pin inside the existing body owner |
| Two boxed owned cancellation waiters | 2 | 144 | Pin concrete waiters inside that owner |
| Outer managed response body | 1 | 280 | Retain ownership allocation; its size can change |
| Redundant internal operation child token/tree link | 2 | 144 | Reuse the already isolated request child |
| UUID String before RequestContext copy | 1 | 36 | Stack-encode UUID, allocate context ID once |
| Trace-parent String formatting growth | 4 | 150 | Reserve exact 55-byte representation |
| Trace-parent HeaderValue copy | 1 | 55 | Transfer String through checked HeaderValue conversion |

Immutable `RequestRuntime` is also copied by native middleware service clones.
Sharing it with `Arc` removes repeated configuration/optional-policy cloning;
native Tower clone boxes remain. Stack memberships overlap, and these rows
must not be summed as independent time or total-byte savings. Inlining waiter
fields moves their bytes into the body allocation rather than eliminating those
fields. RequestContext and header-owned IDs remain public/transport necessities.

| Baseline evidence | Artifact | Verified ZIP SHA-256 |
|---|---|---|
| Runtime, release binaries and provenance | [16411594088](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48561074359/artifacts/16411594088) | `94a2ff259be9b0549ba1184b7929304a99cd9b2a0343afaf2843c22fd66b95bf` |
| Allocation totals and call stacks | [16413905317](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48561074359/artifacts/16413905317) | `2f0caf585ea5b9ecbe913097ad9608a56cd759b1f949492b74d86a4815b51821` |

The same main run still measures enabled-unused schema-validation at 122 versus
82 normal/build packages and 10,002,128 versus 2,834,408 stripped bytes. Default
features are already disabled on jsonschema; removing supported validation or
regex/format behavior is not an acceptable size optimization. Active schema
profiles, startup time, RSS and compile resource records are added to determine
which remaining costs can safely be reduced.

### First candidate public allocation and instruction evidence — 6e2c7b9

The complete first-candidate workflow passed 9/9 jobs. Its public N/2N profiles
compare the same managed harness on main and candidate:

| `/resources` measurement | Native Axum | Main c001c292 | Candidate 6e2c7b9 |
|---|---:|---:|---:|
| Allocations/request, 0 and 32 handles | 46 | 62 | 52 |
| Allocated bytes/request, 0 and 32 handles | 13,096 | 19,220 | 17,178 |
| Simulated instructions/request, 0 handles | 27,726.196 | 48,684.088 | 44,287.878 |

The candidate removes 10 allocations (16.13%) and 2,042 allocated bytes (10.62%)
per resource request. The resource-count slope stays zero. Separate Callgrind
N=500 / 2N=1,000 processes give 9.03% fewer simulated instructions; this is not a
cycle or release-latency measurement. The raw fixture's current allocated-byte
count belongs to the new shared harness and is not compared with its older
public-only harness as a product change.

The public runtime job used a separate Intel Xeon Platinum 8573C, four-CPU runner.
Against native Axum, the 32-resource candidate is outside the targets in this
sample: paired throughput -15.57% [-22.79, -6.74] and P99 +24.18% [+6.43, +27.92].
Other public target observations are inconclusive. All response failures are
zero; client workers consume about 99.5–99.7% of their allocated CPU budget.
Allocation improvements alone therefore do not close the roadmap target.

Call-target attribution further narrows the result: cancellation-tree handle
increment calls fall from 9 to 6 per request, decrements from 11 to 7 and child
creation from 1 to 0; cancellation-state checks stay 9 and cancellation calls
stay 2. Source-attributed Arc/atomic/mutex self instruction slopes also fall,
but those are neither lock-operation counts nor contention measurements.
Tower `clone_box`-associated stacks remain 13 allocations/request, shrinking
from 704 to 304 bytes; the runtime-containing box changes from 424 to 24 bytes.
Native service/body dispatch and cancellation are retained. A general claim
that Arc, locks or dynamic dispatch were eliminated is unsupported.

| First-candidate public evidence | Artifact | Verified ZIP SHA-256 |
|---|---|---|
| Runtime and build provenance | [16416920668](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648058/artifacts/16416920668) | `40631cde8b42cb6d1538a843ffca8f691bcd4191dca3d311e87eb47ca57fd00c` |
| DHAT totals and stack differences | [16415178997](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648058/artifacts/16415178997) | `52164bca7dbabf8a0991c765b18b4bdbeb7993c9455c74f416f3fae50bab00de` |
| Callgrind instructions and call trees | [16416383847](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648058/artifacts/16416383847) | `7162739f7d7990a3705ae7a1ce0f2b75f759c0e5748edee16b0fb68da336b6a6` |

### First candidate active evidence — 6e2c7b9

Before the schema/identity follow-up, [run 48564648058](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648058)
compared native Axum, immutable main `c001c292`, and candidate `6e2c7b9` on one
Intel Xeon 6973P-C runner with four logical CPUs. Each scenario has nine paired
five-second trials, a two-second warmup, 16 clients and two client/server
workers. Every measured response succeeded. The managed executable harness
SHA-256 is `73061a737d23a9341618a479f0ae2de958857de6fa95f1a6f136042bd2fc1f3d`
on both product revisions, with 184 normal/build packages each.

These are medians of paired trial percentage changes and individual 95%
bootstrap intervals, not ratios of unpaired median values:

| Candidate versus previous main | Throughput change % [95% CI] | P99 change % [95% CI] | CPU/request change % [95% CI] |
|---|---:|---:|---:|
| API-key authentication | +7.19 [+1.07, +16.25] | -12.14 [-27.50, -4.13] | -9.57 [-15.98, -0.93] |
| Moka data-cache hit | -1.26 [-8.35, +12.86] | +1.30 [-9.64, +5.49] | -6.66 [-11.14, -2.68] |
| SQLite SELECT | +1.12 [+0.29, +3.92] | +0.15 [-12.01, +6.55] | -3.20 [-4.84, -0.95] |
| JSON request/response validation | +1.95 [-8.54, +10.50] | -2.13 [-13.21, +4.01] | -7.93 [-12.92, +5.21] |

Against raw Axum, authentication remains outside the roadmap targets in this
sample; cache, SQLite and schema are inconclusive. Client worker utilization
is about 99.3–99.7% for the non-SQL workloads and 35–37% for SQLite. Consequently
these closed-loop rates do not establish maximum server capacity. Three CPU
intervals favor the candidate; schema CPU remains inconclusive. The individual
intervals do not provide a family-wise guarantee across all scenarios.

Median application initialization is 1.339 / 1.999 / 1.964 ms for raw/main/head,
with ready RSS 10.96 / 12.52 / 12.48 MiB. These totals do not themselves attribute
schema compilation; the separate allocation stacks are required before changing
that path. Cached build duration and peak child RSS are archived but do not
establish a controlled cold-compile improvement.

[Active runtime artifact 16415477907](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648058/artifacts/16415477907)
matched ZIP SHA-256 `f2c456cc9d847ea08ec89365e8ac7b5a0fefef3b239ce0639f0ec9764f536f82`.
The strengthened exact negative preflight was also run once against these
downloaded immutable raw/main/head binaries: 14/14 cases each, without Cargo
or new performance trials. Authentication/schema status, RFC 9457 body,
correlation, trace, no-store and sensitive-payload exclusion matched.


## Combined revision measurement — bb9274d

[Performance run 48553403893](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893) completed **8/8 jobs successfully**. The product candidate was `bb9274d07e4fab7c7066e28b2c1b25de05a54287`; baseline was `6c45df09cc0177f2991fa6bca8173c607a760b07`. Raw Axum, baseline and combined APIKit ran serially on the same paired runner with identical executable managed-harness source and audited common dependency pins. These observations verify this measured revision only; later code or test revisions retain their own CI evidence.

Environment: AMD EPYC 9V45, 4 logical CPUs, rustc/Cargo 1.100.1, LLVM 23.1.5, Valgrind 3.26.0; two server workers, two client processes, 16 clients, 1 s warmup and 3 s × 3 measured trials. All measured response failures were zero. Maximum paired client start lag was 0.764 ms. The fixture transport is common native Axum HTTP/1; application-owned listener cost, active authentication/storage/cache/schema validation, TLS and HTTP/2 are outside this comparison.

### Resource lookup, 32 registered handles

Throughput, latency and memory rows are medians of the three trials; the throughput range is retained. CPU µs/request is the median of each trial's server CPU time divided by successful full responses. RSS is each trial's sampled peak, not allocated bytes. Allocation rows use separate DHAT N/2N processes.

| Measurement | Raw Axum | Previous main | Combined |
|---|---:|---:|---:|
| Successful requests/s | 59,868 | 47,834 | 56,362 |
| RPS min–max | 58,388–63,836 | 46,208–51,720 | 55,229–57,582 |
| P50 / P95 / P99, ms | 0.264 / 0.312 / 0.354 | 0.327 / 0.414 / 0.540 | 0.281 / 0.327 / 0.349 |
| Server CPU, µs/request | 15.699 | 32.097 | 22.689 |
| Server CPU, % of one core | 94.0 | 156.3 | 126.0 |
| Sampled peak RSS, MiB | 4.33 | 6.24 | 5.61 |
| Allocations/request | 46 | 317 | 62 |
| Allocated bytes/request | 12,872 | 36,396 | 19,220 |
| Stripped release fixture, bytes | 1,599,600 | 2,558,024 | 2,835,328 |
| Normal + build packages | 59 | 81 | 82 |

### Zero-resource cost remains visible

| Measurement | Raw Axum | Previous main | Combined |
|---|---:|---:|---:|
| Successful requests/s | 54,470 | 59,264 | 54,200 |
| RPS min–max | 52,811–61,681 | 53,774–61,334 | 53,849–55,858 |
| P50 / P95 / P99, ms | 0.291 / 0.341 / 0.381 | 0.267 / 0.309 / 0.378 | 0.290 / 0.343 / 0.385 |
| Server CPU, µs/request | 16.219 | 17.434 | 23.086 |
| Server CPU, % of one core | 90.3 | 102.7 | 125.6 |
| Sampled peak RSS, MiB | 4.35 | 5.25 | 5.51 |
| Allocations/request | 46 | 58 | 62 |
| Allocated bytes/request | 12,872 | 17,300 | 19,220 |

At 32 handles, the combined sample shows 17.8% higher median throughput, lower CPU/request and lower P99 than previous main. At zero handles, median throughput is 8.5% lower, CPU/request is higher, and there are **4 additional allocations / 1,920 additional allocated bytes per request**. Plaintext and JSON medians are also lower than main; the echo sample is slightly higher. The 32-handle improvement does not cancel the fixed lifecycle/contract cost or establish a universal speedup. These hosted-runner, closed-loop observations do not close roadmap performance targets.

### Registry attribution and allocation provenance

DHAT used 100 warmup requests followed by N=2,000 and 2N=4,000 successful requests on one keepalive connection. Registry-clone stack totals on main were 545,232 / 1,063,232 blocks and 40,199,808 / 78,391,808 bytes: marginal **259 allocations / 19,096 bytes per request**. On the combined candidate, both profiles contain only **37 blocks / 2,728 bytes** from registry-clone initialization, giving **0 / 0 marginal cost**. Thus `Arc<Registry>` remains effective. Overall candidate counts are 62 allocations / 19,220 allocated bytes at both zero and 32 handles; the resource-size slope is absent. Exit-live totals are observations, not proof of a leak.

### Optional feature cost

Each row compares the default and optional binaries **within its own job**. Adapters and schema validation are compiled but not enabled on these public routes. Values from different runners are not compared. The feature-job default binary is 2,834,408 bytes; the paired-job candidate is 2,835,328 bytes because its build provenance/hash differs.

| Feature | Packages, default → optional | Stripped bytes, default → optional | RPS median, default → optional | P95 / P99 ms, default → optional | RSS MiB, default → optional |
|---|---|---|---|---|---|
| prometheus | 82 → 82 | 2,834,408 → 2,833,856 | 19,195 → 19,873 | 0.989 / 1.062 → 0.957 / 1.096 | 5.59 → 5.53 |
| cache-memory | 82 → 97 | 2,834,408 → 2,845,680 | 31,707 → 31,899 | 0.594 / 0.761 → 0.583 / 0.739 | 5.56 → 5.60 |
| auth-jwt | 82 → 128 | 2,834,408 → 2,855,104 | 19,447 → 19,032 | 0.962 / 1.065 → 1.044 / 1.113 | 5.61 → 5.47 |
| http-client | 82 → 126 | 2,834,408 → 2,939,768 | 55,076 → 50,921 | 0.340 / 0.402 → 0.352 / 0.489 | 5.58 → 5.49 |
| schema-validation | 82 → 122 | 2,834,408 → 10,002,128 | 50,092 → 48,709 | 0.361 / 0.408 → 0.373 / 0.437 | 5.51 → 7.73 |
| all | 82 → 283 | 2,834,408 → 11,218,240 | 32,112 → 30,613 | 0.643 / 0.899 → 0.641 / 0.738 | 5.56 → 8.23 |

The substantial optional schema cost is retained explicitly: +7,167,720 stripped bytes and +40 normal/build packages in that job. Active validation cost is not measured here; the feature remains opt-in. In the separate same-binary exercised metrics comparison, off/on RPS medians were 52,376 / 54,732, P99 0.459 / 0.371 ms, CPU 122.3 / 125.7% of one core and sampled RSS 5.56 / 5.61 MiB. A faster sample with metrics enabled does not establish that instrumentation accelerates requests; shared-runner variation prevents that causal claim.

### Reproducibility

Base/head executable managed-harness SHA-256: `e57065a8467907b4f4f004914657a85cd6ef65a104fd451b1ee7c9d1fc53dcb8`. Candidate benchmark lock SHA-256: `8bd3cb10acfad23da8ec7e4f1c12bc97ec35b6e4ef6774fd6ba32138f9b56cbf`; baseline lock: `88d5c01f058f7dd8a16d248222d886ab877eba6ac08eabd9386ef199a60cb63d`. Artifact names contain merge-context `75ca6e969a0d45af87408cc14f19c241181bbe80`; inner build metadata records the actual product revisions above. All eight downloaded ZIP digests were verified against GitHub.

The dependency audit passed with unchanged common registry version/source/checksum tuples. The only new active default registry package is base64 0.22.1; 35 candidate-only inactive registry packages are pruned on baseline. The only removed fixture forwarding is schema-validation; executable harness and baseline product sources are unchanged. Actual manifests, locks, active graphs, binary hashes, raw latency series, process samples and DHAT stacks are archived.

| Artifact | GitHub ID | ZIP SHA-256 |
|---|---:|---|
| [performance-feature-cache-memory](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16409795825) | 16409795825 | `fc45eb028173022c888af421f2e5d4760c474b1ffcf31e5516331d0d55d54982` |
| [performance-feature-all](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16409146870) | 16409146870 | `0ef3902212c3b89ab47a34b2211fe489f4e9817b94f1487e7bbda17a67bfa784` |
| [performance-feature-auth-jwt](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16409041862) | 16409041862 | `f97d2ff09406ec3300fda515d049f29a49d830c33642232be424e9247f9a17e0` |
| [performance-feature-http-client](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16409013058) | 16409013058 | `91e2f2caf44904278402703b264f81d3011c352d7969af336cda146546ed5e40` |
| [performance-feature-prometheus](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16409002906) | 16409002906 | `b3a7041f952ee94f4cdd9a2906c11a48a2929b4aa82323dae9536b4c237a3575` |
| [performance-feature-schema-validation](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16408439053) | 16408439053 | `78d1e0fcb315a0a0065803ffc125f44e9a9dab510aa6fa7cd4feb3b0d61cc130` |
| [performance-allocations](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16409461923) | 16409461923 | `5516d27d4045eb378d928f90a10f4a1659661f49e6c8981805f66d1b75c2ac25` |
| [performance-paired](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893/artifacts/16408519746) | 16408519746 | `1665c5e0d4bb9934c7e2b2f22913e4518861a04c12c2d3a58803d90920c41792` |

### All paired scenarios

| Variant | Scenario | RPS median [min, max] | P50 / P95 / P99 median ms | Server CPU % of one core | Peak sampled RSS MiB |
|---|---|---|---|---|---|
| raw | /plaintext, 0 resources | 55481 [54730, 64250] | 0.281 / 0.342 / 0.461 | 92.7 | 4.30 |
| base | /plaintext, 0 resources | 58008 [55416, 59201] | 0.275 / 0.314 / 0.361 | 99.7 | 5.21 |
| head | /plaintext, 0 resources | 51810 [47337, 54794] | 0.306 / 0.346 / 0.384 | 123.3 | 5.61 |
| raw | /json, 0 resources | 60609 [55729, 64040] | 0.259 / 0.318 / 0.387 | 94.7 | 4.37 |
| base | /json, 0 resources | 60965 [57928, 63265] | 0.260 / 0.302 / 0.324 | 105.0 | 5.31 |
| head | /json, 0 resources | 55834 [55340, 57398] | 0.284 / 0.325 / 0.353 | 126.0 | 5.68 |
| raw | /echo, 0 resources | 57704 [55980, 59525] | 0.275 / 0.321 / 0.369 | 113.0 | 4.32 |
| base | /echo, 0 resources | 54014 [52778, 56294] | 0.293 / 0.341 / 0.371 | 121.0 | 5.18 |
| head | /echo, 0 resources | 55709 [53990, 56246] | 0.283 / 0.329 / 0.391 | 132.0 | 5.49 |
| raw | /resources, 0 resources | 54470 [52811, 61681] | 0.291 / 0.341 / 0.381 | 90.3 | 4.35 |
| base | /resources, 0 resources | 59264 [53774, 61334] | 0.267 / 0.309 / 0.378 | 102.7 | 5.25 |
| head | /resources, 0 resources | 54200 [53849, 55858] | 0.290 / 0.343 / 0.385 | 125.6 | 5.51 |
| raw | /resources, 32 resources | 59868 [58388, 63836] | 0.264 / 0.312 / 0.354 | 94.0 | 4.33 |
| base | /resources, 32 resources | 47834 [46208, 51720] | 0.327 / 0.414 / 0.540 | 156.3 | 6.24 |
| head | /resources, 32 resources | 56362 [55229, 57582] | 0.281 / 0.327 / 0.349 | 126.0 | 5.61 |

## PR #13–#15 integration measurement boundary

The integration preserves the private `Arc<Registry>` optimization from PR #14.
The combined candidate must be measured again against immutable main
`6c45df09cc0177f2991fa6bca8173c607a760b07` and the raw Axum reference; neither
PR #14's timings nor its allocation observations are the combined revision's
results. The new unconditional cursor/deprecation dependencies remain in the
candidate default build and their dependency/binary cost is retained.

The benchmark facade now forwards `schema-validation`, including in its `all`
profile. A source/build gate checks the complete facade feature mapping against
the product manifest so a new optional feature cannot silently disappear from
an all-feature cost report. Schema validation is **compiled but not enabled on
the benchmark routes**; the separate `schema-validation` matrix row measures
that enabled-unused dependency cost. Runtime validation and stream/cache/replay
ownership are exercised by product integration regressions, not inferred from
these public unvalidated benchmark routes. New executed results and any observed
regressions are recorded separately in [VERIFICATION](../VERIFICATION.md).

## CLI adapter for the existing harness

`apikit bench` launches this repository's existing `benchmarks/run.py`; fixture
compilation, parity checks, sampling, statistical calculations and raw output
formats remain owned by the same benchmark tools. It does not build the main
application or introduce a second measurement implementation. Use the existing
build helper once, then reuse its owned local binaries:

```sh
python3 benchmarks/build.py --workspace benchmarks --out target/bench-build/raw --raw
python3 benchmarks/build.py --workspace benchmarks --out target/bench-build/managed
apikit bench --variant raw=target/bench-build/raw/server \
  --variant head=target/bench-build/managed/server --out target/bench-observation \
  --quick --trials 1 --seconds 0.1 --warmup 0.1 --json
```

This quick command verifies one existing measurement scenario, not the roadmap's
performance targets. Normal comparisons retain the harness defaults of nine
trials, five measured seconds and two warmup seconds. The output directory must
be new; failed or partial evidence is preserved and cannot be reused as a
successful result. `--plan --json` validates local inputs and prints the exact
argument vector with `executed: false`, without creating the output directory
or launching a server. When invoked outside the checkout root, pass the local
script explicitly with `--harness /path/to/ApiKit/benchmarks/run.py`.

The command accepts one to eight unique `label=local-binary` variants, the
existing `--mode compare|allocations|instructions`, `--quick` and `--active`
profiles, and bounded harness settings. Trials are 1–30, measured seconds
0.1–60, warmup seconds 0.1–10, concurrency 1–128, client workers 1–8 and no
more than concurrency, and profiling requests 100–20000. Active fixtures must
be built with the features documented below. Linux `/proc` and Python 3 are
required; allocation and instruction modes additionally need Valgrind and its
existing analysis tools. URLs are not accepted as targets, and registered app
routes cannot turn this command into a remote load generator.

`--timeout-ms` bounds the complete harness run (1–3600000, default 3600000).
Interruption or timeout first requests SIGTERM so the harness unwinds its
existing server and load-worker owners; the CLI allows at most 60 additional
seconds for that cleanup before forced reap. Such a run always exits 3. The
launcher is a direct-child owner, not an OS process-tree sandbox. The v1 JSON
envelope points to unchanged schema-v2 measurements and the Markdown summary;
`ok: true` means a completed measurement, never a performance-target or
production-capacity guarantee.

The existing public paired CI comparison now invokes this CLI adapter with the
same already-built raw/base/head binaries and unchanged workload. Additional
acceptance checks inspect its nonexecuting plan, reject stale output and observe
owned descendants disappearing after an actual deadline. Current execution
results remain in [VERIFICATION](../VERIFICATION.md); adding this adapter alone
establishes no speed improvement.

## Fixtures and equivalence

`benchmarks/` is an isolated, unpublished Cargo workspace. The normal APIKit
workspace/default dependency set does not acquire a benchmark allocator, client,
profiler or heavy measurement library. Both fixtures use Axum, the same shared
handler source, Serde payloads, Tokio worker count, HTTP/1 keepalive transport,
body limit, request deadline and global capacity. Logging/exporting are disabled.
The raw fixture depends on Axum/Tokio/Tower directly and does not link APIKit or
its core.

| Contract | Raw Axum fixture | APIKit fixture |
|---|---|---|
| Public routes | Explicit fixture routes, no credential provider | `Access::Public`, normal managed coordinator |
| GET text and JSON, JSON POST | Shared `common.rs` handlers | Same shared handlers |
| Request body maximum | Tower 64 KiB limit | APIKit configuration 64 KiB |
| Concurrency | Non-waiting 128-slot semaphore | APIKit global request budget, 128 |
| Deadline | One 2 s deadline; response body retains deadline/permit | Normal APIKit request/response lifecycle |
| Correlation | Fresh UUID request ID and generated W3C-format traceparent | Normal generated APIKit ID/trace |
| Errors exercised | Matching safe RFC 9457 fields/statuses and method `Allow` | Normal APIKit problem normalization |
| Resource lookup | Shared `Arc<BTreeMap<String, Arc<u64>>>` | Typed registry, `State<AppState>`, same key/value |
| Shutdown | SIGTERM, awaited Axum graceful shutdown | Same fixture transport, then explicit `RunningApi::shutdown` |

The raw fixture's policy middleware exists only for these bounded measurement
contracts. It is not a replacement policy engine, production server example or
copy of the complete APIKit coordinator. The default comparisons use valid public
requests; protected authentication, issuer/tenant policy, tracing-parent parsing,
traffic quotas, idempotency, cache replay, external pools, live metrics export,
TLS, HTTP/2, proxies, arbitrary streaming and overload capacity are excluded.
APIKit retains its own extra internal machinery. Results measure the cost of
these explicitly stated configurations, not the cost of an abstract universal
framework. The current main baseline `c001c292` already owns capacity through
the complete response body, as do the candidate and raw fixture. The earlier
pre-PR-16 baseline's header-phase ownership gap belongs only to the historical
measurements above. Stream/drain correctness is checked by product regressions.

Before timed measurement, each variant is checked for exact successful body,
status, JSON content type, bodyless HEAD, 404/405/400/413, safe problem correlation,
non-reflection of an incoming request ID, fresh ID syntax, request timeout and one-slot overload rejection followed by
permit reuse after timeout.
An invalid body, failed request, zero-sample run or failed cleanup fails the job.
There is no successful empty result. No protected route is made public to make a
benchmark faster.

Scenarios are plaintext, serialized JSON, parsed-and-serialized JSON POST and
resource lookup with 0 and 32 registered handles. The resource fixtures perform
no external I/O. Their purpose is to reveal request-state cloning/allocation
cost proportional to the registry size. Adding an optimization requires actual
allocation evidence and unchanged semantic tests; source inspection alone does
not establish the measured magnitude.

## Active fixture contracts (ADR 0017)

`--active` requires `auth-api-key,cache-memory,sqlite,schema-validation` in both
fixtures; a missing feature is an error. The raw package uses the same pinned
native libraries and never links APIKit. All resources are private to one
loopback process and are explicitly closed. They coexist in the active app,
while each measured route exercises its named operation. This is an active
application configuration, not a claim that the other compiled adapters vanish.

| Route | Managed work | Native Axum reference |
|---|---|---|
| GET `/auth` | Actual API-key authenticator resolves a disposable SecretProvider reference, hashes/compares credentials, checks server-assigned permission and extracts verified principal | Same SHA-256/subtle checks for the one server-owned fixture credential and fixed allowed identity |
| GET `/cache` | Real MemoryCache resource hit under the existing OperationContext; Arc-backed bytes without a payload copy | Same Moka capacity/TTL/weigher, populated value and bounded operation; same byte owner |
| GET `/sql` | Actual single-connection private SQLite resource, bounded acquisition and `SELECT 42` using OperationBudget | Same SQLx pool and query with native deadline/cancellation checks |
| POST `/schema` | Registered JSON request and response schemas around the same typed echo handler | Same offline Draft 2020-12 validator options, byte/depth/node budgets, typed handler and response validation |

The authentication fixture is deterministic disposable test material, not an
identity-provider benchmark. The cache fixture measures application-data hits,
not HTTP-cache ETag/304/replay coordination. SQLite is local in-memory work,
not PostgreSQL/MySQL network service latency. JSON request validation and the
Axum typed extractor intentionally retain their distinct deserialization.

Preflight proves missing/invalid/duplicate credential rejection, a real cache
miss, malformed JSON, wrong media, schema mismatch, body limit and invalid
origin-response rejection before accepting successful workload samples. The
shared baseline transport/deadline/capacity/correlation preflights also run.
The full product regressions continue to verify security, response ownership,
streaming and cache/replay behavior; these short fixtures do not replace them.

## Measurements

| Measurement | Method and unit | Meaning and limit |
|---|---|---|
| Throughput | Successful complete responses / measured elapsed seconds | Observed closed-loop loopback rate; not a proven maximum server rate |
| P50/P95/P99 | Exact nearest-rank quantiles of all successful full-body round-trip nanosecond samples, reported in ms | No subsampling or histogram estimate; client validation is outside the latency timer |
| Failures | Invalid status/body, transport, parser and timeout failures | Any failure invalidates the normal comparison; not silently discarded from a goodput claim |
| CPU | Linux `/proc/PID/stat` user+system tick delta | Server process only; percent of one logical core, so multithreaded use may exceed 100%; starts after connection readiness, includes response/connection teardown |
| RAM | `/proc/PID/status` RSS sampled every ~25 ms, initial/final values and VmHWM | Sampled peak can miss brief spikes; VmHWM is the process lifetime high-water mark |
| Allocations | Separate Valgrind DHAT heap-instrumented processes | Allocation blocks, allocated bytes, live bytes/blocks at global peak and at exit; never reuse instrumented timings as performance timings |
| Binary size | Release file size and a separate `strip --strip-all` copy | Debug and stripped bytes are both reported; the measured process uses the original release binary |
| Dependencies | Locked `cargo tree` normal+build package inventory and feature graph | Unique resolved packages, including fixture; excludes dev dependencies; counts alone do not represent runtime allocation |
| Build resources | Monotonic elapsed time, aggregate child CPU, Linux maximum-child RSS, Cargo timing HTML | Cache-dependent observation, not a clean build or causal feature compile-time comparison; maximum-child RSS is not simultaneous process-tree memory |
| Startup | Process spawn to owned LISTEN, fixture startup clock, ready RSS/HWM | Same fixture configuration/revision; separate from request timing and instrumented startup |
| Instructions | Separate Valgrind Callgrind N/2N processes, full annotated call graphs | Simulated instruction slope, not wall cycles, release latency or exact Arc/lock/dynamic-dispatch counts |

Release uses `opt-level=3`, `debug=1` for allocation stack attribution and no
custom LTO/target-CPU override. All raw results retain rustc/Cargo versions,
product commit, harness digest, lock digest, binary digest, feature list,
profile, CPU details, settings, CI run/attempt and measured samples. The
load-generator CPU time is reported separately from server CPU time. Workers
connect before a coordinator barrier releases the common measurement epoch; a
client start lag over 100 ms invalidates the run. Explicit process owners use
bounded terminate/join/kill cleanup on every failure, including a global deadline.

For allocations, each variant/resource-count runs two fresh processes: 100
warmup requests followed by N and 2N successful requests on one keepalive
connection. `(total(2N) - total(N)) / N` is the marginal blocks/bytes-per-request
estimate. Both complete profiles are retained, including allocation stacks.
Subtraction reduces fixed initialization/connection/shutdown costs; background
runtime work may still introduce noise. Negative whole-process allocation slopes
fail and require investigation; negative individual stack differences remain
in the report as noise rather than being clamped. DHAT counts allocator activity including reallocations according
to its own semantics. A nonzero exit-live value is an observation, not proof of a
leak; use the full stack profile and ownership tests to classify it. The
[Valgrind DHAT manual](https://valgrind.org/docs/manual/dh-manual.html) defines
its total, global-peak and exit-live measurements.

## Pairing, optional features and CI ownership

The paired job checks out the exact PR head and PR base. It copies the candidate
harness into the base checkout so handler/load-generator changes cannot masquerade
as product improvements. Candidate builds use the committed lock unchanged. The
old product remains immutable: only copied fixture feature-forwarding rows for
features absent from that product and the unmeasured raw workspace member are
removed, with the original/reconciled manifests archived. Paired builds disable Cargo's
default features and select the same explicit feature graph for the workload;
both executable managed Rust sources stay byte-identical. Both
fixture manifests and the removed forwarding rows are archived; their hashes
are separate from the executable harness hash.

Cargo reconciles baseline path-package dependency rows and records unused
workspace membership and feature-forwarding changes. Optional dependency
upgrades may require different inactive releases in the two whole lockfiles;
both pruned candidate and restored baseline releases are recorded. Every pin
active in either measured graph must still exist identically in both locks.
A shared package name cannot change registry source, and a shared release
cannot change source/checksum, including inactive releases. Active pin changes
remain a failure requiring an explicit compatible control, never an exemption.
The complete active normal/build graphs and their additions/removals
are recorded, so intentional new active dependencies remain visible as product
cost instead of being artificially enabled on the old version. Both actual locks
and path-package differences are archived. Raw Axum, base APIKit and head APIKit execute on the same
runner, serially. Current public/active comparisons use nine five-second trials
with two-second warmup; optional/metrics comparisons use eight trials. Rotating
variant order and reversing each complete rotation block gives every variant
every position. Scenario order also rotates. Summary tables retain medians and
observed ranges; compressed complete latency series and process samples stay in
artifacts. Paired trial-median throughput, P99 and CPU/request changes receive
reproducible 10,000-resample percentile-bootstrap 95% intervals (seed 1729, at
least six pairs). Individual requests are never counted as independent trials.
Intervals are exploratory, assume independent trial effects and are not adjusted
for multiple comparisons. Target status is within/outside/inconclusive; it is
not a noisy hosted-runner merge gate.

The optional-feature matrix compares the default binary with independently built
`prometheus`, `cache-memory`, `auth-jwt`, `http-client`, `schema-validation` and
all-feature binaries.
It measures dependency graph, release/stripped binary size and the **enabled but
unused** feature impact on the public JSON workload. Linker dead-code elimination
may make binary/runtime changes small despite a much larger compile dependency
graph. This is a measured outcome, not a guarantee that active use is free.
A separate same-binary comparison actually enables APIKit's in-process metrics
via `.metrics(...)`. It measures that exercised path independently; it does not
claim to measure Prometheus scraping, OTel exporting, credential cryptography,
network cache/database calls or TLS. The active-adapter job separately exercises
local API-key authentication, Moka, SQLite and runtime body validation. Remote
services, asymmetric JWT/OIDC, TLS and HTTP cache coordination remain separate
measurement scopes.

The source job requires the committed benchmark lock and Rust formatting to
pass before build/measurement jobs. If either fails, CI emits reviewable
correction files while the gate remains failed. A generated artifact is not a
passing result. The Python measurement regression suite checks percentile math,
empty-sample rejection, bounded labels, complete HTTP framing and DHAT
aggregation. Cargo compilation, correctness CI, broad test runs and benchmarks
are run by GitHub Actions, avoiding repeated local Cargo loops.

Artifacts:

- `performance-paired-<revision>`: raw/base/head build metadata/dependency trees,
  binaries, per-trial observations, parity evidence and metrics experiment.
- `performance-allocations-<revision>`: whole DHAT profiles and marginal allocation
  observations for 0 and 32 resources.
- `performance-feature-<features>-<revision>`: independent feature-disabled and
  feature-enabled build inventories and runtime observations.
- `performance-instructions-<revision>`: separate public-path Callgrind N/2N
  totals, self costs and inclusive call trees.
- `performance-active-<revision>`: matched raw/base/head active fixture builds,
  startup/memory and four workload runtime series.
- `performance-active-profiles-<revision>`: four active DHAT N/2N profiles plus
  separate schema Callgrind observations and full attribution.

Workflow dispatch accepts an existing baseline commit/ref for a later controlled
comparison. Public PR runs use the exact PR base; main push runs use the prior
commit. Active SQLx runs use the explicitly documented PR #17 security-only
control for the one historical `c001c292` base; all other requested baselines
remain unchanged. An unavailable/incompatible baseline is an error, never a
fallback to comparing the candidate with itself.

## Interpretation and next increments

Hosted runners have noisy scheduling, changing CPU models and shared I/O. The
loopback server and Python client processes compete for CPU. This deliberately
bounded closed-loop driver can become client-limited and has coordinated-omission
bias under stalls; the latency percentiles are not open-loop SLO estimates.
Low server CPU with flat throughput is a reason to inspect the client, not to
claim the server has reached capacity. Comparing medians from different runs or
feature-matrix machines is not a causal speedup measurement. There are no hard
throughput/latency CI thresholds on these runners.

The workflow provides evidence to decide whether a change reduces allocation,
CPU work, resident memory or binary/dependency cost under the stated workload.
A local allocation reduction does not prove an overall throughput improvement.
Long soaks, allocator-retention analysis, Linux perf/flamegraphs, pinned hardware,
open-loop arrival rates, remote authenticated/cache/database services and
HTTP/2/TLS/streaming transport measurements remain separate work. Bounded
fault/cancellation/resource leak regressions in this PR supplement measurements;
they do not turn a few minutes of CI into a production-duration soak.

## Executed baseline before the registry optimization

[Performance run 48542710878](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542710878)
completed **7/7 jobs successfully**. Product base was
`6c45df09cc0177f2991fa6bca8173c607a760b07`; the lifecycle candidate, before sharing
request-state registries, was `fc88f7c855ef8281163e70221141c0cd52d3fe3b`.
The raw/base/head measurement job was
[149138963745](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542710878/job/149138963745).
The APIKit base/head harness SHA-256 was identical:
`e57065a8467907b4f4f004914657a85cd6ef65a104fd451b1ee7c9d1fc53dcb8`.
The registry-version/checksum audit passed; only justified path-package edges
changed between the baseline and candidate locks.

The paired runner reported AMD EPYC 9V45, rustc 1.100.1 / LLVM 23.1.5 and
Valgrind 3.26.0. Runtime settings were 2 server workers, 2 client processes,
16 clients, 1 s warmup, 3 s measured windows and 3 trials. All measured response
failures were zero; maximum observed client start lag was 2.33 ms. These settings
and the machine environment are recorded in the raw JSON rather than inferred
from the GitHub runner label.

### Allocation evidence and attribution

The separate DHAT `/resources` experiment used 100 warmup requests, then N=2000
and 2N=4000 requests per fresh process. Numbers below are the marginal difference
divided by 2000; they are allocated bytes, not resident memory per request.

| Revision/fixture | Registered resources | Allocations/request | Allocated bytes/request |
|---|---:|---:|---:|
| Raw Axum | 0 | 46 | 12,872 |
| Raw Axum | 32 | 46 | 12,872 |
| Main base | 0 | 58 | 17,300 |
| Main base | 32 | 317 | 36,396 |
| Lifecycle candidate before optimization | 0 | 62 | 18,180 |
| Lifecycle candidate before optimization | 32 | 321 | 37,276 |

The new lifecycle guarantees cost **4 allocations and 880 allocated bytes per
request** in this experiment at both registry sizes. This is a measured cost,
not a speed improvement, and it is not hidden by comparing only the large-registry
case. Restoring response/cancellation/drain ownership remains a correctness change.

Registering 32 handles adds **259 allocations and 19,096 allocated bytes/request**
to both APIKit revisions. The full candidate DHAT stacks directly attribute
that difference to `String::clone` and `BTreeMap::clone_subtree` through
`Registry::clone → AppState::clone → Axum HandlerService` cloning. Summing all
allocation points whose stack contains `clone (src/resource.rs:24)` yields the
same 259/19,096 marginal difference. This establishes a narrow measured basis
for sharing the facade's immutable registry with `Arc<Registry>`; it does not
justify weakening resource ownership or changing the core registry contract.

The completed runtime baseline also exposed the cost rather than proving an
improvement. For `/resources` with 32 handles, main produced a median 48,426 RPS
(range 47,781–53,746), versus 46,737 (46,711–48,510) for the lifecycle candidate.
Median P99 was 0.478 ms versus 0.536 ms; sampled peak RSS was 6.24 MiB versus
6.43 MiB. These shared-runner observations motivate the focused allocation fix;
no general throughput regression percentage or improvement claim is made.

### Reproducible artifacts

| Artifact | GitHub ID | ZIP SHA-256 |
|---|---:|---|
| [Paired runtime/build data](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542710878/artifacts/16405560007) | 16405560007 | `62b4d444023546f03baff4363a8a75e77ce35ced09ec4b0b6ed761765fb09640` |
| [DHAT allocation data](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542710878/artifacts/16403554751) | 16403554751 | `1a583c4c92e9856f65e0fa1cfc6c37e3a822638900b5adc63495247f20632f1d` |

Artifact names use the PR merge-context SHA `9085edbe...`; each `build.json`
records the actual checked-out product revision above. Both downloaded ZIP
digests were verified. `allocations.json` contains the N/2N totals;
`head-r32-n2000/dhat.json` and `head-r32-n4000/dhat.json` retain the attribution
stacks. After extracting the allocation artifact, this reproduces the
registry-specific marginal result for this exact candidate:

```python
import json
from pathlib import Path

values = []
for count in (2000, 4000):
    profile = json.loads(Path(f"head-r32-n{count}/dhat.json").read_text())
    frames = profile["ftbl"]
    points = [point for point in profile["pps"]
              if any("clone (src/resource.rs:24)" in frames[index]
                     for index in point["fs"])]
    values.append((sum(p["tbk"] for p in points), sum(p["tb"] for p in points)))
print(tuple((after - before) / 2000 for before, after in zip(*values)))
# (259.0, 19096.0)
```

Optional-profile jobs also passed. Their enabled-unused build observations were
81 packages / 2,804,952 stripped bytes by default; Prometheus 81 / 2,807,672;
Moka cache-memory 96 / 2,818,592; JWT 127 / 2,818,672; HTTP client 126 / 2,907,184;
all features 251 / 4,010,144. These fixtures do not exercise those adapters.
Runtime values from different feature-job machines are not compared with each
other. The actual post-optimization revision must be measured independently
before claiming its effect.

## E2 byte and live-data observations

The E2 campaign adds a reproducible native Axum/APIKit byte comparator and an
independent client at [benchmarks/E2-BYTE-PROTOCOL.md](../benchmarks/E2-BYTE-PROTOCOL.md).
It measures known/unknown HTTP download, chunked upload and native binary WS
throughput, first-byte/complete-message latency, P99, server-only CPU, sampled
RSS and post-load recovery. Separate validated DHAT N/2N profiles measure
marginal allocation count/bytes. The active workload uses one executable with
two explicit configurations; disabled/enabled-unused byte costs are measured
with separate feature variants through the existing idle tooling.

[E2 evidence and exact source/binary identities](verification/e2/README.md)
record the results and limitations. Shared-host loopback observations are not
dedicated-runner PRODUCT-TARGETS acceptance. Existing Q1 primary and advanced
thresholds, failed historical trials and Q2 reliability obligations remain
unchanged. Byte windows are logical ownership reservations, not hard RSS caps.
