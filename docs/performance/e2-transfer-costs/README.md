# E2 transfer costs after integration #46

This change improves the existing managed HTTP byte and binary WebSocket paths.
It adds no public API, feature, dependency or wire representation. The numerical
product targets remain open; the observations below are from a shared Linux host.

## Source and comparison boundary

- Product baseline: `048c72eb772340e30ffacb13a93f8cd639ad15c4` (main after #46).
- Measured final source: `e41818b851694847dc91a261cb2d776f043fc214` (product code at `5302215`; native-client follow-up only).
- Both source revisions use the same final `byte_streams_bench.rs` comparator.
  Its native side also consumes `Bytes` through `Vec`/boxed slices, uses static
  headers and enables `TCP_NODELAY`. The baseline worktree changes only that
  example; its product sources remain main. Neither timing harness nor target
  thresholds changed.
- This is the existing public deterministic download, SHA-256 upload and binary
  echo workload. Both variants use bounded native transport, global/public-scope
  slots and byte windows. Arbitrary producer failures and authorized transfers
  are covered separately by lifecycle and native-client acceptance.

Historical E2 source-PR results in `docs/verification/e2/performance` remain
unchanged. They use an older comparator and are not the baseline for this delta.

## What changed and why

1. HTTP capacity retains a bounded cache of idle tenant semaphores, eliminating
   repeated scope reconstruction. A new tenant may evict only map-owned entries;
   live transfers and retained payloads keep their original scope and quotas.
   The transfer-slot owner is inline; payload windows do not retain request slots.
2. Sized payload ownership uses native consuming `Bytes` -> `Vec<u8>` -> boxed
   slice conversion. Exact unique buffers can be reused; shared or oversized
   views are compacted before retention. Slices still charge the full retained
   payload. This is not an unconditional zero-copy or hard-RSS guarantee.
3. Finite `ByteDownload::bytes` uses the native finite body directly. Arbitrary
   known-length streams still withhold the final payload until real producer EOF.
   Route budgets, authority checks and managed response ownership remain in place.
   Pending body cancellation/deadline state is allocated only when first needed.
4. The owned TCP listener enables native `TCP_NODELAY`. This removes small-write
   batching from stream terminators and control traffic. The measured change is
   consistent with delayed tiny writes after EOF discovery; kernel-level tracing
   was unavailable (`ptrace` denied), so a syscall-level causal profile is not
   claimed. Custom listeners serving `running.router()` retain their own options.
5. WebSocket reuses the connection/task cancellation, lifetime and idle futures
   across data events. Idle still checks the latest activity at wakeup. The inner
   data/control select stays fair; pong/drain timers and terminal reasons remain.

## Measurement method

The unchanged `benchmarks/run_byte_streams.py` executes six balanced native/APIKit
trials per workload, four clients, eight warmups per connection and 1,024 completed
operations per scenario. Each scenario gets a fresh server. The final cohorts
pin servers to CPUs 5/6 and clients to 7/8; these affinities do not reserve hardware.
No build or test from this task overlaps these timing cohorts. Rust is 1.100.1;
both variants use the same release executable within each cohort.

Absolute rates are medians of six trials. Relative effects use the existing
`benchmarks/run.py::paired_effect`: median of the six within-trial APIKit/native
percent changes, with 10,000 paired bootstrap resamples, seed 1729 and a nominal
95% percentile interval. Individual correlated requests are not bootstrap units.
This differs intentionally from the runner's unchanged ratio-of-medians field.
Server CPU comes from 100-Hz process ticks and is particularly coarse for small
transfers. RSS includes native buffers, allocator retention and mapped pages.
Neither confidence intervals nor affinity make this a dedicated deployment test.

DHAT runs separately from timing: 64 and 128 operations, one client, four warmups.
Allocation count and bytes per operation are the difference between those totals
divided by 64. Startup/warmup allocations are excluded by that slope; instrumented
elapsed times are not used as performance evidence.

## Observed throughput

Rates are useful payload MiB/s, with a separate native control in each cohort.
The final column is a paired trial effect, not the ratio of the displayed medians.

| Task | Main native | Main APIKit | Final native | Final APIKit | Final paired effect, 95% CI |
| --- | ---: | ---: | ---: | ---: | --- |
| Known download 64 KiB | 374.09 | 296.76 | 347.79 | 305.00 | -16.84% [-39.67, +8.86] |
| Known download 1 MiB | 2,176.82 | 1,149.15 | 2,775.67 | 2,639.32 | -12.07% [-43.14, +51.10] |
| Unknown download 64 KiB | 352.61 | 306.10 | 445.49 | 314.31 | -21.21% [-49.96, +214.45] |
| Unknown download 1 MiB | 942.20 | 179.49 | 1,250.31 | 1,260.08 | +3.71% [-30.81, +46.39] |
| Chunked upload 64 KiB | 270.23 | 255.03 | 378.33 | 343.28 | -3.48% [-40.02, +26.77] |
| Chunked upload 1 MiB | 931.00 | 1,108.28 | 1,316.02 | 1,231.18 | +6.23% [-26.62, +70.76] |
| Binary WS echo 4 KiB | 43.72 | 32.00 | 46.09 | 44.03 | +25.04% [-47.69, +197.65] |
| Binary WS echo 64 KiB | 415.00 | 432.99 | 507.00 | 469.85 | -4.13% [-31.62, +11.15] |

## CPU and resident memory

CPU percentages compare equal completed transfers; client CPU is excluded.
All percentage entries below use paired trial effects. RSS is sampled active RSS.

| Task | Main CPU effect | Final CPU effect, 95% CI | Final RSS effect, 95% CI |
| --- | ---: | --- | --- |
| Known download 64 KiB | +75.00% | +20.00% [-20.00, +76.79] | +11.11% [+9.15, +11.98] |
| Known download 1 MiB | +116.09% | +20.54% [-7.78, +67.37] | +9.86% [+8.87, +11.00] |
| Unknown download 64 KiB | +45.00% | +50.00% [-46.79, +141.67] | +11.70% [+9.55, +13.70] |
| Unknown download 1 MiB | +70.27% | +12.53% [-11.79, +36.23] | +10.86% [+8.97, +11.58] |
| Chunked upload 64 KiB | +8.01% | +34.47% [+12.50, +58.74] | +12.08% [+10.08, +13.07] |
| Chunked upload 1 MiB | -4.64% | -0.25% [-20.87, +14.66] | +8.65% [+4.76, +10.74] |
| Binary WS echo 4 KiB | +150.00% | +75.00% [-30.00, +275.00] | +14.56% [+13.26, +15.13] |
| Binary WS echo 64 KiB | +0.00% | +41.43% [-20.00, +55.00] | +14.03% [+11.30, +15.72] |

## Allocation slopes

| Task | Main APIKit blocks/op | Final APIKit blocks/op | Final native blocks/op | Final count overhead | Final byte overhead |
| --- | ---: | ---: | ---: | ---: | ---: |
| Unknown download 64 KiB | 51.953125 | 44.953125 | 23.953125 | +87.67% | +9.56% |
| Chunked upload 64 KiB | 56.828125 | 48.093750 | 26.062500 | +84.53% | +10.82% |
| Binary WS echo 4 KiB | 3.000000 | 3.015625 | 4.000000 | -24.61% | -0.57% |

## Targets that remain open

- All eight final throughput intervals cross the -10% primary boundary. The
  advanced -3% target is also unproven. Large-download observed medians improve
  substantially, but changing native-control rates and wide intervals prevent
  treating an absolute before/after speedup as a precise isolated code effect.
- HTTP allocation count remains +87.67% / +84.53% above native. Count fell
  13.47% / 15.37% from main; this is not a <=15% native-overhead result. Unknown
  64 KiB download allocated bytes fell 144,481.75 -> 78,769.75 (-45.48%). Upload
  bytes fell only 0.46%. Remaining DHAT stacks include the shared request
  coordinator, operation/trace/cancellation context, extensions and body owners;
  these per-transfer allocations remain after payload-copy removal.
- The 1 MiB upload CPU interval is within +15% in this cohort. Other CPU
  intervals cross the boundary. Small transfers remain expensive; for 4 KiB WS,
  median server CPU/operation is 29.30 us native and 58.59 us APIKit. This is
  100-Hz tick accounting, not an instruction-level CPU profile.
- WebSocket waiter reuse has **no independently proven CPU win** here. Against
  the intermediate 932574b cohort, paired 4 KiB WS CPU overhead falls from
  +141.67% to +75.00%, while absolute APIKit CPU rises 33.3% and native CPU rises
  50%. The final interval is [-30%, +275%]. The source change removes repeated
  waiter setup and passes lifecycle/fairness tests; shared-host noise prevents
  attributing a CPU delta to that change alone.
- Final RSS interval upper bounds are below +20% for all eight tasks; observed
  APIKit sampled RSS spans 4.77-6.89 MiB. These are active paths in one executable,
  not feature-disabled binary RSS or production acceptance. Idle cached tenant
  entries retain bounded metadata, not byte/transfer permits. Payload owners,
  native buffers and allocator retention remain distinct from logical quotas.

The final timing campaign completed 98,304 checked operations in 96 scenarios
with zero errors. Every final post-load observation has 3 threads / 10 file
descriptors; that short recovery observation does not establish long-soak or
leak-free behavior. REST/SSE/gRPC functional tests passed; their performance
and production TLS/proxy acceptance are not inferred from these byte timings.


## Correctness and verification


| Gate | Result |
| --- | --- |
| `cargo fmt --all --check` after client follow-up | Passed |
| Default `cargo check --locked --workspace --all-targets` | Passed |
| `cargo test --locked --workspace --all-targets --all-features` | 927 passed, 0 failed, 43 ignored |
| Full workspace/all-targets/all-features Clippy, `-D warnings` | Passed, including the client follow-up |
| Rust 1.95 default API, isolated bytes, bytes+WS+API-key, CLI bytes checks | Passed |
| Rust 1.95 native reference client check | Passed |
| Release reference and benchmark builds | Passed |
| CLI check/discovery + 6 in-process + 8 loopback cases | Passed |
| Real native HTTP/1.1 / HTTP/2 / WS cases | 6 / 6 / 4 passed |

Product tests ran at `5302215`; the subsequent `e41818b` changes only the native
reference client. Product sources and benchmark binary are identical between
those commits. The final client passed formatting, full Clippy, its MSRV check
and the native acceptance above. `verification/reference-client-change.json`
records this source boundary; the original gate manifest retains its start SHA.

The native reference now awaits Hyper `SendRequest::ready()` before each reused
HTTP/1.1 or HTTP/2 request, under its existing 45-second acceptance deadline.
Requests, digest/assertion checks and cleanup bounds are unchanged. An initial
run had passed CLI fixtures but failed the native client with a generic request
error; that original error did not retain its cause, so a specific TCP_NODELAY
race is not claimed as proven. The corrected native client passed all cases.

Two earlier broad-build attempts failed on temporary storage exhaustion and a
linker killed with signal 9 during concurrent builds. Their logs remain; the
serial run above succeeded without source/test/threshold relaxation. The 43
ignored tests require provisioned databases/cache/S3, an owned HTTPS issuer,
TLS/proxy fixtures or soak execution. They are not local passes. Windows and
those environment gates remain separate existing hosted-CI checks.


The focused regressions exercise tenant-cache reuse/eviction with retained
slices, unique-buffer reuse, oversized owner release, accepted-socket options
with forced-drain ownership, and a persistent idle waiter after activity crosses
its originally armed deadline. Existing negative byte/lifecycle/identity tests
remain intact, including late producer errors/excess data, expiry while pending,
bounded polling and native stalled-writer shutdown.

## Publication provenance

The verified local commits below were published through the connected GitHub
Git-object API because terminal Git had no write credentials. Commit metadata
changes the commit IDs; each returned tree SHA was checked against the original
local tree before branch creation. The measured product/benchmark content is unchanged.

| Local source commit | GitHub commit with identical tree | Tree SHA |
| --- | --- | --- |
| `932574bc1c3f5a13f052dae3d778636296c9374d` | `3a53a3b1f650e5616058175ab1608aa5bb73d632` | `0a6a2fc8503a10588c35640f3c1fd5bee70b6442` |
| `530221580fc028f2b32d81e328bf3623e468bdc3` | `6241f614b4053dd58fe7e8dcac9e0e610a44869a` | `5999254207a45d4808750cdabad9cc4f4264db52` |
| `e41818b851694847dc91a261cb2d776f043fc214` | `c73e1d3b82b5d11f939db0f436439108d8bd6394` | `e38a28648bf64f3e4f3b5f2777aba8e7fd4f621a` |
| `089aa07215305f39502841b6b1fc3e62e1c53ebe` | `c78aec75a95c331317857e57bb4b2296f05aeb8d` | `5f54bdacbf11a2d6092b6c5314cd9da200345b19` |

To reproduce the final measured source from GitHub, use
`c73e1d3b82b5d11f939db0f436439108d8bd6394`; it is content-identical to
the `e41818b` source named by the raw measurement records. Later commits only
record the report and this publication mapping.

## Reproduction and evidence

A single external evidence bundle, `APIKit_E2_Transfer_Evidence.tar.gz`, contains
all source/input fingerprints, complete timing/DHAT records, native acceptance,
derived paired effects and failed/successful verification logs. It excludes
executables, toolchains and build caches; no raw result tree is added to Git.

Archive SHA-256: `eb8796be749ee81362bd2efaabff9d55d44f6d8f5e2ca6338e720666dc4696f2`.

| Primary record inside the archive | SHA-256 |
| --- | --- |
| `isolated-baseline/results.json` | `11a44e643f1ada86b907547f780cc04cdb14abd1a320bc7374550dc0c8529bfc` |
| `final-baseline/run/results.json` | `686ea9f5a4e0f2cd34bc410942633decf7a1144e14cbe90a778ddb747884e2ed` |
| `candidate-e41818b/run/results.json` | `a9d54b3e1009aceed20a42a25439d5cebedcec779ef79865117b1281154c0f05` |

Main binary SHA-256: `dbe6ff0baa297aabdaec873b5b849d465329f00b386105a3dc8cbb0039960d36`.
Final binary SHA-256: `ba50538179366efe9f95909f0e38d65e1bf18fe0f2f06f7fdaff95d93c3d3463`.
Both comparator SHA-256: `95f73f3b85fc1af439fa2ac346a73cc943bc0fedf3049dfc5e96b03bc9db09d2`.

Earlier exploratory cohorts and the intermediate 932574b result remain separate
in the bundle; they are not pooled with the primary final cohort. Each raw
report preserves its own source revision, product file hashes and CPU affinity.


```sh
cargo build --release --locked -p quickstart --features byte-streams \
  --example byte_streams_bench --example byte_streams --example byte_streams_client
taskset --cpu-list 5,6,7,8 python3 benchmarks/run_byte_streams.py \
  --binary target/release/examples/byte_streams_bench \
  --out /new/empty/evidence-directory --trials 6 --requests 1024 --concurrency 4
python3 scripts/verify-byte-streams.py \
  --binary target/release/examples/byte_streams \
  --client target/release/examples/byte_streams_client \
  --output /another/new/empty/acceptance-directory
```

For allocation slopes, add `--valgrind /absolute/path/to/valgrind
--allocation-count 64` and supply matching native debug symbols. Existing output
directories must not be reused. Before measuring main, copy only the candidate's
benchmark example into a separate main worktree and build it there; retain the
product and comparator hashes for both binaries.
