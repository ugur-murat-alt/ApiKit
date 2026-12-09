# Core lifecycle and supervised tasks

This increment belongs to `apikit-core`. It preserves the immutable typed
registry, existing Resource adapters and existing `start`/`shutdown` entry
points. No new runtime dependency, transport integration or recovery daemon is
introduced. See [ADR 0006](adr/0006-core-lifecycle-supervision.md).

## Startup, cancellation and cleanup budgets

`ResourceGraph::set_startup_timeout` and `set_shutdown_timeout` configure
separate global budgets, both 30 seconds by default. Per-resource start/stop
timeouts still apply and only tighten the remaining global time. Invalid,
zero or unrepresentable durations are rejected by graph validation before I/O.

```rust
use apikit_core::{
    CancellationToken, LifecycleError, Resource, ResourceGraph, ResourceSpec,
    RunningResources,
};
use std::time::Duration;

async fn start_resources(
    adapter: impl Resource,
    cancellation: CancellationToken,
) -> Result<RunningResources, LifecycleError> {
    let mut graph = ResourceGraph::default();
    graph.set_parallelism(4);
    graph.set_startup_timeout(Duration::from_secs(20));
    graph.set_shutdown_timeout(Duration::from_secs(10));
    graph.add(ResourceSpec::new("primary", adapter));
    graph.start_with_cancellation(cancellation).await
}
```

Startup validates the graph, then a bounded coordinator owns all successful
resources until the caller receives them. Dropping a pending startup future
requests cancellation. The coordinator accounts for every successful sibling
in the current wave and rolls back in deterministic reverse start order. A
successful result queued for a caller that disappears also starts cleanup.
Cancellation does not propagate back into the caller's parent token.

One startup deadline covers all waves and scheduling delay. Cleanup receives
its own shutdown budget after startup failure, cancellation or expiry. Thus a
20-second startup budget and 10-second cleanup budget may take approximately
30 seconds to return an error; cleanup is not required to finish in an already
expired startup budget. Per-resource optional failure degrades its dependents;
a global startup deadline or cancellation terminates the whole startup.

`RunningResources::shutdown` includes waiting for the shared health/recovery
gate and every adapter stop in one shutdown budget. It stops further probes,
requests cancellation of in-flight health/recovery, then stops resources in
reverse order. One failed/panicking stop does not prevent attempts on the rest
while time remains. Unattempted resources after the cutoff are returned as
`StopFailure { timed_out: true, .. }`, as are timed-out stop calls.

Once a shutdown future is first polled, a worker owns cleanup even if the
caller drops the wait. Always await it to inspect failures. Dropping a
`RunningResources` directly, or dropping an unpolled shutdown future, is not
an explicit shutdown and does not promise async cleanup.

Adapter partial initialization and partial recovery must be cancellation-safe.
Successful handle cleanup cannot reverse a database write or other committed
external effect. These guarantees require a live Tokio runtime and cooperative
async code; process/runtime destruction, `panic=abort`, blocking work and
non-yielding futures are outside the guarantee.

## Startup evidence and current health

`reports()` retains its original startup evidence and existing ResourceStatus
variants. `RunningResources::states()` and `HealthView::states()` return current
lifecycle snapshots with the previous state, a stable reason and a saturating
transition count. Only the last transition is retained per resource; there is
no unbounded event history.

`HealthView::probe()` is an on-demand observation with at most four concurrent
adapter probes. It propagates unavailable dependencies in topological order.
It returns `None` when the shared gate is busy or shutdown has started. No
poller is created. Ordinary probe time is bounded per adapter; there is no
separate public whole-graph probe deadline in this increment. Shutdown can
cancel an active probe rather than waiting through all of its remaining waves.

`Unprobed` means the adapter supplied no live evidence. It can retain initial
startup availability but must not erase a known failed recovery. A positive
health result can restore health. Startup failure reasons are retained through
later probes, and late probe/recovery completion cannot overwrite a terminal
shutdown state. Liveness remains distinct from dependency health.

## Explicit recovery foundation

Recovery requires both an adapter implementation of `Resource::recover` and
explicit registration with `ResourceSpec::recovery_timeout(duration)`. The
default hook returns `RecoveryOutcome::Unsupported`; there is no implicit retry.

Call `HealthView::recover(name)` to request one attempt. It uses the same
non-waiting gate as probes, reports busy/closed/disabled/not-running explicitly,
and checks dependencies before invoking the adapter. The timeout covers the
pre-probe, the hook and post-recovery health verification together. A hook
returning `Recovered` is not enough: a positive subsequent health probe is
required for `RecoveryStatus::Recovered`.

The implementation currently probes the entire graph before/after recovery.
An unrelated slow probe can therefore consume the attempt's budget. Narrowing
this to the target's dependency closure is deferred. Callers can decide when
another attempt is appropriate; APIKit adds no schedule, cooldown, backoff or
automatic retries. Cancelled attempts leave an explicit unhealthy/cancelled
state rather than a stuck recovering state.

Recovery operates on the existing `Arc` handle; published handles and registry
snapshots are never replaced. A resource that failed to start has no handle and
cannot be recovered by this API. Drivers still own pool reconnection and native
recovery. A hook must not replay application writes implicitly.

## Task Supervisor

Existing `TaskSupervisor::new`, `spawn` and consuming `shutdown` remain. Use
`with_owner` or `with_policy` for diagnostic ownership, `spawn_named` for an
identified job, and `spawn_until` for an absolute execution deadline. The
deadline includes scheduling delay; already expired admission is rejected
before the factory runs. The synchronous factory must be short and nonblocking.

```rust
use apikit_core::{SpawnError, TaskFailurePolicy, TaskSupervisor};
use std::time::Duration;
use tokio::time::Instant;

async fn supervise() -> Result<(), SpawnError> {
    let mut tasks = TaskSupervisor::with_policy(
        "cache-refresh", 8, TaskFailurePolicy::Continue,
    )?;
    tasks.spawn_until("worker", Instant::now() + Duration::from_secs(30), |token| async move {
        token.cancelled().await;
        Ok(())
    })?;

    let now = Instant::now();
    let report = tasks.shutdown_until(
        now + Duration::from_secs(1), now + Duration::from_secs(2),
    ).await;
    let completions = tasks.take_completions();
    // Inspect report.unfinished and individual outcomes before releasing the owner.
    let _ = (report, completions);
    Ok(())
}
```

Capacity must be `1..=65_536`. Owner and task names are nonempty, at most 128
bytes, and contain no control characters. Labels must not contain secrets.
The supervisor holds at most `capacity` task handles/metadata and at most
`capacity` recent completion details. This bounds framework records, not the
memory allocated by application futures or payloads.

`reap()` returns cumulative completed/failed/panicked/cancelled/timed-out counts.
`take_completions()` drains bounded per-task details, with IDs distinguishing
repeated names. Old details are evicted when full; `dropped_completions` makes
that loss visible, while cumulative counters remain. Factory and poll panics
are represented without putting panic payloads in reports; the process panic
hook still follows the application's Rust panic configuration.

`Continue` is the default failure policy. `CancelSiblings` cooperatively cancels
the group immediately on failure/panic/timeout and closes admission. The owner
must still drain it. `close()` only stops admission; `cancel()` also signals
accepted jobs. Every job owns a child cancellation scope: completion, panic,
timeout or abort cancels escaped clones of that token, without cancelling the
supervisor parent. Arbitrary detached jobs are not discovered or joined.

Borrowed `shutdown_until(graceful_deadline, final_deadline)` cancels the group,
drains cooperatively, then aborts and joins until the final cutoff. The final
deadline clamps grace. Dropping the wait retains handles/metadata in the owner;
resume using the same deadlines to preserve the total budget. `unfinished`
records tasks not joined by the cutoff. The legacy consuming shutdown uses
one fixed grace-plus-abort cutoff and returns aggregate counters only.

## Compatibility and remaining work

- ResourceStatus and existing resource report/stop report fields are retained.
- New LifecycleError/SpawnError variants affect exhaustive downstream matches.
- TaskReport gains `timed_out` and `dropped_completions`; downstream struct
  literals need the new fields or `..Default::default()`.
- Capacities above 65,536 are now rejected. Global resource budgets are new
  defaults; applications with longer startup/cleanup must configure the graph.
- Integration retains core cleanup ownership in a private facade owner; dropped
  RunningApi/unpolled facade shutdown schedules bounded cleanup while Tokio
  remains alive. CLI loopback holds an application lease until its handler/body
  future is dropped. Raw RunningResources direct-drop semantics above are unchanged.
- New core budget/recovery APIs do not yet have facade builder or CLI controls.
  Facade resource startup/cleanup therefore use the current core defaults; they
  do not impose a whole-suite or total HTTP-server drain deadline.
- Automatic recovery/restarts, hysteresis/polling, transition-event streams,
  whole-app task discovery, server/stream drain budgets and stress/performance
  acceptance remain open in ROADMAP.
