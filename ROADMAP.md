# APIKit roadmap

Updated: 2026-12-16. APIKit is comprehensive, modular Rust API infrastructure
for humans and coding agents. The aim is less recurring application work,
correct and discoverable behavior, broad useful API capabilities and low
measured resource cost. Existing examples serve that goal; they are replaceable
reference consumers, not architectural constraints.

**Product-owner decision:** the first public release is being prepared as
`1.0.0-beta`, under the names and prerequisites in the
[release policy](docs/RELEASE-POLICY.md). No prior APIKit version was published.
Until publication, inadequate APIs, macros, configuration and examples may be
revised without legacy shims under [ADR 0035](docs/adr/0035-product-evolution-and-data-flows.md).
Record deliberate contract changes, update consumers together and preserve
safety/data guarantees and historical evidence. Beta is not production acceptance.

[PRODUCT-TARGETS](docs/PRODUCT-TARGETS.md) retains every numeric threshold and
comparison rule. [FEATURES](docs/FEATURES.md) describes implemented capabilities;
[ARCHITECTURE](docs/ARCHITECTURE.md) describes actual ownership;
[production readiness](docs/PRODUCTION-READINESS.md) tracks R1–R8.
The former chronological entries are retained in
[ROADMAP-HISTORY](docs/ROADMAP-HISTORY.md); they are not the execution order.

## Performance leadership objectives (2026-12-16)

Outperform equivalent hand-written Axum on completed work. The goals below
are additional to the existing primary and advanced regression gates in
[PRODUCT-TARGETS](docs/PRODUCT-TARGETS.md#2-runtime-performance-and-resource-efficiency).
The low end of a range is the objective and the high end the stretch goal.

| Metric vs matched Axum | Objective |
|---|---:|
| Server CPU per completed request | 10% lower |
| Allocations per completion | 30–50% fewer |
| Completed throughput | 5–10% higher |
| P99 | 10% lower |
| Peak RSS | At or below Axum |
| Streaming CPU per useful byte | At or below Axum |
| Unused optional modules | No measurable extra work |

Report each workload separately, including bare Axum and the previous
revision as controls. Require parity and a paired 95% interval inside the
objective for acceptance. Report absolute counts for zero baselines.
Keep release-profile and experimental build results separate.

- [x] Resolve body and extractor limits at registration. Allow typed
  synchronous consumption of bounded upload frames alongside retained bytes.
- [ ] Fuse frame validation and budgeting where the producer contract permits.
  Maintain real EOF verification, byte ownership, cancellation and expiry.
- [x] Measure WebSocket forwarding with ownership transfer under bounded
  queues. Keep detached sends and retained slices fully accounted for.
- [ ] Repeat the [ownership comparisons](benchmarks/E2-BYTE-PROTOCOL.md#ownership-comparisons)
  under independent load. Track CPU, RSS, P99 and allocations separately.
  Include the unchanged owned modes in every regression check.
- [ ] Isolate startup and optional code from hot routes. Compare matched builds
  before adopting a deployment profile. Keep Axum interoperability and require
  attribution before introducing a separate HTTP dispatch implementation.

### PR #52 ownership measurements

The [ownership comparisons](benchmarks/E2-BYTE-PROTOCOL.md#ownership-comparisons)
add two opt-in paths. Ordinary uploads, raw body extractors, retained slices
and independent WebSocket sends keep their existing contracts. The typed
upload adapter may reuse one completed async wrapper (at most 16 KiB per
worker) in addition to the coordinator. Cancellation and abandonment drop
pending captures without recycling them.

Linux x86-64, Rust 1.95.0, release example SHA-256
`0effed1f08fafdc01c42cb7d94ecb7314d2da50db52b7c3e24462a4860765b41`.
Six rotating DHAT 64/128 slopes after four warmups, one client. The six
arms were plain, matched, managed, both specialized modes and the old
managed binary at `cb5fc04`. Each row reports median blocks per completion.
Changes use paired medians and 95% bootstrap intervals against the specialized
hand-written control. Upload servers used CPUs 0–1 and WS servers 4–5.

| Completed work | Plain | Matched owned | APIKit owned | Matched specialized | APIKit specialized | Change in blocks | Change in allocated bytes |
|---|---:|---:|---:|---:|---:|---:|---:|
| Upload SHA-256 64 KiB | 16.00 | 28.23 | 27.16 | 26.00 | 21.10 | −18.82% [−19.16, −18.73] | −4.43% [−9.67, −4.41] |
| WS echo 4 KiB | 0.00 | 4.00 | 3.00 | 2.00 | 0.99 | −50.20% [−50.97, −49.02] | −1.16% [−1.18, −1.14] |

The specialized upload used 3,311 B versus 70,310 B for the previous
retaining handler. The large difference comes from consuming slices
synchronously. It does not apply when the caller needs to retain a frame.
The new WS path moves a single charged message back to its original peer.
Neither result establishes superiority over plain Axum.

Keep handler CPU open. In eight paired local comparisons against direct
typed dispatch without wrapper reuse, 1 MiB CPU rose 12.95% [2.88, 63.90].
A separate twelve-pair series on other cores measured −0.03% [−7.32, 2.06].
For 64 KiB both CPU medians rose (8.78% and 9.33%) with intervals spanning
zero. Recheck under isolated load before selecting a release profile.
Timing, RSS, cross-workload leadership and release acceptance remain open.

### Profile-guided build experiment at 8a8cc17

Keep the release profile unchanged. Rust 1.95.0 x86-64 Linux, same binary
for both sides. Train with `-Cprofile-generate` across both sizes of every
applicable v3/v4 mode plus all four v2 known/unknown download modes, 128
completions per case. Merge with the matching `llvm-profdata` and rebuild
with `-Cprofile-use` for the same explicit target. Trained binary SHA-256
`11ece47265bc808062a8f476bd9caf663336bc7aed95cee978451c853c1c5996`.

Eight rotations of four arms (both specialized implementations, each in
standard and trained builds), 2,048 completions per run except 512 for
1 MiB, four clients. 212,992 verified transfers, zero failures.
Paired median changes with 95% bootstrap intervals as above.

| Work | Trained APIKit peak RSS vs standard APIKit | Trained APIKit peak RSS vs trained matched Axum |
|---|---:|---:|
| Upload 64 KiB | −7.31% [−7.78, −5.78] | +9.71% [8.09, 12.87] |
| Upload 1 MiB | −5.27% [−5.98, −4.17] | +6.78% [5.25, 8.62] |
| WS 4 KiB | −5.46% [−6.93, −3.94] | +10.37% [7.81, 13.86] |
| WS 64 KiB | −4.90% [−7.60, −4.57] | +9.27% [7.64, 12.65] |

A separate six-rotation pre-load sample 80 ms after listener readiness
measured median executable-file mappings of 2,890 vs 2,430 KiB for
APIKit vs matched upload, and 2,330 vs 1,876 KiB after training.
The mapping gap was already present before payload work. Prioritize
startup path attribution over further buffer changes for this RSS gap.
These are same-workload training observations on a shared host. They
do not establish cross-workload gains or disabled-module behavior.

### Shared route plan follow-up

The two precomputed limits initially travelled inside every cloned service.
On the standalone public fixture this raised plaintext and JSON allocation
volume by 24 B/request vs `cb5fc04`. Storing the plan and the existing
runtime behind the same Arc recovered 64 B/request against `ea38ae4`
(40 B below `cb5fc04`). The layer and the service overhead each occupy one
shared pointer. Keep the ready service, authorization and all limits intact.

Linux, Rust 1.95.0, locked benchmark release builds, six balanced independent
DHAT 128/256 slopes after 100 warmups per process. The comparison uses the
hand-written Axum public fixture with the same checked response tasks.
These allocation counts already led on the preceding revision. The plan
change reduces bytes without a significant change in count.

| Public task | Matched allocations | APIKit allocations | Paired change, 95% interval | APIKit bytes | Paired bytes vs matched |
|---|---:|---:|---:|---:|---:|
| Plaintext | 42 | 21 | −50.00% [−50.00, −50.00] | 10,640 | −10.60% |
| JSON | 46 | 25 | −45.65% [−45.66, −45.64] | 10,828 | −10.43% |
| Echo | 56.99 | 38.09 | −33.21% [−33.50, −32.97] | 12,534 | −6.69% |

Keep deployment, RSS, latency and CPU decisions separate. Allocation volume
measures cumulative heap traffic across a request, not resident memory.

## Current baseline and unresolved evidence

The [#47–#49 integration candidate](docs/INTEGRATION-PRS-47-48-49.md) preserves
E1's >=20% infrastructure reduction, combines E2's bounded transfer optimizations
with Q1's one-slot operation storage, and measures the shared runtime separately.
Its historical evidence [index and restoration](docs/evidence/README.md) keep
raw runs accessible outside the current source tree. This candidate does not
close Q1, full E1/E2, production acceptance or publication gates by association.

The [#43–#45 integration record](docs/INTEGRATION-PRS-43-44-45.md) binds the E1,
Q1 and E2 source heads, integration findings and combined checks, on top of the
[#39–#41 baseline](docs/INTEGRATION-PRS-39-40-41.md). Source-PR CI success is not
combined-source acceptance. Merge, numerical target acceptance, deployment
acceptance and release approval remain separate decisions.

| Area | Reviewed state | Remaining work |
| --- | --- | --- |
| Runtime | PR #39 retains original operation/body ownership while reducing ready-path bookkeeping and inactive future state. API-key CPU meets the primary limit in its measured cohorts. | Public RSS still exceeds the 20% primary target; enabled-unused residency/startup, active allocation regressions and historical Outbox causality remain open. The original final local raw archive is unavailable; reconstructed summaries are not replayable raw evidence. |
| Consumer effort | PR #41's scoped source counts: SQLite 118/161 (26.71%), enterprise 1,149/1,440 (20.21%); configuration-inclusive reductions 20.18% and 20.26%. | The 40% advanced source target is missed. Real independent human/agent development-time, tokens, tool calls, correction and configuration improvements remain unverified. |
| Reliability | PR #40 adds real owned identity/secret rotation, process recovery, S3 orphan-state and TLS-relay/soak evidence. Integration extends SDK finalization deadline checks. | Real deployment issuer/ingress/IAM, online open-stream revocation, native TLS/mTLS, host/HA recovery, automatic age-based S3 cleanup and independent-host production-duration soak remain open. |
| Data flows | Managed HTTP body ownership, storage byte streams, JSON WS/SSE and all four native gRPC forms exist. | E2 implements declared opaque HTTP bytes and binary WS under existing owners; exact acceptance is tracked separately. WebSocket messages of operation sockets can be compressed (ADR 0039). Compression elsewhere and payload encryption remain planned. |

These results retain the source/cohort limits in their original records. They
are not fresh measurements of a later merged head. P0–P3 parent gates remain
open; the full phase criteria below are retained.

The integration baseline recorded E1 source reduction **-3.64%** and active RSS **+71.16%**, Q1 public RSS
**+30.37–35.93%**, and E2 large-transfer throughput/CPU and allocation gaps
remain open. These are source-PR measurements, not new integrated-candidate
results. Source evidence is retained unchanged; combined observations have a
separate provenance and do not close a missed target by association.

The [core runtime follow-up](docs/performance/core-runtime-costs/README.md)
starts from integrated main `048c72e`. It records smaller per-operation future
storage, reduced repeated Outbox decoding and explicit outbox bind registration,
with separate final-candidate measurements and retained rejected experiments.
All nine local allocation-count comparisons meet the primary and advanced
ceilings; this does not certify RSS, CPU or latency. Historical Outbox duration
causality and the broader Q1 acceptance remain open.

### Q1 and E2 after PR #50

Main `029b440` includes the [integration and previous measurements](docs/INTEGRATION-PRS-47-48-49.md).
The inbound-only limit change uses the same native frame limiter without
wrapping each response. The hard limit also applies when a handler accepts
the raw body. Tonic retains per-message accounting.

Linux x86-64, Rust 1.95.0, release, matched fixtures on shared loopback.
Six balanced trials per variant at 128/256 completed requests (DHAT).
Figures are median allocations per request.

| Path | Direct Axum | Main | Candidate |
| --- | ---: | ---: | ---: |
| /plaintext | 42.00 | 35.00 | 33.00 |
| /echo | 57.11 | 50.01 | 49.01 |

Plaintext bytes fell from 14,167 to 14,151 versus 11,901 for Axum.
Separately, the 64 KiB E2 diagnostic measured 43 unknown download and
45.03 upload allocations versus native 25 and 26.05. Both miss the 15%
overhead limit. Known-length transfer recovery remains open.

Public HTTP peak RSS was 27.41–33.56% above Axum across five scenarios
(six trials, 250 ms warmup, 750 ms measurement). Every paired RSS interval
against main included zero. Across 30 post-load samples per variant, median
executable mapping RSS was 2,420 KiB versus 1,632 KiB for Axum, while both
heap medians were 180 KiB. Prioritize mapping attribution alongside unused
feature and E1 embedded costs. Shared-host timing overlapped other work.
The initial 32-resource throughput delta against main was −10.08%. A separate
six-trial follow-up with disjoint CPU sets (350 ms warmup, 1.5 s measurement)
gave −8.56% [−18.72,+13.79] against main and +5.70% [−14.97,+23.23]
against Axum. Both 95% intervals cross the primary loss threshold. Keep
throughput acceptance open and retain the two cohorts separately.

### Q1 startup and executable residency follow-up

The next cohort compares direct Axum, the incoming-body change at `8b13fa0`
and the shared startup/cleanup implementation. Linux x86-64, Rust 1.95.0,
release, separate CPU sets (server 0–1, client 2–3), 350 ms warmup, 1.5 s
measurement, six balanced trials per variant. All 90 runs completed with
8,006,285 successful requests and zero request failures. Values are medians
of paired changes in sampled peak process RSS with 95% intervals.

| Path | vs 8b13fa0 | vs Axum |
| --- | ---: | ---: |
| /plaintext | −5.97% [−7.88, −3.23] | +23.21% [+20.36, +24.10] |
| /json | −6.60% [−8.13, −2.37] | +21.34% [+18.47, +24.73] |
| /echo | −4.45% [−6.35, −0.92] | +24.74% [+21.19, +29.31] |
| /resources, 0 | −5.28% [−6.32, −3.93] | +23.65% [+22.62, +26.15] |
| /resources, 32 | −4.00% [−5.22, −1.56] | +24.44% [+23.46, +27.43] |

Post-load medians across 30 runs per variant show executable server pages
falling from 1,860 to 1,688 KiB (Axum 1,076), other executable files stable
at 560 KiB (Axum 556), named stack 68 to 36 KiB, allocator heap unchanged
at 180 KiB. These are snapshots, not a decomposition of sampled peaks.
Stripped size fell from 2,734,168 to 2,503,168 bytes. A single no-request
DHAT process run per configuration showed cumulative bytes allocated
increasing from 110,885 to 116,800 without resources and 266,350 to 273,609
with 32 resources. The startup box is allocated once per build.

All five RSS medians still exceed 20% over Axum. Timing intervals remain
too wide for general acceptance. With zero resources, /resources P99 rose
16.55% [+1.27, +54.85] versus 8b13fa0 and 10.32% [−14.90, +22.93] versus Axum.
A separate 12-pair recheck (3 s measurement, same CPU placement) versus
8b13fa0 gave P99 +4.97% [−9.02, +11.83], throughput +0.62% [−1.61, +6.11],
CPU/request −4.65% [−8.37, +3.34] and RSS −5.09% [−6.18, −4.71].
Keep both cohorts separate. The recheck has no direct Axum comparison.

### HTTP dispatch after PR #51

Starting at `1e8b206`, the follow-up applies request limits and the coordinator
to a shared HTTP handler before method routing boxes the service. The public
route API and the separate Tonic message limits are unchanged.

Linux x86-64, Rust 1.95.0 release, Valgrind 3.24 DHAT, 64 KiB HTTP transfers,
six balanced trials, one connection, four warmups and 64/128 completed
operations per slope. Native and candidate run in separate modes of the
same binary. The prior APIKit binary uses the same fixture on main.
Values are marginal allocation count medians and paired changes with 95%
bootstrap intervals. These are diagnostic runs, separate from timing.

| Operation | Native | Main | Candidate | vs main | vs native |
| --- | ---: | ---: | ---: | ---: | ---: |
| Unknown-length download | 23.95 | 41.95 | 37.95 | −9.53% [−9.75, −9.46] | +58.45% [+58.08, +58.63] |
| Upload | 26.19 | 45.17 | 41.18 | −8.69% [−9.22, −8.27] | +57.40% [+56.63, +58.05] |

Median allocated bytes increased by about eight per operation versus main.
The 15% count limit remains open. Further work must preserve the request
extensions used by extractors, transfer ownership through retained slices,
origin validation before persistence, and cancellation on drop. The release
decision remains deferred pending outstanding targets and acceptance checks.

### Byte ownership and resource startup follow-up

The next iteration combines the native upload limit and byte window, stores
the download adapter directly in the response owner and reuses one private
marker map per thread. A pending WebSocket read now waits for its socket
waker. Resource snapshots use a single sorted vector and private lookup
tables preserve lexical wave selection and reverse cleanup.

On Linux x86-64 with Rust 1.95.0 release and Valgrind 3.24 DHAT, six balanced
64/128-operation pairs per case used one connection, four warmups and 64 KiB
payloads. Native and candidate use the same executable. The reference is the
preceding PR commit `a5d6c66`. Values are medians of marginal allocations.
Intervals are paired 95% bootstrap estimates.

| Transfer | Native | a5d6c66 | Candidate | vs a5d6c66 | vs native |
| --- | ---: | ---: | ---: | ---: | ---: |
| Unknown download | 23.95 | 37.95 | 33.90 | −10.63% [−10.85, −10.48] | +41.52% [+41.18, +41.81] |
| Upload | 26.24 | 41.37 | 36.19 | −12.79% [−13.08, −12.00] | +37.91% [+36.77, +39.72] |

Allocated bytes per transfer fell 0.27% and 0.31% respectively. The count
target remains open. These instrumented trials provide no latency or CPU
acceptance. The stripped public fixture fell from 2,451,944 to 2,398,704
bytes. [PR #52](https://github.com/ugur-murat-alt/ApiKit/pull/52) records
the separate public RSS and active transfer measurements.

### PR #52 cost decomposition

The [opt-in E2 protocol](benchmarks/E2-BYTE-PROTOCOL.md#cost-decomposition-v2-opt-in)
adds plain and hand-matched Axum while retaining the historical bounded native
control. The original "native" already paid for quotas, ownership, cancellation
and deadlines. The matched mode adds direct correlation headers and bounded
WS application dispatch for the specific successful tasks. It is not a
substitute for the full production failure matrix.

The runtime now shares a fixed owner between the two response header values.
Queue and byte reservations share one send deadline and register timer and
cancellation waiters only on suspension. WS and SSE skip the idle clock and
activity lock when the absolute connection lifetime already expires first.
No public API, quota, queue depth, payload ceiling or target changed.

Linux x86-64, Rust 1.95.0, release example SHA-256
`3cd7592a51215f5a152bdee4a7133c0a7de7cb23cc8434124b42a33e66439a50`.
One DHAT 3.24 pair per cell, 64/128 operations, four warmups, one client.
Blocks per completed transfer are diagnostic slopes, not an acceptance run.

| Work | Plain | Native | Matched | APIKit | APIKit vs matched |
|---|---:|---:|---:|---:|---:|
| Unknown 64 KiB | 17.95 | 23.95 | 25.95 | 32.95 | +26.97% |
| Upload 64 KiB | 16.02 | 26.00 | 28.17 | 35.14 | +24.74% |
| WS 4 KiB | 0.00 | 4.00 | 4.00 | 3.02 | −24.61% |

Compared with 34a0f63 (33.95 and 36.14 HTTP blocks), the two header
allocations of 36 and 55 bytes became one 104-byte owner. This saves one
allocation at a cost of 13 additional allocated bytes. Separate HTTP request
extensions, map growth, cancellation state and dispatch futures remain visible
in DHAT. Do not attribute the entire remaining delta to any one of them.
An initial generic Axum correlation middleware added about 15 allocations.
Using direct responses and static header names instead kept the control lean.
The historical native gaps are still +37.57% and +35.16% for HTTP.

Four rotated 1,024-operation trials per mode and task, 131,072 verified
operations, four clients, two workers. CPU is server process ns per payload
byte. Last three columns compare APIKit with matched Axum (ratio of medians).
Shared loopback, server CPUs 0–1 and clients 2–3. Concurrent validation on the
host, including Rust builds on 4–8, makes this an exploratory cohort.

| Task | Plain | Native | Matched | APIKit | CPU Δ | Throughput Δ | P99 Δ |
|---|---:|---:|---:|---:|---:|---:|---:|
| Known 64 KiB | 0.514 | 0.649 | 0.683 | 0.738 | +7.96% | +9.72% | −24.72% |
| Known 1 MiB | 0.374 | 0.451 | 0.442 | 0.440 | −0.41% | +3.06% | −30.13% |
| Unknown 64 KiB | 0.560 | 0.563 | 0.552 | 0.724 | +31.09% | −16.47% | +10.77% |
| Unknown 1 MiB | 0.345 | 0.443 | 0.478 | 0.569 | +18.99% | −11.09% | +0.86% |
| Upload 64 KiB | 1.689 | 1.752 | 1.726 | 1.954 | +13.20% | +12.25% | −10.80% |
| Upload 1 MiB | 0.852 | 0.938 | 0.852 | 0.996 | +16.92% | −9.34% | +15.97% |
| WS 4 KiB | 4.385 | 4.984 | 7.894 | 8.052 | +2.01% | +11.05% | +0.77% |
| WS 64 KiB | 0.567 | 0.638 | 0.901 | 0.943 | +4.64% | −9.33% | +21.06% |

The native-to-matched WS step includes queue dispatch. The 4 KiB CPU
difference against native remains +61.6%. Shared-binary E2 sampled peak RSS
was +5.94 to +13.04% vs matched. This does not retest standalone public RSS.

Callgrind 3.24, separate single-client 64/256 operation slopes, four warmups.
Instruction counts are diagnostic, neither elapsed time nor CPU acceptance.

| Task | Plain | Native | Matched | APIKit | 34a0f63 |
|---|---:|---:|---:|---:|---:|
| WS 4 KiB | 28,857 | 31,794 | 51,000 | 44,198 | 45,131 |
| Unknown 64 KiB | 83,411 | 87,576 | 89,827 | 101,577 | 101,644 |
| Upload 64 KiB | 3,542,111 | 3,616,353 | 3,618,241 | 3,639,184 | 3,638,660 |

A separate alternating 12-pair WS 4 KiB comparison against 34a0f63, 8,192
messages/run, was inconclusive. With concurrent validation the paired median
CPU delta was +9.59%, throughput −7.13% and P99 +37.17%. After validation
ended, a fresh 12 pairs gave CPU +6.41% [−18.67, +12.62], throughput −3.12%
[−10.77, +24.35] and P99 +2.71% [−24.43, +29.21] (95% paired bootstrap,
10,000 resamples, seed 52). The earlier reservation-only pilot also showed
a possible throughput loss (−11.47% over five pairs). No confirmed WS timing
win. Retain the original targets and keep the performance gates open.

## Runtime comparison and request ownership (PR #52)

The objective is to outperform direct Axum on equivalent completed work.
Keep the original [numeric gates](docs/PRODUCT-TARGETS.md#2-runtime-performance-and-resource-efficiency)
and distinguish bare transfer, bounded native transfer, hand-written matched
success path and managed service. The latter also owns request lifecycle,
cancellation and budgets. Do not extrapolate success-path parity to failures.

One managed request scope now supplies the operation, trace, cancellation
and request metadata. Migrate raw extension extractors using the
[handler guide](docs/AGENT-GUIDE.md#managed-request-data). Fallback runtimes
bind once after configuration. In six rotating DHAT slope comparisons the
64 KiB unknown download and upload used 26.95 and 29.11 allocations per
completion versus 25.95 and 28.05 matched. The paired overheads (+3.85%,
+3.84%) pass the advanced count limit but still leave work to beat Axum.
4 KiB WebSocket used 3 versus 4 allocations. These local diagnostic results
do not establish timing, memory, or release acceptance.

### Completed dispatch and byte window reuse

After d8995dd each worker can retain one completed request future (at most
16 KiB) and one empty byte window allocation. A pending dispatch drops
normally. A retained payload keeps its quota until the final owner releases
it. No permits, semaphores or tenant references enter the spare window.
A forced shutdown registers a waiter only if the operation suspends.

Linux x86-64, Rust 1.95.0 release, DHAT 3.24. Six rotating repeats of the
[v2](benchmarks/E2-BYTE-PROTOCOL.md#cost-decomposition-v2-opt-in) plain,
matched and APIKit public success tasks. One client, four warmups, 64/128
operation slopes, worker CPUs 4–5. Binary SHA-256
`53cc180b405caa85888b25b772315ce53ef983ef42d000859bb0c0b584cafc0b`.
Medians and paired change against matched (95% percentile bootstrap, 10,000
resamples, seed 52). Count and bytes are separate measurements.

| Work | Plain blocks | Matched blocks | APIKit blocks | Paired change, blocks | Paired change, bytes |
|---|---:|---:|---:|---:|---:|
| Unknown 64 KiB | 17.95 | 25.95 | 24.95 | −3.85% [−4.24, −3.82] | +1.45% |
| Upload 64 KiB | 15.99 | 28.21 | 27.05 | −4.15% [−4.80, −2.79] | +1.80% |
| WS 4 KiB | 0.00 | 4.00 | 2.99 | −25.39% [−25.49, −24.80] | −0.59% |

Plain upload allocated 2,286 bytes versus 69,030 matched and 70,273 managed.
The bounded implementations charge retained slices and compact backing
buffers. Plain echo can forward borrowed data without a marginal allocation.
The count advantage over matched does not establish a CPU, RSS or latency win.

## E1 reference candidate status

The [frozen E1 acceptance contract](docs/E1-IDENTITY-ACCEPTANCE.md) defines the
14 provider-backed operations and matched native/agent experiment scope.
Both APIKit and direct Axum now implement the 14 operations with real Keycloak,
PostgreSQL, protected server-side sessions and transactional outbox delivery.
Canonical redirect/cookie/CSRF contracts, typed verified request context and
resource-backed authenticator binding remove concrete consumer duplication.
The [execution ledger](docs/E1-IDENTITY-EXECUTION.md) separates real protocol
acceptance from browser/SDK, source cost, task experiments and runtime gates.
The historical maintained candidate passed 44/44 real sandboxed-browser/service/SDK cases.
All six independent observational maintenance sessions were accepted, but their
paired median time reduction was -27.79% and required provider telemetry was
unavailable. The matched release `/me` measurement completed twelve trials with
57,038 successful requests and zero failures; RSS overhead was 71.16%, above
the 20% primary limit. Its source comparison was 2,678/2,584 (-3.64%).

The consumer-efficiency follow-up moves reusable native OIDC glue into an
optional adapter, uses typed context/endpoint composition and shares standard
error schemas. Current consumer infrastructure is 2,026/2,659 (**23.81% less**);
including authored configuration it is 2,123/2,754 (**22.91% less**). Fixed old
native denominators still yield **21.59% / 20.69%**, passing the 20% source
arithmetic target without relying on comparison-glue growth. The 40% target is
missed. The measured deployment build's RSS overhead is **23.93%** (95% interval
22.16–25.13%), so the 20% RSS target remains missed. CPU/request meets its 15%
primary limit in that campaign; latency/throughput remain inconclusive. The
default CLI build separately measures **47.65%** RSS overhead (46.08–48.51%)
and also misses the 20% limit. E1 stays open for the remaining
runtime and qualifying task/agent-productivity evidence and current-head CI;
source reduction does not establish the 30% task-time target.

## Next work and dependencies

Each row is a usable, verified increment, not a promise that helper syntax or a
feature flag completes the area. Performance and reliability work run alongside
capability development and are checked again after relevant changes.

| ID / order | Work and outcome | Completion evidence / dependency |
| --- | --- | --- |
| I1 — E1/Q1/E2 integration | Combine #43/#44/#45 on main b95b3f4, retaining source histories and evidence; reconcile identity/CSRF, byte admission, schema fast paths, canonical tooling and strict API disposition. | Current combined-source default/all-feature, Linux/Windows/MSRV, independent workspaces, real E1 browser/service/SDK and E2 native-client cases, native actual-base API comparison and performance regression CI. Record failed/skipped outcomes; source target misses remain open. No release claim. |
| Q1 — continuous performance | Attribute and reduce public RSS; reduce compiled-but-unused residency/startup and active allocation costs; establish Outbox causality with controlled A/A and paired trials. | Unchanged <=20% RSS, <=15% CPU and allocation-count primary limits; unchanged advanced targets. Record source/binary/raw provenance, uncertainty and disabled/enabled-unused/active costs. Recover and byte-verify original #39 raw artifacts, or run a new independently labelled campaign without rewriting the missing historical evidence. [Independent v2 campaign and retained evidence](docs/performance/q1-after-42/results-v2.md): repeated local/hosted cohorts, total-RSS misses, measured startup/linkage reductions, an adverse startup interval and unresolved historical Outbox causality; Q1 remains open. |
| E1 — complete developer/agent workflow | Freeze and implement a >10-endpoint provider-backed identity/user reference, including refresh/logout/session revocation and failure paths; simplify typed module/context/resource/policy/SQL composition where the workflow demonstrates recurring burden. | Working real-verifier flows, tenant/object checks, generated-project/contract/native escape-hatch tests, an equivalent native comparator and independent task trials. Exact public syntax follows the architecture review; no second DI/lifecycle/ORM. Examples may be rewritten with new versioned measurements. |
| E2 — managed byte and live data | Complete HTTP byte upload/download and WS binary/explicit codec support on existing owners; distinguish opaque transfers from framed messages; add response/queued/decoded-byte budgets, cancellation and slow-peer behavior. | End-to-end byte integrity, fragmentation, partial/error/EOF, expiry, backpressure/drop/shutdown, discovery/contracts/CLI and native-client tests. E1's contract/task design informs this work; native gRPC and textual SSE remain intact. |
| E3 — optional compression | Add protocol-appropriate native compression after E2's representation and budget contracts; HTTP negotiation/cache semantics, WS extension capability verification and gRPC native options stay distinct. | Encoded/decoded/expansion/CPU/memory limits, unsupported negotiation, flush/heartbeat/proxy behavior, sensitive-data policy, wire-byte/latency/CPU/RSS measurements and off/unused/active isolation. No global compression switch. |
| E4a — identity and transport lifetime | Complete session/ongoing entitlement lifecycle with mature providers and validate actual TLS/proxy/native-client boundaries alongside E1/Q2; this need not wait for binary streams. | Real login → authorized stream → expiry/revocation → reconnect; authority outage, role changes and real native-client/deployment TLS acceptance. Immutable principal snapshots must not be advertised as online revocation. |
| E4b — optional payload protection | Design payload encryption for a declared trust boundary and client set, consuming E2's byte/framing contract and the accepted identity/key lifecycle. | Reviewed format/library, tenant/purpose key access, key rotation, authenticated record/truncation semantics and interoperable consumers. Plain payload and plaintext transport are separate choices; no hidden-schema validation claim. |
| Q2 — continuous reliability and remaining modules | Close R1–R8 evidence gaps and continue existing SQL/cache/resilience/jobs/events/outbox/storage/plugin goals; make durable versus volatile behavior and uncertain effects explicit. | Actual service/deployment recovery, current consumer/platform tests, declared delivery/retention/reconciliation and post-load resource recovery. A stream feature does not replace durable jobs/broker/storage work or close those phase gates. |
| E5 — portfolio acceptance | Run complete tasks across minimal REST, SQL CRUD, multi-tenant, financial, realtime, distributed and background profiles as capabilities become usable. | Matched native baselines, all attempted human/agent runs, actual token/tool telemetry, supported generated clients, cold/warm costs and measurable regression reports. Do not wait for a final release to collect evidence. |

**Immediate next assignments after integration:** Q1's RSS/unused-feature/Outbox
evidence gaps, E1's source-cost/productivity and active RSS gaps, and E2's
large-transfer/allocation costs and remaining deployment acceptance. The shared
identity, byte, policy and canonical tooling contracts remain one integration
boundary. E4a proceeds with E1/Q2. E3 and E4b consume accepted byte/identity
contracts and remain separate work; Q2 stays active throughout.

## Completion rule for every increment

A supported capability includes implementation, the real consumer path,
negative/failure behavior, discovery/contract metadata, CLI/example coverage,
relevant native/generated clients and measured costs. No empty successful
handler, unexecuted example or unsupported SDK option counts as complete.
Record exclusions and remaining work against a named workstream rather than
using "pre-alpha" to leave ownership or correctness undefined. Conversely,
missing optional capabilities do not justify inventing a universal abstraction
before a concrete requirement and native-library fit are established.

## Product principles

1. API-first, contract-first, type-safe, explicit policies and automated checks. Unpublished pre-alpha APIs can be redesigned under ADR 0035; preserve correctness and make contract changes explicit.
2. API developers describe behavior; shared standards are infrastructure. Domain rules are never inferred. Optimize consumer effort, not the size of APIKit itself; keep comprehensive optional capabilities useful to humans and coding agents.
3. REST/JSON, byte transfers and realtime/native RPC share transport-neutral resource and policy foundations while retaining protocol-specific semantics.
4. Use Axum/Tower/Hyper/Tokio/Serde, SQLx, Moka, Redis/Valkey etc. rather than reimplementing proven drivers and algorithms.
5. Optional integrations are independently compiled/activated; no mandatory DB, cache, Redis, OIDC, metrics exporter or cloud service.
6. No hidden I/O on app construction, unbounded fan-out, blanket retries, blanket caches, implicit destructive migrations or background tasks without owners.
7. APIKit is not a full-stack framework, ORM, HTTP engine, crypto library, scheduler cluster or microservice orchestrator.

## Phase 0: foundation and verification (P0)

- [ ] Verification and release baseline (`partial`): the prior 0.2 integration passed combined Linux/Windows/default/all-feature/no-default checks, Clippy, locked resolution, formatting, CLI scenarios and PostgreSQL service tests. The independent optional-feature matrix and service gates are present; current candidate results remain separate. ADR 0018 declares MSRV and dependency/license/public API gates; candidate verification, future advisory review, performance acceptance and beta publication prerequisites remain open. Combined CI success does not establish release readiness.
- [ ] Resource lifecycle (`partial`): DAG validation, typed handles, bounded waves, cancellation-safe startup, global startup/shutdown budgets, rollback and current state are implemented. ADR 0016 adds opt-in automatic in-place recovery/polling, finite attempts/backoff and hysteresis. Failed-start replacement/process restart, event delivery and production-scale stress/soak remain open.
- [ ] Request lifecycle (`partial`): request IDs, single deadline, authorization, scoped capacity, input limits, validated extractors, normalized errors and bounded traces are implemented. ADR 0016 extends ownership/deadline/cancellation through response EOF/error/drop. Complete disconnect coverage, response byte quotas and blocking/CPU isolation remain open.
- [ ] API builder/policy (`partial`): explicit access, fail-closed missing-provider/profile checks, typed restrictive overrides, route inventory, version/deprecation and contract validation are implemented. Static resolved-policy export is available through discovery; richer policy tiers and an audited Axum escape-hatch contract remain open; lower-scope limits never relax authorization.
- [ ] Configuration/secrets (`partial`): programmatic bounded `Config` and CLI environment credential references/redaction exist. Shared typed settings, explicit JSON file/profile/environment precedence, and a deadline-bound secret-provider contract with env implementation and opt-in redaction are implemented in source (ADR 0008); the CLI uses this provider contract (ADR 0014); rotation, additional providers and application-specific config schemas remain open. No hot reload.
- [ ] Task supervisor (`partial`): bounded ownership/admission, names/IDs, cancellation/deadlines, drain/abort and bounded outcome records are implemented. The facade uses the same owner for submitted application tasks and health polling, joining before resource stop. Automatic discovery, restart/blocking-work policy and process-memory bounds remain open.
- [ ] Resource budget (`partial`): scoped permits now cover response-body lifetime; resource/app startup/cleanup, server grace/force, task and connection limits are explicit (ADR 0016). Request, secret, resilience and adapter operations keep the same deadline/cancellation primitive. Driver capacity auto-sizing, CPU/response-byte quotas and hard process-memory limits remain open.
- [ ] Health manager (`partial`): startup evidence, bounded probes/dependency propagation, unprobed status and in-place recovery exist. Opt-in supervised polling and bounded automatic recovery use consecutive-observation hysteresis without masking live unhealthy reports. On-demand whole-graph deadlines and adaptive/distributed scheduling remain open. CLI unprobed evidence stays incomplete.
- [ ] Macros (`partial`): opt-in `#[endpoint]`, `ApiModel` + Schemars derive, explicit validation adapter, typed `routes!` and trybuild fixtures. Builder remains canonical; unsupported signatures use the builder. ADR 0015 extends optional JSON, named paths, HTTP parts, text/header responses and Cargo crate-name hygiene. Multipart/custom extractors and arbitrary response wrappers remain open; current CI evidence is tracked separately.
- [ ] OpenAPI (`partial`): single route/schema inventory exports OpenAPI 3.1 with typed request/response schemas, named path and object-query metadata, explicit error/status/media and bearer/header-key schemes; CLI consumes standalone Draft 2020-12 schemas. ADR 0015 adds optional offline JSON/text runtime checks, snapshots and compatibility gates. E2 adds declared binary metadata; arbitrary stream schemas, parameter encodings, broader auth schemes and semantic linting remain open.
- [ ] CLI/test runner (`partial`): `routes`, `check`, `doctor`, `health`, `call`, `test`, `trace`, `openapi`, `serve`, fixture inventory, per-case factory isolation, credential references, negative cases, body/header/schema checks and report/exit semantics are implemented. Loopback, conservative `--changed` selection and bounded serial launcher `watch` exist. ADR 0014 adds explicit read-only live transport, provider-backed credentials, bounded isolated setup/teardown requests, generators, `dev`, standalone `build` and `migrate`. ADR 0021 adds static discovery, actionable diagnostics, owned PostgreSQL fixture scopes, dependency-aware watch via the same conservative selector, and `bench` over the existing local harness. Compiler-derived dependencies and general transactional rollback fixtures remain planned. Skipped/empty/failed runs must remain non-green.

**Exit gate remains open:** earlier revisions have build/lifecycle/CLI evidence; current combined-head evidence is recorded separately in VERIFICATION. The remaining P0 workstreams, declared MSRV/gate verification, release decisions and benchmark acceptance still require completion. Source completeness, package count or CI success alone cannot substitute for the whole gate.

## Phase 1: integrations and production behavior (P1)

Adapter increment: see [ADR 0009](docs/adr/0009-data-cache-adapters.md) and [data/cache guide](docs/DATA-CACHE.md). Source heads passed their own committed-lock and service checks. The combined revision is checked separately; parent phase and remaining production acceptance boxes stay open.

- [ ] Resilience policy (`partial`): source includes explicit repeatability, bounded attempts, exponential equal jitter, absolute deadline/cancellation, per-dependency circuit breakers, fail-fast bulkheads, static dependency policies and resource-owned close/drain (ADR 0008). Adapters can explicitly reuse the same operation context. Automatic driver adoption/outbound propagation, degraded-mode policies, cross-process retry budgets and production stress/soak remain open.
- [ ] SQLx adapter: native PostgreSQL/SQLite/MySQL pools, bounded helpers and explicit programmatic migrations implemented (exact revision evidence in VERIFICATION); multiple named typed pools, acquisition and statement/transaction deadlines, lifecycle hooks, health, explicit migration CLI, transaction helpers, connection budgets. Use driver-native types; no generic query language or ORM.
- [ ] Authentication adapters (`partial`): ADR 0011 implements verified immutable PrincipalContext/tenant types, API key via SecretProvider, asymmetric JWT and pinned OIDC discovery/JWKS with explicit issuer/audience/expiry/algorithm/key-use validation and bounded rotation. All-of role/permission/tenant route policy and authoritative resource/owner checks, legacy Authorizer compatibility, exact allowlist CORS and runtime-derived OpenAPI are implemented. Provider rotation is observed per API-key resolution; OIDC key rotation obeys TTL/cooldown. Owned HTTPS rotation/revocation fixtures exist (ADR 0034); the E1 reference now implements provider-backed login/PKCE and local sessions with its separate acceptance ledger. Production issuer/TLS acceptance, online open-stream revocation/entitlement refresh, multiple issuers, generic opaque-token adapters, audits and operational stress remain open. E1/E4 extend mature provider/session adapters; no custom cryptography or identity server.
- [ ] HTTP client adapter (`partial`): native reqwest/rustls compatibility adapter retained; additive managed named destinations, validated DNS/pinned private services, independent request and HTTP/1 exchange capacities, bounded body/headers, explicit same-origin redirects, W3C propagation, shared deadline/cancellation and opt-in existing resilience are implemented (ADR 0013). Managed mode disables idle pooling/native retries; production network/TLS evidence, HTTP2 and reusable pools with auditable live-socket limits remain open. Inbound access and outbound egress are separate policies.
- [ ] Observability (`partial`): existing spans/stage traces now share typed bounded W3C context; finite operation catalogs provide count, active, outcomes, errors and latency histograms with cumulative P50/P95/P99 bucket estimates. SQL pool/cache/resilience/lifecycle observation contracts with explicit SQL/CacheAside/Resilience bindings, finite traffic outcomes, optional Prometheus exposition and native OpenTelemetry API instruments/context/span helpers are implemented (ADR 0013). Interval RPS/windowed quantiles use exported counters/buckets. No automatic exporter/provider/server, arbitrary identity labels or queues; automatic raw-driver instrumentation, CPU/RAM, SDK transport acceptance and measured overhead remain open.
- [ ] Cache modules (`partial`): Moka, scoped Redis/Valkey, optional L1/L2 and CacheAside remain the data foundation. ADR 0012 adds opt-in origin HTTP caching: bounded full-200 GET/HEAD, explicit public/tenant/principal scope, configured Vary, ETag/304, Date/Age freshness and exact invalidation. Unknown-length/no-cache/no-store/unsupported responses conservatively bypass; conditional handling on bypass paths remains application-owned. Proxy completeness, stale-while-revalidate, cross-process invalidation/coherence and production stress remain open.
- [ ] Rate limiting (`partial`): explicit global ingress, shared policy, endpoint and verified-principal fixed-lifetime quotas; bounded non-evicting coordination admission over Moka or optional Redis/Valkey, atomic CAS, 429/no-store/rounded conservative Retry-After and fail-closed failures (ADR 0012). Sliding-window fairness, distributed durability acceptance and proxy/IP-based policies remain open; headers never assert identity.
- [ ] Idempotency (`partial`): opt-in tenant/principal/operation-scoped atomic claim, SHA-256 exact request fingerprint, bounded completed replay with TTL, persistent pending/unknown state, fenced explicit reconciliation and request-budget/Once resilience integration (ADR 0012). No automatic handler replay, claim takeover or exactly-once claim. Transactional business-ledger/outbox coupling, durable failover acceptance and crash/restart reconciliation remain open.
- [x] Standard data helper slice: bounded cursor/offset pagination, typed scope/version/order binding, explicit unique sort tie-breaker, strict overfetch progress and typed filter validation (ADR 0015). Query predicates, authorization, collation and snapshot isolation remain application-owned; cursors are not authentication.
- [x] Contract compatibility slice: deterministic registry snapshots, pinned oasdiff breaking gate against base, explicit URL-major and deprecation/sunset workflow (ADR 0015). Broader semantic linting, schema/media coverage and release approval remain separate.
- [ ] Audit trail (`partial`): typed actor/action/resource/outcome, issuer-safe verified-principal factory and trace correlation; bounded opaque identifiers and default delivery/Debug redaction; optional AuditSink append/flush contract with explicit buffered/durable receipts, fail-fast capacity, OperationContext, ResourceGraph shutdown and supervised-task usage are implemented (ADR 0013). No default store/queue/retry; persistence implementation, retention/access isolation, transactional coupling and integrity guarantees remain adapter/application work.
- [ ] Test harness (`partial`): per-case setup/teardown request sequences, fresh test resources, negative authorization/validation cases and replayable v1 reports are implemented. Explicit PostgreSQL schema fixture ownership is implemented by ADR 0021; other backend scopes, automatic transactional business rollback, property-based generation and fault injection remain broader work; do not treat OpenAPI success as domain correctness.
- [ ] SDK generation (`partial`): Rust/TypeScript via pinned OpenAPI Generator, typed compilation and actual quickstart acceptance gates are implemented (ADR 0015); exact-head execution is in VERIFICATION. Additional languages, all OpenAPI 3.1 schema shapes, packaging/publication and consumer-specific acceptance remain open.

**Exit gate:** real adapter integration tests in CI; bounded failure behavior; no hidden dependencies; resource budget/load tests; compatibility checks; audited auth/cache/idempotency decisions. Compare bare Axum and APIKit with equivalent behavior.

## Phase 2: optional advanced modules (P2)

- [ ] Managed binary/byte data flows (`implemented E2 candidate`, ADR 0035): [HTTP and WS contract](docs/E2-BYTE-STREAMS.md) supplies known/unknown byte transfer, explicit binary codec, global/tenant/directional capacities, cancellation/expiry, discovery/OpenAPI, CLI and actual native-client acceptance. [Executed gates and matched observations](docs/verification/e2/README.md) retain failures and limits. Dedicated performance/production TLS/long-soak acceptance and online revocation are not implied.
- [ ] Compression (`partial`, ADR 0035 / E3): `permessage-deflate` on operation sockets is implemented ([ADR 0039](docs/adr/0039-websocket-compression.md)). HTTP and gRPC remain planned: opt-in native codecs, protocol negotiation, encoded/decoded/CPU/memory bounds, flush, cache/representation semantics and measured costs. No global automatic transform.
- [ ] Payload protection (`planned`, ADR 0035 / E4): separately configurable transport TLS and optional application-level authenticated encryption using reviewed standards/libraries, tenant/purpose key lifecycle, client interoperability, validation and explicit failure outcomes. No ad hoc crypto, silent transport downgrade or claim that ciphertext is schema-validated.
- [ ] WebSocket/SSE (`partial`, ADR 0022): optional typed JSON WS/SSE, separate handshake/session budgets, verified tenant context, bounded connections/queues/serialization, slow peers, heartbeat/idle/expiry, supervised shutdown and real local CLI tests implemented. Owned TLS-relay failure evidence exists (ADR 0034); production TLS/proxy/load, online revocation, per-message quota policy, HTTP/2 WS, replay and realtime SDK/schema export remain open. Managed binary messages and aggregate byte admission are implemented under E2; generated streaming SDKs remain unsupported. No default caching/idempotency.
- [ ] gRPC (`partial`, ADR 0023): optional native Tonic/Prost unary/server-streaming/client-streaming/bidirectional RPCs; existing principal/authz, bounded request/stream lifetime, resources/tasks/shutdown, protobuf discovery/export, generated Rust client and real local CLI contracts. REST shares domain behavior in the quote example. Production TLS/proxy/load, online revocation, reflection, additional generated languages and measured distributed-services targets remain open.
- [ ] Background jobs (`partial`, ADR 0024): optional typed registration, bounded volatile queues and supervised workers, one-off/delayed/fixed-delay execution, explicit repeatable retries, timeout/cancellation, outcomes and overlap control; CLI discovery and isolated real job tests. Persistence is an explicit adapter contract, not an implemented durable backend. Distributed scheduling, restart recovery, transactional delivery and production stress/soak remain open.
- [ ] Event bus/webhook adapters (`partial`, ADR 0025): opt-in typed event/version/envelope contracts, bounded local publish/subscribe and registered handlers, explicit external-adapter boundary, shared supervised ownership, signed managed-HTTP delivery/verification, bounded retry and deduplication, static discovery and owned integration examples. Local queues and deduplication are process-local; durable broker implementations, production TLS/interoperability/soak and delivery persistence remain open. No exactly-once guarantee.
- [ ] Transactional outbox (`partial`, ADR 0026): optional typed records/storage protocol, native PostgreSQL insertion in the business transaction, bounded supervised dispatch, lease/fencing, persisted attempts/retry/unknown outcomes and restart recovery, completion-aware Event Bus/signed webhook destinations, static discovery and read-only persisted CLI status. At-least-once delivery is conditional on retained committed records, eventual recovery/acknowledgement and retry policy; duplicates remain possible. Production HA/failover/soak, operator reconciliation, retention and additional adapters remain open; no exactly-once guarantee.

- [ ] Object storage (`partial`, ADR 0027): optional provider-neutral contract and native OpenDAL S3 adapter; tenant-scoped exact-length streaming, bounded operations/buffers/listing, sequential multipart and owned-handle cleanup, SecretProvider/resource/deadline/cancellation, explicit metadata resilience, metrics, GET presigning, CLI discovery and disposable-service/file-API tests. S3 presigned PUT fails closed because no exact-length capability contract is verified. Crash cleanup requires provider lifecycle; durable journals, broader adapters, production TLS/IAM/interoperability/load and matched productivity/runtime acceptance remain open.

- [ ] Plugin interface (`partial`, ADR 0028): default-disabled typed Rust trait/registrar, explicit identity/version/capability metadata, dependency-first compatibility and feature checks, existing Resource Lifecycle/task ownership, static CLI inventory/diagnostics, developer/agent guide and external consumer examples. Broader plugin ecosystem and production acceptance remain open; no unstable Rust ABI, dynamic libraries, arbitrary runtime loading, hot replacement or sandbox is supplied.
- [ ] Advanced tooling (`partial`): minimal/SQL/enterprise scaffold profiles and generated-project CI are implemented (ADR 0014). Pinned SDK integration and contract diff are implemented by ADR 0015; ADR 0021 adds conservative incremental watch and the existing benchmark CLI adapter; JUnit, quantified developer-loop speed and statistical benchmark acceptance remain open.

## Phase 3: stable 1.0

- [ ] Release maturity (`partial`): ADR 0018 implements public API/SemVer/MSRV/deprecation policy and dependency/license/API CI gates. The owner approved a first `1.0.0-beta` and package names; candidate preparation and its prerequisites remain open. Release automation, signed/reproducible artifacts and stable public docs remain open; the beta does not complete stable 1.0 or production acceptance.
- [ ] Security maturity (`partial`): owned-source defensive review and threat model, safe production live transport, redaction/TLS provider fixes, audit/deny policy and disclosure instructions are present (ADR 0018). Exact candidate execution, reviewed advisory exceptions, verified private-reporting availability and real deployment acceptance remain explicit.
- [ ] Stress/soak and dependency-failure scenarios; CPU/RAM/binary-size/dependency graph measurements. Publish raw benchmark methodology and results.
- [ ] Public APIs audited for explicit failure states and optional module isolation. Fix or document every known blocker before claiming production-ready.

## Product acceptance targets (not established by CI measurements)

The authoritative thresholds and measurement protocol are in [PRODUCT-TARGETS.md](docs/PRODUCT-TARGETS.md).

- Applicable comparable recurring consumer infrastructure: at least 20% reduction; advanced 40%. The former 80% hypothesis is historical.
- Primary developer time / agent token / agent tool-call / correction-cycle / configuration-operation reductions: 30% / 25% / 25% / 30% / 30%, with separate advanced objectives and success evidence.
- Primary equivalent-Axum overhead limits: 10% throughput loss, 10% P50, 15% P99, 15% CPU/request, 20% RAM and 15% allocation-count increases. Advanced throughput loss / P99 increase: 3% / 5%. Report uncertainty and active versus disabled features; do not claim equivalence from a behaviorless handler.
- Use separate runtime, developer, agent, product-capability and technical-quality comparisons across the reference portfolio. Additive versioned target reporting is implemented by the #27–#29 integration; full portfolio measurements remain planned and existing artifacts retain their historical definitions.
- Disabled optional integrations have no measurable additional runtime work. Preserve feature-tree/binary-size evidence, bounded ownership and all security, correctness and compatibility gates. No universal guarantee about application code, OS or allocator RSS.
- Evaluate usable capabilities, total application effort and reliability rather than APIKit's own line count. Reject metric gaming; CI success alone does not establish target acceptance.
