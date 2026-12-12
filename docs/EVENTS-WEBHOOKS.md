# Typed events and webhooks

For business-transaction coupling and durable retries/recovery, enable the
separate [transactional outbox](OUTBOX.md) (ADR 0026). It preserves the evidence
distinctions below: local queue admission alone never settles an outbox row as
delivered, and webhook 2xx remains the receiver's HTTP acknowledgement. Existing
local queue/replay state stays volatile; receiver-side durable idempotency is
still required across restarts when duplicate effects are unacceptable.

Enable facade `events` for the local bus and transport-neutral contracts.
Enable `webhooks` for signing, receiver verification and delivery through the
existing managed HTTP client; it includes `events` and `http-client`. Both
features are optional and install no broker or background service by themselves.
[ADR 0025](adr/0025-events-webhooks.md) records the architecture and delivery
boundary. The current implementation is an unpublished 0.3 pre-alpha slice.

## Choose the evidence you need

| Observation | Meaning | What it does not prove |
|---|---|---|
| Local `PublishReceipt` | The event was admitted to every matching registered local handler queue | Callback success, persistence, remote delivery or a business commit |
| Local handler completion | That callback returned successfully within its accepted work budget | Durable delivery or an effect being atomic with another transaction |
| Webhook `Delivered` | A complete HTTP 2xx response was observed from the named receiver | Receiver database commit, downstream consumption or exactly-once effects |
| Webhook `Rejected` | A complete non-2xx response was observed | Absence or rollback of a receiver side effect |
| Webhook `NotSent` | Local preflight, signing or admission failed before dispatch | An earlier separately submitted delivery was absent |
| Webhook `Unknown` | Dispatch may have occurred, but transport/deadline/cancellation did not establish an acknowledged result | Safe automatic replay or remote rollback |
| Completed receiver claim | This instance recorded the application's successful handling assertion for its retention window | Cross-replica/restart protection or a transaction with domain state |

No API in this slice promises exactly-once execution. Local queues and receiver
deduplication state are volatile. Finite retries can still exhaust; the webhook
sender provides no durable at-least-once promise. Use application idempotency for
effects that can repeat. Transactional Outbox and persistent messaging adapters
remain separate future work.

## Define and version an event

```rust
use apikit::core::events::{Event, EventEnvelope, EventError};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct OrderPlaced {
    order_id: String,
}

impl Event for OrderPlaced {
    const NAME: &'static str = "orders.placed";
    const VERSION: u32 = 1;
}

fn order_placed(order_id: String) -> Result<EventEnvelope<OrderPlaced>, EventError> {
    EventEnvelope::new("orders-api", OrderPlaced { order_id })
}
```

An envelope contains its format version, generated stable ID, event name and
payload version, source, event time, optional actor/tenant attribution, validated
trace context and `data`. Envelope format version and `Event::VERSION` are
separate contracts. `EventEnvelope::<E>::from_json(bytes, max_bytes)` checks the
byte bound, envelope metadata, exact event name/version and typed payload.
Unsupported versions fail; no implicit conversion or schema migration occurs.
Keep an existing version's meaning compatible, and declare another payload
type/version when consumers need a different contract.

`with_principal(&principal)` accepts an already verified PrincipalContext and
retains it locally. Actor attribution preserves the issuer/subject namespace
through the existing opaque identity key. `with_trace_context(&trace)` attaches
validated correlation. The serialized principal is never sent: decoding an
envelope does **not** reconstruct authentication, roles or permissions. Incoming
tenant/actor metadata cannot establish access. Domain object lookup and
authorization stay with application code.

## Register and run local subscriptions

Build a `LocalEventBusBuilder` with an `EventBusPolicy`, then call
`subscribe::<E, _, _>(name, handler_policy, callback)` for each typed handler and
`build()`. The callback receives `EventEnvelope<E>` plus `EventContext`, which
provides the owned operation budget, application resources and local verified
principal where present. Handler policy makes identity/tenant requirements and
queue/concurrency/time limits explicit. Register finite deployment-time names,
not event IDs, user IDs or tenant values.

`EventHandlerPolicy::system()` is the default and accepts only events with no
principal, actor or tenant attribution. For verified publishers, use
`.authenticated(AuthorizationPolicy)` and, where required, `.tenant(TenantId)`.
Tenant filtering uses the attached verified principal, never wire attribution.
Object/resource policies need an authoritative lookup inside application code;
resource-dependent authorization is rejected as a subscription-level policy.

| Policy | Default | Accepted bound |
|---|---:|---|
| `EventBusPolicy.queue_capacity` per registered handler | 64 | 1–65,536 waiting deliveries |
| `max_event_bytes` | 256 KiB | 1 byte–16 MiB serialized envelope |
| `max_handlers` | 64 | 1–1,024 registrations |
| `max_consumers` | 64 | 1–1,024 total consumers across registrations |
| `EventHandlerPolicy.concurrency` | 1 | 1–1,024, within the bus and application task budgets |
| `EventHandlerPolicy.timeout` | 30 seconds | Positive and at most 1 hour, including queue wait |

Attach the resulting bus with `Api::events(bus.clone())`. Construction and static
discovery perform no I/O. App build binds consumers to its existing AppTasks/
TaskSupervisor after resources start; the same owner stops them before resource
cleanup. A bus is not a Background Jobs scheduler and creates no independent
task manager. Share its clone with application handlers that publish.

`bus.publish(&operation, envelope).await` reserves all matching handler queues
before enqueuing. A saturated recipient rejects the entire local fan-out; it
does not silently drop that recipient or enqueue a partial broadcast. Successful
admission returns the number of accepted handlers and the
`VolatileAtMostOneAttempt` delivery model. There is no implicit local handler
retry or event-ID deduplication. Manually publishing the same envelope again is
another publication.

The caller's OperationContext governs admission only. After acceptance, the
supervisor owns the work under an absolute deadline from acceptance time plus
the handler timeout, including time spent queued. Cancelling the original HTTP
request after acceptance does not revoke the event. Trace context propagates;
principal validity is rechecked before delivery, and credential expiry shortens
execution. Completion/abort signals retained per-delivery cancellation contexts.
Do not retain such a context as a reusable background-work grant.

Queues admit in order, but concurrent handlers may complete in a different
order. Choose concurrency one if a handler needs sequential processing. The
conservative retained-wire bound is `(registered handlers * queue_capacity +
total consumers) * max_event_bytes`; payload bytes shared during fan-out can
reduce actual retention. Registration/build validates this product with checked
arithmetic against `MAX_EVENT_BUFFER_BYTES` (256 MiB) before resource I/O.
Inventory reports `configured_buffer_bound_bytes` and `max_configured_buffer_bytes`.
Select tighter limits where needed. The individual maxima above cannot all be
used simultaneously. There is no separate publisher semaphore. Caller inputs, application serializers,
decoded payload allocations and blocking/non-yielding work are outside this
wire-byte bound; no hard process-memory quota is claimed.

`close()` stops new publications and allows accepted work to drain. Application
shutdown signals the existing consumer tasks to close/drain within their normal
task grace; forced cutoff records cancelled/unfinished work. Inspect bus and
application task outcomes. A callback returning an error, expiring in the queue
or being abandoned is never reported as successful delivery. Process exit can
lose all outstanding local work.

## External messaging integration

The core `EventPublisher`, `EventHandler` and `EventSubscriber` contracts share
`EventMessage`, `EventDescriptor` and `PublishReceipt`. They let an explicitly
installed native adapter reuse the same typed/versioned boundary. The adapter
must document what its acknowledgement means, its durability/ordering/replay
behavior, admission/deadlines and resource/task shutdown. Selecting
`EventDeliveryGuarantee::AtLeastOnce` is an adapter contract declaration, not an
implementation supplied by APIKit.

No native Kafka/NATS/RabbitMQ/Redis Streams adapter is included. A future adapter
must use an established client and the existing lifecycle owner; it must not
turn untrusted wire identity into PrincipalContext or add a second scheduler.

## Sign and deliver a webhook

Create `WebhookSigner::new(provider, keys, policy)` with an explicit
`Arc<dyn SecretProvider>`, one to four SecretRef values and WebhookPolicy.
Signing resolves current key values within the caller's OperationContext.
Keys use `whsec_` followed by Base64-encoded 24–64 byte signing material.
The rotation list signs with each configured key; neither key references nor
plaintext values appear in discovery or Debug output.

`WebhookDelivery::from_event(&envelope, max_bytes)` preserves the envelope ID and
exact bounded serialized body. Keep that delivery object for an explicitly
intended redelivery; constructing a new envelope gives it a new identity.
`WebhookSender::new(name, outbound_client, signer, destination, path)` binds it
to an existing named managed destination. `send(&delivery, &operation).await`
returns a DeliveryReport with status, observed HTTP status when available and a
categorical error code. It does not persist a delivery ledger.
Sender clones share a fail-fast in-flight permit for the whole logical send,
including signing, retry backoff and response consumption. This limit is separate
from the managed client's destination and socket limits. When the managed
client returns only a retry/transport error without an OutboundResponse, the
sender conservatively reports `Unknown`; it does not invent the final HTTP
status, even if an earlier gateway response was observed by the retry engine.

Public destinations use the existing HTTPS/egress policy. Owned loopback or
private services require the existing explicit pinned `Destination::private_service`
constructor. POST redirects are not followed. Request/body/response/socket bounds
and cancellation remain enforced by ManagedHttpClient. Do not replace it with an
unrestricted per-event URL or raw client to deliver webhooks.

Retries require both `WebhookSender::repeatable_delivery()` and a configured
`Destination::resilience(dependency, retry_on)` backed by the existing
ResilienceManager. The default is one delivery attempt. The current managed
retry classifications are transport failures, or transport plus HTTP 502–504;
this module adds no retry scheduler or blanket 4xx/5xx replay. The receiver must
make an uncertain repeated delivery safe. Automatic attempts keep the same
ID/body/signature/timestamp. The sender tightens the operation deadline to its
configured signature freshness window; configure compatible receiver tolerance
and clocks. Existing outbound-attempt metrics report attempts;
DeliveryReport does not invent a per-delivery attempt count from shared counters.

## Verify before handling, then complete

Create `WebhookScope::new(endpoint, key_scope)` from trusted configuration.
Add a trusted TenantId with `.tenant(...)`, or derive it from a currently
verified tenant principal with `.for_principal(&principal)`. Do not take that
scope from a request header or the signed body's attribution. Keep `key_scope`
unchanged while rotating keys so an old key cannot bypass a completed claim.
Use distinct signing secrets for unrelated endpoints and trust domains: the
symmetric Standard Webhooks signature does not bind the destination URL.
Different local scope names alone do not prevent cross-endpoint acceptance
when the same signing key authorizes both receivers.

Construct `WebhookVerifier::new(scope, provider, keys, policy, dedup)` with a
shared `InMemoryWebhookDedup`. Pass the original body bytes and headers to
`verify(&headers, &body, &operation).await`. The official Standard Webhooks
implementation verifies ID, timestamp and raw bytes before any event parsing or
deduplication claim. Do not parse then reserialize the body for verification.
The three signing headers must each have a single valid value; a signature value
may contain the library's bounded rotation signatures.

After verification, call `verified.event::<OrderPlaced>()` to enforce the event
name/version, header/envelope ID equality and trusted tenant equality. Wire
actor attribution remains untrusted as an authorization source. Perform the
domain operation using its own idempotency/transaction policy, then call
`verified.complete()` only after success.

| Receiver outcome | Required interpretation |
|---|---|
| `Duplicate` | This shared instance has a completed claim for the same scoped ID/body within retention; the application chooses its acknowledged duplicate response |
| `InFlight` | Another retained verification claim owns this scoped ID; do not concurrently apply its effect |
| `Conflict` | The same scoped ID was reused with different raw body bytes; reject it |
| `Capacity` | The bounded claim/admission store cannot admit more work; do not silently evict a live claim |
| Dropped uncompleted claim | The claim is released and another attempt may run; an earlier domain effect may already have committed |

Completed claim retention is 600–86,400 seconds, selected explicitly. Pending
claims never expire or evict; their owner releases them on drop. Share the same
dedup object across verifier clones that must coordinate. Independent instances,
replicas and restarts do not share state. Completion is not atomic with domain
storage; no exactly-once guarantee is made.

WebhookPolicy defaults to a 2 MiB body bound, 32 concurrent calls per signer,
verifier or sender and 300 seconds timestamp tolerance. Body limits can be 1 byte–16 MiB,
capacity 1–65,536, and tolerance 1–300 whole seconds. The upstream five-minute
verification window cannot be disabled or widened. `sign_at`/`verify_at` accept
an explicitly trusted application/test clock, never the incoming timestamp as
the current time. Deployment clock/key/TLS operations still require validation.

## Executable examples and CLI tests

The [local event example](../examples/quickstart/examples/events_webhooks.rs)
uses the existing CLI factory/fixture runner. Its successful HTTP fixture checks
a result observed by a registered event consumer, not merely a 202 enqueue
response. The [webhook delivery example](../examples/quickstart/examples/webhook_delivery.rs)
performs real signed HTTP exchanges with an owned ephemeral loopback receiver,
including verification, retry and deduplication.

```sh
cargo build --locked -p quickstart --features events-webhooks --examples
target/debug/examples/events_webhooks discover --json
target/debug/examples/events_webhooks check --json
target/debug/examples/events_webhooks test --all --allow-write --json
target/debug/examples/events_webhooks test --all --local --allow-write --json
target/debug/examples/webhook_delivery
```

Build once, then use the emitted binaries for focused work. Existing GitHub CI
owns workspace, feature, MSRV, dependency/license, formatting and example
verification; repeated local full-workspace Cargo loops are unnecessary.
Discovery describes actual event registrations and declared webhook contracts;
it starts no consumer, resolves no secret and sends no request. `doctor` probes
resources, not webhook delivery. Fixture write opt-in and genuine per-case
isolation still apply. The report v1 and exit/cleanup failure rules are unchanged.

## Observation and remaining acceptance

Bus counters distinguish accepted/processed/failed/cancelled work; existing
Metrics handles use finite configured names. Webhook sender/verification and
managed HTTP attempt metrics reuse current operation kinds. Traces carry safe
operation correlation; credentials, signatures, event bodies and tenant/actor
values are not labels. Successful queue admission is not a delivery metric.

Actual candidate CI results belong in [VERIFICATION](../VERIFICATION.md) and the
PR. Native broker durability, Transactional Outbox, persistent delivery state,
multi-process coordination, production TLS/interoperability/key operations and
long soak remain open. Consumer effort and runtime improvements remain
unmeasured under [PRODUCT-TARGETS](PRODUCT-TARGETS.md); earlier HTTP benchmarks
and source counts do not establish event/webhook performance.
