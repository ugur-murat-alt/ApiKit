# ADR 0036: Typed operations across transports

- Status: accepted. The function signature, in-process calls, HTTP exposure, the
  WebSocket transport, the CLI support and the generated TypeScript are
  implemented; [OPERATIONS](../OPERATIONS.md) is the guide. Events that follow a
  reply are the subject of [ADR 0038](0038-live-streams.md).
- Date: 2026-12-23
- Baseline: `af76904`.

## Problem

A server that keeps a connection open (chat, live dashboard, market data) also
answers requests on it. Each such server writes the same code: matching replies
to requests, dispatch by name, access, deadline, cancellation and an error
shape. When the same action also exists as an HTTP endpoint, it is defined
twice, and the two definitions drift.

Example: `messages.post` is allowed for `chat:write` over HTTP. Its hand-written
WebSocket twin forgets the check. Nothing in the application shows the gap.

## Decision

An operation is defined once and implemented by one function:

```rust
async fn post(call: Call, input: Post) -> ApiResult<Posted>

Operations::new().add(
    Operation::new("messages.post", Access::Permission("chat:write".into()))
        .timeout(Duration::from_secs(2))
        .http(HttpMethod::Post, "/rooms/{room}/messages", 201),
    post,
)
```

### Signature

- **Input** is any `Deserialize + ApiModel` type. `()` means no input, `Value`
  and `RawJson` accept any document. The rule check declared by the type
  (`#[api_model(validate = path)]` or a hand-written `Validate`) always runs
  before the function; registration cannot forget it. For a generic type the
  derive can only see the attribute.
- **Output** is any `Serialize + JsonSchema` type.
- **`Call`** carries the name, application state, verified principal and an
  `OperationContext` (deadline, cancellation, trace). It is cheap to clone.
- **Cancellation** drops the function's future at its next await. The function
  needs no code for it. Work that outlives the future, such as a blocking
  thread, watches `call.context().cancelled()`. Cancellation and deadlines stop
  the function; they do not undo an effect.
- **`call.check()`** asks again whether the call may act: not cancelled, in
  time, still authorized. Use it immediately before an irreversible effect. It
  narrows the window; it cannot make an external effect atomic with the check.
- **Errors** are `ApiError`: status, code, detail and optional public `data`.
  `ApiError::unexpected(cause)` shows the client the ordinary internal error and
  keeps the cause for the application. No transport serializes a cause.

### Work that must not stop halfway

Cancellation drops a function at any await, also between two steps that belong
together. `call.finish(limit, work)` checks the call as `call.check()` does and
then starts `work` independently of the caller. A lost connection, a cancel or
the operation's deadline ends the wait, not the work. The work ends on its own,
at `limit`, or when a shutdown has used up `LifecycleConfig::drain_timeout`; the
drain waits for it. It keeps the call's concurrency permits until then, so a
limit of one still means one. An error nobody waits for reaches the observer as
an `abandoned` event. A caller told "cancelled" or "deadline exceeded" does not
know whether the effect happened; the function's own idempotency decides that.

Work that must survive a process crash belongs in a job or the outbox.

### Blocking functions

`Operations::add_blocking` registers a plain `fn(Call, Input) -> ApiResult<_>`;
`call.blocking(..)` runs one blocking step. Both use at most
`blocking_threads` threads and wait for one within the call's deadline. A
running blocking function cannot be stopped, so it keeps every permit of its
call until it returns, whether or not somebody still waits.

### Deadlines of very different lengths

`Config::request_timeout` is the ceiling of every deadline. When most operations
take seconds and a few take minutes, raise the ceiling to the longest one, give
the ordinary value to `Operations::default_timeout` and name the long one with
`Operation::timeout`. Endpoints outside this layer inherit the raised ceiling
and need their own limit or profile. A long operation should also have a small
`concurrency`. Work longer than a client can be expected to stay connected is a
job whose id the operation returns.

### Observation and presentation

`Operations::observe` sees every finished call once with its name, time,
outcome and original error. `Operations::present_errors` then decides what the
client sees. Wrong input, a refused caller, a missing object and a full limit
are not server errors. Whether a call was cancelled, late or rejected is a mark
the framework sets on its own errors; an application code that merely ends in
`deadline_exceeded` stays an application error. Percentiles and slow-call summaries belong to the
application. Without an observer or metrics no clock is read for observation.

### Ownership

HTTP exposure creates an ordinary managed route, so authentication, deadline,
body limit, problem documents and OpenAPI keep their single owner. A path
segment and a body field of the same name are refused: choosing one silently
could authorize one object and change another. An operation's own concurrency
limit spans every transport. Calls outside HTTP use the application's existing
admission permits and wake its drain.

`Operations::fallback` serves unregistered names under one access, deadline and
limit. It exists for proxies and for moving from another server step by step.

### WebSocket transport

`Api::operation_socket` adds a WebSocket route that serves the operations.

- Calls on one connection run concurrently in tasks owned by the supervised
  connection task and are joined before resources stop.
- Memory is charged as it is used (ADR 0022), so the number of calls and the
  largest message are independent. Three allowances keep them from blocking each
  other: small requests and replies belong to the connection's base, long replies
  have their own room, and the message being received is not held against the
  connection's own limit. A few large inputs that all wait for reply space can
  therefore not stop the reading of a cancel message.
- Calls overtake each other unless an operation names a lane with `in_order`.
  Then the calls of a connection to that lane run one after another in their
  order of arrival. The lane is part of the definition and not of the message:
  whether an operation depends on order is a property of the operation, and a
  client that does not know it must not be able to get it wrong. One lane per
  connection for everything would let one slow call hold up the rest; a key taken
  from the input would need the input to be decoded before its turn. A turn
  belongs to the call's lease, so work given to `finish` or a blocking thread
  keeps it.
- A caller can be identified by the first message (`SignIn`) because browsers
  send no headers with a WebSocket. A cookie remains the better choice where it
  is possible; a token in the address would reach logs. The credential goes
  through the one configured `Authenticator`, in a header map of its own, and
  the call that carried it then runs as an ordinary operation. The driver, the
  session and the principal exist only after verification, so there is no
  "not yet identified" state that a later rule could forget to check. Until then
  one small message is taken from the network; the rest is held back. Reading
  goes on when the call has succeeded, so state it sets is there for the calls
  behind it. A credential cannot be exchanged on an open connection: calls that
  are running would change their caller. The cost is a new connection when a
  token is renewed.
- A full limit answers with an error; it does not close the connection. A
  request up to 16 KiB above the message bound is still answered; the transport
  ends the connection beyond that. So does a client that stops reading for
  `send_timeout`.
- Before it writes to the network the connection lets ready calls run once, so
  short replies that finish together share one write. No timer is involved and a
  single call is not delayed
  ([measurement](../performance/typed-operations/README.md)).
- Replies above an ordinary size share the room for long replies and are sent in
  parts of 16 KiB, so a small reply waits for at most one part. An envelope
  without a part message sends them whole and loses that property.
- A duplicate id in flight produces a connection-level error that does not
  carry the id as a reply id, so it cannot be read as the end of the first call.
- `OperationSocket::session` keeps application state per connection and decides
  from it which operations may be called now, for example nothing before a
  greeting. It narrows the operation's own access and cannot widen it.
- The message envelope is a trait, so an existing protocol can keep its format.
- A shutdown refuses new calls, lets running ones answer within
  `LifecycleConfig::drain_timeout`, then closes with status 1001.
- The credential of the handshake holds for the connection's life or until it
  expires. Revoking it earlier needs the application to cancel the connection.
- A function can end the connection it was called on after its reply
  (`Call::end_connection`). `end_where` stops sending as it returns, which is
  right when access is taken from somebody else and loses the reply when a caller
  signs out. The wish belongs to the call and not to its return type, so that
  an error or a missed deadline can not lose it. From the wish on no call starts;
  the last look is after a lane's turn, or a write sent behind the sign-out would
  still run. Reply and close share one deadline, fixed when the call has
  finished: every other one of a connection moves with what the client does. What
  the client still sends is read and thrown away. It must not wait for memory, and
  a socket dropped with unread input is reset, which destroys a reply on its way.
  Without `max_in_flight` at most 512 KiB are believed to be ahead of the reply; a
  proxy that holds more for a very slow client makes the deadline too short.
- A function can subscribe its connection to a stream. The reply arrives before
  the first event ([ADR 0038](0038-live-streams.md)).

## Alternatives not chosen

- **JSON-RPC as the only format**: a server with existing clients could not
  adopt the layer. An envelope adapter covers JSON-RPC.
- **A procedural macro per operation**: type inference already provides the
  types, and every macro adds compile time to applications with hundreds of
  operations.
- **Axum extractors as function arguments**: every WebSocket call would have to
  build an artificial HTTP request.
- **Choosing validation at the function** (`ValidatedJson<T>` or `Json<T>`):
  the type already declares its rule, and the choice can be forgotten.
- **Driving all calls in the connection task**: cheaper, but one CPU-heavy
  function would delay reads, cancellation and heartbeats.

## Consequences

- `ApiError` codes may be owned strings, `ApiError::new` accepts either form,
  and errors gain `data` and a private source. Problem documents gain an
  optional `data` member.
- `ApiModel` gains `check_model`, filled in by the derive.
- An application-wide `Authorizer` reads HTTP headers, which a call on an open
  connection does not have. `Api::check` refuses such an application when it exposes protected operations on a connection, never silently skipped.
- Two calls sent in sequence may run in either order. A client that needs order
  waits for the first reply.
- `panic = "abort"` removes panic isolation.
