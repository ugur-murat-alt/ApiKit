# Performance baseline and measurement contract

This increment installs a repeatable measurement system before changing hot-path
behavior. It does not establish a throughput target, production readiness or a
performance improvement. Exact executed revisions and observations belong in
[VERIFICATION.md](../VERIFICATION.md) and the PR's GitHub Actions artifacts.

The dedicated [workflow](../.github/workflows/performance.yml) complements the
existing correctness CI. It never replaces authorization, identity, traffic,
resource, cancellation or platform regression gates. See [ADR 0016](adr/0016-performance-lifecycle.md)
for the production design decisions.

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
as product improvements. Candidate builds use the committed lock unchanged. Cargo
reconciles the baseline path-package dependency rows (for example a new direct
edge to the already-present `http-body` crate); an audit rejects any registry
name/version/source/checksum drift. Both actual locks and the allowed local-edge
differences are archived. Raw Axum, base APIKit and head APIKit execute on the same
runner, serially, with three trials, a warmup and reversed variant ordering on
alternate trials. Summary tables report medians and observed ranges; the
compressed complete latency series and process samples stay in artifacts.

The optional-feature matrix compares the default binary with independently built
`prometheus`, `cache-memory`, `auth-jwt`, `http-client` and all-feature binaries.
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
