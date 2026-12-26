# What compressing WebSocket messages would cost

For [ADR 0039](../../adr/0039-websocket-compression.md). Nothing of this is in the
package. [deflate_cost.rs](deflate_cost.rs) deflates generated JSON events with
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

## Reading it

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

A package with `flate2 = { version = "1.1.11", default-features = false, features
= ["rust_backend"] }`, or `["zlib-rs"]` and a package feature `zrs`, and this
file as `src/main.rs`; `cargo run --release`.
