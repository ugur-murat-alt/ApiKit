# Background jobs and scheduled work

The separate [transactional outbox](OUTBOX.md) (ADR 0026) can persist a job's
business change and event in one PostgreSQL transaction using its existing
registered pool. It does not make this job queue durable or install a second
scheduler. Job submission alone is not successful outbox delivery; destinations
must supply completion acknowledgement under their declared contract.

The optional `apikit/jobs` feature supplies typed, bounded, process-local job
execution. Enable `apikit-cli/jobs` for embedded CLI commands. It uses the
application's existing TaskSupervisor; there is no second task owner, scheduler
service, mandatory database or network listener. [ADR 0024](adr/0024-supervised-background-jobs.md)
records the design and [the complete example](../examples/quickstart/examples/jobs.rs)
uses a real resource-backed summary calculation.

The first version is **volatile**. Accepting a job means the current process
reserved bounded execution capacity; it does not mean a durable queue accepted
the payload. Process/runtime destruction loses pending jobs, schedules, status
and results. Retries and periodic runs may repeat business effects. There is no
exactly-once, restart-delivery, cross-process singleton or transaction-atomic
enqueue guarantee.

## Define, register, then submit

`Job<Input, Output>` is a typed name. Both types implement Serde serialization
and owned deserialization and are `Send + Sync + 'static`. Registration captures
the handler once; submission uses the same typed key. Duplicate/invalid names,
policies and capacity configurations fail application validation before resource
I/O. Rust type identities are checked for typed submission; a separately created
key with the same name and incompatible types does not select the handler.

```rust
use apikit::{Api, jobs::{Job, JobConfig, JobPolicy, Jobs}};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Input { value: u32 }

const DOUBLE: Job<Input, u64> = Job::new("double");

fn application() -> Api {
    let jobs = Jobs::new(JobConfig::default()).register(
        DOUBLE,
        JobPolicy::default(),
        |_context, input| async move { Ok(u64::from(input.value) * 2) },
    );
    Api::new("Example").jobs(jobs)
}
```

Registering jobs is free of resource I/O and does not submit business work.
`Api::build` starts resources and installs the configured bounded workers under
the existing application task owner. Submission is explicit through
`RunningApi::jobs()` or `AppState::jobs()` after build; both return `None` when no
job runtime was installed. No schedules run merely because `check`, `discover`,
`jobs list` or a factory was called. `doctor` can start/probe resources and empty
workers, but registration does not execute a job.

```rust
async fn use_jobs() -> Result<(), Box<dyn std::error::Error>> {
    let running = application().build().await?;
    let job = running.jobs().expect("installed jobs").submit(DOUBLE, Input { value: 21 })?;
    let snapshot = job.wait(std::time::Duration::from_secs(2)).await?;
    assert_eq!(snapshot.state, apikit::jobs::JobState::Succeeded);
    assert_eq!(job.result()?, Some(42));
    running.shutdown().await?;
    Ok(())
}
```

The complete example also inspects explicit shutdown if a wait or assertion
fails. Applications must handle submission, execution and cleanup failures.
Dropping a `JobHandle` does not cancel accepted work: the application supervisor
retains its ownership. Call `cancel` to request job cancellation.

## Capacity and overlap

| Configuration | Default | Meaning |
|---|---:|---|
| `JobConfig.workers` | 4 | Fixed worker tasks installed in the existing application supervisor |
| `queue_capacity` | 128 | All outstanding logical jobs, including queued, delayed, running and periodic jobs |
| `history_capacity` | 256 | Retained terminal status/result records, separate from outstanding capacity |
| `max_payload_bytes` | 65,536 | Serialized input limit per accepted job |
| `max_result_bytes` | 65,536 | Serialized successful result limit per job |
| `JobPolicy.max_concurrency` | 1 | Concurrent logical executions of one registered definition |
| `timeout_ms` | 30,000 | Whole logical execution budget, including attempts and retry backoff |
| `attempt_timeout_ms` | 10,000 | Upper bound of one attempt inside the whole execution budget |
| `max_queue_wait_ms` | 60,000 | Maximum eligible waiting time before execution |

Admission fails immediately when outstanding capacity is full; there is no
unbounded queue of senders. A periodic job reserves one outstanding slot until
cancelled or terminated, including between runs. Terminal history eviction
releases old result storage and is visible through counters; a retained handle
does not pin the evicted result. A typed `result()` may therefore return
`JobError::NotFound` after eviction. Copy a result into application-owned storage
if it must survive that retention window.

Workers are limited to 256, registered definitions to 128, outstanding and
history capacities to 65,536 each, and each serialized payload/result limit to
1 MiB. The configured serialized retention budget must fit within 128 MiB.
These are logical limits, not a hard process-RSS or application-allocation
guarantee. Deserialization, application data, handler allocations and external
resource pools still have their own limits. Reserve enough
`LifecycleConfig.max_background_tasks` for workers plus existing health polling,
application tasks and realtime sessions.

`max_concurrency: 1` serializes all submissions for that definition; larger
values permit overlap up to the smaller of that policy and worker availability.
Waiting jobs stay inside the same bounded outstanding capacity. An eligible job
for another definition can proceed while one definition's concurrency limit is
full. This is process-local control, not a distributed lock or per-business-key
deduplication. Different keys representing the same external operation still
need application idempotency.

## One-off, delayed and periodic semantics

| API | Scheduling rule |
|---|---|
| `submit(key, input)` | Eligible immediately; executes when a worker and definition capacity are available |
| `submit_after(key, input, delay)` | Eligible after a monotonic delay; the delay does not consume a worker |
| `schedule(key, input, interval)` | First run after the interval; each next run becomes eligible one interval after the previous run completes |

Intervals use fixed delay, not calendar/cron or fixed-rate scheduling. A slow
run cannot create overlapping copies of its own schedule or a burst of missed
ticks. There is no catch-up after process restart. Delays and intervals are
bounded to 365 days; deadline, attempt and queue-wait policies are bounded to
1..=3,600,000 ms. An intentionally delayed job's eligible queue-wait budget starts
at its scheduled eligibility, separately from its execution timeout.
When every worker is busy, a queued entry may retain its nonterminal snapshot
until a worker next examines it; expired work is rejected before handler
admission and cannot start merely because observation was delayed.

`status()` returns current metadata; `result()` returns a successful typed output
when retained. For periodic work, it is the latest retained successful output,
not an archive of every tick. That output remains available if a later run fails
or the schedule is cancelled; `Some(output)` does not mean the current state is
successful. Inspect the state/failure metadata as well. Separate `status()` and
`result()` calls are observations, not an atomic state/result pair.
`wait(duration)` waits for a terminal state;
periodic work remains nonterminal between successful runs and must be cancelled
or fail before that wait completes. The wait duration bounds the observer only:
an expired observer does not alter the job's own deadline or cancel its work.

State metadata distinguishes `queued`, `scheduled`, `running`, `retrying`,
`succeeded`, `failed`, `timed_out`, `cancelled` and `panicked`. Attempts and
completed runs remain separate observations. Reports contain safe categorical
failures and static job names, never serialized inputs, results or panic text.
The application's normal Rust panic hook may still print its panic payload;
this module does not replace that process-wide hook or redact arbitrary
application logging. Handler/custom Serde code must not log or panic with secrets.

## Failure, retry and cancellation

The handler returns `Result<Output, JobFailure>`. Classify a known transient
dependency failure as `Transient`; a domain rejection or non-repeatable error
as `Permanent`. The default retry policy allows one attempt. To retry, explicitly
set `JobPolicy.repeatable = true` and a finite existing
`core::resilience::RetryPolicy`; policies allow at most eight attempts.
`ResilienceManager` supplies the existing capped exponential backoff with jitter
and operation budget. No independent retry engine or implicit job restart is
introduced.

Repeatability is an application assertion about the entire handler, including
its side effects. With that opt-in, existing resilience behavior may retry both
transient failures and an attempt that exceeded its shorter
`attempt_timeout_ms`. The latter can hide an already committed remote effect.
Use an idempotent business key or avoid that retry policy when completion is
uncertain. A whole-job deadline, permanent failure, cancellation or panic is
terminal and does not gain an automatic retry. `JobFailurePolicy::Continue`
keeps unrelated jobs running; a recorded job failure does not by itself make
resource shutdown fail while its worker remains healthy. `StopQueue` closes the
queue and cancels other work after an execution failure, panic, timeout or queue
deadline. Explicit user cancellation does not trigger that failure policy.

`JobContext` provides the current `id`, `attempt`, shared `resources`, bounded
`operation` and a cancellation token. Pass `context.operation()` to existing
native resource helpers and resilience operations so nested work shares the
same deadline. Resolve typed `ResourceKey` handles from `context.resources()`;
do not construct a second resource manager or copy pools into an independent
worker service. Cancellation scopes end after their attempt. Timeout and
cancellation drop cooperative async work and release logical capacity; neither
undoes a committed side effect or preempts blocking/CPU-bound code.

Submission handles are trusted in-process application capabilities, not HTTP
authorization. Authorize an incoming caller before enqueueing and validate the
business input in the handler. A tenant or principal identifier inside serialized
input is not proof of identity. Delayed/periodic work must reload authoritative
tenant/object access and current business state when those may have changed;
the runtime does not preserve a credential forever or infer an authorization
policy from a payload.

Application shutdown closes job admission, cancels pending schedules/work,
and uses the existing TaskSupervisor to join workers before stopping resources.
Retained submission handles reject new work after closure. Await
`RunningApi::shutdown` and inspect its result. These guarantees require a live
Tokio runtime and cooperative async handlers; abrupt process/runtime death,
aborting panics and arbitrary detached tasks remain outside cleanup guarantees.

## Observability

`JobsHandle::snapshot()` exposes bounded status records, queue/worker totals and
retention-loss counters. `JobHandle::status()` observes an individual retained
record. Job inputs, results, arbitrary error strings and dynamic business
identifiers are not metric labels. Configuring `Api::metrics` binds the finite
`jobs.<registered-name>` catalog to the existing resilience metrics for active
operations, latency, attempts, retry and outcomes; payload-free tracing identifies
execution transitions. No exporter, sampler, new public HTTP endpoint or worker
is installed for observation. [OBSERVABILITY-OUTBOUND](OBSERVABILITY-OUTBOUND.md)
describes the existing export options and their limits.

## CLI discovery, tests and saved status

Build the example once and reuse the binary (append `.exe` on Windows):

```sh
cargo build --locked -p quickstart --example jobs --features jobs
target/debug/examples/jobs discover --json
target/debug/examples/jobs jobs list --json
target/debug/examples/jobs check --json
target/debug/examples/jobs demo
```

Write `{"values":[2,3,5]}` to `job-input.json`, then execute the actual handler:

```sh
target/debug/examples/jobs jobs test rebuild-summary --input job-input.json --allow-write --assert-json /count=3 --assert-json /total=10 --json
target/debug/examples/jobs jobs test rebuild-summary --input job-input.json --allow-write --json > job-run.json
target/debug/examples/jobs jobs status --report job-run.json --json
```

`jobs test` requires the existing factory entry point, application attestation
`.isolated_test_environment(true)` after selecting disposable resources, and
`--allow-write`. A failed job may have effects too, so testing an expected failure
has the same requirements. Every invocation owns startup, a real submitted
job, terminal-state/result assertions and explicit cleanup. `--timeout-ms`
bounds observation to 1..=60,000 ms; an observer timeout is a runtime failure and
the command still requests cancellation and awaits application cleanup.

The default expected terminal state is `succeeded`. `--expect-state failed`,
`timed-out`, `cancelled` or `panicked` permits an intentional negative test;
JSON output assertions require expected success. Exit 0 means the requested
assertions and cleanup passed, 1 is an assertion/configuration failure, 2 is
invalid/incomplete input or missing authorization/isolation, and 3 is runtime,
startup, unavailable result or cleanup failure. Reports retain version 1,
terminal metadata, assertion outcomes and cleanup evidence while excluding
input and result payloads. Expected failure success does not mean business work
succeeded.

`jobs status --report FILE` reads a saved redacted `jobs.test` JSON snapshot.
It reports `source: "saved_report"`, `live: false` and `executed: false`; it never
contacts another process or implies the saved state is current. Without a report
it exits 2. For live in-process state use the owning `JobsHandle`; remote status
and durable cross-process lookup are not supplied by this version.

## Persistence extension and excluded scope

The optional storage contract is an adapter boundary for future or
application-managed durable integrations. The volatile executor does not attach
or invoke a persistent backend and must not be described as durable merely
because an adapter implements the trait. Any adapter must declare acceptance,
visibility/claim and acknowledgement guarantees; bounded operations use the
existing OperationContext and resources/task ownership. Crash recovery, lease
fencing, retry after an uncertain write, retention and tenant isolation require
backend-specific evidence.

`jobs::storage::JobStore` defines `enqueue`, `lookup`, `claim`, `renew`, `settle`
and `cancel`. `StoredJob` carries a schema version, explicit durable ID, bounded
JSON, wall-clock eligibility/expiry and attempt limit. `StoredJson` limits an
individual document to 1 MiB and redacts its contents from Debug. Claim requests
are limited to 256 jobs and leases to one hour; adapters must impose aggregate
byte/pending/history quotas too. Monotonic process-local deadlines are not
serialized as persistent wall-clock timestamps.

`EnqueueReceipt::Committed` requires the backend's documented durable commit;
buffered acceptance cannot return it. `AlreadyPresent` requires the same ID and
immutable content, otherwise enqueue conflicts. Atomic claims increment attempts
and issue increasing fencing tokens; stale/expired/cancelled owners cannot renew
or settle. `JobStoreError::OutcomeUnknown` means a write may have committed and
must be reconciled under the original ID rather than retried as a fresh job.
Queue fencing alone cannot fence application business effects. All of these are
adapter obligations; this source includes contract validation, not a backend
conformance or crash-recovery result.

`lookup` returns `StoredJobRecord`, including state, attempt/fencing evidence,
lease/next-due timestamps and retained result/failure. This lets an adapter
consumer distinguish pending, leased and terminal records when reconciling an
unknown enqueue or settlement under the original ID; an absent record remains
different from a retained terminal one.

A storage receipt cannot make application business writes atomic with enqueue.
That requires a separately designed transaction contract. Event Bus delivery,
Transactional Outbox, distributed worker election, calendars/cron, dead-letter
replay and a scheduler administration service are outside this increment.

## Verification and product targets

GitHub CI runs the existing default/all-feature, independent-feature, MSRV,
security/compatibility and Linux/Windows suites. The jobs example is built once
per platform and [verify-jobs.py](../scripts/verify-jobs.py) exercises discovery,
real output assertions, expected failures, write opt-in, saved status and the
immediate/delayed/periodic demo. Runtime regressions cover bounded admission,
overlap, retry, cancellation, timeout, panic, retention and ordered resource
shutdown. Configured/source tests are not execution evidence: exact revisions
and outcomes remain in [VERIFICATION](../VERIFICATION.md).

This is a new background-processing capability, not a measured productivity or
performance win. The comparison profile for a future measurement must preserve
the same queue, scheduling, cancellation, retry, resource and reporting
guarantees in its direct Tokio/Axum baseline. Consumer-code, development-time,
agent-token/tool and matched runtime targets remain unverified until measured
under [PRODUCT-TARGETS](PRODUCT-TARGETS.md). No whole-product or production
acceptance follows from example success.
