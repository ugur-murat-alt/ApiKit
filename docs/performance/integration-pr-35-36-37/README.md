# Combined PR #35 / #36 / #37 runtime evidence

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

Baseline: `ee4dee40d00299459775b8f365f397d57842059f`. These are new local Linux observations of the integration candidate. Historical PR evidence is unchanged.

Ordinary HTTP runs: **371/371**, complete validated measured responses: **160,950,058**, recorded measured response failures: **0**.

Public and active profiles each use nine paired trials, five seconds of measured work and two seconds of warmup. Metrics and each of seven enabled-unused feature states use eight trials with the same durations. Two server workers, two load workers, concurrency 16, loopback HTTP/1. Repeated paired 95% intervals classify the unchanged primary/advanced targets. These are shared-host closed-loop observations; independent capacity, TLS/proxy, production transport and long-soak acceptance remain unverified.

The five public profiles all miss the primary RSS target. The active authentication profile misses the primary CPU/request target. Enabled-unused `all` increases local CPU/request and RSS, and the PostgreSQL outbox probe regresses against previous main; these observations are retained below. Improved allocation counts do not establish satisfied CPU/RSS or production targets.

## Direct-Axum target assessment by workload

Values are percent overhead with paired 95% intervals. Throughput is expressed as loss. Each cell ends with **primary / advanced** status; no profile average hides a missed target.

| Workload | Throughput loss | P50 | P99 | CPU/request | Peak RSS |
|---|---|---|---|---|---|
| /plaintext (0 resources) | +0.64 [-6.99, +3.94]; met / inconclusive | +4.12 [-6.15, +8.20]; met / inconclusive | +2.05 [-1.18, +4.38]; met / met | +16.66 [+13.86, +31.61]; inconclusive / missed | +33.67 [+30.96, +38.51]; missed / missed |
| /json (0 resources) | -0.58 [-4.78, +3.83]; met / inconclusive | +5.31 [-0.19, +8.15]; met / inconclusive | +0.07 [-9.14, +7.40]; met / inconclusive | +21.33 [+11.10, +27.69]; inconclusive / missed | +36.68 [+32.66, +39.37]; missed / missed |
| /echo (0 resources) | +4.12 [+1.04, +6.67]; met / inconclusive | +2.37 [-0.76, +9.31]; met / inconclusive | +5.02 [+2.02, +10.78]; met / inconclusive | +8.98 [+3.53, +13.38]; met / inconclusive | +35.72 [+32.35, +37.73]; missed / missed |
| /resources (0 resources) | +1.89 [-11.95, +7.72]; met / inconclusive | +1.33 [-8.56, +9.85]; met / inconclusive | -3.48 [-11.51, +9.10]; met / inconclusive | +19.87 [+9.05, +28.72]; inconclusive / missed | +35.99 [+33.50, +39.15]; missed / missed |
| /resources (32 resources) | -3.51 [-13.93, +6.19]; met / inconclusive | +2.04 [-9.10, +14.45]; inconclusive / inconclusive | -4.75 [-13.09, +3.85]; met / met | +17.88 [+10.68, +35.12]; inconclusive / missed | +35.74 [+31.66, +39.90]; missed / missed |
| /auth (0 resources) | +3.34 [-2.39, +17.07]; inconclusive / inconclusive | +3.61 [-1.93, +22.57]; inconclusive / inconclusive | +5.65 [-1.45, +7.73]; met / inconclusive | +21.60 [+16.07, +36.26]; missed / missed | +12.59 [+10.90, +14.74]; met / missed |
| /cache (0 resources) | +4.82 [-5.05, +10.56]; inconclusive / inconclusive | +11.92 [+1.89, +18.20]; inconclusive / inconclusive | +1.11 [-3.56, +6.08]; met / inconclusive | +20.23 [+11.91, +28.78]; inconclusive / missed | +11.38 [+10.37, +12.64]; met / missed |
| /sql (0 resources) | +4.45 [-10.37, +18.64]; inconclusive / inconclusive | +6.11 [+1.10, +19.26]; inconclusive / inconclusive | +9.67 [-8.73, +22.40]; inconclusive / inconclusive | +9.67 [-5.14, +25.33]; inconclusive / inconclusive | +12.10 [+11.11, +13.13]; met / missed |
| /schema (0 resources) | +4.84 [-17.93, +7.18]; met / inconclusive | +3.16 [-20.11, +16.91]; inconclusive / inconclusive | +1.19 [-12.24, +15.44]; inconclusive / inconclusive | +4.72 [-13.70, +12.65]; met / inconclusive | +11.94 [+11.27, +13.64]; met / missed |

Allocation targets remain unverified: the native DHAT N/2N measurements are descriptive, without independent repeated allocation confidence intervals. Disabled optional-module work also remains unverified by timing alone; the separate feature-graph gate is structural evidence. Enabled-unused results below do not prove zero runtime work for disabled modules.

## Change against exact previous main

| Workload | CPU/request change % [95% CI] | RSS change % [95% CI] |
|---|---|---|
| /plaintext (0 resources) | -6.38 [-13.91, +4.22] | +0.66 [-0.29, +2.40] |
| /json (0 resources) | -2.34 [-10.00, -0.02] | +1.23 [-0.48, +3.46] |
| /echo (0 resources) | -1.21 [-17.42, +2.04] | +0.10 [-2.66, +2.37] |
| /resources (0 resources) | -5.84 [-10.40, -3.43] | +0.38 [-0.67, +3.01] |
| /resources (32 resources) | -3.47 [-16.34, +3.39] | +0.65 [-2.08, +2.06] |
| /auth (0 resources) | -12.13 [-20.14, -6.29] | +0.18 [-0.77, +2.93] |
| /cache (0 resources) | -6.83 [-12.00, +2.60] | -0.28 [-1.04, +1.53] |
| /sql (0 resources) | -4.32 [-12.87, +15.49] | +0.16 [-0.45, +0.65] |
| /schema (0 resources) | -7.69 [-23.20, +5.04] | +0.59 [-0.51, +1.13] |

## Metrics and enabled-unused features

| Configuration | CPU/request change % [95% CI] | RSS change % [95% CI] |
|---|---|---|
| metrics | +1.45 [-1.06, +6.02] | +0.00 [-1.24, +0.86] |
| optional-prometheus | +1.33 [-1.55, +8.66] | -0.34 [-3.09, +1.33] |
| optional-cache-memory | -2.86 [-6.32, +5.89] | +0.57 [-1.41, +1.45] |
| optional-auth-jwt | +3.22 [-4.79, +7.14] | +0.53 [-0.19, +2.96] |
| optional-http-client | -1.47 [-3.75, +2.44] | +0.24 [-1.79, +1.49] |
| optional-schema-validation | +2.51 [-7.77, +4.58] | +5.31 [+2.06, +9.14] |
| optional-grpc | +1.36 [-0.78, +9.25] | +17.31 [+14.61, +19.42] |
| optional-all | +22.80 [+13.11, +34.42] | +99.25 [+95.44, +105.59] |

## Module and native gRPC observations

Six paired trials validate terminal outcomes and cleanup. Values include the probe's declared assertions/bookkeeping; gRPC includes client and server in one process. CPU ticks are coarse and no percentage CPU conclusion is inferred. These comparisons have no equivalent direct-Axum product target verdict.

| Scenario | Completed-operation wall change % [95% CI] |
|---|---|
| registry-lookup-r0-b16384 | +4.44 [-5.89, +36.74] |
| registry-lookup-r32-b16384 | +2.97 [-13.27, +12.77] |
| registry-clone-r0-b16384 | -5.54 [-11.17, +8.07] |
| registry-clone-r32-b16384 | +0.17 [-1.86, +8.69] |
| router-clone | -3.57 [-15.41, -0.58] |
| tasks | -0.28 [-9.62, +11.22] |
| jobs | -0.74 [-10.30, +6.03] |
| events | -14.10 [-16.95, -8.82] |
| resource-lifecycle | -1.73 [-8.49, +21.94] |
| plugin-lifecycle | -5.66 [-22.52, +3.93] |
| storage-r32-b16384 | -2.95 [-9.22, +74.14] |
| storage-r32-b5242897 | +1.19 [-4.32, +2.74] |
| storage-r32-b10485760 | -2.73 [-9.75, +4.47] |
| webhooks | -7.38 [-12.15, +7.87] |
| grpc-unary | +15.81 [-12.38, +29.10] |
| grpc-server-streaming | -14.78 [-19.37, +7.15] |

The twelve server-streaming invocations each perform 2,000 measured operations and 100 warmup operations, consuming the complete stream and terminal status. They took 67.61–92.44 seconds per invocation. The cause of the long local streaming latency is not established by these measurements; server socket/flush behavior warrants a separate controlled investigation. No socket or workload settings were changed during this run.

## Native PostgreSQL outbox

Six paired trials, 100 measured and 10 warmup transactions per invocation; newly owned PostgreSQL 16.4 cluster with fsync, synchronous_commit and full_page_writes enabled. Independent schema cleanup returned namespaces to their initial set, and SIGINT shutdown completed without force, exit 0. The stopped data directory is retained; schema cleanup and shutdown do not mean deletion of the cluster directory. Probe CPU/RSS excludes PostgreSQL. This does not measure crash recovery, remote delivery, S3 or production durability acceptance.

+6.19 [+0.92, +13.74]% wall/completed operation versus previous main.

## Multipart allocation observations

Native DHAT only; one N/2N pair per variant and payload. The deterministic adapter validates full bytes/EOF and owned cleanup. Instrumented timing is not ordinary runtime timing.

| Payload bytes | Allocated bytes/completed-operation change | Allocation count/completed-operation change |
|---|---|---|
| 5242897 | -49.99% | -13.11% |
| 10485760 | -33.33% | -13.11% |

## HTTP allocation and instruction observations

These are separate native Valgrind DHAT/Callgrind N/2N estimates. They do not reuse instrumented wall time as ordinary performance data, and do not provide repeated independent allocation confidence intervals.

| Workload | Raw allocations / bytes per request | Previous main allocations / bytes | Candidate allocations / bytes |
|---|---|---|---|
| /resources (0 resources) | 46.000 / 13096.000 | 52.000 / 17218.000 | 39.000 / 16970.000 |
| /resources (32 resources) | 46.000 / 13096.000 | 52.000 / 17218.000 | 39.000 / 16970.000 |
| /auth (0 resources) | 53.000 / 13272.000 | 65.006 / 18633.736 | 44.000 / 16972.360 |
| /cache (0 resources) | 46.080 / 14056.754 | 50.080 / 18758.728 | 37.080 / 17963.400 |
| /schema (0 resources) | 95.030 / 18242.642 | 81.024 / 20643.784 | 68.008 / 19801.928 |
| /sql (0 resources) | 61.600 / 22573.586 | 66.014 / 30328.176 | 51.948 / 29444.816 |

| Workload | Raw instructions/request | Previous main | Candidate |
|---|---|---|---|
| /resources (0 resources) | 30688.364 | 45327.370 | 38426.392 |
| /schema (0 resources) | 70162.884 | 76383.992 | 66098.672 |

The candidate public resource profile's retained DHAT stacks include a 4,552-byte allocation in `RequestService::call` and a 464-byte boxed managed response body per request. These are investigation leads for reducing allocation bytes while preserving Tower readiness, response ownership, cancellation and cleanup; an allocation improvement alone does not prove a CPU/RSS target.

## Local gate attempts

The original `perf-cli-controls` attempt failed because the test observer required a `/proc/.../children` file unavailable in this environment. That failure and its log remain intact. A test-only `/proc` PPid observer passed the seven positive/negative process-observation regressions and the same real CLI plan/stale-output/deadline/owned-descendant cleanup contract in `perf-cli-controls-proc-stat`. The original five-second deadline and assertions were preserved. Runtime source, measured harnesses, thresholds and binaries were unchanged; the exact post-measurement test delta is bound in `provenance.json`.


## Evidence and limitations

- `summary.json`: per-workload target classification, paired effects, build observations and exact local gate records.
- `measurements.json`: compact per-trial calculation inputs and separate ordinary/instrumented/module lanes.
- `provenance.json`: baseline reconciliation, per-file product hashes and compiler/build/binary identities.
- `raw-evidence-manifest.json`: checksums of separately retained full raw evidence, excluding native binaries and database data.
- Build durations are cache-dependent observations; they are not controlled cold-build comparisons. Runtime targets do not follow from source-size or allocation improvements.
- Process-list preflight visibility was limited to that exec PID namespace. CPU exclusion from other task compilers/services was coordinated; globally idle hardware is not claimed.
- The current local evidence does not substitute for hosted CI, Windows, independent load generation, representative production networking or product-owner release acceptance.
