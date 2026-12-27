# What compressing WebSocket messages costs

For [ADR 0039](../../adr/0039-websocket-compression.md). First the finished
implementation, then what its choices rest on. Everything was measured on one
machine under other load; arms alternated, and percentages are the median of pairs
with the smallest and largest.

## A server that compresses nothing

Servers built from the commit before (`6051bc1`), from this one without the feature
(`off`), and with it compiled in but not used (`on`), driven by the same program.
`live_cost`, 6 rounds of 3 s, load average 3.89 to 4.96, CPU of the server for each
delivered event:

| Receivers | Bytes | before µs | off µs | on µs | off against before | on against before |
|-|-|-|-|-|-|-|
| 1 | 93 | 27.16 | 26.85 | 27.28 | -1.8 % [-2.7, +2.6] | +0.3 % [-1.7, +3.9] |
| 1 | 1721 | 37.54 | 37.11 | 37.33 | -0.9 % [-9.9, +4.9] | +0.3 % [-3.8, +2.5] |
| 100 | 93 | 17.73 | 17.75 | 17.81 | -0.1 % [-5.5, +8.1] | +1.3 % [-3.6, +2.8] |
| 100 | 1721 | 21.23 | 21.09 | 21.35 | -0.7 % [-5.0, +7.3] | -0.3 % [-1.4, +3.2] |
| 1000 | 93 | 37.85 | 37.33 | 38.51 | -1.8 % [-4.6, -0.1] | +1.4 % [-3.8, +2.6] |
| 1000 | 1721 | 28.75 | 28.75 | 28.45 | -0.2 % [-2.3, +4.0] | -1.0 % [-3.6, +4.7] |

`call_cost`, 8 rounds of 3 s, 32 connections, load average 4.96 to 8.95, CPU for
each call:

| Calls at once | before µs | off µs | on µs | off against before | on against before |
|-|-|-|-|-|-|
| 16 | 7.11 | 7.10 | 7.14 | -0.1 % [-2.4, +0.9] | +0.8 % [-2.5, +2.1] |
| 1 | 22.39 | 22.70 | 22.49 | +1.2 % [-0.1, +2.7] | +0.8 % [-2.0, +1.8] |

No difference can be told from the noise.

## A feed that is compressed

`compression_cost compare 6 3`, load average 7.73 to 1.29. `declined` says no to the
client's offer, `agreed` says yes and compresses nothing, `compressed` compresses the
feed. The times end when the client has inflated the event.

| Receivers | Events/s | Arm | Bytes sent | CPU µs/delivery | p50 µs | p99 µs | RSS KiB | CPU against declined |
|-|-|-|-|-|-|-|-|-|
| 1 | 200 | declined | 1779 | 56.62 | 58 | 135 | 6706 | |
| 1 | 200 | agreed | 1779 | 61.37 | 61 | 137 | 6772 | +6.4 % [-0.7, +15.2] |
| 1 | 200 | compressed | 559 | 91.20 | 95 | 178 | 7206 | +60.1 % [+49.7, +69.1] |
| 100 | 100 | declined | 1779 | 17.37 | 127 | 560 | 11014 | |
| 100 | 100 | agreed | 1779 | 17.60 | 133 | 612 | 10966 | -0.8 % [-10.6, +13.4] |
| 100 | 100 | compressed | 561 | 18.76 | 174 | 752 | 11272 | +10.0 % [-5.6, +14.1] |
| 1000 | 20 | declined | 1777 | 15.93 | 2192 | 4786 | 48392 | |
| 1000 | 20 | agreed | 1777 | 15.99 | 2198 | 5033 | 48584 | +0.1 % [-3.7, +6.3] |
| 1000 | 20 | compressed | 560 | 15.38 | 2224 | 5336 | 46440 | -3.3 % [-8.9, -0.2] |
| 1 | 50 | declined | 72080 | 487.15 | 486 | 639 | 12156 | |
| 1 | 50 | agreed | 72088 | 493.10 | 493 | 643 | 12186 | +0.2 % [-3.0, +3.9] |
| 1 | 50 | compressed | 17669 | 1170.28 | 1267 | 1520 | 14696 | +139.9 % [+129.6, +144.6] |
| 100 | 20 | declined | 72087 | 79.81 | 663 | 2427 | 18014 | |
| 100 | 20 | agreed | 72082 | 79.78 | 662 | 2460 | 18090 | +0.7 % [-4.1, +1.5] |
| 100 | 20 | compressed | 17671 | 40.92 | 1615 | 2195 | 20246 | -48.5 % [-50.3, -46.0] |
| 1000 | 4 | declined | 72097 | 84.97 | 11553 | 25303 | 63708 | |
| 1000 | 4 | agreed | 72094 | 84.36 | 11163 | 24134 | 63740 | -1.3 % [-5.1, +2.7] |
| 1000 | 4 | compressed | 17679 | 30.35 | 5161 | 10117 | 68810 | -64.3 % [-65.8, -62.7] |

The CPU of a delivery includes its share of publishing and compressing. A single
receiver pays for all of it, so compression costs CPU there and pays only on a line
that is slower than the server. With many receivers of large events it saves CPU,
because the kernel copies less. On loopback the median of 100 receivers comes later:
the first has to compress before anybody gets the event.

Idle connections, `compression_cost idle 1000`, resident memory for each, three
pairs:

| Arm | Idle KiB | After a reply of 30,000 characters each |
|-|-|-|
| declined | 36.8, 36.8, 36.8 | 53.6, 53.7, 53.7 |
| compressed | 36.8, 36.9, 36.8 | 42.9, 43.0, 42.9 |

## Input made to be slow

Why the backend is `zlib-rs`: 16 KiB that any client may send, and what they cost.

| Input | miniz_oxide | zlib-rs |
|-|-|-|
| empty blocks with fixed codes | 23,943 µs | 180 µs |
| empty blocks with codes of their own | 1,904 µs | 446 µs |
| empty stored blocks | 39 µs | 29 µs |
| 16 MiB of one letter | 1,061 µs | 652 µs |

## Level

`zlib-rs`, generated JSON, each message alone, the best of 200 passes:

| Bytes | Level 1 | Level 3 | Level 4 | Level 6 |
|-|-|-|-|-|
| 213 | 77.0 %, 0.9 µs | 66.2 %, 4.4 µs | 66.2 %, 4.4 µs | 66.2 %, 4.4 µs |
| 1024 | 53.5 %, 2.2 µs | 40.1 %, 8.7 µs | 40.1 %, 8.8 µs | 39.8 %, 9.0 µs |
| 16384 | 42.9 %, 27.2 µs | 28.2 %, 76.5 µs | 27.0 %, 99.8 µs | 26.3 %, 123.7 µs |
| 32768 | 42.0 %, 61.4 µs | 28.0 %, 177.8 µs | 26.4 %, 224.1 µs | 25.6 %, 335.3 µs |

Level 4 is used, for pieces of 32 KiB.

## Before the decision: once, or for each receiver

[deflate_cost.rs](deflate_cost.rs) deflates generated JSON events with
`flate2` 1.1.11, single-threaded, the best of 7 passes. "Alone" starts each
message with an empty context, so the result can be shared by all receivers.
"With history" keeps one context per connection.

`miniz_oxide`, the default backend of `flate2`, pure Rust:

| Bytes | Level | Alone | With history | Deflate µs | Inflate µs | Copy µs |
|-|-|-|-|-|-|-|
| 163 | 1 | 79 % | 42 % | 5.56 | 3.27 | 0.016 |
| 163 | 6 | 79 % | 34 % | 7.97 | 3.24 | 0.017 |
| 520 | 1 | 57 % | 37 % | 7.45 | 4.31 | 0.044 |
| 520 | 6 | 55 % | 28 % | 10.42 | 4.23 | 0.040 |
| 1042 | 1 | 46 % | 35 % | 9.50 | 5.40 | 0.089 |
| 1042 | 6 | 43 % | 26 % | 14.31 | 5.14 | 0.093 |
| 4112 | 1 | 36 % | 33 % | 19.88 | 11.15 | 0.291 |
| 4112 | 6 | 31 % | 24 % | 44.24 | 9.94 | 0.306 |
| 16400 | 1 | 33 % | 32 % | 61.53 | 34.22 | 0.856 |
| 16400 | 6 | 26 % | 23 % | 239.94 | 28.67 | 0.883 |
| 65549 | 1 | 32 % | 32 % | 226.39 | 127.84 | 3.090 |
| 65549 | 6 | 24 % | 23 % | 1487.00 | 102.36 | 3.162 |

`zlib-rs`:

| Bytes | Level | Alone | With history | Deflate µs | Inflate µs | Copy µs |
|-|-|-|-|-|-|-|
| 163 | 1 | 98 % | 32 % | 2.46 | 0.51 | 0.020 |
| 163 | 6 | 79 % | 27 % | 6.65 | 1.45 | 0.023 |
| 520 | 1 | 71 % | 37 % | 3.60 | 1.04 | 0.047 |
| 520 | 6 | 55 % | 28 % | 10.13 | 2.18 | 0.051 |
| 1042 | 1 | 57 % | 37 % | 5.02 | 1.72 | 0.095 |
| 1042 | 6 | 43 % | 25 % | 13.60 | 3.03 | 0.107 |
| 4112 | 1 | 43 % | 37 % | 12.46 | 5.21 | 0.320 |
| 4112 | 6 | 31 % | 23 % | 33.87 | 6.69 | 0.344 |
| 16400 | 1 | 39 % | 37 % | 41.23 | 18.85 | 0.952 |
| 16400 | 6 | 26 % | 23 % | 139.32 | 19.13 | 1.011 |
| 65549 | 1 | 38 % | 37 % | 167.57 | 71.92 | 3.423 |
| 65549 | 6 | 23 % | 22 % | 763.45 | 62.00 | 3.158 |

Memory of one context, held for as long as the connection keeps history:

| Backend | Compress | Decompress |
|-|-|-|
| miniz_oxide | 319,326 bytes | 43,296 bytes |
| zlib-rs | 380,032 bytes | 47,552 bytes |

### Reading it

- Compressing for each receiver instead of once multiplies the deflate column by
  the number of receivers. The copy column is what a receiver costs when the
  bytes are shared.
- Below about 1 KiB a message without history shrinks little for its time.
- History pays off most for small messages, and takes about ten times the memory
  of an idle connection.

Limits: generated events, not recorded ones; no network, TLS or browser; one
machine under other load (load average 2.97 to 2.63). The backends alternated,
two runs each; the tables show the first, the second agreed closely.

## Repeat

The first parts: the head of
[compression_cost.rs](../../../examples/auction/examples/compression_cost.rs) has the
commands. For the comparison with the commit before, the driver of `live_cost` and
`call_cost` was changed to start the server of another build.

The last part: a package with `flate2 = { version = "1.1.11", default-features = false, features
= ["rust_backend"] }`, or `["zlib-rs"]` and a package feature `zrs`, and this
file as `src/main.rs`; `cargo run --release`.
