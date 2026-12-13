# Transactional outbox

The optional `outbox` feature adds typed durable-delivery contracts and a bounded
dispatcher under the existing application TaskSupervisor. `outbox-postgres`
adds the first real storage adapter using the existing SQLx PostgreSQL pool.
Both features are disabled by default. Enable `apikit-cli/outbox` for static
discovery and persisted status observation. [ADR 0026](adr/0026-transactional-outbox.md)
records the design; exact executed verification belongs in
[VERIFICATION](../VERIFICATION.md).

## Atomicity and delivery evidence

Persist the application change and the outbox record using the **same SQLx
transaction and connection**. The insert helper receives that existing
transaction; it must not acquire a second connection, commit independently or
publish an event before the application transaction commits. Committed rows
become visible to dispatchers through normal PostgreSQL transaction visibility.
Rollback removes both changes. An unknown commit outcome remains unknown;
reconcile the original operation/key before retrying a business transaction.

| Observation | What it establishes | What it does not establish |
|---|---|---|
| Transaction commit observed | Business change and outbox row committed together in the selected database | Any local or remote delivery |
| Claim with current lease/fence | This consumer temporarily owns the row's delivery attempt | Exclusive ownership of remote effects after lease expiry |
| Local bus queue admission | The volatile bus accepted the envelope | Handler completion, restart durability or successful outbox delivery |
| Local acknowledged delivery | Matching handlers finished successfully for that observed attempt | An arbitrary handler's external side effects are transactionally committed |
| Webhook receiver 2xx | The receiver acknowledged this HTTP exchange | Receiver database commit or downstream completion unless its own contract says so |
| Persisted delivered state | The current fenced attempt's qualifying acknowledgement was recorded | Exactly-once execution or absence of earlier duplicate effects |
| Unknown outcome | An effect or acknowledgement may have occurred | Rollback or permission to create a different event ID |

The outbox does not count an in-memory job submission, Event Bus
`PublishReceipt`, or a timeout as durable delivery success. A custom destination
must describe its acknowledgement boundary and map mere queue admission to an
incomplete outcome.

## Conditional at-least-once delivery

The durable source survives application restart when PostgreSQL commits are
durable under the deployment's database, storage, replication and backup policy.
Use ordinary logged tables and verify `fsync = on` plus an appropriate
`synchronous_commit` setting, normally `on`. PostgreSQL documents that
`synchronous_commit = off` can report success before the WAL is safely flushed;
`fsync = off` can also compromise recovery after an OS/hardware failure.
APIKit does not override these server/session settings. Storage hardware must
honor flushes; replica acknowledgement and failover policy need separate
deployment validation. Restoring an older backup can replay effects already
delivered after that backup. See the official
[PostgreSQL WAL settings](https://www.postgresql.org/docs/current/runtime-config-wal.html).

At-least-once **attempts** are provided for retained eligible records when:

- The original business/outbox transaction commits.
- The database and an eligible supervised dispatcher eventually become
  available, and dispatchers are restarted after process failure.
- The record remains retained, dispatchable and within its configured retry
  policy; operators reconcile exhausted or deliberately parked records.
- The destination eventually permits progress and acknowledges within an
  allowed attempt for a delivery-success claim.

A finite attempt policy can exhaust without delivery. Permanent rejection,
continued outage, unrestarted workers or operator deletion do not satisfy an
unconditional eventual-delivery guarantee. Unknown transport/commit results
must remain visible and must not be silently converted into success.

Duplicates are possible when a receiver commits before its response is lost,
when a consumer crashes after delivery but before settlement, or when a lease
expires while an earlier external request remains active. **Exactly-once is not
claimed.** Preserve the original event/delivery ID across retries. Consumers
that require one domain effect must use a durable inbox or idempotency key in
the same transaction as their own domain effect. The existing in-memory
webhook replay guard alone is insufficient across receiver restarts/replicas.

## Storage and transaction boundary

`OutboxRecord` reuses the versioned `EventEnvelope<E>` contract and a maximum
1 MiB wire representation. `OutboxWriter<T>` is the transaction-borrowing
insertion boundary; `OutboxStore` defines `claim`, `renew`, `settle`, `get` and
`list`. Event name/version, destination and retry policy are explicit. The
adapter contracts cover atomic insertion on the caller's native transaction,
bounded claim/read operations, lease/fencing, settlement and
recovery semantics. A storage adapter must document its database transaction,
clock, persistence, isolation and uncertainty behavior; an in-memory fake is
only a test double.

The PostgreSQL adapter uses the application-owned SQLx pool registered with the
Resource Lifecycle. It creates no ORM, connection supervisor or second pool.
`PostgresOutbox::new` borrows an `Arc<PgPool>` and trusted namespace plus retained
record capacity (1..=1,000,000). `PostgresOutboxResource` resolves the same
registered pool; its ResourceSpec must depend on that pool's key.
Schema migration is explicit application/deployment work. Construction,
`discover`, `check`, application build and status observation do not silently
create tables or apply DDL. `POSTGRES_MIGRATION_V1` provides the SQL;
`PostgresOutbox::install(context, MigrationApproval::reviewed_target_and_migrations())`
explicitly applies it and initializes the namespace quota. Review the target
and serialize migration operations as part of deployment before dispatch.
An existing namespace's quota cannot silently change through a new constructor.

Prepare the typed record once and retain its identity for any uncertain retry:

```rust
use apikit::{
    core::events::{Event, EventEnvelope},
    integrations::{sql::{sqlx, TransactionError}, OperationBudget},
    outbox::{postgres::PostgresOutbox, OutboxError, OutboxRecord, OutboxRetry},
};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Serialize, Deserialize)]
struct OrderCreated { order_id: i64 }
impl Event for OrderCreated {
    const NAME: &'static str = "order.created";
    const VERSION: u32 = 1;
}

fn prepare(order_id: i64) -> Result<OutboxRecord, OutboxError> {
    let event = EventEnvelope::new("orders", OrderCreated { order_id })?;
    OutboxRecord::new(
        "notifications",
        &event,
        OutboxRetry::at_least_once(8, Duration::from_secs(5))?,
    )
}

async fn persist(
    store: &PostgresOutbox,
    budget: &OperationBudget,
    order_id: i64,
    record: OutboxRecord,
) -> Result<(), TransactionError<OutboxError>> {
    store.transaction(budget, move |mut transaction| {
        Box::pin(async move {
            sqlx::query("INSERT INTO orders (id) VALUES ($1)")
                .bind(order_id)
                .execute(transaction.connection())
                .await
                .map_err(|_| OutboxError::Storage)?;
            transaction.stage(&record).await?;
            Ok(())
        })
    }).await
}
```

`transaction` reuses APIKit's existing typed SQL transaction owner and
`OperationBudget`. A body error is returned only after confirmed rollback;
unknown commit or unconfirmed rollback keeps the existing SQL error precedence.
The lower-level `PostgresOutbox::stage(&mut sqlx::Transaction, context, record)`
also borrows the actual native transaction. `StageReceipt::Staged` and
`AlreadyStaged` describe transaction-local insertion/deduplication, not commit.
Roll back the whole business transaction after any staging error. Never issue
transaction-control SQL through `OutboxTransaction::connection()`.

An application may intentionally create several destination records for one
event. Each record's stable scope/key must identify the logical delivery;
retrying an insertion uses the same key. A conflicting duplicate is an error,
not permission to replace an existing record's body or destination. Dedup
retention follows retained database records. Explicit
`purge_delivered(context, min_age, limit)` removes only a bounded batch of
delivered rows and restores their namespace capacity; pending, dead and unknown
records remain retained. Deleting completed rows removes insertion dedup
evidence, so retention must cover the application's replay window. No automatic
purge or administrative replay/reconciliation command runs in the background.

Database rows contain business payloads and attribution; they require the
application's normal access, retention and backup controls. Payloads, tenant
values, actor IDs, connection strings and credentials are not discovery or CLI
status fields.

## Bounded consumers, leases and recovery

The dispatcher has explicit worker count, batch size, poll interval, delivery
timeout, storage timeout and lease duration. Configuration is validated before
resource I/O. Its worker reservation joins jobs, local event consumers and the
health worker in the existing `LifecycleConfig.max_background_tasks` budget.
No independently spawned task manager or unbounded retry queue is installed.
The configured maximum retains at most 256 MiB of envelope bytes. SQL driver
rows, transient decoding, handler allocations and downstream copies are
additional costs; this is not a hard process-memory limit or a measured RSS claim.

| `OutboxPolicy` field | Default | Valid bound |
|---|---:|---|
| `workers` | 1 | 1..=64 |
| `batch_size` | 8 | 1..=256; `workers * batch_size <= 256` |
| `lease_duration` | 60 s | 1 ms..=1 hour |
| `delivery_timeout` | 30 s | 1 ms..=1 hour |
| `storage_timeout` | 5 s | 1 ms..=1 hour |
| `poll_interval` | 1 s | 10 ms..=60 s |

`delivery_timeout + 2 * storage_timeout` must be strictly less than the lease.
The complete claimed batch is polled within its supervised worker, without a
new task per record. At most 128 unique destinations are registered. The
`OutboxRetry` policy separately bounds durable claims to 1..=1000 and fixed delay
to 1 ms..=24 hours in whole milliseconds. `OutboxRetry::once()` parks unknown
effects for reconciliation; `at_least_once(...)` explicitly permits retrying
unknown effects and therefore requires duplicate-tolerant destinations.

PostgreSQL claims use a bounded locked row selection with `SKIP LOCKED` so
concurrent consumers can make progress without claiming the same current row.
This is work-queue selection, not a consistent ordered snapshot or fairness
guarantee; see PostgreSQL's [locking clause](https://www.postgresql.org/docs/current/sql-select.html#SQL-FOR-UPDATE-SHARE).
Every new claim advances its fencing generation. Settlement must match the
record, current attempt and fence, and must reject expired ownership.
An old consumer cannot mark a newer attempt delivered, retryable or failed.
Each lease also carries a redacted `OutboxScope` tied to a UUID persisted at
namespace installation. Records reference that same namespace incarnation.
Identical event IDs, attempt counts and fencing numbers in another namespace,
database/schema or a recreated installation cannot authorize settlement or
renewal of this record. This scope binding prevents accidental lease mixing;
database access policy still belongs to the application and deployment.
Database time determines lease eligibility and expiry; local clocks do not
grant ownership.
Millisecond storage bounds round lease/retention durations upward; retention
requests shorter than one millisecond are rejected.

Fencing protects **storage state**. It cannot revoke an HTTP request already
sent or undo a handler's committed side effect. Deadline/cancellation bounds
cooperative local work but is not evidence of remote rollback. Attempt timeout
must fit inside the lease with enough budget for storage settlement.

After process loss, records with expired leases become eligible for recovery
under the same ID and a new fence. Recovery conservatively treats the abandoned
attempt's outcome as uncertain. Reconstructing the adapter over the same
committed database retains pending, delivered, exhausted and unknown evidence;
there is no process-local queue to reconstruct from memory. A failed claim or
settlement query can itself be uncertain, so the runtime must not report a
durable acknowledgement that it did not observe.

| Persisted state | Meaning |
|---|---|
| `pending` | Committed and awaiting its first eligible claim |
| `leased` | A bounded current attempt owns a fence and expiry |
| `retry` | A later attempt is scheduled under the persisted policy |
| `delivered` | A qualifying destination acknowledgement was durably settled |
| `dead` | Definite failure with no remaining automatic attempt |
| `unknown` | Uncertain effects require reconciliation; automatic policy cannot proceed |

`had_unknown_outcome` is sticky evidence that an earlier attempt may have
produced effects, even when a later attempt receives an explicit rejection or
acknowledgement. Status does not erase this history by presenting only the
latest result. There is no automatic operator reconciliation API in this slice.

## Application ownership and explicit activation

Attach an `Outbox` definition with `Api::outbox`. Its storage resource and named
destinations are application registrations. Building the application creates
an inert handle; **explicit `RunningApi::start_outbox()` or
`AppState::start_outbox()` activates dispatch**.
This is deliberate: `doctor`, health checks and `outbox status` must not begin
sending previously committed business records.

Use `RunningApi::outbox()` for bounded `status`/individual-record observation
inside the owning application. In a serving application, call `start_outbox`
after successful resource startup and before serving the intended workload.
The `AppState` variant uses the same task owner and permits an explicitly
authorized application operation to activate dispatch, as in the isolated
example's write route. Reading a state or outbox handle never starts it.
If startup fails, retain the failure and run normal application cleanup.
The existing TaskSupervisor owns and cancels/joins workers before database,
HTTP and resilience resources stop. Interrupted attempts remain recoverable
from durable state after their lease expires.

Background Jobs can create a domain transaction and outbox row through the same
registered pool. The job's volatile queue and `JobStore` extension contract do
not become the outbox's durable source. Do not mark an outbox row delivered when
merely submitting a job; the destination needs explicit completion evidence.

Local Event Bus integration waits for actual completion acknowledgement from
the registered matching handlers. HTTP integration delegates signing, secret
resolution, destination policy, request bounds and transport retries to the
existing `WebhookSender`, Managed HTTP Client and Resilience Manager. The
durable outbox schedules later attempts through its stored retry state; it does
not replace transport retry classification with a second HTTP retry engine.
Account for both bounded transport attempts and durable delivery attempts in
the application's downstream load budget.

## Tenant and identity boundary

Authorize the domain operation before writing the transaction. Choose storage
scope and destination from trusted application policy, never arbitrary request
payload fields. Stored tenant/actor attribution is not a serialized credential
or reconstructed `PrincipalContext`. Replay must not restore old grants or
silently convert attributed events into system events.

A destination requiring current identity or tenant authorization must reload
the authoritative policy through the application's verified boundary. The
system-only local handler policy cannot be used to bypass these checks. Outbox
keys and sender-side deduplication are scoped to the trusted database/application
partition; a global status command is an operator capability and is not a
tenant-facing HTTP API. Applications exposing status to tenants must filter and
authorize using their own trusted scope.

The built-in `LocalEventDelivery` accepts only system envelopes with no stored
actor/tenant attribution. An attributed record is rejected rather than silently
stripped or replayed with invented authority. Use a custom `OutboxDelivery` that
explicitly revalidates current application policy for protected recovery.
`WebhookOutboxDelivery` preserves the exact stored envelope bytes and stable
event ID; the receiver remains responsible for authenticating the signature and
authorizing its own domain operation.

## CLI discovery, persisted status and real tests

Enable the matching facade and embedded CLI features, then build once:

```sh
cargo build --locked -p quickstart --example transactional_outbox --features outbox-postgres
target/debug/examples/transactional_outbox discover --json
target/debug/examples/transactional_outbox outbox list --json
target/debug/examples/transactional_outbox check --json
```

These three inspection commands require no database URL. For actual writes,
set `APIKIT_TEST_POSTGRES_URL` to an owned disposable **literal-loopback**
PostgreSQL database, then reuse the built binary:

```sh
target/debug/examples/transactional_outbox demo --allow-write
target/debug/examples/transactional_outbox test --all --allow-write --json
target/debug/examples/transactional_outbox test --all --local --allow-write --json
```

Only the explicitly authorized demo/test path selects the disposable factory.
The existing `PostgresFixture` creates a fresh owned schema per case; reviewed
fixture installation runs in that schema, and cleanup removes it after tasks
and pools stop. The two fixture cases distinguish atomic storage from a real
completed handler. The receiver commits its event-ID deduplication and domain
effect in one PostgreSQL transaction.

For status outside the fixture, the example uses the existing database from
`APIKIT_TEST_POSTGRES_URL`, namespace `outbox-example`, capacity 64. That target
must already have been explicitly installed/migrated; a missing schema fails
without creating it. Disposable test rows are cleaned up and cannot be queried
later as a saved demo history:

```sh
target/debug/examples/transactional_outbox outbox status --limit 50 --timeout-ms 5000 --json
```

`outbox list` is static and performs no resource I/O. `outbox status` starts
the registered resources, reads at most `--limit` records from the configured
store, then awaits normal shutdown. It never activates dispatch, claims rows,
applies migrations or accepts a free database URL. `--limit` is 1..=256;
`--timeout-ms` is 1..=60,000 and bounds status observation, independently of the
existing startup/shutdown budgets. A limited snapshot is not a complete ledger
or a continuously updated subscription.

The report remains v1, with `source: "registered_store"`, `snapshot: true`,
`live: true` (read from storage during this invocation), `delivery_started:
false` and `executed: false` (no business delivery executed). Read or cleanup
failure exits 3. Missing outbox or invalid bounds exit 2 before resource
startup; invalid static configuration exits 1. A successfully read snapshot is
retained in the report if later cleanup fails. Status contains safe categorical
metadata only; it does not disclose event bodies, tenant/actor values,
credentials or raw database errors.

Actual transaction/delivery assertions use the **existing** fixture runner.
The application selects disposable resources before attesting isolation, and
writes require `--allow-write`. Tests must observe the committed row and the
real matching handler/receiver result; a 202 or pending row alone is not a
delivery test. [The PostgreSQL example](../examples/quickstart/examples/transactional_outbox.rs)
demonstrates the same public APIs without creating a separate test framework.
An unavailable PostgreSQL service is not a passing durability test.

### Owned PostgreSQL process-recovery fixture

With native PostgreSQL tools already installed, run the opt-in fixture from the
repository root. Select a new or empty output directory so earlier evidence is
retained:

```sh
python3 scripts/run-postgres-recovery-tests.py --allow-write \
  --pg-bin /path/to/postgresql/bin --output target/postgres-recovery
```

`--cargo` optionally selects the Cargo executable; the current Rust toolchain,
Cargo cache and build environment are inherited. The script builds the existing
all-feature outbox/SQL-fixture tests and outbox example, creates a private
temporary cluster on numeric loopback TCP, and supplies synthetic credentials.
It accepts neither a database URL nor an existing data directory and does not
download tools or schedule CI. The fixture requires POSIX process groups and
Python assertions enabled (`-O`, `-OO` and `PYTHONOPTIMIZE` are rejected). Native
Windows fixture execution is not claimed; the library's Windows gates remain
separate.

The fixture runs the 16 outbox service cases, five SQL-fixture cases and existing
CLI verification. During the recovery case it immediately stops its own
PostgreSQL process and restarts the same data directory with `fsync`,
`synchronous_commit` and `full_page_writes` enabled. The test checks changed
postmaster start time, committed business/event data, fencing and repeated
settlement rejection. Tests run serially around this interruption. Missing or
skipped required tests, a missing restart handshake, schema residue or failed
cleanup produce a nonzero exit. `report.json` and retained logs distinguish
test results, process restart and cleanup; previous output is never overwritten.

Three additional required cases exercise application/worker process death.
The real APIKit router runs a POST inside a child process that is killed before
or after native commit; a separate connection reconciles business and outbox
rows together. Another supervised worker is killed after the receiver commits
its durable inbox and business effect but before acknowledgement. An
independently restarted worker verifies the same delivery identity and payload,
one committed effect, advanced fencing and rejected stale settlement. With
unknown retry disabled, the row remains unknown across restart. The receiver
fixture shares the owned PostgreSQL database; it does not certify an external
receiver, network response delivery or exactly-once delivery.

The parent owns bounded process stop/start and final cleanup, including failed
test runs. Timeout/interruption cleanup signals each command's owned process
group, including descendants after its leader exits; PostgreSQL additionally
retains its exact data-directory owner. A failed graceful stop remains a failed
acceptance even if an immediate-stop fallback cleans up. If native shutdown
itself fails, the report identifies the retained private fixture instead of
claiming cleanup. The recorded validation environment
is PostgreSQL 16.4 on Linux; candidate results remain in [VERIFICATION](../VERIFICATION.md).
This is single-node process/WAL-recovery evidence; it does
not establish replica failover, disk/OS power-loss or sustained-load acceptance.
Running `outbox_postgres` without this fixture still exercises pool/adapter
reconstruction and explicitly leaves database-process restart unverified.
The fixture's timeout, descendant cleanup, failed-stop and Python-assertion
regressions run without Cargo or PostgreSQL via
`python3 scripts/tests/test_postgres_recovery.py`.

## Operational and acceptance limits

Keep the existing format, lint, default/all-feature, feature isolation, MSRV,
SemVer, security/license, real service and CLI gates. CI budget limits may leave
checks unexecuted; report those exact checks as unverified rather than changing
their assertions or extrapolating an earlier PR's results.

This slice supplies a PostgreSQL-backed capability and technical-quality
profile. It does not claim clustered scheduler fairness, global event ordering,
automatic data retention/reconciliation, broker consumer offsets, database HA
acceptance, production soak or a numerical performance/productivity target.
Measure the [declared product profile](PRODUCT-TARGETS.md) with equivalent
transaction, retry, dedup, acknowledgement and recovery semantics before
claiming a benefit.
