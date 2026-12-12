# Measured instruction attribution: public, auth and cache

This note analyzes the existing Callgrind artifacts only. It adds no workload, profiler run or product change. `evidence/instruction-analysis.json` in the [raw archive](README.md#raw-evidence) records exact counts, formulas, selected self-row locations (exact lines for allocator/identity symbols, row counts and bounds for larger families) and the source paths. Artifact paths below are relative to the archive's evidence directory.

## Total marginal instructions

Each variant used separate processes with 500 and 1,000 measured requests and 100 identical warmup requests in each process. The estimate is `(Ir_1000 - Ir_500) / 500`. There is one two-point difference per variant/lane and no replicated instruction confidence interval. `Ir` is simulated server-process instruction count; it is not CPU cycles, ordinary release latency or CPU/request target acceptance.

| Lane | Direct Axum Ir/request | Previous APIKit Ir/request | Candidate Ir/request | Candidate vs previous | Previous overhead vs Axum | Candidate overhead vs Axum |
|---|---:|---:|---:|---:|---:|---:|
| public | 30,535.074 | 47,116.784 | 36,774.602 | -21.95% | +54.30% | +20.43% |
| auth | 44,094.256 | 65,362.014 | 53,080.558 | -18.79% | +48.23% | +20.38% |
| cache | 35,398.116 | 50,042.044 | 42,271.844 | -15.53% | +41.37% | +19.42% |

The absolute reductions are public 10,342.182, auth 12,281.456, cache 7,770.200 Ir/request. Candidate instruction overhead remains positive against the matched direct-Axum fixtures in all three lanes. These comparisons must remain separate from the improvements against the previous APIKit revision.

## Observed source costs

The following figures are marginal **self** instructions per request from exactly named annotation rows. Each cell is previous APIKit → candidate. Formatting rows aggregate the named function family across its source-file locations and recursive context suffixes. They do not include callees and do not identify a unique owning feature.

| Exact row family / source scope | public | auth | cache |
|---|---:|---:|---:|
| libc `malloc` | 2,231.750 → 1,684.736 | 2,822.706 → 1,931.094 | 2,170.568 → 1,610.522 |
| libc `free` | 3,761.260 → 2,817.972 | 4,699.044 → 3,177.518 | 3,610.196 → 2,666.106 |
| `core::fmt::write` (including recursive contexts) | 2,129.244 → 0.000 | 2,129.000 → 0.244 | 2,129.244 → 0.244 |
| `Formatter::pad_integral` and its helpers | 1,876.080 → 0.000 | 1,873.260 → 0.000 | 1,874.520 → 0.000 |
| `u8 as LowerHex::fmt` | 804.712 → 0.000 | 805.464 → 0.000 | 805.128 → 0.000 |
| Self rows attributed to `alloc/src/sync.rs` | 134.052 → 101.350 | 148.582 → 135.194 | 170.038 → 150.782 |

### Allocation and release

The named `malloc` plus `free` self slopes fall from public 5,993.010 to 4,502.708; auth 7,521.750 to 5,108.612; cache 5,780.764 to 4,276.628 Ir/request. This is measured allocator/release instruction work. It excludes substantial unnamed libc allocator-internal rows, their callees and memory-copy work. It is not an allocation-call count, allocated-byte count or RSS measurement; those require the separate allocation/RSS evidence. No unnamed libc address is mapped to a guessed function across binaries.

### Trace formatting

The previous-version call tree connects the request lifecycle to `TraceContext::traceparent` (`instructions-auth/base-auth-r0-n1000/call-tree.txt`, rows 331–332). In the public tree, `fmt::write` reaches `TraceId::fmt`, the inline formatting path reaches a recursive `fmt::write` context, and that context reaches `u8::LowerHex::fmt` and `Formatter::pad_integral` (`instructions-public/base-resources-r0-n1000/call-tree.txt`, rows 640–652). These edges support trace-header formatting as a real executed cost source.

The three selected, disjoint generic formatting families sum to public 4,810.036 → 0.000; auth 4,807.724 → 0.244; cache 4,808.892 → 0.244 self Ir/request. This is the observed change in those symbol families, not the total cost of trace propagation and not an isolated causal estimate for the formatter optimization. Other callers can share these generic functions, and replacement formatting work is attributed elsewhere. The call tree supplies connectivity only: its inclusive counts and percentages are not added to these self counts.

### Arc / identity attribution limits

The `alloc/src/sync.rs` row is an exact source-location aggregate. It includes whatever inline reference-count and lifetime work the compiler attributed there; it is neither a count of Arc clones nor the complete cost of all atomic/reference-count operations. There are no standalone Arc-clone symbols that justify an exact clone-only slope in these annotations. A broad symbol substring search would incorrectly include large Axum/Tower service symbols whose generic type contains `Arc`.

In the auth baseline, rows explicitly named `PrincipalContext::clone` contribute 76.000 self Ir/request; that standalone symbol is absent from the candidate self table. Absence is not zero-cost proof: the implementation can move work into inline callers or Arc helpers. The result supports investigating identity clone ownership together with the independent allocation evidence; it does not quantify the entire authentication optimization.

## Reconciliation and interpretation

All 18 parsed annotation self tables exceed their own `PROGRAM TOTALS` by the same 206 Ir. There are no duplicate full row identities. The annotation-versus-summary offset cancels exactly within every 500/1,000 subtraction, so the summed self-row differences reconcile to the reported total slopes. The report retains this artifact caveat rather than claiming that each absolute self table partitions its printed total.

The combined candidate changes have no A/B ablation. Do not assign the total instruction reduction to individual lifecycle, identity, formatting or allocation changes, sum inclusive call-tree percentages, or present instruction reductions as measured CPU-cycle/latency improvements. The ordinary release CPU/request, latency, RSS and allocation measurements remain the evidence for their respective product targets.
