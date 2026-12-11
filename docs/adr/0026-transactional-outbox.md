# ADR 0026: Transactional PostgreSQL outbox and supervised delivery

Status: implemented first bounded slice; execution evidence is recorded
separately in [VERIFICATION](../../VERIFICATION.md). Baseline:
`e07133b43df0f1213b2bb47bf697601711cdff04`, main after merged PR #30.
Complements ADRs 0006, 0008, 0020, 0021, 0024 and 0025.

## Problem

Writing business data and then publishing to a volatile queue leaves a loss
window between database commit and publication. Publishing first creates the
opposite failure: consumers can act on a transaction that later rolls back.
The existing jobs and local Event Bus correctly describe admission as volatile,
and webhook acknowledgement is separate from a receiver's business commit.
Those guarantees must survive the addition of durable dispatch.

## Decision

### Reuse native SQL and typed event contracts

Add default-disabled `outbox` and `outbox-postgres` facade features. A typed
outbox record preserves the existing versioned event envelope and stable event
ID, destination, scoped deduplication identity and explicit attempt policy.
The storage adapter contract describes bounded claim/read, lease/fence and
settlement behavior. The PostgreSQL implementation uses the existing SQLx
pool and accepts the caller's transaction for insertion. Business SQL and the
outbox insert therefore commit or roll back together on one connection.

No ORM, generic query language, new connection manager, messaging platform or
independent scheduler is introduced. Schema migration remains explicit through
the application's existing migration workflow. Construction, static discovery,
health and status observation never apply DDL.

Insertion deduplication is based on a stable trusted scope/key and retained
durable evidence. Repeating the same insertion must not overwrite a conflicting
body, destination or policy. Transaction/commit uncertainty is not rollback;
applications reconcile under the original operation identity before replaying
business work. SQLx/APIKit's existing unknown-transaction behavior retains
precedence over a convenient domain error.

### Bounded claim, lease and fencing

Claim only a finite batch, using PostgreSQL row locking and `SKIP LOCKED` for
concurrent consumers. Use database time for eligibility and lease expiry.
Every new claim advances a fence; settlement must match current identity,
attempt, fence and unexpired lease. No stale completion may alter the latest
attempt's state. A crashed consumer's expired lease can be reclaimed under the
same record/event ID, conservatively preserving possible earlier delivery.

Worker count, batch size, delivery/storage timeouts, polling and lease duration
are validated before I/O. They share the existing TaskSupervisor capacity with
jobs, event consumers and health polling. Retained records and bounded worker
memory are distinct capacities; automatic pruning is not smuggled into claims.

Fences govern database ownership, not external side effects. A timed-out HTTP
request can still finish remotely. Cancellation is cooperative and does not
roll back committed effects. The receiver needs its own durable transactional
inbox/idempotency when duplicate business effects are unacceptable.

Leases include a persisted random namespace-incarnation UUID in addition to
the record key and monotonically increasing fence. The storage adapter checks
that scope before renewal or settlement, preventing accidental mixing of leases
with the same event ID/fence/attempt across namespaces or database schemas.
Reopening the same namespace preserves the UUID; recreating it creates a new one.
Scope values are redacted and do not reconstruct identity/tenant authority.

### Acknowledgement and uncertainty

Only the declared destination acknowledgement can qualify an attempt for
durable delivered state. Local Event Bus admission and Background Job
submission are explicitly insufficient. The local destination waits for
matching handler completion; the webhook destination uses the existing signed
Managed HTTP Client path and distinguishes received 2xx, rejection, not-sent
and unknown transport outcomes. Receiver 2xx still means HTTP acknowledgement,
not a universal guarantee about downstream persistence.

Persist attempts, retry eligibility and terminal/uncertain outcomes. The
existing Resilience Manager remains the transport retry/backoff owner; the
outbox stores scheduling between durable attempts and does not implement a
parallel HTTP retry engine. Stable IDs survive both layers. Attempts are
bounded and finite policy exhaustion is inspectable, not successful delivery.
An uncertain acknowledgement or database settlement remains uncertainty; a
lease/retry must not fabricate a known failure or successful commit.

At-least-once attempts require a committed retained record, eventual database
availability, restarted eligible workers and an unexhausted/reconciled policy.
Eventual delivery additionally requires a destination that acknowledges an
allowed attempt. A permanently rejected or exhausted record need not be
delivered. Delivery can repeat after response loss, process crash or lease
expiry. No exactly-once or global ordering guarantee is made.

### One lifecycle and explicit activation

`Api::outbox` is a static definition. Build creates an inert `OutboxHandle` over
registered resources. `RunningApi::start_outbox()` is the explicit activation
point, with `AppState::start_outbox()` available to explicit application
operations using the same task owner. This prevents `doctor`, health or
`outbox status` from unexpectedly
dispatching already committed records. The existing TaskSupervisor owns all
workers and joins/cancels them before resource teardown. Interrupted work
remains in durable storage for recovery; no separate task owner or process-local
recovery queue is created.

An application can use the same storage transaction from a request or a
Background Job. Jobs keep their original volatile scheduling contract; the
outbox does not turn the job queue or its future `JobStore` adapter into a
durable platform. Event Bus and webhook integration retain their existing
typed envelopes, secret providers, egress policy and operation budgets.

### Identity and observation

Trusted application code selects tenant scope/destination after authorizing the
domain operation. Stored actor/tenant attribution does not reconstruct a
verified `PrincipalContext`, renew expired grants or convert an attributed
event into system work. A protected destination must reload current authority
through the existing verified boundary. Database isolation and receiver inbox
design remain explicit application/deployment responsibilities.

`discover` and `outbox list` expose safe static configuration. `outbox status`
reads a bounded snapshot from the configured store under an OperationContext,
then runs normal shutdown. It cannot supply arbitrary DSNs, start dispatch or
mutate delivery state. Reports omit payloads, tenant/actor values, secrets and
raw driver error text. Existing report v1 meanings, cleanup precedence and
public report structs remain compatible.

Use the current fixture runner and real disposable PostgreSQL resources for
transaction/delivery assertions. Write opt-in and isolation attestation remain
mandatory. A pending row, resource health or memory admission is not a passing
delivery assertion. No alternate runner or status-only durability check is
introduced.

## Alternatives considered

- Publishing before/after a separate business commit leaves inconsistent
  side-effect windows; keep both writes in one native transaction.
- Treating local admission as success loses events across process failure.
- Holding a database transaction open during remote delivery ties up locks and
  pool capacity; claim a bounded lease and settle with fencing instead.
- An independent job scheduler or broker would duplicate existing ownership and
  expand the product beyond this increment.
- Automatic migration, retention or reconciliation during status/health would
  turn observation into a production mutation.
- An exactly-once claim would conceal acknowledgement-loss and receiver-effect
  windows that storage fencing cannot close.

## Acceptance and remaining work

Regression coverage must include transaction rollback/commit visibility,
conflicting deduplication, competing claims, lease expiry/reclaim, stale fence
rejection, timeout/unknown settlement, bounded retries, persisted restart
recovery, explicit activation, acknowledgement versus queue admission, resource
shutdown order, read-only CLI status and redacted diagnostics. Real PostgreSQL
execution is separate from protocol mocks and source presence.

Retain all existing Cargo feature, format/lint, MSRV, security, license,
SemVer, SQL service and CLI gates. The limited CI budget is a constraint on
which checks actually execute, not their meaning. Record unavailable/skipped
checks and exact candidate evidence; preserve historical measurements.

The [background-processing profile](../PRODUCT-TARGETS.md) gains a PostgreSQL
transaction/recovery capability. Consumer-code reduction, human/agent
productivity and matched runtime overhead remain unverified until independently
measured. Database HA/failover, production receiver contracts, sustained load,
retention operations, operator reconciliation and additional native adapters
remain separate acceptance work. [Usage, guarantees and limits](../OUTBOX.md).
