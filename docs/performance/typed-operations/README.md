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
reply memory or long replies in parts.

## Runtime

32 connections, short chat messages. Load average 4.73 before and 8.43 after.
CPU is server time per call; the change is the median of the paired rounds with
their range.

| Arm | Calls/s | CPU us/call | p50 us | p99 us | RSS KiB | CPU change |
|-|-|-|-|-|-|-|
| WebSocket, 16 calls in flight, by hand, 350 names | 399538 | 9.73 | 1217 | 3009 | 9660 | |
| the same, operations | 621106 | 6.34 | 804 | 1513 | 9156 | -34.9% [-36.1, -33.7] |
| WebSocket, one call at a time, by hand | 171950 | 22.19 | 180 | 416 | 9484 | |
| the same, operations | 186323 | 20.49 | 168 | 367 | 8082 | -8.3% [-8.7, -6.3] |
| HTTP route, no operations installed | 158103 | 24.84 | 200 | 386 | 7514 | |
| the same route, 350 operations unused | 156266 | 25.01 | 201 | 397 | 7780 | +0.6% [-3.0, +1.6] |
| HTTP operation beside that route | 149423 | 26.34 | 212 | 409 | 7986 | +6.4% [+3.7, +9.6] |

- One registered operation and 350 cost the same per call: 6.36 and 6.34 us.
- A call inside the process takes 613 ns with one operation and 610 ns with 350.
- Registering and checking 350 operations takes 0.06 ms.

### Why the busy connection is cheaper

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

## Limits of this evidence

- One machine and short messages. No TLS, proxy, slow clients or long run.
- RSS is one reading after the load, not a sampled peak.
- The generator of the leaf crates was a throwaway script and is not kept here.
- The driver runs on the same machine; the latencies include its own delay.
