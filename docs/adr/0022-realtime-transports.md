# ADR 0022: Optional typed WebSocket and Server-Sent Events

- Status: Accepted implementation decision; execution evidence is recorded separately in VERIFICATION.
- Date: 2026-12-10
- Baseline: main after PR #20, c59de8cda0474919a5ea8191118689716cd62321.
- Scope: the first bounded WebSocket/SSE slice of roadmap P2. Other P0/P1/P2 gates remain open.

## Context

HTTP requests currently retain one deadline, cancellation and admission lease
through body completion. That contract is appropriate for ordinary responses,
but would terminate every long-lived stream at the short request deadline.
Authentication, authorization, tenant identity, resource ownership and shutdown
must remain shared with the existing runtime. A separate connection platform,
protocol implementation or event bus would duplicate existing responsibilities.

## Decision

Use two independent, default-disabled facade features: `websocket`
enables Axum's native WebSocket implementation; `sse` uses native Axum
SSE formatting. Tokio channels/timers and the existing application
TaskSupervisor own cooperative work. No new crate, listener, event bus,
subscription registry or delivery engine is introduced.

Dedicated `Api::websocket` and `Api::sse` builders attach transport
metadata to the existing private route registration. Their authorized variants
reuse `AuthorizationPolicy`. Existing public Endpoint, Config and
HTTP fixture struct shapes remain compatible. Rust incoming/outgoing message
types define the Serde JSON contract. Connection discovery and the OpenAPI
vendor extension identify these types; type names are not exported JSON schemas
or a promise of generated WebSocket/SSE SDK support.

### Handshake and lifetime ownership

1. The existing request coordinator performs admission, global quota,
   authentication, route authorization, scoped quota and request validation
   inside the original HTTP operation.
2. Only then can a private admission object capture the immutable verified
   principal, trace metadata, separate connection token and route capacity.
   Caller-supplied principal/admission extensions cannot bypass this path.
3. A successful transport response carries a private commit marker. The final
   coordinator checks status and credential expiry, commits the owned worker,
   completes the HTTP observation and releases HTTP permits. Failed responses
   retain ordinary error/schema/body behavior.
4. Connection lifetime, idle timeout, heartbeat, send timeout and maximum message
   bytes are independent of the HTTP deadline. Ordinary response streams keep
   their existing request deadline. `HEAD` returns 405 on connection routes
   and never creates a worker; normal HTTP HEAD semantics are unchanged.
5. For WebSocket, the existing supervisor reserves the worker before 101.
   Axum's upgrade callback only transfers its native socket through a oneshot.
   The supervised worker bounds the pending upgrade and then runs the session.
6. SSE has a supervised producer and a bounded response stream. Body drop
   cancels the connection. A rejected/uncommitted handoff cannot start domain work.
7. Application drain closes admission and signals existing connections. Workers
   attempt bounded native closure; supervisor cancellation/join and the existing
   forced socket/drain limits remain the final cleanup owners. Resources stop
   after supervised work.

The first WebSocket slice is HTTP/1 GET upgrade. HTTP/2 extended CONNECT is not
represented by the current HttpMethod registry and is not claimed.

### Identity and tenant boundary

Protected connection routes require an Authenticator producing PrincipalContext.
A legacy Authorizer remains an additional restriction but cannot synthesize a
verified long-lived identity. Principal lifetime is checked again after the
handshake and enforced by a session timer even when no application message
arrives. ConnectionContext keeps trusted tenant/identity; client path/query or
message fields do not establish tenant identity.

Per-message/subscription object checks reuse the existing
AuthorizationPolicy and application-loaded authoritative ResourceContext.
The application owns domain lookup and the decision to invoke this check for
each operation. A connection is not an unlimited grant to all tenant data.
Online revocation, role changes and subscription refresh are not inferred from
an immutable handshake snapshot. The application ends the connections of a
caller itself (`AppState::connections().end_where`). A connection is ended, not
changed: its principal, tenant, budget and running calls all rest on the first
verification. Asking the authenticator again at intervals was not chosen; it
costs every idle connection a lookup and still leaves a gap of one interval.

Verification and revocation race. A lock around both would let one slow verifier
hold up every revocation. Instead each verification takes a number before it
starts, a revocation is kept while an older one runs, and a new connection is
entered and judged by the revocations it may have missed under one lock.

Browser Origin is checked independently from identity. Supplied origins need an
exact configured allowlist entry; absent Origin permits native clients. This
does not identify a client or replace an application cookie/CSRF design. CORS
response headers remain the existing independent opt-in policy.

### Capacity and slow clients

Connection slots, message count, serialized message bytes and total configured
queue budget are finite. Producers reserve bounded queue space before bounded
JSON serialization. Full queues have a finite send deadline and an explicit
error/termination result. Native WebSocket frame, message and write buffers are
also bounded. Invalid JSON/binary input, missed heartbeat, idle, credential
expiry and slow consumers close with categorical reasons.

Memory is counted as it is used (2026-12-26). Before, every connection reserved
its complete configured window at the handshake, 4.1 MiB with the defaults, so a
default server refused the 32nd connection while it held almost nothing, and a
second limit of 64 background tasks was hidden behind the first. Now a connection
reserves a base for the native buffers and every message is charged while it is
held, against the connection, its tenant and the application, always in this
order. The application's total stays exact.

- Tungstenite reserves room for a frame once it has read the header. Axum's
  WebSocket leaves no place before that, so the upgrade is done with
  `tokio-tungstenite` directly and the header of a large frame is held back until
  its bytes are charged. The protocol stays with the library.
- The library keeps the block of the largest message it has read. The connection
  exchanges it for a new one between two messages, and only then gives the bytes
  back.
- Whoever holds a complete message never waits for another one, so waiting ends.
  A message in fragments may hold a part and wait for more; the send timeout ends
  that. The whole length is not known before the last fragment, and reserving the
  largest possible one would bring the old problem back.
- A minimum pace (`min_bytes_per_second`, 16 KiB unless set) bounds how long an unfinished message can
  hold memory.
- The refusal names its limit in the log and in a metric, not to the client.

Rejected: raising the defaults, which only moves the contradiction; and counting
connections alone, which gives up the exact total.

`send` acknowledges admission to the local queue, not remote delivery.
Successful producer completion drains already admitted messages within the
remaining connection/send budgets. There is no silent overflow dropping,
durable replay, exactly-once guarantee or cross-process delivery.
SSE heartbeat comments keep the transport active without refreshing
application-idle activity. SSE does not provide client pong acknowledgement.

These are cooperative logical limits. Application-defined Deserialize/Serialize
implementations, payload object allocation, blocking work, OS buffers and process
RSS cannot be bounded by an async queue alone.

### HTTP cache, idempotency and validation

Real-time builders do not install HTTP cache or idempotency; incompatible
response-reuse registration is rejected. Existing configured handshake rate
limits remain usable. Message rate limits and repeatability are application
policies, not inherited HTTP GET semantics.

Successful streams are not collected into HTTP response validation buffers.
Handshake request/error validation remains intact. Typed JSON decoding and
serialization enforce the wire type and size boundary; business validation
still belongs to application code. This is not a second schema compiler.

### Observation

Build-time finite operation names bind the existing Metrics registry to
connections and message directions. Handshake latency and connection duration
have separate observations. Tracing uses route/request/trace correlation and
categorical outcomes; credentials, payloads and tenant/principal values are
not metric labels or transport error details. Normal peer/idle/expiry closure
does not become a failed application background task. Panics and failed
supervisor cleanup remain visible.

### Existing CLI runner

The optional CLI transport features use the same fixture planning, credential
provider, per-case factory, setup/teardown, report version and exit rules.
Connection exchanges require `--local` and an owned loopback listener.
They are never represented as successful in-process upgrades and are not added
to the named read-only live-target contract.

WebSocket exchanges require explicit write permission and an isolated factory
even though their HTTP handshake is GET. Expected JSON messages are compared
without placing payloads in reports. Transport failures and assertion mismatches
retain distinct existing exit behavior. Existing exhaustive public fixture
types remain unchanged; optional exchange bindings live in RunnerServices and
the extended fixture document parser.

## Alternatives considered

- Extending the HTTP deadline to hours would hold HTTP permits, blur metrics and
  weaken the ordinary response budget contract.
- Detached Axum callbacks would bypass application task capacity and resource
  shutdown ordering.
- An application event bus or connection manager would add domain/distribution
  semantics outside this first transport slice.
- A native protocol implementation or a new test runner would duplicate mature
  libraries and existing fixture ownership.

## Verification and limits

The existing Rust CI checks default, all-feature and independent WS/SSE feature
sets. Owned loopback tests cover actual native upgrades/messages; lifecycle
tests cover deadline handoff, authenticated tenant scope, expiry, capacity,
body-drop, idle and graceful shutdown. CLI example acceptance uses its existing
runner. Formatting/lock corrections are generated by the existing failed-source
gate, reviewed and committed; a correction artifact never constitutes a pass.

This decision does not close production TLS/proxy acceptance,
distributed quotas, pub/sub, replay/resume, generated realtime clients, long soak
or performance targets. Actual executed evidence and failures belong in
VERIFICATION and the PR, not inferred from source presence.

## Primary implementation references

- [Axum 0.8.9 WebSocketUpgrade](https://docs.rs/axum/0.8.9/axum/extract/ws/struct.WebSocketUpgrade.html)
- [Axum 0.8.9 SSE](https://docs.rs/axum/0.8.9/axum/response/sse/index.html)
- [Native Axum dependency selection](https://github.com/tokio-rs/axum/blob/axum-v0.8.9/axum/Cargo.toml)
- [Tokio bounded mpsc](https://docs.rs/tokio/latest/tokio/sync/mpsc/index.html)
- [ADR 0007](0007-http-request-lifecycle.md), [ADR 0011](0011-authentication-authorization.md),
  [ADR 0013](0013-observability-audit-outbound.md), [ADR 0016](0016-performance-lifecycle.md).

## Integration with ADRs 0020 and 0021

The additive websocket_with_policy and sse_with_policy APIs reuse RoutePolicy's limits, authorization and optional traffic declaration; existing connection policy and owner remain authoritative for connection work. Existing checks still reject unsupported realtime HTTP response reuse. The realtime quickstart composes the shared route policy and a required typed client-version header, including successful exchanges and missing/invalid header and unauthorized cases. Check/discover/doctor run in the existing CI verify job. No separate message registry, task supervisor or SDK generator is added. Runtime verification must refer to the actual combined commit.
