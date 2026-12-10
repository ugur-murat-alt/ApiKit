# ADR 0016: Measured performance and bounded application lifecycle

Status: implemented in PR #14; integrated with PR #13 and PR #15 on the
PR #12 main baseline, `6c45df09`.
Execution evidence belongs in [VERIFICATION](../../VERIFICATION.md); source
coverage and roadmap hypotheses are not measured results.

## Problem

The framework had performance targets but no repeatable comparison harness.
APIKit's extra guarantees made a comparison with a behaviorless Axum handler
misleading. Optional feature compilation, active feature work, allocator
activity and network latency also needed separate measurements.

Three lifecycle gaps affected correctness under load: managed request permits
and cancellation ended at response headers; a long-lived HTTP connection could
keep graceful shutdown open indefinitely; and resource recovery had no owned,
bounded polling/retry policy. TaskSupervisor already owned bounded async work,
but the application facade did not tie that owner to resource cleanup.

## Decisions

### Measurement before optimization

- Maintain an unpublished, isolated benchmark workspace. The production
  workspace gains no load generator, allocator profiler or benchmark-only
  runtime dependency.
- Compile the same harness against immutable baseline and candidate revisions
  with the same release profile, toolchain, dependency solution and runtime
  worker count. Retain resolved dependency trees and environment provenance.
- Compare a behavior-matched raw Axum implementation with APIKit for the
  declared public-route scenarios. Correctness/parity is a prerequisite to
  reporting comparisons. Clearly name features that a scenario does not
  exercise; public-handler parity is not authentication or database parity.
- Measure successful full-response throughput, errors and P50/P95/P99 separately
  from server CPU, sampled resident memory, allocation profiling and binary
  size. Keep raw trials and machine-readable reports. A missing or failed
  measurement is not zero overhead and must not become a passing sample.
- Allocation profiling uses a separate instrumented run. Its timings are not
  normal release latency measurements. Process-wide startup/shutdown activity
  and outstanding allocator blocks are not automatically attributed to a
  request or classified as resource leaks.
- Report enabled-but-unused optional feature cost separately from exercised
  feature behavior. Compile time, dependency count and linked binary size
  answer different questions. Cargo feature unification and linker elimination
  must remain visible in the methodology.
- Bound load duration, concurrency, samples and child-process lifetime. Use
  owned loopback test servers. Shared GitHub runners and a closed-loop client
  provide reproducible engineering evidence, not a production capacity SLA.
  Preserve variance and client-saturation limitations instead of applying a
  noisy universal percentage gate.

The first measured optimization shares the facade's immutable registry through
`Arc<Registry>`. The initial CI profiles attributed exactly 259 allocations and
19,096 allocated bytes per request to registry cloning with 32 resources;
the zero-resource case had no such slope. The change is private to AppState:
its `resources() -> &Registry` contract, core registry snapshots, dependency
visibility and resource ownership remain unchanged. Paired CI must verify the
candidate; the initial profile alone is not a speedup result. No lock-free
rewrite, custom allocator or new concurrency engine follows from this decision.

The #13–#15 integration retains this optimization and runs a new paired
comparison. Contract/pagination dependencies remain in the default candidate;
their cost must not be erased by adding them to the baseline's active graph.
The copied benchmark facade forwards every candidate product feature, including
`schema-validation`. Only unavailable, inactive feature-forwarding declarations
are removed from the baseline fixture; the baseline product and executable
harness sources are unchanged. Common registry version/source/checksum pins
cannot drift. Candidate-only inactive packages may disappear from the baseline
lock, with both manifests, locks, active graphs and the audit retained.

`schema-validation` and the combined all-feature profile compile the optional
validator without enabling it on measured routes. This distinguishes unused
dependency cost from actual validation work. Prior PR timings and roadmap
targets are not evidence for the combined candidate. Allocation, runtime and
feature observations must retain their own revision and runner provenance.

### One request lifetime through the response body

The existing request coordinator remains the owner of access policy, the
absolute OperationContext deadline and global/profile/endpoint admission.
Ownership transfers to a safe body wrapper once response headers exist. The
wrapper retains leases and terminal accounting through EOF, body failure,
cancellation, deadline or body drop. It preserves data frames, trailers and
HTTP body size hints without collecting arbitrary streams in memory.

Empty/HEAD responses finish without requiring another body poll. A failure
after headers terminates the body and records its actual outcome; it cannot
rewrite an already emitted status into an RFC 9457 response. Framework-generated
bounded rejection/deadline problem bodies remain readable. Authentication,
authorization, cache/replay checks and the original deadline are not bypassed
or renewed for performance.

This deliberately changes observable completion timing: active-request metrics
and capacity now include response-body lifetime. Applications should consume or
drop responses; retaining an unconsumed in-process response retains its lease.
This is cooperative lifetime ownership, not proof of remote client receipt or
preemption of blocking/non-yielding application code.

### Bounded drain using native Axum/Tokio ownership

An additive lifecycle configuration supplies application startup/cleanup,
server drain, forced shutdown, task and connection bounds without adding fields
to the existing public HTTP Config. Shutdown closes admission first, permits
accepted work to drain within the configured interval, then signals cooperative
cancellation and forces pending socket I/O to finish within a final bound.

Dropping an Axum serve future alone is insufficient to establish that its
connection tasks ended. The listener/I/O wrapper therefore retains connection
permits and a force-cancellation signal while Axum continues to own HTTP
protocol processing. Cleanup waits for owned work within the stated bounds;
unfinished work and cleanup errors remain explicit, never silent success.

Application task handles submit to the existing TaskSupervisor. Closing the
application closes cloned admission handles, cancels/joins owned tasks, and only
then stops the resource graph. The health poller uses that same supervisor.
There is no parallel scheduler, recovery daemon or task-discovery mechanism.

### Explicit automatic recovery

Automatic recovery is opt-in per resource and requires the existing bounded,
in-place recovery hook. A configured health monitor runs as one named job in
the supplied TaskSupervisor, with bounded probe cycles and cancellation via
OperationContext. The existing health/recovery/shutdown gate serializes adapter
operations.

Consecutive observations provide hysteresis for recovery decisions. Attempts
are finite and delays increase only to a configured cap. Stable positive
health is required before an incident's retry allowance can reset; a hook
returning success is insufficient. Recovery state/attempt exhaustion is
inspectable. Unavailable dependencies, unsupported recovery and resources that
never started cannot trigger uncontrolled retries or replacement.

A dependency already unavailable before scheduling suppresses repair. Once an
attempt is reserved, an ambiguous dependency-failure result remains charged:
the hook may have run before the dependency degraded during verification. A
dependency flap cannot refund an executed attempt and evade the finite budget.

On-demand probes continue to report actual observations. Hysteresis must not
turn an unhealthy observation into a fabricated healthy result. Published
resource handles stay immutable, driver-native reconnection stays with the
driver, and recovery never replays arbitrary application writes.

## Compatibility and limits

Existing Resource, ResourceGraph, RequestContext and TaskSupervisor entry points
are retained. Additive public error variants can affect exhaustive downstream
matches. Stream lifetime and bounded drain are intentional behavioral changes;
their tests must preserve earlier security and cleanup assertions.

Logical capacities and sampled RSS are not hard process-memory bounds. Raw
driver handles, arbitrary spawned tasks, runtime/process termination, blocking
work and non-cooperative futures remain outside async cleanup guarantees.
Recovery does not replace failed-start handles, restart the process, undo
committed effects or establish distributed retry fairness.

This increment does not complete the P0/P1 gates. Production-scale soak,
service-specific feature benchmarks, dedicated hardware, open-loop overload
analysis, CPU isolation, complete disconnect coverage and advanced performance
work remain separate roadmap items. No package publication or merge is part of
this change.

## Verification

Keep the existing source/lock, platform, feature, authorization, CLI and real
adapter CI gates. Add deterministic lifecycle/fault/cancellation regressions and
bounded repeated-work scenarios; use explicit synchronization or paused Tokio
time where appropriate. Benchmark jobs publish provenance, raw evidence and
failure status. Compile/format corrections are review artifacts from failed
jobs, not evidence that those jobs passed.

See [PERFORMANCE](../PERFORMANCE.md), [CORE-LIFECYCLE](../CORE-LIFECYCLE.md),
[TESTING](../TESTING.md), [ADR 0006](0006-core-lifecycle-supervision.md) and
[ADR 0007](0007-http-request-lifecycle.md).
