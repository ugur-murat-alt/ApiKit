# Typed/binary WebSocket and Server-Sent Events

The independently optional `websocket` and `sse` features attach bounded sessions
to the existing Api, authentication, route registry, resource lifecycle and task
owner. Both are disabled by default. Enable only the required transport:

```toml
[dependencies]
apikit = { path = "../ApiKit/crates/apikit", features = ["websocket", "sse"] }
```

The native protocols remain Axum WebSocket/SSE. No package publication, event bus,
subscription manager or custom protocol engine is introduced.
[ADR 0022](adr/0022-realtime-transports.md) records the design.

The sockets of this page do not compress and decline an offer to. An
[operation socket](OPERATIONS.md#compressed-messages) can
([ADR 0039](adr/0039-websocket-compression.md)).

To send the same events to many connections, with resumption and a rule for slow
clients, use [live streams](LIVE.md).

## Small public API

```rust
use apikit::{Access, Api, Endpoint, HttpMethod};
use apikit::realtime::ConnectionPolicy;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Command { sequence: u64 }
#[derive(Serialize)]
struct Update { sequence: u64 }

let api = Api::new("updates")
    .websocket::<Command, Update, _, _>(
        Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
        ConnectionPolicy::default(),
        |_, mut connection| async move {
            while let Some(command) = connection.recv().await? {
                connection.send(Update { sequence: command.sequence }).await?;
            }
            Ok(())
        },
    )
    .sse::<Update, _, _>(
        Endpoint::new(HttpMethod::Get, "/events", Access::Public, 200),
        ConnectionPolicy::default(),
        |_, connection| async move {
            connection.send(Update { sequence: 1 }).await?;
            Ok(())
        },
    );
```

This small sample deliberately serves public counters. Protected application data
uses an existing Authenticator plus authenticated/permission Access. The
`websocket_authorized` and `sse_authorized` variants take Endpoint,
AuthorizationPolicy, ConnectionPolicy, callback. A callback receives the same
AppState (including resources/tasks) and a typed connection, returning
`Result<(), ConnectionError>`.

WS `recv()` on `.websocket` decodes JSON text as its incoming type. With both
`websocket` and `byte-streams`, `.websocket_binary` registers complete opaque
binary messages using `BinaryWebSocketConnection` (`Bytes` in both directions).
The explicit `WebSocketCodec::{Json, OpaqueBinary}` contract rejects the other
wire representation; the server never guesses a codec or converts binary into
JSON. `send(value)` and cloneable `sender()`
accept output into a bounded queue. SSE `send_event(SseEvent::new(value)
.event("update")?.id("42")?)` adds validated event metadata.
Event IDs and `context().last_event_id()` are not a replay store; the latter
is an untrusted cursor for application validation.

Successful send means queued, not remotely delivered. Successful callback
completion drains accepted output within remaining limits. Once headers are
sent, categorical errors terminate the connection; they cannot produce a new
HTTP problem response. No automatic retry or delivery guarantee is added.

## Opaque binary messages

```rust
use apikit::{Access, Api, Endpoint, HttpMethod};
use apikit::realtime::ConnectionPolicy;

let api = Api::new("binary-echo").websocket_binary(
    Endpoint::new(HttpMethod::Get, "/binary", Access::Public, 101),
    ConnectionPolicy::default(),
    |_, mut connection| async move {
        while let Some(bytes) = connection.recv().await? {
            connection.send(bytes).await?;
        }
        Ok(())
    },
);
```

This public echo contains no protected application data. Use
`websocket_binary_authorized` or `websocket_binary_with_policy` with a real
Authenticator and the same tenant/object checks as JSON connections for
protected data. The authorized reference and CLI/native acceptance are in
[E2-BYTE-STREAMS](E2-BYTE-STREAMS.md).

Native Tungstenite reassembles fragmented frames within `max_message_bytes`.
A frame is not an application record; one binary message is one opaque record.
Empty messages are valid. Ping/Pong/Close remain native control frames and
never reach the application's binary receiver. Text sent to the binary route,
or binary sent to the JSON route, terminates with `InvalidMessage`.

Incoming binary data is compacted into a right-sized owned allocation before
delivery. Its byte reservation survives `Bytes::clone` and `Bytes::slice`,
including an application retaining a short slice after the socket closes.
Outbound binary data is similarly compacted after capacity is reserved, so a
short slice cannot silently retain a much larger application backing buffer in
the framework queue. This deliberately incurs a copy; no zero-copy claim is
made. No arbitrary user codec, compression, payload encryption or WebSocket
extension is negotiated. Future transforms must declare their representation,
encoded/decoded and working-byte bounds under this owner before being supported.

## Independent budgets and ownership

| Boundary | Owner |
|---|---|
| Handshake | Existing HTTP deadline, admission, auth/authz and error normalization |
| Successful session | ConnectionPolicy capacity, lifetime, idle, heartbeat and send deadlines |
| Domain operations | `context().operation(timeout)?` supplies an existing OperationContext bounded by session lifetime/cancellation |
| Workers | Existing AppState.tasks() / TaskSupervisor |
| Shutdown | Application drain, native close/EOF, supervised join, existing forced cleanup, then resources |

A short HTTP timeout therefore does not terminate an admitted long-lived session.
Ordinary HTTP streams keep their current deadline through EOF/error/drop.
Connection routes use GET only; HEAD receives 405 with Allow: GET and starts no
producer. This first WS implementation is HTTP/1 upgrade; HTTP/2 extended
CONNECT is not represented by the current HttpMethod registry.

The worker is reserved before handoff. It cannot run application code until the
coordinator completes final status, deadline and credential checks. Axum's WS
upgrade callback only transfers its socket to that owned worker. SSE body drop
cancels the producer. Cooperative workers finish before managed resources stop.

## ConnectionPolicy

| Setting | Default | Purpose |
|---|---:|---|
| max_connections | 128 | Route connections, including pending handoff |
| max_lifetime | 1 hour | Absolute cap; `None` for none. Credential expiry may shorten it |
| idle_timeout | 60 seconds | Application inactivity |
| heartbeat_interval | 15 seconds | Native WS ping / SSE comment |
| heartbeat_timeout | 10 seconds | Outstanding WS ping acknowledgement |
| send_timeout | 5 seconds | Queue/native-write/slow-consumer wait; wait for shared memory |
| min_bytes_per_second | 16,384 | The slowest average pace of a WebSocket peer that is kept, at least 1,024 |
| queue_capacity | 32 | Messages per bounded queue |
| max_message_bytes | 65,536 | Encoded/native message limit |
| max_buffered_bytes | 4 MiB | Both directions' queued bytes and retained binary payloads, without the message being received |
| allowed_origins | Empty | Exact allowlist for supplied Origin headers, `https://app.example` or `app://localhost` |
| origin_rule | None | The application's decision about an origin that is not listed |
| close_rule | None | The application's own WebSocket close codes |

A browser names the page that connects; without a matching entry or rule it is
refused with 403. When the origins are not known in advance, for example a domain
per tenant, `OriginRule::new(|origin, headers| ..)` decides. Compare whole
origins, never a beginning or an end.

`CloseRule::new(|error| ..)` gets the `ConnectionError` that ended the connection
and may answer `CloseReason::new(code, text)` with a standard code a server may send
(1000 to 1003, 1007 to 1009, 1011 to 1013) or one from 3000 to 4999. `None` keeps the usual one: 1001 when the server shuts down, 1008 for a
caller or a limit in time, 1013 for a peer that is too slow or a full server,
1007, 1009 and 1011 for bad messages, large ones and failures. Useful errors to
rename are `Unauthorized`, `Refused { code, retry_after }`, `SignInTimeout`,
`Expired`, `Backpressure` and `Revoked { code, .. }`.

A slow line is not a dead one. The answer to a ping is behind everything the
client is sending and behind everything it is still to receive, so:

- Every message that arrives proves the client alive and gives the answer another
  `heartbeat_timeout`.
- An answer behind unconfirmed messages also has the time those need at
  `min_bytes_per_second`, for at most 512 KiB (32 seconds at 16 KiB per second), or
  what `OperationSocket::max_in_flight` allows.
- While the server itself does not read, no time is counted.

A client that is gone sends nothing. It is closed after `heartbeat_timeout` and
that extra time, or after `send_timeout` once nothing more can be written to it,
whichever is first. One write holds up to 33 KiB on an operation socket and 17 KiB
on others. At a pace at which that takes longer than `send_timeout`, it is that time
instead: 33 seconds at 1 KiB per second.

For clients on very slow lines lower `min_bytes_per_second`; for those that answer
late, such as a page in the background, raise `heartbeat_timeout`. Both are paid for
with the time a lost client is kept: `heartbeat_timeout` and what is on its way
divided by the pace. With a window of 64 KiB, 30 seconds and 4 KiB per second that is
46 seconds. It is one pace for both directions, so raising it to find lost clients
sooner also ends slow uploads.

Zero/excessive bounds and malformed allowlists fail before resource startup.
The queue capacity and the largest message are independent: 64 calls and
messages of 16 MiB can be allowed together, because only bytes in use count. A
producer reserves a slot, and its bytes are charged before the buffer grows; when
memory is short the message is measured, waited for and then encoded. Native WS
frame, message and write buffers are bounded too. Full queues do not silently
drop output; slow consumers encounter an explicit bounded error/closure.

`Api::realtime_capacity(RealtimeCapacity { .. })` configures one shared pool
for **all registered WS and SSE routes in that application**. It is distinct
from the HTTP-byte pool and native server connection/task limits:

| Shared setting | Default | Scope |
|---|---:|---|
| max_connections | 1,024 | Admitted connections across routes |
| max_connections_per_tenant | 128 | One verified issuer/tenant scope |
| max_buffered_bytes | 512 MiB | Message bytes held by all connections now |
| max_buffered_bytes_per_tenant | 128 MiB | The same for one verified issuer/tenant scope |
| max_active_tenants | 1,024 | Bounded live scope registry |

A connection reserves only a base when it is admitted: 144 KiB for the native
buffers, and on an operation socket 2 KiB more for every call it may run, which
pays for a request and a reply of up to 1 KiB. One that may
[compress](OPERATIONS.md#compressed-messages) reserves 96 KiB more. Every byte above that is charged
while it is received, queued, processed or sent, and the sum never exceeds the
two limits:

- The header of a large WebSocket frame is held back until its bytes are
  charged, so the library cannot make room for it first. TCP slows the sender
  meanwhile. A message in fragments is charged for the buffer that joins it.
- A message that finds the shared memory in use waits up to `send_timeout`. Then
  the connection ends with status 1013 (try again later).
- A large message has to arrive, and has to be taken, at `min_bytes_per_second` on
  average after a grace of `send_timeout`. Otherwise a client could hold memory
  for a message it never finishes.
- Small messages need nothing from the shared memory and go on while it is full.

Limits that contradict each other fail `check`/`build`: when the connections
that are allowed would not fit with their base alone, or when the largest message
of one connection would not. With the defaults every one of the 128 connections
of a route is accepted. Routes share the global budget.

A refused handshake is an HTTP 503 that does not say which limit was reached.
The operator sees it: the metric `rt.limit NAME` counts it, and at most once a
second for each limit a warning `realtime_limit_reached` names the setting to
raise. `NAME` is `route_connections`, `connections`, `tenant_connections`,
`tenants`, `tenant_memory` or `memory`. The last two also count messages that had
to wait. The tenant itself appears in neither.

Connections run under the application's task supervisor but do not use
`LifecycleConfig::max_background_tasks`: admission bounds their number already.

The scope comes only from verified `IssuerId` and `TenantId`; no request header
can substitute it. Connections without a verified tenant share one unscoped
bucket. The registry removes entries when their final connection drops. Retained
binary payloads intentionally retain their window (including its aggregate
connection charge) until the final clone/slice drops. Escaped sender/context
handles alone do not keep a closed connection's capacity reserved and cannot
send after cancellation. These limits are process-local; there is no distributed
quota, separate connection runtime or background registry cleanup task.

Queue and native WebSocket write timeouts retain `Backpressure` in escaped
connection contexts after worker cleanup. A tighter absolute connection
deadline instead retains `Expired`; explicit cancellation remains `Cancelled`.
The reason is not replaced just because cleanup also cancels the context.
ADR 0034 verifies this with a real slow reader over a native TLS proxy hop,
plus deterministic timeout/cancellation regressions.

SSE heartbeat comments do not renew application idle. SSE has no client pong
channel. The global LifecycleConfig connection limit remains applicable.

These are cooperative logical limits. Custom serialization/deserialization,
application JSON values after `recv`, blocking work, allocator overhead, OS
buffers and process RSS are not bounded by an async queue. Encoded/decoded byte
lengths coincide for the supported opaque binary codec; this does not imply a
decoded-memory bound for arbitrary Serde implementations.

## Verified identity and message authorization

Protected connections require an Authenticator producing PrincipalContext.
The same verifier, typed route policy and optional additional Authorizer run
before admission. Legacy Authorizer alone cannot supply a verified session
identity. Client headers, path or message data cannot replace the trusted tenant.

The context exposes the immutable principal/tenant and request/trace correlation.
Credential expiry closes even a silent session. An immutable snapshot does not
discover a closed account or a changed role by itself; the application ends the
connections it made wrong:

```rust,ignore
accounts.close(&account).await?; // first where the authenticator looks
state.connections().end_where("account_closed", "Your account was closed.", move |connection| {
    connection.principal().is_some_and(|caller| *caller.identity() == account)
});
```

- With this order no connection slips through. One whose caller is just being
  verified is refused with 403 and the code, at the handshake or in reply to the
  [first message](OPERATIONS.md#sign-in-with-the-first-message). An authenticator
  that caches must forget its answer first.
- Once `end_where` has returned nothing more is sent and no call is started.
  Running calls are cancelled; work given to `Call::finish` goes on. An operation
  that ends the connection it was called on uses
  [`Call::end_connection`](OPERATIONS.md#end-the-callers-own-connection), which
  lets the reply through first.
- A WebSocket closes with status 1008 and the code as its reason, the events of a
  live operation end with code and detail, a handler sees
  `ConnectionError::Revoked`. A plain SSE stream just ends: send an event of your
  own first if the client must know why. A browser's `EventSource` then connects
  again and is refused by the authenticator. Over SSE a client that does not read
  its response gets nothing new, but keeps its place until it reads or is gone.
- `connections().list()` gives those that are open, with caller,
  [address](AUTHENTICATION.md#where-a-caller-comes-from), `origin()`, `age()` and a
  `request_id` by which `end_where` can pick one later.
- It reaches the connections of this process. Several servers need a message to
  each other, for example through the event bus. Requests over HTTP are verified
  one by one; long downloads and gRPC streams are not covered.
- To take away one stream instead of the connection use
  [`Feed::end_where`](LIVE.md#access).

For each object/subscription, load authoritative metadata through the same
AppState resources and call the existing authorization contract:

```rust,ignore
connection.context().authorize(
    &AuthorizationPolicy::authenticated().same_tenant(),
    &authoritative_resource,
)?;
let operation = connection.context().operation(Duration::from_secs(2))?;
// Pass operation to managed SQL/cache/resilience; do not reuse a stale
// handshake RequestContext for subsequent messages.
```

The application owns resource lookup and invoking these checks before effects or
data exposure. A socket is not an unrestricted grant to all tenant objects.

Origin is independent of identity: a supplied value must exactly match the
allowlist; no Origin supports native clients. CORS remains separate. The
included API-key example targets native clients and the CLI. Browser
WebSocket/EventSource cannot set arbitrary headers, so a browser deployment
needs a cookie session with its own CSRF policy or, on an operation socket,
[a first message that signs in](OPERATIONS.md#sign-in-with-the-first-message).

`ConnectionContext::origin()` tells later which site or desktop application a
WebSocket or SSE connection came from, at most 512 bytes of it. Only browsers are
bound to send the true one, so show it and grant nothing for it. `age()` is how long
the connection has been open since its handshake, on a clock that nobody sets; it
stops when the connection is over. For a time of day subtract it from the current one.

## HTTP reuse, validation and observation

Real-time builders do not attach HTTP cache/idempotency and reject incompatible
reuse policies. Existing configured handshake rate limits still apply.
Message quotas, domain idempotency and repeatability remain explicit.

Runtime schema validation retains handshake input/error checks and never
collects a successful stream into its HTTP body buffer. Rust Serde types define
JSON message shape; domain validation remains application code.

`Api::connection_contracts()`, CLI routes output and OpenAPI's
`x-apikit-realtime` describe the same route registrations. Rust type names are
diagnostic identities, not exported JSON schemas. Existing OpenAPI generators
are not claimed to generate realtime client SDKs. Codec/framing, per-message,
per-connection and aggregate limits are exported from the actual registration.
`online_revocation: false` means that the server does not discover a revocation
by itself: the application ends the connections.

The existing finite Metrics catalog records connection activity/outcome/duration
and sent/received messages separately from handshake observations. Names derive
only from registered routes. Payloads, secrets, tenant and principal identifiers
are excluded from labels and categorical transport errors. Tracing keeps
request/W3C correlation; exporters remain opt-in.

## Executable example and CLI tests

[realtime.rs](../examples/quickstart/examples/realtime.rs) combines provider-backed
API-key verification, fixed trusted tenant authorization, typed WS echo and SSE
notifications. Each test gets a fresh app with no persistent/shared data store.

Set APIKIT_REALTIME_KEY outside code and command arguments to an externally
generated high-entropy 32..=4096-byte printable key. Then:

```sh
cargo run --locked -p quickstart --example realtime --features realtime -- check --json
cargo run --locked -p quickstart --example realtime --features realtime -- routes --json
cargo run --locked -p quickstart --example realtime --features realtime -- test --all --local --allow-write --json
cargo run --locked -p quickstart --example realtime --features realtime -- serve --addr 127.0.0.1:8080
```

[realtime.json](../examples/quickstart/fixtures/realtime.json) is an optional
replacement fixture document. An explicit top-level exchanges map replaces the
registered suite and its exchange bindings together; ordinary v1 fixture files
without that map preserve their existing additive behavior. It adds:

```json
{
  "exchanges": {
    "echo": {
      "transport": "websocket",
      "send": [{"kind": "echo", "sequence": 9}],
      "receive": [{"kind": "echo_ack", "sequence": 9}]
    },
    "notifications": {
      "transport": "sse",
      "receive": [{"sequence": 1, "message": "ready"}]
    }
  }
}
```

The keys must refer to declared cases. Programmatic fixtures use
`RunnerServices::with_realtime_exchange(id, exchange)?` with the existing
`run_with_factory_services` / `run_suite_with_services`.
Existing exhaustive TestFixture/TestSuite fields and report version stay intact.

Exchanges require --local and a per-case factory; live/in-process modes are
rejected before setup. Every WS exchange additionally requires --allow-write
and genuine application isolation, because GET upgrade can carry mutating
messages. Existing setup/main/teardown share their actual loopback authority.

The exchange uses bounded real messages (1..=16 expected, at most 16 sends,
64 KiB/message, 1 MiB/exchange). Equality failures are assertions; socket/deadline/
cleanup failures are runtime errors. Reports contain no message payloads.
Skipped cases remain incomplete. No second runner is introduced.

## Evidence and remaining scope

[VERIFICATION](../VERIFICATION.md) records executed candidate checks separately
from source presence. Default/all-feature/Linux/Windows/MSRV/dependency/API
gates remain, with independent WS/SSE feature checks and real CLI exchange.

Production TLS/proxy acceptance, compression outside operation sockets,
HTTP/2 WS, live realtime testing, automatic message schemas/SDKs, replay,
cross-process messaging and production-duration load/soak remain open.
Compile-time feature gating is not a measured runtime/binary-size improvement.

`crates/apikit/tests/realtime_binary.rs` uses native loopback clients for binary
integrity/empty/fragmented messages, control frames, codec mismatch, native
message limits, retained-byte/slice accounting, shared cross-route admission,
slow-reader pressure, abrupt disconnect and shutdown. Its `auth-api-key` cases
use the real API-key verifier plus an isolated secret provider, verified tenant
scope/object checks, credential expiry and bounded scope-registry recovery.
Those fixtures are not provider-backed login or online revocation acceptance.
