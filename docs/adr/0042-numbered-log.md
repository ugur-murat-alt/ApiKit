# ADR 0042: The numbered log below a feed is public

- Status: accepted, implemented (`live`)
- Date: 2026-12-27
- Extends: [ADR 0038](0038-live-streams.md), [ADR 0040](0040-ordered-relay.md)
- Guide: [LIVE](../LIVE.md#events-you-distribute-yourself)
- Measurements: [live-streams](../performance/live-streams/README.md#what-an-append-to-a-log-costs)

## Problem

A server behind a `Relay` distributes its events itself: a chat with rooms that
are not known in advance, a gateway, a server with its own message format. It still
has to number the events, keep the newest within a bound and tell a client that
returns what it missed. `Feed` does exactly this, but

- its events can be read only by following it, on its own place in the line,
- it writes the text of each event itself,
- it reserves room for its largest possible event. With events of up to 16 MiB
  three feeds use up 64 MiB,
- one event at a time is published, and one that cannot be encoded takes its number
  and ends the followers.

So such servers wrote the same ring, budget and resumption rules again.

## Decision

`Live::log` opens a `Log<T>`: numbers, bounds and resumption for values of the
application. It does not encode, has no followers and wakes nobody. `Feed` keeps its
events in the same structure, so there is one implementation of the accounts.

- **An append is a function that gets the next number.** Values usually contain
  their number, so it has to be known before they are made, and nobody else may get
  the same. The function runs under a lock that only other appends to this log wait
  for. What it pushes is put aside and becomes visible as a whole when it succeeds;
  after an error or a panic nothing has changed.
- **Two locks for each log.** Readers, and other logs that need room, never wait for
  the application's function. The states of two logs are never locked together.
- **No room is not an error.** The event takes its number and is not kept, and
  neither is anything before it: a gap inside the kept events would have to be
  explained to every reader. The application can still send it to those that are
  connected.
- **The application says what a value counts.** Only it knows what a value shares
  with others, or which second form of it will exist.
- **Reasons are the same as for a feed**: `Restart` is one type for both. An event
  larger than the bytes a reader asked for is another matter, because the position is
  good; `ReadError::TooLarge` names it.
- **Dropping the log ends it.** Its share is free at once, not when the last snapshot
  has let go of it. There is no closed state that every append would have to handle.

### Who gives way

`Share::Own` stays the default and keeps the promise of ADR 0038: nobody loses an
event to somebody else. In a server whose logs all belong together it lets logs at
rest hold the memory that those in use need. `Share::OldestFirst` drops the oldest
event of all instead.

- **A reservation holds under both rules.** Without it, one busy log could end the
  followers of any feed that were woken and have not read yet. A feed therefore never
  loses its newest event to others. A log reserves nothing unless told to, and can
  then lose everything.
- An append adds first and makes room afterwards, one log at a time. The bound is
  exceeded meanwhile, by what all threads add at that moment. The other order would
  hold the locks of two logs together.
- Who can give bytes and who can give events is kept apart. In one list a search for
  bytes would visit every log at rest that has only small events.
- An event that could not fit even if everybody gave everything beyond their
  reservations takes nothing from anybody.

The number of events can be bounded beside their bytes: many tiny ones cost more in
bookkeeping than in content.

## Alternatives not chosen

- **`publish_encoded` and `read` on `Feed`**: its followers rely on the head the
  package writes, and on one event being one message. A foreign text breaks both.
- **`append(values)` with numbers returned**: the text would have to be made before
  its number is known, or changed after it was numbered.
- **An application's own rule for who gives way**: it would run inside the accounts of
  all others. A reservation and two rules cover what was asked for.
- **Values as `Arc<T>` inside**: no `T::clone` under a lock, but another allocation and
  indirection for values that are nearly always shared already. The rule is written
  down instead.
- **`close()`**: the owner drops it.

## Consequences

- `LiveLimits` has two more fields, `max_events` and `share`. Written without
  `..LiveLimits::default()` it has to name them.
- Logs count as feeds in `max_feeds`, snapshots and metrics.
- The function of an append must not take a lock that is held around another append
  to the same log. An append to the same log from inside panics instead of waiting for
  ever; appends to other logs from inside need one order in the whole program.
- Values are dropped by whichever call needs their room, under `OldestFirst` also by one
  to another log or feed. A panic in their `Drop` comes out there, after the call has done
  its work.
- Under `OldestFirst` with a full budget all threads that append meet at one lock.
