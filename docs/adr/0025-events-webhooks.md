# ADR 0025: Bounded typed events and signed webhooks

Status: implemented first slice; current-head execution is recorded separately
in [VERIFICATION](../../VERIFICATION.md) and the PR. Baseline: main
`b6eeae77c85f192439965b034d48ddf2de820f8a`, after merged PR #25.
Complements ADRs 0006, 0008, 0011, 0013, 0016, 0020 and 0021.

## Problem and scope

Applications need typed domain notifications and signed service callbacks
without rebuilding admission, task ownership, tenant checks, outbound policy,
secret handling or failure reporting. A notification being queued, its local
handler finishing and a remote receiver acknowledging it are different facts.
Implicit durability or universal retry would misrepresent those facts.

This increment supplies an optional local event bus, a transport-neutral adapter
contract and webhook delivery/verification. It does not implement a broker,
durable job scheduler, consumer-offset service or transactional outbox.
Background Jobs remains a separate workstream using the same task owner.
Transactional Outbox is explicitly deferred to the following workstream.

## Decisions

### Typed contracts and trust boundary

Core owns the event trait, versioned envelope, bounded metadata and adapter
delivery contracts. Payload type, event name and positive schema version are
explicit. Envelope format version is distinct from payload/event version.
Unknown/incompatible versions are rejected; there is no implicit schema
migration, best-effort downcast or second schema compiler.

Event IDs remain stable when the same envelope is redelivered. Source, actor,
tenant and trace attribution describe the event; they do not authenticate a
remote producer. Locally attached PrincipalContext remains a trusted, immutable
in-process context. Serializing and decoding an envelope never reconstructs
that principal, its grants or credential lifetime. Consumers requiring a
principal must receive one through the existing verified boundary. Application
code retains object lookup and business authorization.

### One task owner and bounded local delivery

The facade registers typed handlers before execution and runs consumers through
the existing AppTasks/TaskSupervisor. The event module adds no scheduler,
independent supervisor or automatic restart/retry worker. Application startup
validates policies before resource I/O and starts consumers after resources
are available. The #27–#29 composition follow-up preflights consumer, job-worker
and health-worker capacity together against that same supervisor. Task shutdown
precedes resource shutdown; jobs retain ADR 0024's cancellation contract while
accepted events retain the drain contract below.

Tokio bounded channels provide subscription queues. Registration count,
per-handler queue capacity, event byte size and consumer concurrency are finite.
A conservative retained-wire-byte bound is `(registered handlers * queue
capacity + total consumers) * max event bytes`; shared payload bytes can reduce
actual retention. Checked arithmetic rejects registrations exceeding the fixed
256 MiB configured-buffer ceiling before I/O. Configure tighter limits for the
deployment. There is no separate publisher semaphore or process-memory quota. Serialization
is bounded before retaining wire bytes, but caller-owned inputs, application
serializers, decoded payload allocations and blocking code remain trusted
cooperative work outside that bound.

A publish reserves capacity for every matching local subscription before
enqueuing. Saturation rejects the fan-out before any recipient receives that
publication. Successful admission reports acceptance, not callback success.
Each accepted subscription is dispatched at most once by this local bus; no
automatic retry or deduplication is installed. Manually republishing an envelope
can therefore produce repeated domain effects. Queues are volatile and loss is
possible on process failure, cancellation or forced shutdown. Concurrent
handlers need not finish in publication order.

The caller's OperationContext bounds publish admission. Once accepted, work
belongs to the application supervisor and receives an independent absolute
deadline computed from acceptance time plus the handler timeout, including
queue wait. Cancelling the caller after acceptance does not revoke the event.
Trace context is retained; principal validity is checked again at delivery and
credential expiry can only shorten execution. A delivery cancellation guard
signals retained context clones when processing finishes or is aborted.

Explicit bus close stops admission and permits accepted work to drain. Existing
supervisor cancellation also tells consumers to close and drain; its final task
cutoff can abandon work. Counters/outcomes retain that distinction, and a drain
failure cannot become a successful delivery report. Non-yielding work, runtime
destruction and committed effects are outside cancellation guarantees.

### External adapters

An adapter declares its delivery semantics and uses the same envelope and
operation contract. A local-admission receipt cannot be promoted to broker
persistence or remote acknowledgement. Native adapters must define their own
acknowledgement point, ordering, retry/duplicate behavior, reconnection and
shutdown, using mature upstream clients and the existing resource/task owner.
No Kafka, NATS, RabbitMQ or Redis Streams backend is bundled in this slice.

### Webhook transport and cryptography

The optional webhook feature delegates signing and verification to the official
Standard Webhooks Rust library. It uses the v1 symmetric signature scheme and
the `webhook-id`, `webhook-timestamp` and `webhook-signature` headers. The signed
message covers stable delivery ID, attempt timestamp and exact raw body bytes.
JSON is decoded only after verification; reserializing JSON before verification
is incorrect. APIKit supplies bounded framing/input and policy checks, not a
cryptographic implementation.

Keys are resolved through SecretRef/SecretProvider inside the existing
OperationContext. A bounded rotation list and timestamp tolerance are explicit.
Credential references, key material, signatures, payloads, concrete URLs and
identity values are omitted from diagnostics/discovery. Clock correctness and
key distribution/rotation remain deployment responsibilities.

Outbound delivery uses the existing named-destination ManagedHttpClient.
Public HTTPS, DNS/address checks, pinned private-service opt-in, bounded bodies,
request/socket capacity and redirect rules remain its responsibility. A webhook
does not accept an arbitrary destination URL per event or create a new client.

Retry requires both explicit repeatable-delivery policy and the destination's
existing ResilienceManager binding. That manager remains the sole retry/backoff
owner. Its native transport/gateway classification and maximum attempt/deadline
bounds apply. The delivery ID and signed body/headers stay unchanged during a
logical retry operation; the sender tightens its deadline to the configured
freshness window. Sender/receiver clock and tolerance policies must agree.
There is no durable retry scheduler, dead-letter queue,
background redispatch or automatic business-handler retry.

### Delivery evidence and receiver deduplication

Webhook outcomes distinguish preflight failure (`NotSent`), observed receiver
2xx (`Delivered`), returned non-2xx (`Rejected`) and uncertain transport,
cancellation or deadline outcome after dispatch (`Unknown`). A 2xx is the
receiver's HTTP acknowledgement, not proof of a transaction, persistence or
downstream consumption. A failure/timeout never proves remote rollback.
If managed retry exhausts and returns only a categorical error, the sender
conservatively records `Unknown` rather than inventing a final HTTP response.

Receiver verification precedes deduplication. The bounded process-local key
includes configured endpoint/key scope, trusted tenant and delivery ID; key
rotation retains the same logical scope. Pending claims are not evicted or
expired to make room, and completed claims have a finite retention window.
Only explicit successful domain completion marks a claim completed. Dropping
an uncompleted claim releases it for a possible redelivery; application code
must handle an earlier unknown side effect idempotently. Neither claim handling
nor the event bus participates in a business database transaction.

This policy reduces repeated receiver work within one instance/window. It
provides no cross-replica or restart protection, durable at-least-once promise,
transactional delivery guarantee or exactly-once execution claim.

### Discovery, observation and compatibility

Event subscriptions and webhook contracts contribute safe static metadata to
the existing Api discovery/check path. The CLI keeps its current runner,
isolated factory/write opt-in, report v1 and exit semantics. A registered
contract, healthy resource or HTTP 202 alone is not evidence that an event was
consumed. The example's fixture asserts a consumer-observed result; a separate
owned loopback example exercises actual signed HTTP delivery.

Metrics reuse the existing finite registry and operation kinds with static
module labels. Tracing carries validated correlation and categorical outcomes;
event/delivery IDs, payloads and principal/tenant values do not become metric
series. Feature additions are opt-in; default feature behavior is preserved.
No package publication, license/MSRV change or production acceptance is implied.

## Alternatives considered

- A custom broker or durable event engine duplicates mature projects and would
  introduce persistence/cluster guarantees outside this increment.
- An independent event/webhook task manager would conflict with existing
  TaskSupervisor shutdown and the Background Jobs workstream.
- Unbounded channels, silent dropping and success on partial fan-out obscure
  overload or delivery evidence.
- Handwritten signing or signature comparison adds avoidable cryptographic
  responsibility; use the maintained upstream implementation.
- Marking deduplication complete before domain work can permanently suppress a
  failed operation. Treating in-memory claims as a transaction is equally wrong.

## Verification and product acceptance

Use existing GitHub CI for default/all-feature/independent-feature, format/lock,
MSRV, Clippy, dependency/license, compatibility and real example acceptance.
Isolated tests cover typed/version boundaries, capacity, tenant/expiry,
queued deadlines, cancellation/drain, raw-body verification, replay, dedup
concurrency and real loopback delivery failures. Source tests or generated
correction artifacts are not successful execution evidence.

The scope advances the capability and technical-quality lanes in
[PRODUCT-TARGETS](../PRODUCT-TARGETS.md). Consumer source reduction,
developer/agent productivity and active/disabled event/webhook runtime overhead
remain unmeasured. Existing targets and historical measurement semantics are
unchanged. Production TLS/proxy/clock/key operations, multi-process durability,
native messaging adapters and long-load/soak acceptance remain open.

## Primary implementation references

- [Tokio bounded channels and clean shutdown](https://docs.rs/tokio/latest/tokio/sync/mpsc/index.html)
- [Tokio owned queue permits](https://docs.rs/tokio/latest/tokio/sync/mpsc/struct.OwnedPermit.html)
- [Standard Webhooks specification](https://github.com/standard-webhooks/standard-webhooks/blob/main/spec/standard-webhooks.md)
- [Official Standard Webhooks Rust implementation](https://github.com/standard-webhooks/standard-webhooks/tree/main/libraries/rust)
- Existing [lifecycle](../CORE-LIFECYCLE.md), [resilience](../CONFIGURATION-RESILIENCE.md),
  [identity](../AUTHENTICATION.md) and [managed outbound](../OBSERVABILITY-OUTBOUND.md) contracts.
