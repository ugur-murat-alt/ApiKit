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

## Decision: a window confirmed by pings

`TCP_NOTSENT_LOWAT` bounds what this machine holds. A proxy, a tunnel or a mobile
network behind it takes megabytes. `OperationSocket::max_in_flight(bytes)` sends
a WebSocket ping after each quarter of the window; a pong confirms all that was
sent before its ping. When the window is full nothing new is taken from replies,
feeds or the relay, and each does what it does for a slow client.

- Every WebSocket client answers pings by itself; no message format changes.
- Errors of refused calls pass, because reading stops at 16 of them and the
  confirmations could not be read.
- With data on its way, a pong may take as long as that data needs at 16 KiB per
  second. Otherwise a slow client would fail the heartbeat for being slow.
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
- The application's queue is not part of `RealtimeCapacity`.
- During a shutdown `Pending` from a relay means that nothing is left. One that
  answers `Pending` and wakes itself with messages still queued loses them. The
  channels of Tokio do this to share a thread fairly; they are exempted here.
- What a client sends while its pong is behind it earns the time it takes at 16 KiB
  per second, and never more than has passed. One that sends less than that and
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
