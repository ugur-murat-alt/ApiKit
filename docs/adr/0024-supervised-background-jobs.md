# ADR 0024: Typed bounded jobs under the existing task owner

Status: implemented first slice; current-head CI evidence is tracked separately
in [VERIFICATION](../../VERIFICATION.md). Wider P2 and production gates remain
open. Date: 2026-12-11. Baseline: merged PR #25,
`b6eeae77c85f192439965b034d48ddf2de820f8a`, including the PR #26 product targets.

## Context

The application already owns TaskSupervisor, ResourceGraph, bounded operation
contexts, explicit resilience and finite observation catalogs. Applications
still have to repeat typed dispatch, queue/capacity bookkeeping, delayed work,
periodic timing, status/result retention and isolated CLI invocation. Introducing
an independently owned scheduler or a task per pending job would undermine the
existing shutdown and capacity contract.

This increment makes common background processing easier for developers and
coding agents. It does not implement Event Bus, Transactional Outbox, distributed
worker coordination or a scheduler administration platform. The full product
roadmap remains in place. The separate product targets are measurement
requirements, not evidence that any target has already been met.

## Decision

1. Add optional `apikit/jobs` and `apikit-cli/jobs` features. Keep default features
   empty, existing APIs compatible, and the current crate boundaries. Use Tokio,
   Serde and the existing resilience mechanism; add no external scheduler or
   storage dependency. A disabled/uninstalled capability starts no job workers.
2. `Job<Input, Output>` is a typed registry key. `Jobs::register` records a handler,
   Rust input/output types and explicit policy. Duplicate names, incompatible
   typed submission, invalid policies and excessive capacities fail explicitly.
   Discovery derives job metadata from this same registry and exposes no
   payloads, credentials or invented execution evidence. Rust type names are not
   wire schemas, and job registration does not add HTTP/OpenAPI endpoints.
3. `Api::jobs` installs a fixed, bounded number of worker tasks in the existing
   application TaskSupervisor. `RunningApi::jobs` and `AppState::jobs` share the
   same queue handle. Workers never create an independent JoinSet or detached
   execution tasks. Queued timers are data, not a spawned task per submission.
   Startup validates aggregate supervisor capacity, including registered event
   consumers and the existing health worker (the #27–#29 composition follow-up);
   failures retain normal resource cleanup ownership.
4. Bound all outstanding logical jobs, including delayed/running/periodic jobs,
   serialized input/result sizes, registered definitions and terminal history.
   Full admission fails immediately. Periodic registrations reserve capacity
   until termination. Completed-record eviction is visible; retained handles do
   not promise indefinite result retention. Logical byte/count bounds are not
   hard process-RSS limits or bounds on arbitrary application allocations.
5. Provide immediate, monotonic delayed and fixed-delay periodic submission.
   Periodic first execution follows one interval; each next interval begins
   after completion. There is no catch-up burst, overlapping copy of one
   schedule, calendar parser or timezone engine. Building/probing the app does
   not itself submit jobs; application code explicitly registers schedules after
   build. This keeps static discovery and lifecycle diagnostics free of hidden
   business writes.
6. Per-definition concurrency is explicit and defaults to one. Contending
   submissions remain in the bounded queue while eligible definitions can
   progress. This is process-local serialization, not a per-business-key or
   distributed singleton. Applications own deduplication/idempotency semantics.
7. Use the existing `OperationContext` and `ResilienceManager` for deadlines,
   attempt bounds and retry/backoff. Default delivery makes one attempt. Retry
   requires the application's `repeatable` assertion and a finite existing
   `RetryPolicy`; transient failures and shorter attempt timeouts follow that
   manager's behavior. A timed-out attempt can conceal a committed side effect.
   Whole-run deadline, permanent failure, panic and cancellation terminate the
   logical execution. Never infer safe replay from the error class alone.
8. Expose queued/scheduled/running/retrying and distinct terminal metadata,
   attempt/run counts, bounded typed results and explicit cancellation. An
   observer wait timeout does not change the execution deadline. Each attempt
   receives its own cancellation scope, which ends with the attempt.
   `Continue` preserves independent work; `StopQueue` closes job admission after
   a terminal failure. No automatic arbitrary-task or process restart is added.
9. Resolve resources from the existing registry and carry the operation budget
   into native helpers. Application close rejects new jobs, cancels pending and
   active work, and joins the existing supervised workers before resources stop.
   Escaped submission handles cannot revive a closed queue. Existing supervisor
   failure and resource-cleanup evidence remains visible.
10. Use finite named resilience metric series, payload-free tracing and bounded
    queue snapshots. No unbounded event stream, metrics exporter, polling task or
    public diagnostics endpoint is introduced. Job names must be static safe
    metadata, not dynamic tenant/subject/payload values.
11. Define `jobs::storage::JobStore` as an explicit extension boundary only. Its
    versioned bounded documents, durable IDs, committed/already-present receipts,
    atomic claim/lease fencing, settlement and cancellation operations distinguish
    definite rejection from an unknown commit outcome. The volatile executor
    does not invoke this trait and provides no durable mode. Any implementation
    must document durability, clock authority, retention, quotas, namespace
    access and recovery under the existing resource/task owners.
12. Extend the embedded CLI: static `jobs list` and discovery, real isolated
    `jobs test` with expected terminal state and JSON result assertions, and
    `jobs status --report` for a saved redacted report. Job tests require the
    factory entry point, disposable-resource attestation and `--allow-write`,
    including negative cases. Version-1 envelopes and existing nonzero exit
    precedence are retained. A fresh process cannot inspect another volatile
    queue; absent a saved report, status is incomplete, exit 2. Saved state is
    explicitly non-live and never misrepresented as current execution evidence.

## Delivery and persistence guarantees

| Boundary | First-version guarantee | Explicit limit |
|---|---|---|
| Accepted submission | One slot reserved in this application's bounded volatile runtime | Process/runtime loss can discard accepted work before execution |
| Default attempts | No automatic retry beyond the initial execution | Effects may already have committed before a timeout, panic or cancellation |
| Opt-in retry | Bounded attempts/backoff under one deadline and explicit repeatability assertion | Repeated effects remain possible; no exactly-once claim |
| Periodic work | One recurring record, fixed delay, no catch-up or self-overlap | Schedule/last result is lost on restart; no calendar or cluster coordination |
| State/result | Bounded process-local observation and retained typed output | Eviction and restart remove history; snapshots are not durable evidence |
| Shutdown | Existing owner closes admission, cancels/joins workers before resource stop | Requires a live runtime and cooperative futures; no rollback of effects |
| Storage interface | Explicit future-adapter protocol and uncertainty/fencing requirements | No shipped backend, installed dispatcher, durable execution or backend conformance proof |
| Business transaction | Application owns its business write and idempotency key | Enqueue is not atomic with that write; Event Bus and Outbox are separate work |

Calling this "at-least-once delivery" would imply restart guarantees the runtime
does not provide; calling it "at-most-once business effects" would ignore retry,
recurrence and uncertain completion. The supported description is bounded,
volatile, process-local execution with explicit attempt/scheduling policy.

## Security and operational boundaries

Submission handles and handler implementations are trusted application code.
Authorize HTTP callers before submission; serialized tenant/principal IDs are
not authentication evidence. Delayed work must reload current authoritative
business/tenant policy when required. Discovery, traces and CLI reports omit
payload/results/raw error/panic data. Application logs and its own stored values
remain application responsibilities.

Non-yielding/CPU/blocking work, abrupt runtime/process loss, escaped native
resource clones and independently spawned tasks remain outside async cleanup
guarantees. Worker/queue quotas are per application instance, not fleet-wide.
Storage fencing protects queue state; external business effects require their
own transaction or idempotency/fencing mechanism. No production service is used
for an automatic test.

## Verification and acceptance

Keep all existing source/lock, formatting, strict Clippy, default/all-feature,
Linux/Windows, MSRV, security/license, public API, generated SDK/reference and
performance gates. Add independent job-feature compilation/CLI regression and
build the real jobs example once in each platform verification job. Its smoke
script executes summary writes/results, delayed/periodic work, cancellation,
isolation/opt-in failure, wrong assertions, expected domain failure and truthful
saved-report status.

Runtime regressions exercise queue/worker/definition capacity, no-overlap,
eligible-delay bounds, retry/exhaustion/permanent failures, attempt versus whole
deadlines, cancellation/panic, result retention and supervisor/resource shutdown
ordering. Storage tests validate protocol bounds and redacted representation;
they do not establish database durability or crash recovery. Exact successful,
failed, skipped and unavailable results belong in VERIFICATION, never inferred
from source presence.

The implemented example establishes a capability acceptance profile for future
background-processing comparisons. Source reduction, development time, agent
tokens/tools, allocation and runtime overhead remain unmeasured for this profile.
Use [PRODUCT-TARGETS](../PRODUCT-TARGETS.md) and matched observable guarantees
before making any productivity/performance claim. No version/publication,
license, merge or production-readiness decision is made by this ADR.
