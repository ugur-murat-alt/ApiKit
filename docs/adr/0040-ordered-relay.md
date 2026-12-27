# ADR 0040: An ordered relay and a window on operation sockets

- Status: accepted, implemented (`operations`, `websocket`)
- Date: 2026-12-26
- Extends: [ADR 0036](0036-typed-operations.md), [ADR 0038](0038-live-streams.md)

## Problem

Typed operations answer when they finish, and a feed has its own place in the
line. Some servers need more order than that:

- a server that moves to operations name by name and still answers the rest the
  old way,
- a gateway that passes calls and events of another server on,
- a server with a fan-out of its own, such as a chat whose rooms are not known
  when it is compiled.

`Operations::fallback` does not fit them. Each of its calls is a task, so of 500
calls sent in a row two started before an earlier one (test on four threads), and
a reply cannot be put behind an event.

## Decision: the application is asked, it does not push

`OperationSocket::relay(operation, open)` gives every call without a registered
operation to one object of the application per connection, `Relay`.

- `call` gets the calls one after another as they arrive, on the connection's
  task. Access, deadline, limits and the session rule were applied before; they
  come from `operation`, as with a fallback.
- `poll_next` is the only source of its messages: events, answers, and the end of
  the connection, in one order. It is asked only when the network can take a
  message. The queue, what is joined in it and its bound have one owner. With a
  handle to push into there would be a second queue behind the application's, and
  nothing in it could be joined any more.
- A message is `EncodedText`, whose clones share their bytes.

`RelayedCall` is the application's half of a call and may be on any thread:

- **It may outlive the connection.** It keeps the call's admission, so limits
  stay honest and a shutdown waits for it. It holds nothing of the connection: its
  place and memory are free as soon as it has ended.
- **There is one end.** An answer, the deadline and the loss of the connection
  compete for one state, and the winner is what observers see. An answer made in
  time is not late because it waits to be sent.
- **No client waits for ever.** An answer that is dropped, before or after it was
  made, becomes an internal error.
- **Nothing reaches a later call.** Calls are told apart by a number of their own,
  not by the client's id. Messages bound to a call (`RelayedCall::message`) are
  discarded after its end.
- **Nothing reaches another client.** An answer returned on a connection the call
  did not come from ends that connection, unsent.
- A call past its deadline that the application still holds counts against the
  connection, or a client could collect them without limit.

Its admission to the operation ends when the answer is made, its place on the
connection when the answer is taken. A slow reader therefore uses up its own
connection only.

Long answers leave in parts, so replies of registered operations pass between
them; the relay's next message waits for the last part.

## Decision: a relay may not be ready

Added 2026-12-27. `call` cannot say "not now". A gateway in front of a slower server
had to keep every call it was given, outside of all limits. `Relay::poll_ready` is
asked before each call; until it is `Ready` the call waits with the connection.

- *The next call is held, not the reading.* Stopping to read at once would also stop
  pongs, and the cancellation of the very call the relay is busy with. So small
  messages are read on until 16 KiB wait behind the first call. With large ones that
  is one more message. After it nothing is read, and TCP slows the client down.
- What waits has passed every check, holds its place in the limits, is charged like
  any received message and has its deadline from its arrival. Cancelled, late or
  overtaken by the end of the connection, it is answered here and the relay never
  hears of it.
- `Ready` is followed by the call at once. A relay may therefore reserve a place in a
  channel in `poll_ready`.
- *The window can be full while nothing is read.* The confirmation may then be behind
  the unread call, and the relay may wait for its own messages to leave. After
  `send_timeout` reading goes on and new calls of the relay are refused with
  `connection_capacity_exceeded` until the confirmation is found. Those
  `send_timeout` are given once until the client confirms more. Otherwise calls that
  run into their deadline just before would keep a client that confirms nothing.
- While nobody reads, no time is counted against the client, neither for a pong nor
  for a message that has half arrived or waits for memory. Such a message leaves the
  queue for memory until reading goes on: in it, it would hold up other connections
  for as long as the relay is busy.

Holding back large frames in the native reader was considered and rejected: one TCP
read can bring a small call and the header of a large one, so the large one is let in
before the first is known.

## Decision: a window confirmed by pings

`TCP_NOTSENT_LOWAT` bounds what this machine holds. A proxy, a tunnel or a mobile
network behind it takes megabytes. `OperationSocket::max_in_flight(bytes)` sends
a WebSocket ping after each quarter of the window; a pong confirms all that was
sent before its ping. When the window is full nothing new is taken from replies,
feeds or the relay, and each does what it does for a slow client.

- Every WebSocket client answers pings by itself; no message format changes.
- Errors of refused calls pass, because reading stops at 16 of them and the
  confirmations could not be read.
- With data on its way, a pong may take as long as that data needs at
  `ConnectionPolicy::min_bytes_per_second`, 16 KiB unless set. Otherwise a slow
  client would fail the heartbeat for being slow.
- A message that is arriving and waits for memory passes a full window as well:
  finished replies may hold that memory, and the confirmations are behind it.
- It is off unless asked for: one client gets at most a window per round trip.

Measured in the test `a_proxy_that_collects_holds_no_more_than_the_window`: 800 KB
of events through a local proxy that takes everything and passes on 400 KB per
second, and then one short call. Its reply took 2.49 to 2.54 s without a window and
0.13 to 0.14 s with one of 32 KiB (three runs, debug build, no real network).

A pong proves that the client's end read the bytes, not that the page handled
them. A proxy that answers pings itself makes the window useless.

## Limits

- The order holds among the calls and messages of the relay. A name that becomes
  a registered operation leaves it: its replies can overtake the relay's events.
  Move names whose replies must follow events last.
- Refusals, deadline errors and errors for lost answers are not part of the order.
- The application's queue is not part of `RealtimeCapacity`. `poll_next` being asked
  again says that the last message was handed to the socket completely or discarded,
  so a relay can count for itself. Bytes in the system's buffers are not known; a
  window bounds them.
- A long answer that has begun goes on while a known caller signs in again. Everything
  else of the relay waits for that reply.
- During a shutdown `Pending` from a relay means that nothing is left. One that
  answers `Pending` and wakes itself with messages still queued loses them. The
  channels of Tokio do this to share a thread fairly; they are exempted here.
- What a client sends while its pong is behind it earns the time it takes at the
  slowest accepted pace, and never more than has passed. One that sends less than that and
  confirms nothing is closed.
- Relayed names appear neither in the contract nor in generated clients.
- `Call::finish` works for a relayed call until it is answered. A job that has to
  survive the connection from the start uses `AppTasks::spawn_admitted`.

## Alternatives not chosen

- **An ordered fallback**: `in_order` for everything lets one slow call hold up
  the rest, and still has no order with events.
- **The raw socket**: gives up limits, ids, deadlines and observation.
- **Confirmation in the message format**: works through every proxy, but every
  client would have to be changed.
