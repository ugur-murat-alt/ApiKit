# Typed operations

An operation is one action of the server: a name, an input, a result, an access
rule and one function. It is written once and then serves

- a WebSocket that answers many calls at the same time,
- an ordinary managed HTTP endpoint with OpenAPI,
- calls inside the process,
- the test runner and the release check, by name,
- TypeScript types and a small client.

Use it when a server answers requests on a connection (chat, dashboard, market
data) or when the same action must exist on more than one transport. A plain
HTTP API needs none of this; `route` and `#[endpoint]` stay the shorter way.

When events follow the reply, see [LIVE](LIVE.md).

Decisions and rejected alternatives: [ADR 0036](adr/0036-typed-operations.md).
A complete server: [examples/auction](../examples/auction/src/lib.rs).
Cost beside a hand-written server: [measurement](performance/typed-operations/README.md).

```toml
apikit = { package = "apikit-rs", version = "1.0.0-beta", features = ["operations", "websocket"] }
apikit-cli = { package = "apikit-rs-cli", version = "1.0.0-beta", features = ["operations", "websocket"] }
```

## Define and serve

```rust
#[derive(Deserialize, ApiModel, JsonSchema)]
struct Bid { lot: String, amount: u64 }

async fn bid(call: Call, bid: Bid) -> ApiResult<Lot> {
    let lots = call.require(&LOTS)?;
    // ...
    Err(ApiError::new(StatusCode::CONFLICT, "bid_too_low", "somebody offers more")
        .with_data(json!({"price": price})))
}

let operations = Operations::new().add(
    Operation::new("lots.bid", Access::Authenticated)
        .timeout(Duration::from_secs(2))
        .http(HttpMethod::Post, "/lots/{lot}/bids", 200),   // optional
    bid,
);

Api::new("Auction")
    .operations(operations)
    .operation_socket(                                       // optional
        Endpoint::new(HttpMethod::Get, "/live", Access::Authenticated, 101),
        OperationSocket::new(ConnectionPolicy::default()),
    )
```

The function sees no transport. Its future is dropped when the caller cancels,
disconnects or runs out of time; work that must not stop halfway goes through
`call.finish(limit, work)`, blocking work through `Operations::add_blocking` or
`call.blocking(..)`.

`Operation::read_only()` promises that a call changes nothing. The CLI then
calls it without `--allow-write`.

## Message format

`JsonEnvelope`, the default, sends one JSON object per message:

| Direction | Message |
|-|-|
| call | `{"id": 1, "op": "lots.bid", "input": {...}}` |
| cancel | `{"id": 1, "cancel": true}` |
| result | `{"id": 1, "result": ...}` |
| failure | `{"id": 1, "error": {"status": 409, "code": "bid_too_low", "detail": "...", "data": {...}}}`, with `"retry_after": 30` (seconds) when the error names a time |
| error of no call | the same `error` without `id` |
| piece of a long reply | a line `{"id": 1, "part": "more"}` or `"last"`, then raw text; joined, the pieces are the reply |

Calls of one connection run at the same time, and replies come in the order they
finish. A client that sends two calls without waiting may see the second one run
first. Where that would be wrong, the operation says so:

```rust
Operation::new("draft.save", Access::Authenticated).in_order("draft")
Operation::new("draft.send", Access::Authenticated).in_order("draft")
```

Calls of one connection to the operations of one lane then run one after another
as they arrived; everything else goes on. A call starts when the one before it
has ended, also when that one failed: order is not a transaction. While it waits
it counts against its own deadline and the limits of the connection and the
operation. Without `in_order` nothing is added to a call.
`contract breaking` reports a removed or renamed lane.

A server with existing clients keeps its format by implementing `Envelope`.

## Sign in with the first message

A browser cannot send headers with a WebSocket. It can send its credential as
the first call instead:

```rust
.operation_socket(
    Endpoint::new(HttpMethod::Get, "/browser", Access::Public, 101),
    OperationSocket::new(ConnectionPolicy {
        allowed_origins: vec!["https://auction.example".into()],
        ..ConnectionPolicy::default()
    })
    .sign_in(SignIn::new("session.open", |input: Key| input.key)),
)
```

```ts
const auction = await OperationClient.connect("wss://auction.example/browser");
auction.call("session.open", { key });       // need not be awaited
const lots = await auction.call("lots.list"); // runs after it, as that caller
```

- `session.open` is an ordinary operation. The credential in its input goes to
  the application's `Authenticator` as the header its `SecurityScheme` names, so
  verification has one owner. Headers and cookies of the handshake are ignored.
- `.or_headers()` lets clients that can send the header use the same path. A
  handshake with it is verified like any request, 401 when that fails, and the
  caller is known without the first call. When such a client calls
  `session.open` as well, the credential in its input is not looked at: use
  `call.principal()`. A [relay](#answer-calls-yourself-in-one-order) then begins
  nothing new until that call is answered.
- Nothing runs before the operation has succeeded. There is one attempt: any
  other first message, a wrong credential or a failure of the operation gets its
  error and the connection ends. Close code 1013 means try again later with the
  same credential, 1008 means it was not accepted, 1011 that the server failed. The
  status decides, whether the authenticator or the operation gave it: 429, 503 and
  504 become 1013. A
  [`close_rule`](REALTIME.md#connectionpolicy) can use other codes. The
  authenticator can [say why](AUTHENTICATION.md#turn-a-caller-away-with-a-reason)
  and for how long it turns somebody away.
- Some clients take every error here for a wrong credential.
  `.silent_when(|error| error == ConnectionError::Capacity)` closes without the
  error message; the close code says the rest.
- `within` (5 s) bounds the wait for the message and its verification together.
  The first message has at most 16 KiB. `waiting` bounds the connections of the
  route without a verified caller, a quarter of `max_connections` unless set.
  The number of connections per client address belongs in the proxy; wrong
  credentials per address the authenticator can
  [count itself](AUTHENTICATION.md#where-a-caller-comes-from).
- From then on the connection counts for the caller's tenant and ends with the
  credential. The caller of a connection never changes; a second `session.open`
  is refused with `already_signed_in`.
- `check` refuses what cannot work: a protected handshake, a cookie scheme, an
  application `Authorizer`, an HTTP route on the operation. A per-principal
  request rate does not count the handshake, which has no principal yet.
- The operation sees the credential in its input. It must not return, log or
  store it.
- When access is taken away, [end the open connections](REALTIME.md#verified-identity-and-message-authorization)
  of that caller. In TypeScript `await client.closed` gives the reason.

## End the caller's own connection

After "sign out", "remove this device" or "change the password" the connection
has to end, but not before its caller knows that it worked:

```rust
async fn sign_out(call: Call, (): ()) -> ApiResult<()> {
    sessions(&call).end(call.principal()).await?;         // the change first
    call.end_connection("signed_out", "You signed out."); // then ask for the end
    Ok(())
}
```

- From that moment no further call starts on this connection, also none that was
  sent already and waits in a lane of `in_order`. Until the reply is ready such
  calls get the error `connection_ending`; behind it they get no answer. A client
  can take every call without a reply that it sent after this one in the same lane
  as not started.
- When memory is short, a large message that would have to wait for it is thrown
  away instead. From there on this connection reads no message any more: later
  calls get no answer, and a cancellation has no effect.
- The reply is the last message, whether it is a result, an error or the end of
  the deadline. Then the connection closes with your reason; a `close_rule` sees
  `ConnectionError::Revoked`.
- Calls that run beside it, or begin at the same moment, are cancelled without a
  reply. What they did stays done. Put operations that must not run beside it into
  its lane.
- A client that does not take the reply is closed as well, within the limits for
  every slow client: `send_timeout`, or `heartbeat_timeout` with `max_in_flight`,
  and the time its data needs at `min_bytes_per_second`.
- It works for a [relayed](#answer-calls-yourself-in-one-order) call, up to its
  answer, and for a [live](LIVE.md) one, which then follows nothing. Server-sent
  events end when the client reads on: an HTTP response that nobody reads has no
  deadline of its own. Over plain HTTP and in process there is nothing to end,
  and it returns `false`.

It ends one connection. All others of the caller end at once with
[`end_where`](REALTIME.md#verified-identity-and-message-authorization); leave out
this one by its `request_id`. [examples/chat](../examples/chat/src/lib.rs)
disconnects devices both ways.

## Answer calls yourself, in one order

Some names cannot be registered: rooms that exist only at run time, calls a
gateway passes on, or names an older part of the server still answers. When a
separate reply to each is enough, use `Operations::fallback`. When replies and
events have to keep one order, give them to a `Relay`:

```rust
impl Relay for Member {
    // Every call, one after another, as it arrived. Must not block.
    fn call(&mut self, call: RelayedCall, input: &str) {
        self.room.tell(&words);                       // events into the queues,
        self.queue.push(call.answer(Ok(number)));     // then the answer
    }
    // Asked only when the client can take a message.
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Outgoing> {
        self.queue.poll_pop(cx)
    }
}

OperationSocket::new(policy)
    .relay(Operation::new("rooms", Access::Authenticated), |start| Member::open(start))
```

- The operation gives access, deadline, limits and the metric label of all these
  calls. The rule of `session` sees the name the client used.
- The queue is yours: join or drop what waits, and end a client that is too far
  behind with `Outgoing::close(reason)`. Bound it; it is not part of
  `RealtimeCapacity`. Send one text to many clients as clones of `EncodedText`.
- To number the events and let clients that return continue where they were, keep them
  in a [`Log`](LIVE.md#events-you-distribute-yourself) (feature `live`).
- Answer from any thread: `call.answer(result)` writes the reply in the socket's
  format, `call.answer_encoded(text, outcome)` passes on one that exists.
  `call.message(text)` is discarded once the call is over. An answer that gets
  lost becomes an internal error.
- `poll_ready` says whether the next call can be taken. A gateway in front of a
  slower server returns `Pending` until that one has taken the last, instead of
  collecting what clients send. The call then waits with the connection, counted in
  `RealtimeCapacity` and within its deadline. Others wait behind it, up to 16 KiB;
  the message that exceeds this is the last one read, and TCP slows the client down.
  What the relay sends goes on.
- When `poll_next` is asked again, all of the last message was handed to the socket,
  or it was discarded because its call is over. Count your bytes on their way there.
- `stopped` tells of a cancelled call, which still needs its answer, and of one
  past its deadline, which has got one.
- Work that must be completed without the client moves the call into
  `call.call().state().tasks().spawn_admitted(..)`. A shutdown waits for it.
- Replies of registered operations, refusals and deadline errors are not part of
  the order. A connection with a relay is never idle.

A complete server: [examples/chat](../examples/chat/src/lib.rs). Reasons and
limits: [ADR 0040](adr/0040-ordered-relay.md).

## Slow lines behind a proxy

A proxy or tunnel may accept megabytes for a client on a slow line. A short reply
then waits behind all of them, and events are old when they arrive.
`OperationSocket::max_in_flight(256 * 1024)` stops sending while that much is not
confirmed by the client's end; replies wait and feeds and relays join or drop
what waits, as for any slow client. One client gets at most one window per round
trip. The built-in WebSocket pings confirm, so clients need no change.

A client that confirms less than 16 KiB per second is closed. For slower ones lower
[`min_bytes_per_second`](REALTIME.md#connectionpolicy), and raise `heartbeat_timeout`
for those that answer late.

`--local` prefers a socket without `sign_in`. When there is none, a case calls
the operation in `before`. A second socket needs a case of its own: an exchange
of messages, as in the [auction](../examples/auction/src/lib.rs).

## How a connection ended

`OperationSocket::on_end` hears of every connection once: closed by the client, with
its code, `Lost` without a word, ended by the relay, or by this server and why. A
close that the network lost, or that came behind a message which could no longer be
read, is `Lost` as well.

```rust
socket.on_end(|end| {
    if *end.by() == EndedBy::Lost {
        // It will probably be back in a moment.
        end.session::<Seat>().inspect(|seat| seat.keep_for_a_while());
    }
})
```

`end.connection()` has the caller, `origin()` and `age()`: how long it lasted, which
tells clients that fail at once from those that were here for hours.

It runs after the registered calls have ended and before the session is dropped,
also for a client that never signed in, then without a session. It must not block.
A handshake that was refused is no connection.

## Longer ids

A client may give a call an id of up to 128 bytes. For an existing format with longer
ones there is `OperationSocket::max_id_bytes`, up to 1024. Each connection then
reserves seven times the difference for every call it may run, and once for every
stream. A longer id is refused with an error that names no call.

## Compressed messages

JSON shrinks to a third or less, which matters on a slow line. Browsers offer
compression (`permessage-deflate`) with every WebSocket; without the following the
offer is declined. With the feature `websocket-compression`:

```rust
use apikit::realtime::Compression;

OperationSocket::new(policy).compression(Compression::default()) // agree to it
```

This alone compresses nothing. The application names what may be:

| What | How |
|-|-|
| the replies of an operation | `Operation::compressed()` |
| the events of a [feed](LIVE.md) | `FeedBuilder::compressed()` |
| one text of a [relay](#answer-calls-yourself-in-one-order), also for many clients | `EncodedText::compressed()` before it is cloned |
| one answer of a relay | `RelayedCall::compressed()` |

**Not for a message that joins a secret with text somebody else can choose**, such
as a token beside a search term. Encryption hides the content, not the length, and
the message gets shorter when a guess repeats the secret. Errors, and the reply of
the operation that signs in, are never compressed.

- Texts shorter than 1024 bytes go as they are; `Compression::min_bytes` changes
  that. Every message is compressed on its own, so short ones shrink little: of 200
  bytes about two thirds are left, of 30 KB of JSON about a quarter. Clients see no
  difference in the message, only on the network.
- An event or a shared text is compressed once, whatever the number of clients, and
  only when a client needs it. Clients that did not offer compression get the same
  text as it is.
- The client decides which of its own messages it compresses, also the one it signs
  in with. The server cannot forbid that; the agreement keeps messages from knowing
  each other, so another message cannot reveal the credential.
- A message from the client counts with the length it has once it is whole:
  `max_message_bytes` and the memory limits apply to that, and 16 KiB before the
  client has signed in.
- A connection reserves 96 KiB more of `RealtimeCapacity::max_buffered_bytes`, which
  is a reservation, not memory in use: raise the limits when connections are refused
  with the reason `memory`. An idle connection uses no more than before. A server
  keeps up to one compressor of about 400 KB for each processor and route.

[Costs](performance/websocket-compression/README.md),
[reasons and limits](adr/0039-websocket-compression.md); used by
[examples/chat](../examples/chat/src/lib.rs).

## Test by name

```sh
app call lots.list --json                 # in process
app call lots.list --local --json         # over a real WebSocket
app test lots.bid --body bid.json --bearer-env TOKEN --allow-write --json
app test --all --local --allow-write --json
```

A name stands where `METHOD PATH` would. In a fixture the method is `CALL`:

```rust
TestFixture::new("bid.too-low", RequestSpec::operation("lots.bid", json!({"lot": "clock", "amount": 1})), 409)
    .assert_json("/data/price", json!(1000))
```

```json
{"id": "bid.too-low", "expected": 409,
 "request": {"method": "CALL", "path": "lots.bid", "body": {"lot": "clock", "amount": 1},
             "before": [{"operation": "hello", "input": "me"}]},
 "checks": {"json": {"/data/price": 1000}}}
```

- A success has status 200 and the result as its body. A failure has the status
  of the error and `code`, `detail` and `data` as its body.
- `before` calls other operations first on the same connection, for example a
  greeting. Each of them must succeed.
- Headers are the caller's credentials. In process the application's own
  authenticator verifies them. With `--local` they belong to the handshake, so
  a protected socket refuses a call without them even when the operation is
  public.
- `test --all` reports an operation without a successful case as missing
  coverage and does not pass. An operation that also has an HTTP endpoint is
  covered through that endpoint.
- `--local` needs a socket with the built-in message format. For another format
  the case is reported as not run; run it in process, and test the format with
  a [`RealtimeExchange`](REALTIME.md#executable-example-and-cli-tests).

`discover --section operations --json` lists each name with its access,
deadline, input and result schemas and the ways to reach it.

## TypeScript

```sh
app contract typescript --output web/src/api.ts          # write
app contract typescript --output web/src/api.ts --check  # CI: exit 1 when outdated
```

No external generator is needed. The file holds a type per model, the
`Operations` map and, when a socket speaks the built-in format, a client
without dependencies:

```ts
const auction = await OperationClient.connect("wss://example.test/live");
const lot = await auction.call("lots.bid", { lot: "clock", amount: 1500 });
```

`call` rejects with `OperationError` (`status`, `code`, `data`, `retryAfter`). An
`AbortSignal` cancels a call on the server. `--types-only` leaves the client
out, for an application that has its own. The client does not reconnect: only
the application knows which calls may be repeated. Browsers cannot set headers
on a WebSocket: authenticate them with a cookie or with
[the first message](#sign-in-with-the-first-message).

Integers are `number`; values above 2^53 lose precision in JavaScript, so send
such identifiers as strings.

The exported OpenAPI document lists the operations of a socket under
`x-apikit-operations`. `contract snapshot` and `contract breaking` therefore see
changes that no HTTP endpoint shows.

## Inside another program

The program keeps its own command line, signals and listener. Only `serve()`
listens for signals.

```rust
// `server api test --all`, `server api preflight`, ...
if arguments.peek().is_some_and(|argument| argument == "api") {
    return apikit_cli::run_with_factory_from(application, suite(), arguments).await.into();
}
let running = application().build().await?;
running.serve_listener_with_shutdown(listener, stop).await?;
```

Listening is one question, routes are another. If all routes are the
application's, `serve_listener_with_shutdown` is enough: it takes a listener the
program bound and a token the program cancels. A program with pages of its own, or
with a server of its own, merges `running.router()`, accepts through
`running.listener(..)` and answers with `running.make_service(..)`:

```rust,ignore
let service = running.make_service(pages.merge(running.router()));
let server = axum::serve(running.listener(listener), service)
    .with_graceful_shutdown(stop.clone().cancelled_owned());
let serving = async { let served = server.await; stop.cancel(); served };
let ending = async { stop.cancelled().await; running.shutdown().await };
let (served, ended) = tokio::join!(serving, ending);
```

| | `serve*` | `router()`, `listener()` and `make_service()` | `router()` alone |
|-|-|-|-|
| `max_connections`, waiting before `accept` | yes | yes, over all its listeners | no limit |
| no Nagle delay; little unsent data in the kernel (Linux) | yes | yes | set `TCP_NODELAY` and `TCP_NOTSENT_LOWAT` |
| a client that takes nothing is let go (`stall_timeout`) | yes | yes, the program's own routes too; a closed HTTP/2 window counts only with `make_service` | no limit |
| a client that sends no request is let go (`head_timeout`, `idle_timeout`) | yes | yes, the program's own routes too | no limit |
| a client that is refused while it sends gets the answer | yes | yes, with `make_service` | no |
| address for `client_info` | yes | yes | `into_make_service_with_connect_info::<SocketAddr>()` |
| nobody is accepted after `shutdown` began; what is open after `drain_timeout` is cut off and reported (`DrainTimeout`) | yes | yes, the program's own routes too | requests, WebSockets and event streams of the application only; not reported |
| resources wait for the last connection, bounded | yes | yes | for the last request |
| `allowed_hosts` | yes | the application's routes; others ask `AllowedHosts::check` | the same |
| limits of requests, deadlines, sizes, credentials | yes | yes | yes |

- Call `shutdown` **while** the server ends. It is what ends WebSockets and event
  streams; a server that waits for them before `shutdown` is called waits forever.
- Without a request of the application under way, connections are cut off once its
  background tasks have ended as well (`task_grace_timeout`, `task_abort_timeout`).
  Code that blocks a thread, or keeps a connection without using it, cannot be cut
  off: resources stop `abort_timeout` later all the same, and an error is logged.
- A loop of your own calls `accept` of the listener (`axum::serve::Listener`) and
  puts `ConnectInfo(address)` into each request.
- Without `make_service`, also in a loop of your own, clients that send no request are
  **not** let go: the listener alone cannot know whether one is under way. Set the
  timeouts of your HTTP server then (`header_read_timeout` of Hyper).

### Clients that send no request

Each open connection takes one of `max_connections`, whatever it does with it.

| `LifecycleConfig` | Default | |
|-|-|-|
| `head_timeout` | 30 s | from the first byte of a request to the end of its head, also for later requests on the connection. Sending a byte now and then does not extend it |
| `idle_timeout` | 130 s | without a request: a connection that never sent one, and a kept one after the last answer reached the system |

- Both are on. A server that is reachable needs them, and nothing a client is waiting
  for ends by them: a request that is worked on, a body in either direction, an event
  stream and a WebSocket have limits of their own.
- The connection is closed without an answer, as clients expect of a kept one.
- A proxy in front has to close its unused connections **first**, or it now and then
  sends a request into one that is just being closed. 130 seconds is more than the
  usual 60 to 120; for one that keeps them longer, raise `idle_timeout` above that.
- Over HTTP/2 not everything that arrives belongs to a request, so only `idle_timeout`
  holds, for connections without a request or an answer under way. Pings do not extend
  it. An answer is under way until the last of it was written to the socket, however
  slowly the client opens its window.
- A client that does not open its window at all is let go after `stall_timeout`, pings
  or not: when nothing of any answer on the connection left for so long, counted in
  pieces of 64 KiB. This closes the connection with all its streams. One stream that
  stands still while others go on is not ended by it, nor by the deadline of its
  request, which is only looked at when the client can take more. An answer that is not
  made yet to its end keeps its place among the requests meanwhile.
- Once an HTTP/2 connection carried a WebSocket or a tunnel (`CONNECT`), none of these
  times closes it any more, only `stall_timeout` while the socket takes nothing.

### Clients that are refused while they send

An answer such as 401, 409 or 413 often comes before the body of the request was sent.
Closing the connection then makes the system answer the rest with a reset, and many
clients lose the answer. So after such an answer the server writes nothing more, takes
what still comes and throws it away (RFC 9112, 9.6):

- until the client closes, for at most 5 seconds without a byte (`idle_timeout` if that
  is less) and 30 in all. A client that needs longer to send the rest still sees a broken
  connection;
- once the application ends, for at most 300 ms without a byte and one second in all,
  or half of `drain_timeout`;
- the connection keeps its place in `max_connections` meanwhile, and what it sends costs
  bandwidth. It happens on HTTP/1 connections that the server closes and whose last
  request had a body, also one that was read; most clients close at once and end it.

It holds for `serve*` and `make_service`, for all routes. It does not with TLS of the
program on top of the listener, nor for a request whose head was refused. HTTP/2 does
not need it. A program that waits for its server to end **before** it calls `shutdown`
may wait up to those 30 seconds more.

[examples/auction](../examples/auction/src/lib.rs) serves its page this way.

`run_with_factory_from` takes the arguments after the program's own; the first
one stands for the program name. `apikit_cli::run_suite` runs the same cases in
a Rust test and `apikit_cli::typescript` returns the generated text.
