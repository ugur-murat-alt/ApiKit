# Runtime cost evidence after PR #34 — 2026-12-12

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

This record measures the ADR 0029 candidate against main after PR #34 and separately against the existing behavior-equivalent direct Axum fixtures. All percentages are observations of the declared workloads. Whole-product, production and developer/agent productivity acceptance remain open.

**Observed improvements:** previous-APIKit CPU/request decreases are clear in the zero-resource and schema scenarios; the other seven CPU intervals span zero. Allocation calls fall in all six profiled paths, but public byte savings are only 1.44%. **Open costs:** public RSS still misses both direct-Axum limits, enabled-unused all-features costs remain substantial, and auth/cache/SQL show small RSS increases versus the previous version. No general RAM or CPU win is claimed.

## Identity and retained evidence

- Baseline: ee4dee40d00299459775b8f365f397d57842059f.
- Baseline product source SHA-256: bd6ec8b38e7d7c07269362a5806a0542bbfd9d2164f4c66d6050f7f9aecc2315.
- Candidate product source SHA-256: 598b0978de097714def48a6ffe64c836ac036d2d38bc5f0f3e410190d835cc80.
- The candidate was measured before its publication commit; per-file product hashes bind the measurements to actual bytes. Documentation and evidence were then added without changing those product sources.
- [Machine-readable review summary](summary.json), [allocation attribution](allocation-analysis.md), [instruction attribution](instruction-analysis.md), and compressed raw evidence below retain the calculation inputs. Original unsuccessful/superseded setup and build attempts are kept and excluded from performance conclusions.
- [ADR 0029](../../adr/0029-runtime-cost-followup.md), [verification ledger](../../../VERIFICATION.md), and [probe reproduction guide](../../RUNTIME-COST-PROBES.md) describe implementation, execution and limitations.

## Workload and method

Ordinary HTTP measurements use six balanced paired trials, 3 seconds of measurement after 1 second of warmup, two server workers, two client workers and concurrency 16. Public and active adapters have separate binaries and direct-Axum comparators. Each request consumes and validates the full response. Behavior, invalid-input, authentication, capacity, deadline, HEAD, missing-route and method parity controls precede valid timing. No build or instrumented profile runs alongside ordinary timing.

The completed ordinary series contains 234 process/workload observations and 56,015,107 successful complete responses, with 0 failed measured responses. Warmup and parity responses are separate.

Intervals below are the 95% percentile bootstrap interval of paired trial median percent changes, with 10,000 resamples and seed 1729. They are not ratios of independently aggregated medians and are not adjusted for multiple comparisons. Positive cost/latency changes are worse. CPU is the owned server process user+system CPU divided by completed responses; RSS is sampled process peak RSS. The host is shared, CPU accounting has 100 Hz ticks, and these short closed-loop runs do not establish maximum server capacity or a production latency SLO.

Primary/advanced direct-Axum limits remain throughput loss 10%/3%, P50 10%/3%, P99 15%/5%, CPU/request 15%/5%, peak RSS 20%/10%, and allocation count 15%/5%. Only the additive generated product-target assessments determine the statuses below; historical strict legacy fields remain unchanged.

## Server CPU per completed request

| Scenario | Raw median us | Base median us | Head median us | Head/base [95% CI] | Head/raw [95% CI] | Primary | Advanced |
|---|---|---|---|---|---|---|---|
| /plaintext | 14.380 | 17.291 | 17.828 | -6.10% [-11.74, +13.39] | +27.32% [+10.78, +48.09] | inconclusive | missed |
| /json | 14.956 | 19.576 | 18.255 | -3.45% [-15.23, +8.26] | +26.97% [+15.36, +41.42] | missed | missed |
| /echo | 17.671 | 20.384 | 20.851 | -2.35% [-12.83, +16.53] | +12.20% [-5.47, +25.30] | inconclusive | inconclusive |
| /resources (0 resources) | 15.105 | 20.376 | 17.060 | -12.04% [-27.34, -7.21] | +16.07% [+5.58, +27.71] | inconclusive | missed |
| /resources (32 resources) | 14.748 | 20.191 | 18.313 | -9.52% [-18.87, +1.19] | +23.38% [+15.21, +38.65] | missed | missed |
| /auth | 15.423 | 19.827 | 19.558 | +0.64% [-8.09, +8.39] | +35.61% [+24.33, +44.36] | missed | missed |
| /cache | 15.407 | 20.697 | 18.942 | -6.88% [-17.22, +2.28] | +21.76% [+4.95, +33.34] | inconclusive | inconclusive |
| /sql | 93.911 | 106.932 | 111.831 | +4.77% [-1.09, +16.10] | +18.72% [-0.29, +31.18] | inconclusive | inconclusive |
| /schema | 21.204 | 24.155 | 21.154 | -14.43% [-17.41, -8.08] | -3.85% [-10.45, +7.57] | met | inconclusive |

## Sampled server peak RSS

| Scenario | Raw MiB | Base MiB | Head MiB | Head/base [95% CI] | Head/raw [95% CI] | Primary | Advanced |
|---|---|---|---|---|---|---|---|
| /plaintext | 3.021 | 4.051 | 4.082 | +0.53% [-1.53, +1.74] | +34.19% [+32.28, +37.08] | missed | missed |
| /json | 3.039 | 4.076 | 4.102 | +0.73% [-2.03, +3.00] | +34.29% [+32.83, +36.77] | missed | missed |
| /echo | 2.998 | 4.100 | 4.090 | -0.14% [-1.60, +1.39] | +36.60% [+31.55, +38.20] | missed | missed |
| /resources (0 resources) | 3.037 | 4.105 | 4.096 | -0.62% [-1.27, +1.19] | +35.30% [+32.24, +38.84] | missed | missed |
| /resources (32 resources) | 3.043 | 4.174 | 4.137 | -0.98% [-2.63, +0.38] | +35.96% [+34.91, +39.49] | missed | missed |
| /auth | 9.998 | 11.186 | 11.238 | +0.98% [+0.10, +1.29] | +12.65% [+11.78, +13.94] | met | missed |
| /cache | 9.992 | 11.141 | 11.287 | +0.99% [+0.75, +1.58] | +12.57% [+11.17, +13.45] | met | missed |
| /sql | 10.893 | 12.107 | 12.180 | +0.77% [+0.29, +0.95] | +12.23% [+10.94, +14.81] | met | missed |
| /schema | 10.027 | 11.305 | 11.295 | +0.21% [-0.47, +0.80] | +12.02% [+11.68, +13.31] | met | missed |

## Throughput and latency assessments

Every measured scenario is retained, including regressions and inconclusive intervals. Previous-APIKit comparisons are regression observations, not direct-Axum target acceptance.

| Scenario | Head/raw metric | Median [95% CI] | Primary | Advanced |
|---|---|---|---|---|
| /plaintext | Throughput loss | +0.56% [-7.49, +11.91] | inconclusive | inconclusive |
| /plaintext | P50 increase | +0.91% [-8.26, +19.17] | inconclusive | inconclusive |
| /plaintext | P99 increase | +4.54% [+0.61, +19.23] | inconclusive | inconclusive |
| /json | Throughput loss | +5.18% [-4.56, +15.72] | inconclusive | inconclusive |
| /json | P50 increase | +6.62% [-2.77, +29.80] | inconclusive | inconclusive |
| /json | P99 increase | -4.24% [-10.92, +16.52] | inconclusive | inconclusive |
| /echo | Throughput loss | +5.20% [-9.45, +16.03] | inconclusive | inconclusive |
| /echo | P50 increase | +13.36% [-11.95, +20.63] | inconclusive | inconclusive |
| /echo | P99 increase | +8.30% [-7.75, +25.04] | inconclusive | inconclusive |
| /resources (0 resources) | Throughput loss | -6.69% [-10.95, -5.01] | met | met |
| /resources (0 resources) | P50 increase | -2.35% [-17.09, +1.16] | met | met |
| /resources (0 resources) | P99 increase | -9.70% [-21.15, +0.95] | met | met |
| /resources (32 resources) | Throughput loss | +0.95% [-13.06, +11.09] | inconclusive | inconclusive |
| /resources (32 resources) | P50 increase | +3.04% [-3.96, +20.37] | inconclusive | inconclusive |
| /resources (32 resources) | P99 increase | -3.46% [-18.82, +8.92] | met | inconclusive |
| /auth | Throughput loss | +7.88% [+3.84, +15.82] | inconclusive | missed |
| /auth | P50 increase | +9.43% [+7.06, +24.56] | inconclusive | missed |
| /auth | P99 increase | +10.48% [+3.14, +21.79] | inconclusive | inconclusive |
| /cache | Throughput loss | +1.60% [-6.10, +8.14] | met | inconclusive |
| /cache | P50 increase | -0.85% [-7.58, +7.97] | met | inconclusive |
| /cache | P99 increase | +6.33% [-3.34, +16.79] | inconclusive | inconclusive |
| /sql | Throughput loss | +12.72% [+1.39, +24.86] | inconclusive | inconclusive |
| /sql | P50 increase | +10.62% [-4.18, +21.79] | inconclusive | inconclusive |
| /sql | P99 increase | +10.11% [-17.13, +70.50] | inconclusive | inconclusive |
| /schema | Throughput loss | -3.66% [-11.71, +3.34] | met | inconclusive |
| /schema | P50 increase | -7.75% [-15.64, +4.41] | met | inconclusive |
| /schema | P99 increase | -3.64% [-6.31, -1.43] | met | met |

### Absolute latency, throughput and client CPU

| Scenario | Variant | Successful RPS | P50 / P95 / P99 ms | Client allocated-worker CPU |
|---|---|---|---|---|
| /plaintext | raw | 87698 | 0.154 / 0.312 / 0.419 | 98.8% |
| /plaintext | base | 88576 | 0.153 / 0.334 / 0.449 | 98.2% |
| /plaintext | head | 90316 | 0.152 / 0.319 / 0.451 | 98.8% |
| /json | raw | 88461 | 0.152 / 0.321 / 0.445 | 98.8% |
| /json | base | 85938 | 0.163 / 0.331 / 0.451 | 97.1% |
| /json | head | 80550 | 0.165 / 0.347 / 0.446 | 98.0% |
| /echo | raw | 89184 | 0.151 / 0.322 / 0.440 | 98.3% |
| /echo | base | 86981 | 0.161 / 0.334 / 0.451 | 95.4% |
| /echo | head | 80973 | 0.177 / 0.352 / 0.506 | 97.9% |
| /resources (0 resources) | raw | 86313 | 0.151 / 0.328 / 0.461 | 99.1% |
| /resources (0 resources) | base | 84699 | 0.166 / 0.322 / 0.481 | 97.2% |
| /resources (0 resources) | head | 92338 | 0.150 / 0.301 / 0.421 | 98.3% |
| /resources (32 resources) | raw | 85972 | 0.155 / 0.328 / 0.444 | 98.9% |
| /resources (32 resources) | base | 85706 | 0.167 / 0.335 / 0.449 | 96.6% |
| /resources (32 resources) | head | 85412 | 0.160 / 0.330 / 0.438 | 97.9% |
| /auth | raw | 92443 | 0.146 / 0.308 / 0.412 | 99.3% |
| /auth | base | 90699 | 0.153 / 0.337 / 0.434 | 94.1% |
| /auth | head | 85673 | 0.164 / 0.332 / 0.449 | 94.7% |
| /cache | raw | 89326 | 0.155 / 0.308 / 0.421 | 98.9% |
| /cache | base | 84626 | 0.170 / 0.329 / 0.436 | 94.5% |
| /cache | head | 86281 | 0.162 / 0.333 / 0.452 | 96.9% |
| /sql | raw | 12002 | 1.345 / 1.855 / 2.625 | 26.3% |
| /sql | base | 10519 | 1.491 / 2.045 / 2.950 | 25.2% |
| /sql | head | 10159 | 1.526 / 2.004 / 2.920 | 23.5% |
| /schema | raw | 80166 | 0.179 / 0.348 / 0.479 | 95.0% |
| /schema | base | 76803 | 0.181 / 0.373 / 0.493 | 89.9% |
| /schema | head | 82512 | 0.165 / 0.340 / 0.465 | 93.9% |

High client CPU limits capacity interpretation. A throughput target observation under this load is not proof of saturation throughput with independent load generation.

## Allocation counts and bytes

Separate Valgrind 3.25.1 DHAT processes use N=500 and 2N=1,000 completed requests with 100 identical warmup requests. Instrumented request timeouts are 10 seconds. Difference/N is a marginal estimate, not a repeated confidence interval. Allocation acceptance remains unverified; instrumented timings are never used as release latency or CPU claims.

| Scenario | Raw allocations | Base -> head allocations | Count change | Raw bytes | Base -> head bytes | Byte change |
|---|---|---|---|---|---|---|
| /resources (0 resources) | 46.000 | 52.000 -> 39.000 | -25.00% | 13096.000 | 17218.000 -> 16970.000 | -1.44% |
| /resources (32 resources) | 46.002 | 52.000 -> 39.000 | -25.00% | 13096.048 | 17218.000 -> 16970.000 | -1.44% |
| /auth | 53.002 | 65.000 -> 43.994 | -32.32% | 13272.064 | 18620.376 -> 16960.264 | -8.92% |
| /cache | 46.078 | 50.084 -> 37.080 | -25.96% | 14056.696 | 18767.016 -> 17962.760 | -4.29% |
| /sql | 60.986 | 65.536 -> 52.306 | -20.19% | 22551.914 | 30282.576 -> 29469.232 | -2.69% |
| /schema | 95.030 | 80.988 -> 68.006 | -16.03% | 18225.438 | 20495.608 -> 19781.256 | -3.49% |

The public outer request future grows from 3,728 to 4,552 bytes (+824); all other points fall by 1,072 bytes, leaving only 248 bytes/request net reduction. The shared Hyper HTTP/1 read buffer remains 8,192 bytes/request. Fewer allocations do not establish proportional RSS savings. The traceparent point still allocates 55 bytes; the fixture cache route does not execute ScopedKey encoding. No measured gain is assigned to that independent key-encoding change. Full per-stack reconciliation is in the allocation analysis.

## Simulated instruction profiles

Separate Callgrind N=500/2N=1,000 profiles retain complete call graphs and self-costs. These are simulated instructions, not hardware cycles, wall-clock latency or repeated CPU confidence intervals.

| Path | Raw Ir/request | Base Ir/request | Head Ir/request | Head/base |
|---|---|---|---|---|
| /resources | 30535.074 | 47116.784 | 36774.602 | -21.95% |
| /auth | 44094.256 | 65362.014 | 53080.558 | -18.79% |
| /cache | 35398.116 | 50042.044 | 42271.844 | -15.53% |

## Memory mapping and startup observations

smaps is read at listener readiness and outside the timed workload. Mapping classes distinguish allocator heap, unnamed anonymous mappings, executable file mappings and other files. Anonymous mappings can include allocator arenas and unnamed thread stacks; this is not per-Rust-object attribution. The following is the /json public profile median after the workload.

| Variant | Heap MiB | Anonymous MiB | Named stack MiB | Executable file MiB | Other file MiB |
|---|---|---|---|---|---|
| raw | 0.176 | 0.562 | 0.023 | 1.574 | 0.721 |
| base | 0.188 | 0.648 | 0.051 | 2.432 | 0.754 |
| head | 0.180 | 0.639 | 0.055 | 2.430 | 0.775 |

| Scenario | Variant | Process -> listener ms | Application initialization ms | Ready RSS MiB |
|---|---|---|---|---|
| /plaintext | base | 4.032 | 0.766 | 3.318 |
| /plaintext | head | 3.690 | 1.015 | 3.248 |
| /json | base | 3.901 | 0.614 | 3.320 |
| /json | head | 3.792 | 0.698 | 3.277 |
| /echo | base | 3.861 | 0.599 | 3.338 |
| /echo | head | 3.837 | 0.995 | 3.219 |
| /resources (0 resources) | base | 3.351 | 0.721 | 3.322 |
| /resources (0 resources) | head | 2.732 | 0.555 | 3.268 |
| /resources (32 resources) | base | 6.408 | 1.502 | 3.404 |
| /resources (32 resources) | head | 3.396 | 0.853 | 3.334 |
| /auth | base | 5.068 | 2.567 | 10.361 |
| /auth | head | 5.299 | 2.685 | 10.541 |
| /cache | base | 6.610 | 2.903 | 10.289 |
| /cache | head | 5.290 | 2.706 | 10.551 |
| /sql | base | 5.326 | 2.675 | 10.379 |
| /sql | head | 4.948 | 2.543 | 10.549 |
| /schema | base | 5.402 | 2.898 | 10.443 |
| /schema | head | 5.061 | 2.419 | 10.559 |

## Compiled but unused features

These /json comparisons use the candidate only. Feature-disabled minimal, enabled-unused modules, and activated Prometheus metrics are distinct scopes. They do not establish literal zero runtime work for disabled modules. The 23 dependency-isolation checks provide separate structural evidence.

| Candidate / minimal | CPU/request [95% CI] | Throughput change [95% CI] | RSS [95% CI] | Peak RSS MiB | Listener ms |
|---|---|---|---|---|---|
| all-unused | +27.02% [+13.54, +43.47] | -8.79% [-20.53, +10.13] | +100.05% [+97.09, +106.30] | 8.133 | 4.044 |
| grpc-unused | +1.80% [-1.29, +14.74] | -5.94% [-10.00, -3.74] | +16.74% [+14.35, +17.73] | 4.732 | 3.382 |
| auth-jwt-unused | -2.57% [-13.59, +14.82] | -1.85% [-9.72, +6.94] | +0.19% [-0.95, +2.49] | 4.123 | 3.954 |
| cache-memory-unused | +7.64% [-3.35, +15.22] | -3.91% [-11.25, +8.20] | +0.00% [-0.48, +2.23] | 4.107 | 3.100 |
| schema-validation-unused | -1.84% [-12.39, +10.41] | +2.50% [-17.97, +10.91] | +4.13% [+1.04, +5.92] | 4.273 | 3.885 |
| http-client-unused | -3.75% [-12.43, +10.20] | +4.44% [-8.32, +18.21] | -0.66% [-1.79, +0.83] | 4.084 | 2.748 |
| prometheus-unused | +10.36% [-3.76, +16.04] | -4.06% [-21.95, +7.00] | +1.44% [-0.51, +3.01] | 4.115 | 2.551 |
| prometheus-metrics | +4.24% [-1.70, +14.44] | -5.06% [-20.17, +5.33] | +1.84% [-0.04, +3.74] | 4.125 | 3.413 |

Each group has its own six minimal observations. Although the minimal binary identity is the same, observations from different groups are not paired with one another. In the core group, all-unused after-workload executable mapping RSS changes from 2.430 to 4.598 MiB and other file mappings from 0.775 to 2.150 MiB, while the allocator-heap class changes from 0.180 to 0.191 MiB. This is mapping attribution, not proof that a particular module owns every byte. Disabled-module runtime acceptance remains unverified.

### Metrics enabled / disabled in the same compiled binary

| Comparison | CPU/request [95% CI] | Throughput [95% CI] | P99 [95% CI] | RSS [95% CI] |
|---|---|---|---|---|
| Metrics on / off | -2.77% [-9.70, +9.20] | -2.26% [-4.35, +6.89] | -1.23% [-10.66, +16.20] | +0.33% [+0.05, +1.18] |

The two variants have identical binary hashes. The fixture activates in-process Metrics::new(32) on /json; exporter/scrape cost is not measured. CPU/latency intervals span zero and do not establish either zero cost or an improvement. The small RSS difference is retained.

## Binary, dependencies and observed build costs

Sizes are bytes after strip --strip-all. Package counts include fixture plus normal/build dependencies, excluding dev dependencies. Build times are observed with evolving caches, not controlled cold-build comparisons. Compiler descendant peak RSS is the largest child, not concurrent process-tree memory; retained build.json files carry the full resource scope.

| Build | Stripped bytes | Packages | Observed cached build seconds |
|---|---|---|---|
| raw-public | 1605128 | 59 | 0.30 |
| base-public | 2832208 | 82 | 7.22 |
| head-public | 2822064 | 82 | 13.97 |
| raw-active | 11750904 | 180 | 0.23 |
| base-active | 13421464 | 189 | 10.59 |
| head-active | 13399192 | 189 | 30.29 |
| head-all | 16428312 | 321 | 159.12 |
| head-auth-jwt | 2854048 | 128 | 24.54 |
| head-grpc-unused | 3847640 | 98 | 0.34 |
| head-cache-memory | 2845432 | 97 | 15.63 |
| head-schema-validation | 3386616 | 122 | 47.47 |
| head-http-client | 2925920 | 126 | 23.91 |
| head-prometheus | 2828440 | 82 | 11.47 |

## Fixed and active module operations

Six balanced base/head pairs per operation use the same standalone probe source. These probes have no direct-Axum equivalent and are not server-only HTTP CPU/request targets. Each operation waits for its declared result and cleanup. Wall time includes declared assertions/bookkeeping; CPU ticks and before/after RSS remain in raw JSON. Zero CPU ticks mean unresolved precision, not zero cost. gRPC includes both client and server in one process.

| Operation | Measured operations/process | Base ns/op | Head ns/op | Head/base wall [95% CI] | Unresolved CPU observations |
|---|---|---|---|---|---|
| registry-lookup-r0-b16384 | 100000 | 27.06 | 27.35 | +2.94% [-1.84, +41.90] | 11/12 |
| registry-lookup-r32-b16384 | 100000 | 58.69 | 61.86 | -0.52% [-56.27, +14.25] | 10/12 |
| registry-clone-r0-b16384 | 100000 | 36.93 | 37.18 | -0.94% [-8.08, +9.89] | 12/12 |
| registry-clone-r32-b16384 | 100000 | 800.92 | 798.16 | +1.12% [-6.55, +18.57] | 0/12 |
| router-clone | 100000 | 30.02 | 30.47 | +0.60% [-30.22, +15.78] | 12/12 |
| tasks | 2000 | 1060.17 | 1071.54 | -0.69% [-4.11, +4.35] | 12/12 |
| jobs | 2000 | 2317.68 | 2318.90 | -1.30% [-6.26, +31.11] | 10/12 |
| events | 2000 | 4876.53 | 4305.00 | -9.51% [-13.98, -4.89] | 2/12 |
| resource-lifecycle | 100 | 14877.90 | 12061.18 | -13.12% [-26.31, +35.02] | 12/12 |
| plugin-lifecycle | 100 | 21980.68 | 20322.97 | -6.87% [-11.45, +9.73] | 12/12 |
| storage-r32-b16384 | 16 | 15290.03 | 14080.44 | -3.69% [-11.61, +5.63] | 12/12 |
| storage-r32-b5242897 | 16 | 3322481.91 | 3361286.03 | +0.57% [-4.28, +8.52] | 0/12 |
| storage-r32-b10485760 | 16 | 6852139.72 | 7346286.94 | +8.09% [-2.27, +23.56] | 0/12 |
| webhooks | 1000 | 12412.94 | 12110.46 | -3.14% [-8.67, +21.01] | 0/12 |
| grpc-unary | 2000 | 147133.38 | 134218.39 | -5.22% [-19.51, +24.03] | 0/12 |
| grpc-server-streaming | 2000 | 41720938.77 | 42053867.58 | -0.26% [-17.35, +5.81] | 0/12 |

Registry/router probes measure their named lookup/clone, not an isolated AppState clone. Resource/plugin probes use the existing managed owners; plugins are static Rust registrations. Jobs/events await terminal work, not admission. Webhooks measure signing, verification, typed decoding and retained local dedup state, not HTTP delivery. Storage uses a bounded deterministic sink/source, not S3/network or provider durability. gRPC uses generated native HTTP/2 clients, full unary/two-message stream validation, four negative controls and joined shutdown; client-streaming, bidirectional, TLS/proxy and independent server CPU remain outside scope.

### Real PostgreSQL outbox operations

| Variant | Wall ms/complete operation | Probe after-RSS MiB |
|---|---|---|
| base | 3.1794 | 6.955 |
| head | 3.2299 | 7.031 |

Phase observations below are separate medians of wall time per completed operation. They include the named assertions/envelope work and do not partition CPU or imply a measured optimization of PostgreSQL. Summing medians is not the median total.

| Observed phase | Base median ms/op | Head median ms/op |
|---|---|---|
| claim_and_envelope_assertion | 0.7742 | 0.7734 |
| local_receiver_receipt_transaction | 0.5478 | 0.5475 |
| producer_transaction_and_envelope | 0.9445 | 0.9398 |
| settlement | 0.7219 | 0.7881 |
| status_readback_and_assertions | 0.1443 | 0.1572 |

Head/base wall-time effect: +7.59% [-10.48, +25.77].

A fresh native PostgreSQL cluster has fsync, synchronous_commit and full_page_writes enabled. Each of 12 invocations performs 100 measured + 10 warmup operations: business+outbox commit, claim/fence, separate durable local receiver transaction, fenced settlement and persisted readback. All expected business/receiver/delivered counts and zero nonterminal/failed rows are checked. Each fixture schema is independently absent afterward; final namespace inventory and normal server exit are checked. Probe CPU/RSS excludes PostgreSQL server work. Dispatcher scheduling, remote receivers, crash/HA recovery and production durability are not established.

### Multipart allocation observation

Separate DHAT processes use N=2/2N=4 complete upload/download/delete operations, warmup 1, and two payloads. This single-pair marginal estimate is not repeated allocation acceptance; instrumented wall time and CPU are not used as performance claims. Actual admission reservations remain conservative and unchanged.

| Payload bytes | Base -> head allocations/operation | Base -> head bytes/operation |
|---|---|---|
| 5242897 | 61.0 -> 53.0 (-13.11%) | 10489012.0 -> 5245644.0 (-49.99%) |
| 10485760 | 61.0 -> 53.0 (-13.11%) | 15731868.0 -> 10488507.0 (-33.33%) |

Stack attribution separates the buffer change from the combined candidate: the 5 MiB + 17-byte case replaces a 5,242,880-byte reservation with 17 bytes, saving 5,242,863 bytes at that point without removing that allocation. The 10 MiB case removes one final 5,242,880-byte replacement allocation. Both also remove seven principal-clone allocations / 345 bytes and shrink the download Unfold box by 136 bytes; the small tail additionally removes one 24-byte Bytes shared-allocation point. These sum exactly to the total byte effects above. This is stack attribution, not a change-by-change A/B experiment.

**Peak live heap does not decrease:** the whole-process DHAT peaks are 5,325,265 -> 5,325,304 bytes for the small-tail case and 5,325,241 -> 5,325,401 bytes for 10 MiB. Exit-live is 24,676 bytes / 68 blocks in all eight processes. Thus lower allocated volume is not a peak-memory or RSS improvement. The complete reconciliation is evidence/storage-allocation-analysis.md in the raw archive.

See summary.json storage_allocation_results and the raw storage-dhat report for exact marginal counts/bytes and per-stack attribution. Process peak/exit-live values are not sampled RSS or a leak verdict.

## Limits and next evidence

Do not combine these lanes into one product score. Primary/advanced statuses remain per scenario and metric; allocation acceptance and disabled-module runtime-work acceptance remain unverified. All current Linux checks and unexecuted Windows, native audit/license, generated SDK, real-service failure, long-soak and production checks are listed in VERIFICATION. No remote CI success is inferred from local execution, and no CI gate or threshold was weakened.

The remaining public allocation profile is dominated by the common HTTP read buffer and a larger coordinator future, with retained header/extension/body/cancellation ownership. Follow-up changes need their own profiling and matched evidence. The cache-key encoder change has correctness/boundary regressions but no isolated performance claim in this run. Build times remain cache-contaminated observations. Dedicated hardware, independent load generation, TLS/proxy/service equivalents, overload, long-term memory accounting and broader active feature profiles remain required for production claims.


## Raw evidence

The full raw archive, `APIKit_Runtime_Cost_Raw_Evidence_2026-12-12.zip`, is delivered separately to the
repository owner. It contains 2,620 evidence files (245,812,296 archive bytes),
including complete latency series, process samples, DHAT/Callgrind data, native
probe outputs, validation logs and unsuccessful setup/build attempts. Access is
owner-scoped; this repository does not change access or claim a public download.
Native executables and PostgreSQL cluster data are excluded; executable hashes,
source identities, locks and reproducible commands are retained. The private
source-conversation identifier is redacted; measurement values are unchanged.

Archive SHA-256: `90f25a3264ef2601819682e62e6f44dba27ddcb47382afa40972b12b84944b76`. ZIP CRC validation passed.

- [Per-trial and profiler calculation inputs](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/performance/runtime-cost-2026-12-12/measurements.json) retain unrounded
  scalar observations, operation boundaries and paired comparisons.
- [Product/build provenance and artifact source audits](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/performance/runtime-cost-2026-12-12/provenance.json) identify
  each valid binary and the product files used to compile it.
- [Raw file SHA-256 manifest](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/performance/runtime-cost-2026-12-12/raw-evidence-manifest.json) records each archived
  evidence path, byte count and digest, plus explicit excluded groups.
- [Machine-readable assessment summary](summary.json) retains all target verdicts.

Reproduce the ordinary HTTP, allocation and instruction workloads with the
[existing measurement harness](../../PERFORMANCE.md) and the preserved commands
in `evidence/measurement-commands.json`; reproduce module, gRPC, outbox and
storage workloads using the [probe guide](../../RUNTIME-COST-PROBES.md). Use new
output directories and identical source/toolchain/build inputs, keep profilers
and builds separate from ordinary timing, and preserve unsuccessful attempts.
