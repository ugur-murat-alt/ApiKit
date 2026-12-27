# Cost of live streams

Date: 2026-12-26. Machine: the maintainer's Linux workstation, 16 logical
processors, not quiet; the load average is recorded with each run. Program:
[live_cost](../../../examples/auction/examples/live_cost.rs).

```sh
cargo build --release -p apikit-auction --example live_cost
target/release/examples/live_cost compare 6 3
target/release/examples/live_cost publish
target/release/examples/live_cost slow
```

## Beside two servers written by hand

- `queues`: one queue per connection, and each connection encodes its own
  messages.
- `shared`: encoded once, handed on by `tokio::sync::broadcast`.
- `live`: this package, with a full replay log of 1024 events.

The first two do not number events, resume, bound memory in bytes or check
access. All three read with a 16 KiB buffer. The arms take turns for six rounds
of three seconds, every arm in every position, and every receiver has to get at
least nine tenths of the expected events. CPU is server time per delivered
event; the change is the median of the paired rounds with their range.

Load average 2.84 before and 7.51 after.

| Receivers | Events/s | Bytes | Arm | CPU us/delivery | p50 us | p99 us | RSS KiB | CPU of `live` against it |
|-|-|-|-|-|-|-|-|-|
| 1 | 1000 | 93 | queues | 24.25 | 33 | 72 | 5714 | +9.4% [+3.5, +14.2] |
| | | | shared | 24.70 | 33 | 71 | 5618 | +8.1% [+3.0, +13.5] |
| | | | live | 26.75 | 32 | 66 | 7516 | |
| 1 | 1000 | 1721 | queues | 30.19 | 38 | 78 | 5702 | +24.3% [+18.8, +59.4] |
| | | | shared | 29.47 | 39 | 78 | 5736 | +26.2% [+20.9, +41.9] |
| | | | live | 37.29 | 35 | 72 | 10866 | |
| 100 | 200 | 93 | queues | 20.02 | 322 | 881 | 7642 | -14.8% [-21.1, -9.5] |
| | | | shared | 19.39 | 316 | 939 | 7568 | -9.9% [-13.8, -5.6] |
| | | | live | 17.26 | 281 | 702 | 10122 | |
| 100 | 200 | 1721 | queues | 21.87 | 334 | 908 | 7652 | -6.0% [-9.9, -3.2] |
| | | | shared | 18.92 | 301 | 828 | 7640 | +7.7% [+6.5, +12.1] |
| | | | live | 20.45 | 308 | 782 | 13136 | |
| 1000 | 50 | 93 | queues | 41.54 | 6878 | 13587 | 24630 | -15.4% [-18.9, -14.5] |
| | | | shared | 41.50 | 6914 | 13721 | 23610 | -14.9% [-20.3, -10.1] |
| | | | live | 35.47 | 5756 | 12085 | 33938 | |
| 1000 | 50 | 1721 | queues | 32.60 | 4117 | 12472 | 26260 | -14.5% [-16.9, -13.4] |
| | | | shared | 30.00 | 4087 | 12702 | 25228 | -7.1% [-9.3, -5.7] |
| | | | live | 27.88 | 3500 | 10603 | 37762 | |

- **Encoding once matters for large events.** Against `queues`, `shared` changes
  the CPU time by -13.5% [-15.7, -12.2] for 100 receivers of 1721 bytes and by
  -7.9% [-9.1, -7.4] for 1000. For 93 bytes and 1000 receivers it is +0.1%
  [-6.9, +2.3]: there the network writes are nearly all of the cost.
- **One receiver of large events misses the 15% limit** of
  [PRODUCT-TARGETS](../../PRODUCT-TARGETS.md); see the next section.
- **`live` uses more memory** in every row. The replay log is part of it.

## Where one receiver's extra cost comes from

Server CPU per event for one receiver of 1721 bytes, median, all runs pinned to
four cores. These runs use another driver than the table above, so compare only
within this one. Load average between 0.82 and 4.21.

| Events/s | Condition | `live` us | `shared` us |
|-|-|-|-|
| 1000 | four workers | 37.9 | 28.4 |
| 1000 | one worker | 36.7 | 32.5 |
| 1000 | four workers, cores kept from sleeping | 29.5 | 23.8 |
| 4000 | four workers | 14.6 | 14.0 |
| 10000 | four workers | 9.9 | 10.1 |

- **The work itself costs the same.** At 10000 events per second there is no
  difference. It appears when the server sleeps between two events and each one
  starts with cold caches: `live` runs more code and touches more memory per
  event (number, replay log, limits, access). This is concluded from the rates
  and the profile, which shows the time spread over `publish` and not in one
  place.
- **`shared` has two speeds** at 1000 events per second, about 22 and 32 us,
  with several workers. With one worker most of the difference is gone, so a
  part of it is where the scheduler happens to run the receiver.
- **What could be fixed was fixed.** The encoder now starts with the length of
  the last event instead of growing its buffer: 39.5 to 37.9 us at 1000 events
  per second and 15.1 to 14.6 at 4000. `TCP_NODELAY` and a replay log of 16
  events instead of 1024 changed nothing.

The row for 10000 events per second was measured before that change. With many
receivers the cost of `publish` is shared: `live` is the cheapest of the three
in three of the four such rows above.

## What `publish` costs its caller

The time inside `publish` for an event of one lot, median of 200, while all
followers sleep. Load average 7.51 before and 6.73 after.

| Followers | us |
|-|-|
| 0 | 5.37 |
| 1 | 6.22 |
| 100 | 12.41 |
| 1000 | 87.71 |
| 10000 | 2089.38 |

`publish` waits for no follower, but it wakes each one that sleeps. An
application that holds a lock while it publishes to many thousands holds it that
long.

## A slow link

300 KB/s and 160 ms round trip, 20 small events per second, 480 events measured.
"Large replies" are two replies of 1 MB always under way. Load average 6.73
before and 2.06 after.

| Large replies | Event p50 ms | Event p95 ms | Longest silence ms | Short reply median ms | Large bytes/s |
|-|-|-|-|-|-|
| none | 82 | 83 | 51 | 163 | 0 |
| on the same connection | 475 | 522 | 115 | 554 | 296956 |
| on a second connection | 297 | 299 | 55 | 379 | 296130 |

The first run of this measurement had an event p50 of 5018 ms and a short reply
median of 6727 ms on the same connection. The connection shared its turns
fairly, but the kernel had already taken megabytes that nothing could overtake.
It may now hold 32 KiB unsent (`TCP_NOTSENT_LOWAT`). On a fast local link,
replies of 1 MB were as fast and as cheap with that limit as without it, in three
alternating runs with one and with eight connections.

What remains is the queue on the way: the emulated router holds 64 KB, and
everything in it arrives first. Large transfers on a second connection are
better for events, because the server's own unsent bytes are not in front of
them.

## What an append to a log costs

Date: 2026-12-27. Program: [log_cost](../../../examples/auction/examples/log_cost.rs),
`log_cost 9`. 256 logs with 1000 events each; one append adds one event that counts 100
bytes and holds a number, so the time is the log's own. Threads append to all logs in
turn. Nanoseconds of a thread for each append, median of nine rounds; the difference is
the median of the paired rounds with their range. Load average 4.59 before and 4.82
after.

| Threads | What makes room | ns | Against room for all |
|-|-|-|-|
| 1 | nothing has to: room for all | 129 | |
| 1 | the log's own bound | 211 | +77 [+58, +87] |
| 1 | the full budget, `Share::Own` | 208 | +81 [+55, +93] |
| 1 | the full budget, `Share::OldestFirst` | 294 | +165 [+141, +176] |
| 4 | room for all | 223 | |
| 4 | the log's own bound | 310 | +86 [+64, +121] |
| 4 | the full budget, `Share::Own` | 315 | +92 [+72, +147] |
| 4 | the full budget, `Share::OldestFirst` | 2523 | +2298 [+2110, +2534] |
| 16 | room for all | 1240 | |
| 16 | the log's own bound | 513 | -726 [-779, -624] |
| 16 | the full budget, `Share::Own` | 626 | -593 [-649, -501] |
| 16 | the full budget, `Share::OldestFirst` | 14700 | +13459 [+13153, +13619] |

- **A full budget costs one thread less than 0.2 us**, and `Share::Own` costs about what
  a log costs that is full by itself.
- **Under `OldestFirst` threads that do nothing but append wait for each other** at the
  one lock that finds the oldest event. That is the worst case: a server encodes and
  sends between two appends.
- With 16 threads the row in which nothing has to make room is slower than those in which
  something does. The cause was not looked for; it is the only one whose memory grows.
- A log has no followers, so their number has no part in it.

Logs at rest cost those in use nothing. Two logs in use under `OldestFirst` with the
budget full, beside logs that have reserved more than they need, one thread, median of
nine rounds, same run:

| Logs at rest | `max_events` unset, ns | set, ns |
|-|-|-|
| 100 | 152 | 156 |
| 9000 | 155 | 155 |

`Feed` keeps its events in the same structure since then, and `publish` costs a little
more. An event of 60 letters, a full replay log, no follower, one core, 60 alternating
pairs of the versions before and after: 235 and 254 ns, +8.0% [-35.0, +28.8]; with
`latest_by` and 500 keys 274 and 308 ns, +12.1% [-1.5, +29.6]. Load average 7.80 before and
4.57 after. In four alternating pairs of `live_cost publish` with 0 to 10000 followers no
version was consistently faster.

## Limits of this evidence

- One machine, no TLS or proxy, no long run. The driver runs on the same machine
  and its own delay is part of every latency.
- The slow link is a model inside the driver: no loss, and the server's kernel
  only sees a peer that reads slowly. A real link with another router buffer
  gives other numbers.
- RSS is one reading at the end of the load, not a sampled peak.
- Server-sent events were tested but not measured.
