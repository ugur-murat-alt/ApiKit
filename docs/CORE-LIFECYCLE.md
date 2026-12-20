# Core lifecycle and supervised tasks

The transport-independent core preserves the immutable typed registry, existing
Resource adapters and existing `start`/`shutdown` entry points. The facade now
connects that lifecycle to the existing TaskSupervisor and bounded HTTP drain;
there is no additional scheduler or recovery daemon. The original core contract
is recorded in [ADR 0006](adr/0006-core-lifecycle-supervision.md), with the current
application integration and measurement boundary in
[ADR 0016](adr/0016-performance-lifecycle.md). The `apikit_core` imports below
use the Cargo dependency alias
`apikit-core = { package = "apikit-rs-core", version = "1.0.0-beta" }`.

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
It returns `None` when the shared gate is busy or shutdown has started. Calling
it does not create a poller. Ordinary probe time is bounded per adapter; an
explicitly supervised poll adds a whole-cycle OperationContext deadline.
Shutdown can cancel an active probe rather than waiting through all of its
remaining waves. On-demand probes still report actual unhealthy evidence
immediately; automatic-recovery hysteresis does not smooth readiness results.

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
this to the target's dependency closure is deferred. Callers can request another
manual attempt, or separately opt into the automatic policy below. Cancelled
attempts leave an explicit unhealthy/cancelled state rather than a stuck
recovering state. Manual operator requests are separate from the automatic
attempt allowance.

Recovery operates on the existing `Arc` handle; published handles and registry
snapshots are never replaced. A resource that failed to start has no handle and
cannot be recovered by this API. Drivers still own pool reconnection and native
recovery. A hook must not replay application writes implicitly.

## Opt-in health polling and automatic recovery

Two explicit choices are required for automatic repair: a per-resource
`RecoveryPolicy` alongside `recovery_timeout`, and a graph health job registered
in an existing TaskSupervisor. Merely starting the graph, implementing the
recovery hook or cloning HealthView starts no background work. The facade's
`.health_polling(policy)` wires that job into its application owner:

```rust
use apikit::{Api, LifecycleConfig};
use apikit::core::{HealthPollingPolicy, RecoveryPolicy, Resource, ResourceSpec};
use std::time::Duration;

fn configured_api(adapter: impl Resource) -> Api {
    Api::new("managed-service")
        .lifecycle(LifecycleConfig {
            startup_timeout: Duration::from_secs(20),
            shutdown_timeout: Duration::from_secs(10),
            max_background_tasks: 8,
            ..LifecycleConfig::default()
        })
        .resource(ResourceSpec::new("primary", adapter)
            .recovery_timeout(Duration::from_secs(2))
            .automatic_recovery(RecoveryPolicy {
                initial_backoff: Duration::from_secs(1),
                max_backoff: Duration::from_secs(30),
                max_attempts: 5,
            }))
        .health_polling(HealthPollingPolicy {
            interval: Duration::from_secs(5),
            cycle_timeout: Duration::from_secs(10),
            unhealthy_threshold: 3,
            healthy_threshold: 2,
        })
}
```

The example does not implement adapter recovery; the adapter must supply a
cancellation-safe in-place hook and truthful live health. For direct core use,
attach to the caller's existing task owner without transferring resource ownership:

```rust
use apikit_core::{
    HealthPollingPolicy, HealthSupervisionError, RunningResources, TaskId,
    TaskSupervisor,
};

fn attach_health(
    resources: &RunningResources,
    tasks: &mut TaskSupervisor,
) -> Result<TaskId, HealthSupervisionError> {
    resources.health_view().supervise(tasks, HealthPollingPolicy::default())
}
```

Drain that supervisor before calling `RunningResources::shutdown`. Registration
is synchronous and consumes one ordinary task slot named `resource-health`.
All HealthView instances for one running graph share the same admission flag;
a second active monitor returns `AlreadyRunning`. Capacity/closed-owner failures
release the registration lease without clearing existing recovery evidence.
`HealthPollingPolicy::validate()` can run before resource I/O. The facade does
so as part of `Api::check`.

Each cycle has one absolute `OperationContext` budget across its health poll and
all recovery work. Probes and repairs retain the existing shared shutdown gate.
Missed ticks are skipped rather than replayed in a burst. The poller ends when
its supervisor cancellation token or the resource lifecycle closes. A busy gate,
missing handle, unavailable dependency or initial `Unprobed` result does not
become permission to repair. Failed-start resources have no replacement path.

`unhealthy_threshold` consecutive failing polling observations are required
before repair. Attempts have capped exponential delays measured from attempt
completion and a finite allowance per failure episode. An unavailable dependency
observed before scheduling skips repair. After an attempt is reserved, a later
`DependencyUnavailable` result conservatively consumes it: that result can also
follow a hook whose dependency degraded during post-recovery verification. Only
`healthy_threshold` consecutive positive polling observations re-arm that
allowance; a successful hook, one intermittent healthy sample, or an `Unprobed`
result cannot reset it. Live health remains independent of these counters.
Unsupported hooks remain automatically suppressed for the lifetime of that
running graph. Driver reconnection and application-write repeatability remain
with the adapter and application.

`HealthView::automatic_recovery()` exposes one bounded diagnostic record per
automatically recoverable resource that actually started. States are
`Observing`, `Recovering`, `Backoff`, `Exhausted` and `Unsupported`; records include
reserved attempts, consecutive observations, the last completed recovery result
and the last selected delay. The delay is not a countdown or timestamp.
`is_supervised()` tells whether the monitoring job remains active. There is no
transition-event queue or growing per-attempt history.

Episode state belongs to the running graph, not to a particular task instance.
Stopping/resubmitting the monitor and failed resubmission retain counters,
backoff and exhaustion. An attempt is reserved before its await; dropping or
aborting the supervisor cannot erase it. While it runs, the automatic state is
`Recovering` without a terminal result. An interrupted attempt records cancellation
when it ends; resource state cannot remain stuck recovering or overwrite terminal
shutdown. A whole-cycle timeout does not invent positive observations for targets
that could not be evaluated. Automatic retries never replace a published handle
or replay a business handler.

Policy durations must be nonzero and representable by the monotonic clock;
poll intervals and initial backoff must be at least 1 ms. Initial backoff cannot
exceed its cap. Automatic attempt count is `1..=1024`, and both hysteresis
thresholds are `1..=65_536`. An unrepresentable later backoff fails closed rather
than becoming an immediate retry. Scheduling fairness across graphs and
fleet-wide retry coordination are not provided.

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

## Application owner and bounded HTTP drain

`Api::lifecycle(LifecycleConfig)` applies resource startup/cleanup budgets through
the existing ResourceGraph setters and supplies separate request/connection
drain and application-task shutdown limits. Defaults are 30 s startup, 30 s
resource cleanup, 10 s graceful HTTP drain plus 1 s forced completion, and 5 s
task grace plus 1 s abort completion. The default application capacities are
1,024 accepted connection slots and 64 supervised task slots. The facade accepts
nonzero durations up to one hour, a connection count within Tokio's semaphore
limit, and task capacity within TaskSupervisor's existing limit. These are
separate sequential phase budgets, not a single 30 s whole-application cutoff.

`RunningApi::tasks()` and `AppState::tasks()` return handles to the same existing
TaskSupervisor. `AppTasks::spawn_named`, `spawn_until` and `report` retain its
bounded admission, deadline and outcome semantics. The health job shares this
capacity with application jobs. Factories run synchronously under a short
admission lock; they must not block or reenter that handle. Arbitrary
`tokio::spawn` calls are not automatically adopted.

Shutdown closes task and request admission before draining accepted work.
Existing global/profile/endpoint request leases, cancellation and terminal
metrics now follow the response body through completion, failure or drop.
Response bodies retain native frames, trailers and backpressure. A timeout after
headers terminates the stream; it cannot rewrite an already emitted HTTP status.
HEAD and empty bodies require no artificial consumer polling. Consumers of the
in-process router must consume or drop responses: retaining an unconsumed body
also retains its lease.

The first HTTP drain cutoff is reused throughout cleanup. Axum continues to own
HTTP protocol and connection tasks; bounded listener/socket adapters retain
connection permits and wake pending I/O when forced cancellation is necessary.
The task owner is then cancelled and drained before resources stop in reverse
order. Drain, task and adapter cleanup failures remain visible, including combined
errors. A dropped RunningApi/shutdown waiter retains a cleanup coordinator while
its Tokio runtime remains alive.

These limits apply to cooperative work. An external holder of an unpolled body
can force a drain error; a logical permit does not impose a process-memory limit
or prove delivery to the remote client. Blocking/non-yielding work, runtime
termination and arbitrary detached tasks retain the limitations stated above.
See [ADR 0016](adr/0016-performance-lifecycle.md) and
[PERFORMANCE](PERFORMANCE.md) for measurement methodology and deferred acceptance.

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
- Facade lifecycle and polling builders now expose the bounded integration
  above. No standalone CLI recovery/restart controls or whole-suite deadline
  are implied by these programmatic APIs.
- Failed-start replacement, automatic process/task restart, transition-event
  streams, arbitrary-task discovery, blocking/CPU isolation and hard memory
  limits remain open. Deterministic lifecycle regressions and bounded repeated
  polling are source coverage; current CI evidence is recorded separately in
  [VERIFICATION](../VERIFICATION.md). Production-scale soak, dedicated-hardware
  performance acceptance and the wider ROADMAP gates remain open.
