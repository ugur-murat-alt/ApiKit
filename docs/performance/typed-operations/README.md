# Cost of typed operations

Date: 2026-12-26. Machine: the maintainer's Linux workstation, 16 logical
processors, not quiet; the load average is recorded with each run. Program:
[call_cost](../../../examples/auction/examples/call_cost.rs).

```sh
cargo build --release -p apikit-auction --example call_cost
target/release/examples/call_cost compare 8 3
target/release/examples/call_cost dispatch
```

`compare` needs Linux (`taskset`, `/proc`). Each arm is its own server process on
four fixed cores. The arms of one group take turns for eight rounds of three
seconds, every arm in every position. Only complete, checked replies count.

"By hand" is one Axum WebSocket handler with what this layer also does:
concurrent calls, a deadline, cancellation, limits, a heartbeat and error
replies. It has no panic isolation, authorization, input rules, drain, bounded
reply memory or long replies in parts. Both read with a 16 KiB buffer.

The first edition of this page left the hand-written server at the WebSocket
library's default of 128 KiB, which is cleared for every read. That made it
slower than it has to be, and one call at a time looked 8.3% cheaper here
although it is 11.6% more expensive. The runtime table was measured again.

## Runtime

32 connections, short chat messages. Load average 2.06 before and 7.99 after.
CPU is server time per call; the change is the median of the paired rounds with
their range.

| Arm | Calls/s | CPU us/call | p50 us | p99 us | RSS KiB | CPU change |
|-|-|-|-|-|-|-|
| WebSocket, 16 calls in flight, by hand, 350 names | 435447 | 8.95 | 1118 | 2719 | 7470 | |
| the same, operations | 600464 | 6.55 | 830 | 1575 | 9342 | -26.8% [-28.2, -24.1] |
| WebSocket, one call at a time, by hand | 200608 | 18.90 | 156 | 394 | 6546 | |
| the same, operations | 181728 | 21.04 | 173 | 420 | 8192 | +11.6% [+10.0, +13.4] |
| HTTP route, no operations installed | 158224 | 24.71 | 199 | 382 | 7548 | |
| the same route, 350 operations unused | 158832 | 24.71 | 199 | 380 | 7858 | -0.1% [-1.8, +2.3] |
| HTTP operation beside that route | 148258 | 26.62 | 213 | 408 | 7948 | +7.9% [+2.6, +10.9] |

- One registered operation and 350 cost the same per call: 6.55 us for both.
- A call inside the process takes 613 ns with one operation and 610 ns with 350.
- Registering and checking 350 operations takes 0.06 ms.

### Why the busy connection is cheaper

These figures are from the first edition, against the slower hand-written server.
The first version was 18.1% [+12.3, +23.9] more expensive than the hand-written
one, beyond the 15% limit of [PRODUCT-TARGETS](../../PRODUCT-TARGETS.md). Counting
system calls and allocations showed two causes:

| Per call, 16 in flight | By hand | First version | Now |
|-|-|-|-|
| `sendto` calls | 0.368 | 0.422 | 0.132 |
| Bytes of the call's task | 512 | 2304 | 1280 |

The connection now lets ready calls run once before it writes to the network, so
replies that finish together leave together. It sets no timer and does nothing
when no other call is running; with one call at a time the number of writes is
unchanged. Most of the advantage is this batching. A hand-written server that
does the same would gain it too, so this is not a claim that the layer is faster
than Axum.

## Compile time

A leaf crate with 350 operations, each with its own input and output type;
dependencies already built, incremental compilation off. `serde` is a
hand-written match without schemas, `schema` adds a JSON schema per type.

Median of three alternating rounds, in seconds. One-minute load average at the
start of the rounds: 2.77, 2.65 and 3.06.

| Leaf crate | `check` | `build` | `build --release` | Release binary, bytes |
|-|-|-|-|-|
| `serde` | 4.56 | 8.60 | 27.37 | 5600824 |
| `schema` | 5.67 | 10.98 | 29.32 | 7669848 |
| operations | 5.75 | 11.37 | 38.29 | 9597912 |

In `check` and a debug build nearly all of the extra time belongs to the
schemas. In a release build the layer itself is the larger part: every function
gets its own decoding, input check and future behind one erased interface.

## Connections of a default server

[connections](../../../examples/auction/examples/connections.rs) opens
WebSockets to the unchanged auction example until one is refused. "Before" is
commit `f926691`, where each connection reserved its whole window at the
handshake. Three alternating runs each; the figures are the median. Load average
5.87 before the first run.

| | Before | Now |
|-|-|-|
| Accepted connections | 31 | 128 |
| Refused by | bytes per tenant | connections of the route |
| Resident memory per idle connection | 38 KiB | 31 KiB |
| Resident memory per connection after a message of 15 KB on each | 69 KiB | 57 KiB |

Counting memory as it is used costs a call nothing measurable. Server CPU per
call, old and new build beside each other, twelve rounds of two seconds, load
average 8.75 before and 12.87 after:

| | Before | Now | Change |
|-|-|-|-|
| 16 calls in flight | 7.61 us | 7.34 us | -1.8% [-10.5, +4.9] |
| One call at a time | 22.92 us | 22.78 us | -1.8% [-14.4, +8.8] |

The machine was busy, so a difference of a few percent would not be visible.

## Limits of this evidence

- One machine and short messages. No TLS, proxy, slow clients or long run.
- RSS is one reading after the load, not a sampled peak.
- The generator of the leaf crates was a throwaway script and is not kept here.
- The driver runs on the same machine; the latencies include its own delay.
