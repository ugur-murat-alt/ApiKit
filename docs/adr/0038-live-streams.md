# ADR 0038: Live streams as shared logs with positions

- Status: accepted and implemented; [LIVE](../LIVE.md) is the guide.
- Date: 2026-12-26
- Extends: [ADR 0022](0022-realtime-transports.md), [ADR 0036](0036-typed-operations.md)

## Problem

Servers that push (chat, market data, dashboards) all write the same difficult
part: one event for many connections, a client that returns, a client that does
not read, a snapshot that must fit the events after it, and a permission taken
away while a connection is open. The usual form, one queue per connection,
encodes and stores each event once per receiver and has to decide what a full
queue means, often by dropping silently.

Example: a dashboard reads its state, then subscribes. A change between the two
is lost, and nothing shows it.

## Decision

A `Feed` is a numbered log of encoded events. A follower is a position in it.

- **No queue per follower.** Memory depends on what a feed keeps, not on how many
  follow or how slow they are. `publish` is synchronous and waits for nobody.
- **Encoded once.** One buffer holds the server-sent event, and the WebSocket
  message is a part of it. Another message format is encoded once as well.
- **Resumption is the ordinary case.** Following from a position and reading on
  after a pause are the same thing. A stream's name is random for each opening;
  a name the application chose would let a position from before a restart point
  at other events.
- **The reply comes first.** The function subscribes, the reply is written, then
  events start. The follower exists from `call.follow` on, so nothing published
  in between is missing.
- **The position of a snapshot comes from the application**, read together with
  its state. The framework cannot know which events a state contains.
- **What a slow follower gets belongs to the feed**, because the publisher knows
  what its events mean. Skipped events are named in the message that follows.
- **Revocation reaches a subscription before it is active.** With the order
  "follow, then check" and "change, then `end_where`" there is no moment in
  which both miss each other.
- **No feed can displace another.** Each reserves room for its newest event when
  it is opened and drops only its own events afterwards.
- **One connection is shared by bytes.** Replies, events and pieces of long
  replies are three classes; the one that has been sent least goes next. Pieces
  are 16 KiB instead of 64.
- **The kernel may hold only 32 KiB unsent** (`TCP_NOTSENT_LOWAT`) on the
  connections of an application with an operation socket. Linux otherwise takes
  up to 4 MB, and sharing decides nothing about bytes the kernel has already.
  It does not limit what is under way to the client. The option comes from
  `socket2`, which Tokio uses anyway; systems without it work as before.
- **Server-sent events need no task.** The response body owns the subscription.
  The function runs within the HTTP request, so a refusal is an ordinary problem
  response.

### Locks

The log and the list of followers have separate locks that are never held
together, and no application code runs under them. A publication changes the log
and then announces it; a follower takes the announcement and then reads the log.
Whatever the order, one of the two sees the other. A task that has not yet
looked since the last announcement is not woken again.

## Alternatives not chosen

- **`tokio::sync::broadcast`**: lag is a number without a rule, there is no
  position to resume from and no bound in bytes.
- **A queue per connection**: memory grows with followers times queue length, and
  a full queue needs the same rules again.
- **The position in the client's own words, with a stream name chosen by the
  application**: convenient, and wrong after a restart. A durable stream needs a
  separate contract, "stored before published"; it can be added beside this.
- **A `stop` message**: the id of the call already names the subscription, and
  `cancel` already exists.
- **The event bus of `events`** (ADR 0025): it runs handlers inside the server
  and has neither connections nor positions.

## Consequences

- `Incoming::Call` gains `after`. An `Envelope` without `live` cannot serve live
  operations; `Api::check` refuses the combination when they have no other way
  out.
- `add` and `add_live`, `http` and `sse` are kept apart by types: an operation
  with events cannot become an ordinary HTTP endpoint by mistake.
- A subscription holds no concurrency permit of its operation. The bounds are
  the connection limits and `OperationSocket::subscriptions`.
- Credentials hold for the connection's life or until they expire, as in ADR
  0036. `end_where` ends subscriptions, not connections.
- A real budget for received messages, ordered calls, authentication in the
  first message and compression are not part of this decision, and nothing here
  prevents them: positions, replies and events are independent of how a call was
  admitted.
