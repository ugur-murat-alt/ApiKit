# Performance baseline and measurement contract

This increment installs a repeatable measurement system before changing hot-path
behavior. It does not establish a throughput target, production readiness or a
performance improvement. Exact executed revisions and observations belong in
[VERIFICATION.md](../VERIFICATION.md) and the PR's GitHub Actions artifacts.

The dedicated [workflow](../.github/workflows/performance.yml) complements the
existing correctness CI. It never replaces authorization, identity, traffic,
resource, cancellation or platform regression gates. See [ADR 0016](adr/0016-performance-lifecycle.md)
for the production design decisions.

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
copy of the complete APIKit coordinator. The comparisons use valid public
requests; protected authentication, issuer/tenant policy, tracing-parent parsing,
traffic quotas, idempotency, cache replay, external pools, live metrics export,
TLS, HTTP/2, proxies, arbitrary streaming and overload capacity are excluded.
APIKit retains its own extra internal machinery. Results measure the cost of
these explicitly stated configurations, not the cost of an abstract universal
framework. The main revision before this PR has header-phase capacity ownership;
finite buffered response workloads do not exercise its known stream lifetime
gap. Stream/drain correctness is checked by product regression tests.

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
| Build duration | Monotonic elapsed time of the actual release build | Cache-dependent observation, not a clean-build benchmark or a causal feature compile-time comparison |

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
runtime work may still introduce noise. Negative deltas fail and require
investigation. DHAT counts allocator activity including reallocations according
to its own semantics. A nonzero exit-live value is an observation, not proof of a
leak; use the full stack profile and ownership tests to classify it. The
[Valgrind DHAT manual](https://valgrind.org/docs/manual/dh-manual.html) defines
its total, global-peak and exit-live measurements.

## Pairing, optional features and CI ownership

The paired job checks out the exact PR head and PR base. It copies the candidate
harness into the base checkout so handler/load-generator changes cannot masquerade
as product improvements. Candidate builds use the committed lock unchanged. The
old product remains immutable: only copied fixture feature-forwarding rows for
features absent from that product are removed. The paired build has no default
feature activation, and both executable Rust sources stay byte-identical. Both
fixture manifests and the removed forwarding rows are archived; their hashes
are separate from the executable harness hash.

Cargo reconciles baseline path-package dependency rows. Its registry lock pins
must be an exact subset of the candidate's name/version/source/checksum pins;
only candidate-only packages inactive in the paired default build may be pruned.
Pin substitution, checksum drift or removal of a candidate-active package fails
the audit. The complete active normal/build graphs and their additions/removals
are recorded, so intentional new default dependencies remain visible as product
cost instead of being artificially enabled on the old version. Both actual locks
and path-package differences are archived. Raw Axum, base APIKit and head APIKit execute on the same
runner, serially, with three trials, a warmup and reversed variant ordering on
alternate trials. Summary tables report medians and observed ranges; the
compressed complete latency series and process samples stay in artifacts.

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
network cache/database calls or TLS. Further active-adapter scenarios belong in
later focused increments with disposable service ownership.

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

Workflow dispatch accepts an existing baseline commit/ref for a later controlled
comparison. PR runs default to the exact PR base; main push runs use the prior
commit. An unavailable/incompatible baseline is an error, not an automatic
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
open-loop arrival rates, active authenticated/cache/database workloads and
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
