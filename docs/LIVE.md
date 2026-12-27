# Live streams

A live stream publishes an event once and lets any number of connections follow
it: chat messages, prices, dashboard values, progress. It works over a
WebSocket and as server-sent events, from one definition.

Decisions and rejected alternatives: [ADR 0038](adr/0038-live-streams.md).
A complete server: [examples/auction](../examples/auction/src/lib.rs).
The basis is a [typed operation](OPERATIONS.md). For one stream per connection
without shared events, the plain transports of [REALTIME](REALTIME.md) are
enough.

```toml
apikit = { package = "apikit-rs", version = "1.0.0-beta", features = ["live", "websocket"] }
apikit-cli = { package = "apikit-rs-cli", version = "1.0.0-beta", features = ["live", "websocket"] }
```

`live` alone serves event streams; `websocket` adds the socket.

## Publish and follow

```rust
struct Room { messages: Mutex<Vec<Message>>, feed: Feed<Message> }

let live = Live::new(LiveLimits::default());            // one per application
let feed = live.feed::<Message>("room").open()?;        // one per stream

fn post(room: &Room, message: Message) -> ApiResult<()> {
    let mut messages = room.messages.lock().unwrap();
    room.feed.publish(&message).map_err(ApiError::unexpected)?;
    messages.push(message);
    Ok(())
}

async fn watch(call: Call, room: Arc<Room>) -> ApiResult<LiveReply<Vec<Message>, Message>> {
    let follow = call.follow(&room.feed)?;
    may_read(&call, &room)?;                            // after follow, see below
    follow.or_snapshot(|_| async {
        let messages = room.messages.lock().unwrap();
        Ok((room.feed.position(), messages.clone()))
    }).await
}

Operations::new().add_live(
    Operation::new("room.watch", Access::Authenticated)
        .sse("/room/events", ConnectionPolicy::default()),   // optional
    move |call, ()| watch(call, room.clone()),
);
```

The caller gets the reply first, then every event after it. The subscription
ends with the connection, when the client cancels the call, when the stream is
closed or when the application ends it. `publish` waits for nobody and may be
called under a lock.

`or_now()` instead of `or_snapshot` begins with the next event and reads no
state.

### The snapshot belongs to a position

Read the state and `feed.position()` under the lock that also covers changing
and publishing. Then every change is in the snapshot or in an event, never in
both and never in neither.

A database has no such lock. Commit first, publish afterwards, and return the
position the closure is given: it was taken before reading, so nothing is
missing, but the first events may repeat what the snapshot already shows. Apply
events so that a repetition does no harm, for example by version.

When the stream drops the events after a snapshot before it is ready, the
snapshot is read once more; then the call fails with 503 `snapshot_outrun`.
Keep more events with `replay`.

## Resume

Every event has a position, `stream:seq`. A client that returns with the last
one it processed continues without a gap or a repetition. The reply says so:

| `resumed` | `reason` | Meaning |
|-|-|-|
| `true` | | it continues; there is no snapshot |
| `false` | | nothing was asked for |
| `false` | `stream_changed` | the position is from another stream, for example from before a restart |
| `false` | `too_old` | the events after it are no longer kept |
| `false` | `ahead` | the stream has not come that far |

A stream gets a new random name each time it is opened, so a position from
before a restart is recognized, never misread.

## Slow followers

A follower is only a position. A slow one costs no memory and delays neither the
publisher nor anybody else. What it gets when it falls behind is a property of
the feed:

| Feed | A follower that is behind |
|-|-|
| default | reads what is kept; when that is not enough it is ended with `too_far_behind` and follows again |
| `.latest()`, `.latest_by(key)` | gets only the newest event, of each key |
| `.merge(behind, join)` | gets waiting events joined by an application function |
| `.close_connections_behind()` | its whole connection is closed with status 1013 |

Nothing is dropped silently: a message that also stands for skipped or joined
events carries `after`, the event it continues from. When an event cannot be
encoded or joined, its followers are ended with `event_lost`.

## Memory

- `replay(events, bytes)` bounds what one feed keeps: 1024 events and 256 KiB
  unless set.
- `max_event_bytes` bounds one event, 16 KiB unless set. Every feed reserves this
  much when it is opened, so its newest event always fits. It has to fit
  `ConnectionPolicy::max_message_bytes` as well, with 160 bytes for the head;
  otherwise the first call that follows fails and the log names both settings.
- `LiveLimits` bounds all feeds together: 64 MiB and 10,000 feeds unless set. A
  feed that finds the shared memory used up drops its own oldest events, never
  those of another feed. A feed that does not fit is refused with 503
  `live_capacity`.
- An event exists once, whatever the number of followers. Only an event that
  skips or joins others is written for its follower alone.
- With `FeedBuilder::compressed()` it exists compressed as well, once for all, from
  when the first follower needs that. It then counts twice in `replay`. As with the
  plain form, sockets with a second message format of their own write and compress
  the event for each follower.
- One connection follows at most 64 streams; see
  `OperationSocket::subscriptions`.

## Access

The operation's access rule and the function's own check decide who may follow.
Check the followed object **after** `call.follow(..)`. When a permission is taken
away, change it first and then end the subscriptions:

```rust
room.feed.end_where("access_removed", "You may no longer read this room.", |follower| {
    follower.principal().is_some_and(|user| user.subject() == removed)
});
```

With this order a removal at any moment is seen by the check or by `end_where`.
When the caller must lose the whole connection, use
[`AppState::connections`](REALTIME.md#verified-identity-and-message-authorization).
Waiting events are not sent any more; what the network already has cannot be
recalled.

## Messages

Over a WebSocket with `JsonEnvelope`:

| Direction | Message |
|-|-|
| follow | `{"id": 2, "op": "room.watch", "input": null, "after": "4be1c06d92f3a857:41"}` |
| reply | `{"id": 2, "result": {"stream": "4be1c06d92f3a857", "seq": 41, "resumed": true}}` |
| event | `{"stream": "4be1c06d92f3a857", "seq": 42, "data": {...}}` |
| event that stands for several | `{"stream": "...", "after": 42, "seq": 45, "data": {...}}` |
| unsubscribe | `{"id": 2, "cancel": true}` |
| end | `{"stream": "...", "end": {"code": "too_far_behind", "detail": "..."}}` |

The id stays in use while the subscription lives. A connection follows one
stream once. Replies, events and the 16 KiB pieces of long replies share the
connection by bytes, so none of them keeps the others waiting. An own message
format implements `Envelope::live`.

As server-sent events the reply is the event `followed`, events have no name and
their position as id, and `end` says why the stream ended. A browser's
`EventSource` returns with `Last-Event-ID` by itself. An outdated id is not an
error: the browser gets a snapshot. A refused caller gets an ordinary problem
response.

A subscription counts as activity, so a quiet stream is not closed by
`idle_timeout`. A shutdown ends all of them with `shutting_down`.

## Test

```rust
TestFixture::new("follow", RequestSpec::operation("lots.follow", json!(null))
    .then("lots.bid", json!({"lot": "clock", "amount": 1200}))
    .events(1), 200)
    .assert_json("/snapshot/0/price", json!(1000))
    .assert_json("/events/0/price", json!(1200))
```

`then` runs once the tested operation follows; `events` says how many events to
wait for within the deadline of the case. In a file the members have the same
names. The same case runs in process and with `--local` over a WebSocket. With
`GET` and the path of the event stream it reads that stream. A live operation
without such a case is missing coverage.

In Rust, `RunningApi::operations()` has `follow`, which returns the reply and
`next()`.

## TypeScript

```ts
const prices = await auction.follow("lots.follow", undefined);
for await (const { data, skipped } of prices) show(data);
// after a lost connection, on a new client:
await auction.follow("lots.follow", undefined, { after: prices.position });
```

Leaving the loop unsubscribes. `position` moves when the loop takes an event,
not when it arrives. A loop slower than its `buffer` ends with
`consumer_too_slow`. An application without live operations gets none of this
code.

`contract snapshot`, `contract breaking` and `preflight` cover the type of the
events as they cover a result.

## Observe

`live.record(&metrics)` puts the current state into the existing metrics, for
example before a scrape: feeds, followers, kept events and bytes, what the
slowest follower has not been sent, published, delivered and skipped events, and
ended subscriptions by a fixed reason. The only label is the name given to
`Live::feed`; never build it from request data. `live.snapshot()` returns the
same values.

## Limits

- A stream lives in one process. Several servers need a broker between them that
  publishes into the feed of each.
- Kept events do not survive a restart. A durable history belongs to the
  application's database.
- Server-sent events are not compressed. Over a WebSocket they are when the feed
  says so and the socket and the client agree
  ([compressed messages](OPERATIONS.md#compressed-messages)).
- What the network already holds arrives before anything new. On Linux the
  server's own listener keeps that part small, and so does
  [`running.listener(..)`](OPERATIONS.md#inside-another-program) for a program that
  serves `running.router()` itself. A second connection
  for large transfers is still somewhat quicker for events on a slow link
  ([measurement](performance/live-streams/README.md)). A proxy may hold much
  more; [`max_in_flight`](OPERATIONS.md#slow-lines-behind-a-proxy) limits that.
