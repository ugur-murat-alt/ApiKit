# Verified performance gaps after PR #38

## Outcome and evidence availability

The measured implementation is `302cfb063aa7a09c63cb8f5f836a00b42d31b2e4`,
based on merged PR #38, `88d72022b2ab9764522ee0535f8651936162c27e`.
Its product-source SHA-256 is
`9e13a90855cc4f40a7fa53f2f89e9cbc31b977ae6b54ec91a7f759fde709a4c8`.
Documentation commits do not become the revision used for these measurements.
[ADR 0032](../../adr/0032-verified-performance-gaps.md) records the implementation
and unchanged guarantees; the [scoped target inventory](../../verification/verified-gaps-pr38-targets.json)
retains the separate primary and advanced outcomes.

**Publication is incomplete.** All planned measurements and the original final
local documents were completed and validated before the execution environment
disconnected during raw-evidence packaging on 2026-12-13. The final raw archive
upload and the original 21-file documentation update were not confirmed.
This committed record reconstructs results from outputs already observed in the
session and the still-accessible GitHub checks. It is not a byte-for-byte
recovery of the original reports or trial arrays. No statistics were rerun,
no missing trials were synthesized and no failed or uncertain outcome was
changed. Original artifact identities, failures and recovery limitations are in
[evidence-recovery.json](evidence-recovery.json). A hash recorded before the
outage does not establish present artifact availability.

The implementation and five successful workflow runs are on GitHub. Final local
raw evidence needs recovery before independent replay and complete delivery can
be claimed. The PR remains a draft; no whole-product, production, phase or release
acceptance follows from this report.

| Requested gap | Observed result | Remaining limitation |
| --- | --- | --- |
| Public RSS, primary <=20% | Local +31.61–35.93%; all five primary misses | Small prior-version reductions do not reach the target |
| API-key CPU/request, primary <=15% | Local -0.76% [-8.68, +7.10]; hosted +2.23% [-3.42, +6.92] | Both primary results met; advanced 5% remains inconclusive |
| Enabled but unused | All-feature vs previous all-feature CPU -37.86%, RSS -6.37%, allocated bytes/request -67.02% | Candidate all/default RSS +93.68%; startup improvement not established |
| Historical Outbox +6.19% | Fewer producer round trips; long producer interval improves | A/A drift prevents definitive historical causal closure |
| Repeated allocation counts | Six independent N/2N pairs for each comparison; nine Axum count targets met at both levels | Active allocation counts/bytes regress against previous APIKit; bytes are separate |
| Disabled features | All 30 sentinel diagnostics appear in the positive control; no-feature binary unchanged | Finite file exclusion is met; global disabled-runtime claim remains unverified |
| Complete raw evidence delivery | Source, remote CI and these observed summaries accessible | Final local raw reports/archives currently inaccessible after environment outage |

The historical [combined measurement record](../integration-pr-35-36-37/README.md)
and its 106-objective inventory remain unchanged. No comparison subtracts a
historical range from a new range as if they were paired observations.

## Cohorts and comparison rules

Ordinary release measurements are separate from DHAT, Callgrind, idle sampling,
linkage diagnostics and per-file memory snapshots. Local and hosted runs are
different environments and are not pooled. Direct Axum is the behavior-equivalent
overhead reference; previous APIKit is the actual PR #38 revision. No direct-Axum
Outbox equivalent is invented.

| Collection | Completed scope observed before outage |
| --- | --- |
| Local ordinary HTTP | 277/277 observations; zero response failures |
| Public HTTP | 5 scenarios x 3 variants x 9 trials = 135 |
| Active HTTP | 4 scenarios x 3 variants x 9 trials = 108 |
| All/default enabled-unused | 8 paired trials = 16 processes |
| All-feature previous/candidate | 9 paired trials = 18 processes |
| Repeated DHAT | 348 processes, 174 N/2N pairs, six estimates per lane |
| Startup/idle | 32 processes: 8 trials x 4 variants |
| Disabled-module control | 30 gated files, 28 feature labels, positive and negative controls |
| Final per-file RSS diagnostic | 36 processes; 36,000 validated responses |
| Older dormant-linkage diagnostic | 16 processes; superseded ce source, never final acceptance |
| Native PostgreSQL Outbox | 192 processes across two campaigns and four lanes |
| Hosted ordinary HTTP | 243 observations, zero response failures; separate environment |

Local ordinary HTTP used 5 seconds of measured load after 2 seconds of warmup,
16 clients and two load workers. The eight canonical executables were built
with validated source/package/compiler/feature identities and staged on the
same /tmp filesystem. Duplicate build inputs were removed only after equality
checks; canonical executables were retained before the outage. A stale executable
from a failed build is not successful provenance.

The following tables show percent effects and 95% intervals, rounded for reading.
Negative CPU/RSS effects are improvements. The [HTTP recovery record](http-recovery.json)
keeps the precision present in the last observed outputs and labels rounded
values. Full trial arrays and bootstrap inputs are not reconstructed.

## Public endpoints: direct Axum and previous APIKit

| Scenario | CPU vs Axum, % [95% CI] | RSS vs Axum, % [95% CI] | CPU vs previous, % [95% CI] | RSS vs previous, % [95% CI] |
| --- | --- | --- | --- | --- |
| plaintext | 0.14 [-17.73, 9.79] | 33.90 [28.72, 35.82] | -17.06 [-29.35, -12.25] | -2.10 [-3.77, -0.58] |
| json | -8.48 [-16.29, 2.91] | 33.72 [27.35, 35.13] | -20.17 [-28.46, -8.19] | -2.02 [-2.57, -0.95] |
| echo | -3.10 [-5.03, 1.15] | 33.12 [30.23, 38.49] | -9.79 [-15.67, -3.36] | -1.87 [-3.74, -1.06] |
| resources0 | -1.35 [-7.10, 6.37] | 31.61 [31.42, 34.79] | -16.04 [-19.24, -6.96] | -2.20 [-3.14, -0.77] |
| resources32 | 2.48 [-0.59, 11.76] | 35.93 [32.87, 38.11] | -10.80 [-15.54, -7.78] | -0.85 [-2.15, 0.19] |

All five primary CPU results met the 15% limit; all five primary and advanced
RSS results missed. The resources32 prior-version RSS interval still overlaps
zero. For JSON, sampled peak-RSS medians were 3,170,304 bytes for Axum,
4,296,704 for previous APIKit and 4,214,784 for the candidate. These are small
processes: absolute changes and fixed code-page residency matter.

### Where public RSS remains

The separate final memory diagnostic ran six trials per scenario/variant, each
with 1,000 validated responses over one keepalive connection, then closed that
connection before taking one smaps snapshot. All 36 processes exited normally
with code 0. It is a descriptive post-load diagnostic, not the ordinary peak-RSS
acceptance measurement.

| Candidate minus Axum | JSON, KiB median [observed range] | resources32, KiB median [observed range] |
| --- | --- | --- |
| Total resident difference | 966 [892, 992] | 988 [848, 1056] |
| Main executable mappings, all permissions | 920 [844, 952] | 890 [744, 960] |
| Executable subset of the preceding row | 804 [804, 808] | 804 [804, 804] |
| Heap median difference | 8 | 24 |
| Anonymous mapping median difference | 8 | 44 |
| Kernel-named stack median difference | 28 | 24 |

The executable subset is included in the main-file row; do not add them.
Component medians need not sum to the total median. Candidate minus previous
APIKit total medians were -82 KiB for JSON and -80 KiB for resources32.
Main-file medians were -44 and -50 KiB respectively.

Most of this diagnostic's remaining public gap is in main executable file
mappings. It does not justify attributing all RSS to a request buffer or heap.
All binaries used the same /tmp filesystem; Private_Dirty is not proof of Rust
heap or copy-on-write allocation. Main executable mappings reported Anonymous=0
in all 36 processes. Anonymous pages are not assigned to named Rust structures.
See [rss-recovery.json](rss-recovery.json). None of these snapshots is subtracted
from ordinary RSS percentages to manufacture a pass.

## Active routes and authentication

| Scenario | CPU vs Axum, % [95% CI] | RSS vs Axum, % [95% CI] | CPU vs previous, % [95% CI] | RSS vs previous, % [95% CI] |
| --- | --- | --- | --- | --- |
| auth | -0.76 [-8.68, 7.10] | 12.68 [10.61, 13.83] | -24.14 [-29.46, -18.76] | 0.37 [-1.18, 0.56] |
| cache | -5.03 [-10.00, -0.24] | 10.18 [8.94, 12.65] | -22.30 [-25.83, -10.48] | -1.35 [-2.04, 1.26] |
| sql | 5.91 [-17.28, 15.07] | 11.27 [10.14, 12.10] | -10.82 [-29.79, -0.63] | -0.48 [-1.57, 0.03] |
| schema | -9.69 [-12.73, -1.65] | 11.53 [10.22, 12.14] | -8.71 [-12.87, -2.91] | -1.32 [-1.92, -0.20] |

API-key CPU/request meets the 15% primary limit in both environments and improves
against previous APIKit locally by 24.14%. The 5% advanced CPU limit remains
inconclusive. Authentication still resolves/verifies the secret each request;
there is no credential cache, public-route lifecycle bypass or expiration
relaxation.

Local SQL CPU's unrounded upper endpoint is **15.06646123925477%**, so its
primary verdict is inconclusive. Rounding it to 15% would incorrectly pass it.
SQL throughput, P50 and P99 also remain inconclusive; resources32 P99 has
[-7.2886%, +17.1120%] and remains inconclusive. Local nine-scenario primary
counts are throughput 8 met/1 inconclusive, P50 8/1, P99 7/2, CPU 8/1 and
RSS 4 met/5 missed. No portfolio average replaces individual misses.

Hosted results are separately recorded in [hosted-recovery.json](hosted-recovery.json).
Hosted API-key CPU is +2.2326% [-3.4175, +6.9241] versus Axum and -15.311%
[-20.099, -9.042] versus previous APIKit. Hosted public RSS is +20.51–24.17%:
three misses and two inconclusive results, with no primary pass. Hosted primary
counts are throughput 9 met, P50 6 met/3 inconclusive, P99 8/1, CPU 9 met,
RSS 4 met/3 missed/2 inconclusive. These do not overwrite local results.

## Enabled but unused features

Candidate all-feature versus candidate default used eight paired trials.
Candidate all-feature versus previous all-feature used nine independent paired
trials; the two comparisons answer different questions.

| Metric | Candidate all/default, % [95% CI] | Candidate all/previous all, % [95% CI] |
| --- | --- | --- |
| CPU/request | +3.80 [-0.95, +14.24] | -37.86 [-38.70, -25.53] |
| Sampled peak RSS | +93.68 [+84.51, +97.24] | -6.37 [-7.32, -2.88] |
| Listen time | +5.27 [-29.41, +13.61] | +10.18 [-21.32, +192.29] |
| App initialization | -19.57 [-55.38, +63.13] | -27.58 [-46.21, +256.16] |
| Startup RSS | +92.90 [+87.66, +95.34] | -1.37 [-4.38, +0.64] |

No startup-time improvement is established. Loaded all/default RSS medians are
4,255,744 and 8,200,192 bytes. In a separate post-load mapping snapshot the
median difference is 4,009,984 bytes, with 2,441,216 executable-file bytes and
1,404,928 other-file bytes. These categories cover all mapped paths, not only
the main executable, and component medians need not sum.

The 32-process idle series measured 3-second intervals sampled every 0.25 seconds
at 100 kernel CPU ticks/second. All observations had three threads, ten file
descriptors and zero sampled startup/idle CPU ticks. Finite tick resolution does
not establish literal zero work or count internal tasks. Candidate all/default
idle RSS was +91.90% [87.52, 93.12] and listen time +40.09% [27.17, 119.60].
Against previous all-feature, idle RSS and startup timings remained uncertain.
Idle and ordinary listen-time intervals are different cohorts and are both kept.

| Fixture | Previous stripped bytes | Candidate stripped bytes | Dependency packages |
| --- | ---: | ---: | ---: |
| Default | 2,817,776 | 2,738,120 | 82 |
| Active | 13,387,160 | 13,322,264 | 189 |
| All features | 16,398,616 | 16,268,056 | 321 |

Package counts did not change. The all-feature unstripped executable grew from
222,070,248 to 222,551,040 bytes; it is not hidden by the stripped-size decrease.
No cold-build speedup is claimed.

An older ce-source diagnostic removed only the benchmark's dormant active-fixture
call while preserving its public JSON workload. In 16 processes, loaded RSS
fell 27.77% and stripped size 16,265,368 to 6,210,664 bytes. This demonstrates
that fixture linkage contributes to all-feature residency. It used superseded
source, excluded active mode, and is neither final product acceptance nor a
number to subtract from the final feature cost. The original fixture remains
unchanged in matched comparisons.

## Repeated allocations, buffers and disabled controls

[The allocation recovery report](allocation-recovery.md) and its
[machine-readable record](allocation-recovery.json) retain the nine
raw/previous/candidate medians, known intervals, exact box-size attribution,
idle series and finite disabled scope. DHAT used independent N=500 and 2N=1000
processes, each with 100 warmup requests, and six independent trial estimates
per lane. All 348 processes completed before the outage. Source/stack accounting
was validated locally then; its full arrays and 109 stack hashes are not
reconstructed here.

All nine count-per-request comparisons with direct Axum met both <=15% primary
and <=5% advanced thresholds. This does not mean byte parity: candidate
allocated bytes/request are approximately 14.72–37.84% above Axum.
The measured improvements/regressions versus previous APIKit are also retained:

| Scenario | Count effect vs previous, % | Allocated-byte effect vs previous, % |
| --- | ---: | ---: |
| Authentication | +6.82 | +7.77 |
| Cache | +5.40 | +5.41 |
| SQL | +2.89 | +3.15 |
| Schema | +2.94 | +4.73 |
| All-feature unused JSON | about -0.005, interval includes zero | -67.01714 |

Exact allocation-site attribution explains the intended tradeoff:

- Default outer coordinator: 4,552 to 4,328 requested bytes; managed body:
  464 to 472 bytes. Stable public net change is -216 bytes/request.
- All-feature unused outer coordinator: 38,984 to 5,192 bytes; managed body:
  480 to 488 bytes. Net change is -33,784 bytes/request.
- Active outer coordinator: 4,648 to 4,424 bytes. Configured schema boxes add
  728 and 440 bytes; auth adds a 344-byte authorization box and changes the
  authenticator allocation from 424 to 448 bytes. Selected auth sites explain
  +1,320 bytes and +3 calls; other selected active sites explain +952 bytes and
  +2 calls. Variable residuals stay unattributed.
- Hyper's 8,192-byte read buffer is common to the compared variants in the
  observed stacks. Inclusive ancestors are not additive self-cost.

Process peak and exit-live values remain process quantities, not marginal
request allocations, and are not called leaks. An epsilon-scale reversed CI
endpoint in the original plaintext allocated-byte summary is retained as a
floating-point artifact; no count verdict is changed.

The disabled control inserted compile-error sentinels in 30 explicitly gated
module files in an isolated copy. The all-feature positive control emitted all 30 expected sentinel diagnostics;
before/poisoned no-feature executables were byte-identical:
`4dfd866e088a3cb89fbadf9460ab1bf759a9364ee0461c357bfbae7d50299c23`.
The original source was untouched. This completes the declared finite file
exclusion control; conditional items inside shared files and universal disabled
runtime work remain outside that proof. The broader disabled objective stays
unverified.

## PostgreSQL Outbox: improvement and unresolved causality

The [Outbox recovery report](outbox-recovery.md) and
[JSON record](outbox-recovery.json) retain both campaigns, with A/A shown first.
Each has 12 paired trials in A/A, historical, CTE-only and complete-candidate
lanes. Short trials use 100 operations plus ten warmups; long trials use 1,000
plus ten. Together they ran 192 processes, 105,600 measured operations and
1,920 warmups.

PostgreSQL 17.12 used ext4 with fsync, synchronous_commit and full_page_writes
enabled. The original +6.19% result used PostgreSQL 16.4 on a different host;
a new campaign cannot retroactively identify its cause. Native client-probe
CPU/RSS excludes PostgreSQL server consumption and is not production capacity.

| Total operation wall time | Short effect, % [95% CI] | Long effect, % [95% CI] |
| --- | --- | --- |
| A/A | +4.772 [-8.263, +18.471] | +2.458 [+0.098, +6.874] |
| Historical post-PR-34 to PR #38 | +1.711 [-15.935, +8.244] | +1.750 [-3.857, +7.394] |
| PR #38 to CTE-only | +0.393 [-9.051, +27.058] | -0.969 [-3.728, +1.355] |
| PR #38 to full candidate | -2.431 [-20.544, +5.509] | -1.980 [-4.983, -1.028] |

The long producer-only effects are -5.025% [-7.371, -2.534] for CTE-only and
-5.617% [-9.444, -3.173] for the full candidate. However, long A/A total,
producer and claim effects are nonzero. This drift prevents definitive causal
closure of the old aggregate regression. No A/A correction is subtracted, no
outlier is removed and no favorable replacement campaign is selected.

The CTE combines new-event insertion and quota increment while retaining the
namespace lock and subsequent duplicate SELECT in a fresh READ COMMITTED
statement snapshot. It remains inside the caller's business transaction and
requires exactly one affected quota row. Native tests cover real lock waiters,
predecessor commit/rollback, duplicate-at-capacity and quota-trigger failure
rollback. The historical Outbox/SQL/operation sources were unchanged in the old
pair, and the unchanged SQL receiver also slowed. Environment influence is
plausible, not proven. The historical +6.19% outcome remains open.

## Correctness, compatibility and failed attempts

All five hosted workflows at measured source `302cfb0` completed successfully:
Contract/SDK, Security/compatibility, Orders, Rust CI and Performance. See
[hosted-recovery.json](hosted-recovery.json) for immutable run links and the
fresh remote check. GitHub's synthetic merge commit had the same tree as this
source; it was not a repository merge.

Observed final-source Linux tests: 449 default and 824 all-feature executions;
Windows: 444 default and 819 all-feature executions, all with zero failures.
Default/all-feature suites visibly ignored 1/32 tests respectively. The 32
distinct ignored definitions executed in separate Linux native-service/soak
lanes, not as native Windows services. Native PostgreSQL covered 22 tests,
including 15 Outbox tests; Redis and Valkey each covered five, MySQL one,
Garage S3 three and the lifecycle soak one. MSRV 1.95, SemVer, dependency policy,
format/check/Clippy, CLI and contract lanes have their own successful records.
SemVer reports contain 235 passed and 44 skipped checks per evaluated crate;
skips are not converted to passes.

Local final-source verification included 147 core tests, strict all-target/
all-feature core Clippy, formatting, actual old/fixed consumer future-trait
checks, 15 native Outbox tests and 72 measurement-harness integrity tests.
The final broad workspace claim comes from the actual hosted run, not an
unexecuted final local full-workspace suite.

The earlier `3fb2a45` source passed all five workflows, but a separate real
consumer check found an output-dependent Send/Sync regression: retaining
Poll<T> across an await imposed a new output constraint. It was rejected and
fixed in `302cfb0` by ending that temporary before awaiting the pending path.
The ready and pending non-Send output regressions and actual consumer comparison
passed. Earlier green workflows do not erase the failure or validate the old
source.

Retained failed or uncertain attempts include ENOSPC builds, a SIGKILL compiler
attempt, failed native tests caused by ENOSPC followed by an unchanged-source
15/15 retry, the cancelled premature Outbox candidate build, rejected ce-source
HTTP/probe binaries, default-only Clippy failure in unchanged plugins.rs, and
the first oversized allocation-summary generator output. Earlier 64- and
69-case harness logs remain separate; the final actual harness ran 72 cases,
not an inferred sum. The raw records existed locally before the outage;
complete post-outage delivery has not been verified.

## Remaining acceptance work

1. Recover the original final local reports, failed-attempt logs, canonical
   binaries and archive manifest, verify every delivered byte against the
   recorded hashes, and finish publication. Do not replace the originals with
   this reconstruction or claim unavailable arrays were validated anew.
2. Reduce the remaining default executable residency using the identified
   file/symbol ownership, while preserving the full public request lifecycle.
   Recheck all five public scenarios against Axum and prior APIKit.
3. Address the active allocation tradeoff and remaining unused-feature/startup
   costs with separate count, bytes, ordinary CPU and RSS measurements.
4. Resolve Outbox timing on a stable dedicated environment with retained A/A
   controls. Historical causal closure remains distinct from removing a
   demonstrable producer round trip.

No primary or advanced target, safety guarantee, dependency policy, public API
gate, license or CI threshold is relaxed. The update closes no roadmap phase,
does not authorize a release and must not be merged as fully accepted
performance-gap closure while these blockers remain.
