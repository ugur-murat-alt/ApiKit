# HTTP allocation review

The candidate reduces allocation calls in all six measured scenarios, while allocated-byte reductions are smaller.
For public `/resources`, the previous APIKit version uses 52 allocations and 17,218 bytes per request; the candidate uses 39 and 16,970.
The resulting reductions are 25% in allocation calls and 1.440353% in allocated bytes.
These are descriptive observations from one N/2N pair per variant and scenario, without an independent repeated confidence interval.

## Method and evidence

- Each pair uses separate DHAT server processes at N=500 and 2N=1,000 requests, with the same 100-request warmup and one keepalive client.
- Marginal allocation cost is `(whole-process total at 1,000 requests − total at 500 requests) / 500`.
- Valgrind 3.25.1 profiles include startup, warmup, serving and shutdown; differencing does not guarantee cancellation of process noise.
- All 36 raw DHAT files reconcile exactly with reported totals and every marginal stack slope, using integer totals and rational arithmetic.
- Raw DHAT commands use `--timeout-ms 10000`; the report's generic `limits.request_timeout_ms=2000` does not describe these instrumented invocations.
- Instrumented elapsed time is not used to infer latency, throughput or CPU/request improvements.

See [raw evidence](README.md#raw-evidence) for archive access and provenance notes.
The source reports are `evidence/allocations-public/allocations.json` and `evidence/allocations-active/allocations.json` inside that archive.
The detailed `evidence/allocation-analysis.json` retains exact ratios, stack hashes, raw DHAT hashes and matching `pps` indices for all stacks.

## Exact marginal observations

`Raw` is the matched direct Axum fixture, `Base` is APIKit after PR #34, and `Head` is the candidate.
The three-decimal allocation and byte values below are exact results of integer differences divided by 500.

| Scenario | Raw allocations/request | Base allocations/request | Head allocations/request | Raw bytes/request | Base bytes/request | Head bytes/request |
|---|---:|---:|---:|---:|---:|---:|
| `/resources`, 0 resources | 46.000 | 52.000 | 39.000 | 13096.000 | 17218.000 | 16970.000 |
| `/resources`, 32 resources | 46.002 | 52.000 | 39.000 | 13096.048 | 17218.000 | 16970.000 |
| `/auth` | 53.002 | 65.000 | 43.994 | 13272.064 | 18620.376 | 16960.264 |
| `/cache` | 46.078 | 50.084 | 37.080 | 14056.696 | 18767.016 | 17962.760 |
| `/sql` | 60.986 | 65.536 | 52.306 | 22551.914 | 30282.576 | 29469.232 |
| `/schema` | 95.030 | 80.988 | 68.006 | 18225.438 | 20495.608 | 19781.256 |

| Scenario | Head/Base allocation-call change | Head/Base allocated-byte change |
|---|---:|---:|
| `/resources`, 0 resources | −25.000000% | −1.440353% |
| `/resources`, 32 resources | −25.000000% | −1.440353% |
| `/auth` | −32.316923% | −8.915566% |
| `/cache` | −25.964380% | −4.285476% |
| `/sql` | −20.187378% | −2.685848% |
| `/schema` | −16.029535% | −3.485391% |

Percentages are rounded to six decimals; the archived analysis retains exact fractions.
Head allocates fewer blocks than Raw in every scenario, but still allocates more bytes than Raw in every scenario.
Previous-APIKit improvement and direct-Axum overhead are separate comparisons; this single-pair evidence does not certify allocation targets.
Equal APIKit slopes at 0 and 32 resources apply to this request path, not to registry startup cost or resident memory.

## Why the public byte reduction is small

The public outer lifecycle future grows from **3,728 to 4,552 bytes/request**, still at one allocation/request: **+824 bytes**.
All other allocation sites together decline by **1,072 bytes/request**, leaving the measured net change of **−248 bytes/request**.
The exact evidence is the public report's `runs[1].marginal_stacks[1]` and `runs[2].marginal_stacks[1]`.
Their allocation frames identify the previous `FromFn<apikit::request::manage,...>` future and the candidate's `RequestService::call` future.

Three 272-byte wrapper-future allocations disappear; two smaller allocations of 24 and 16 bytes remain.
That named wrapper group changes from five allocations/856 bytes to two allocations/40 bytes per request.
The active-feature binary's outer future instead changes from **4,352 to 4,648 bytes/request**, a **296-byte** increase.
[RequestService and NativeDispatch](../../../crates/apikit/src/request.rs) retain a boxed outer future and a concrete inner continuation.
DHAT establishes allocation-site sizes, not the contribution of individual fields in the generated async state machine.
No per-change A/B ablation was performed; the combined improvement cannot be assigned to one optimization.

## Retained allocation sites

Public Head retains the following named allocation sites; archived stack indices identify their exact attribution.

| Site | Allocations/request | Bytes/request | Public Head stack indices |
|---|---:|---:|---|
| HTTP/1 keepalive read buffer | 1 | 8192 | 0 |
| Outer lifecycle future | 1 | 4552 | 1 |
| Response header-map capacity | 2 | 656 | 3, 22 |
| Request extensions table growth | 3 | 972 | 4, 7, 8 |
| Managed response body box | 1 | 464 | 5 |
| Cancellation tree node | 1 | 112 | 10 |
| Four typed context extension boxes | 4 | 184 | 12, 13, 17, 35 |

The common 8,192-byte keepalive-buffer site exists in Raw, Base and Head; its cost remains included in every reported total.
SQL's keepalive allocation is split across scheduling stacks whose slopes sum to the same 8,192 bytes/request.
Separate schema body-read stacks show small positive or negative slopes; these are retained rather than clamped or removed.
The SQL handler future remains 9,584 bytes/request in Head versus 6,360 in Raw; SQLx pool-return tasks add 1,664 in all three variants.
These observations identify remaining costs while preserving ownership, validation, deadline and response-body lifecycle requirements.

## Attribution limits

**Traceparent:** Base's `TraceContext::traceparent → String::with_capacity` and Head's `HeaderValue::from_bytes → Bytes::copy_from_slice` each allocate one 55-byte block/request.
The public evidence is Base stack 17 and Head stack 14; this storage site does not show an allocation-byte saving.
Any formatting CPU effect needs separate completed instruction/CPU evidence; none is inferred here.

**Cache keys:** The measured [active cache fixture](../../../benchmarks/apikit/src/active.rs) calls `MemoryCache.get("payload")`.
It does not execute `ScopedKey::encode`; `/cache` improvements cannot establish a gain from the scoped-key encoding change.

**Authentication:** The authenticator future remains 424 bytes/request; two 280-byte permission-tree allocations disappear and the principal extension box shrinks from 144 to 8 bytes.
These observed sites support the identity-sharing rationale, without attributing the entire authentication improvement to that change.

## Provenance and failure interpretation

`evidence/auxiliary-harness-reconciliation.json` documents a later `const → static` edit in the separately compiled auxiliary probe.
That auxiliary source was not compiled into the measured HTTP binaries; reconstructing its old line reproduces the original full-harness digest.
All six relevant binary hashes match these allocation reports. Original metadata remains unchanged; current and original harness hashes are not presented as identical.
This review covers completed pairs and does not replace archived failure, interruption or provenance notes.
A failed, partial or missing profile must not be interpreted as zero cost; one pair cannot quantify process-to-process uncertainty.
Global-peak-live and exit-live are DHAT allocator observations, not RSS or automatic leak diagnoses; public exit-live is 25,900 bytes in 75 blocks across all variants.
No CPU conclusion is drawn from incomplete Callgrind output, and no RSS or allocation-target acceptance is claimed by this review.
