# E2 byte measurement contract

This protocol is declared before the measured runs. It supplements, and does not
replace, the existing PRODUCT-TARGETS request and optional-feature lanes.

## Active native/APIKit comparison

The release `quickstart` example `byte_streams_bench` starts an owned loopback
listener in one of two explicit configurations: native Axum/Tokio primitives or
APIKit over the same native transport. Both use two runtime threads, 64 admitted
transfers, finite ten-second lifetimes, 16 MiB total payload ceiling, 64 KiB
producer frames, 128 KiB local buffers, and separate HTTP/realtime aggregate
pools. The unscoped tenant bucket is bounded as well. The finite generated
download and SHA-256/echo task is deliberately public; real verified identity,
tenant/object authorization and failure acceptance belong to the reference
application and regression tests, not to this runtime benchmark.

The native deterministic producer knows its length by construction; it retains
native permits through the HTTP body and its emitted Bytes. It does not call
APIKit upload/download or request coordinator code. This comparator measures
the specified successful tasks, not every APIKit metadata/failure capability.
Both modes use one executable to isolate active runtime behavior from binary
layout. Disabled/enabled-unused source and process evidence stays a separate
lane through the existing benchmark feature-forwarding and idle tooling.

`run_byte_streams.py` runs independent Python native HTTP and maintained
WebSockets clients. It can address only the loopback listener created by its
owned child. Every byte/message and upload digest is checked. Downloads use
64 KiB and 1 MiB known/unknown bodies, uploads use the same payloads with native
chunked transfer, and WS echoes use 4 KiB and 64 KiB messages. Each scenario
gets fresh servers, eight warmup operations per connection, four concurrent
clients and three balanced-order trials of 256 completed operations by default.
Failures are retained, never silently retried into acceptance.

Report useful payload throughput, operations/sec, first-byte/complete-message
latency, end-to-end P99, server-only CPU ticks per useful byte, startup/peak/
post-load RSS, threads and descriptors. HTTP client reads are bounded and verify
the complete representation. WS latency ends on a complete native message,
not the first network octet. Report sampled RSS separately from exact native
heap-allocation accounting and logical reserved byte capacity.

DHAT runs separately with four warmups and matched N/2N operations (default
32/64) for unknown HTTP downloads, chunked uploads and binary echo. Preserve
the native profiler output, validate its accounting, and report the marginal
allocation blocks/bytes plus peak and exit-live memory. Never use instrumented
time as latency/CPU evidence. No new Rust global allocator or unsafe code is
introduced for measurements.

The runner records the binary SHA-256, compiler, source revision, actual product
file hashes, harness identity and CPU affinity. Server affinity is applied with
`taskset` before exec and every initial runtime thread mask is checked after
listener startup. The recorded campaign selects 512 operations per scenario
(four clients, three trials); a 16-operation smoke check during concurrent builds
is only harness verification and is excluded from cost comparisons. Shared-host loopback results
are observations, not production or product-threshold acceptance. Keep failed
attempts and their precise source identity. Do not reinterpret an old report
schema or lower the existing performance limits after seeing measurements.

## Cost decomposition (v2, opt in)

Build and run from the workspace root on Linux with Python websockets 16:

```sh
cargo build --release --locked -p quickstart --example byte_streams_bench --features byte-streams
python benchmarks/run_byte_streams.py --decompose \
  --binary target/release/examples/byte_streams_bench \
  --out /tmp/e2-observation --trials 4 --requests 1024 \
  --valgrind "$(command -v valgrind)" --allocation-count 64
```

Omit the last line for timing alone. Use a fresh output directory per run.
Without `--decompose`, the two-mode v1 protocol, tick clock and original
comparison remain in force. V2 rotates all four modes through each ordinal
position every four trials. Its additional comparisons use ratios of medians.
CPU comes from the Linux process CPU clock, sampled across all server threads
outside warmup. Raw process ticks are still reported. DHAT may observe zero
marginal blocks and bytes for a plain echo that forwards received Bytes. No
percentage is defined with a zero denominator.

| Mode | Public successful operation and incremental work |
|---|---|
| plain | Direct Axum stream, SHA-256 or binary echo. Same client, payload limits, frame sizes and socket policy. No tenant or retained-byte accounting. Loopback only. |
| native | Historical bounded control. Separate global and tenant permits, retained byte ownership, transfer deadlines, shutdown and direct socket echo. |
| matched | Native plus fresh UUID and root trace headers on success and WS upgrade. Two bounded application channels for WS with the same queue depth, copy policy and window. |
| apikit | Actual managed API routes, context extensions, request coordination, generic producer validation and managed realtime lifecycle. |

The matched workload is scoped to one public tenant, no incoming trace, one
in-flight echo per client and a finite successful producer. The first heartbeat
is later than the lifetime. Idle and send limits cannot precede that lifetime
in this fixture. Warmup checks correlation header shapes on matched and APIKit
responses. There is no claim of equivalent failure handling, parent propagation,
adversarial producer EOF detection, independent background senders or credential
expiry. HTTP plain and native producers also differ in how frames are generated.
Differences estimate **bundles** of work. They cannot identify a single lock,
copy or timer in isolation. Keep the historical native comparison visible and
apply the original PRODUCT-TARGETS limits without changes.

## Ownership comparisons

Use the release executable and command above with either option below.
Run six trials for a full rotation. Each campaign retains all four v2 controls
and adds two modes. Use a separate empty output directory per campaign.

| Option | Workload | Matched Axum and APIKit variants |
|---|---|---|
| `--borrowed-upload` (v3) | 64 KiB and 1 MiB SHA-256 upload | `matched-borrowed`, `apikit-borrowed` |
| `--forward-binary` (v4) | 4 KiB and 64 KiB binary WebSocket echo | `matched-forward`, `apikit-forward` |

Both upload variants reserve a chunk once and digest each native slice
synchronously. Both forwarding variants compact once on ingress, retain
the byte charge through the two queues and return the same bytes. The
matched handler uses a shared Bytes owner. APIKit carries a separate permit
beside a uniquely owned payload until a consumer asks for retained Bytes.
These measurements compare those specific implementations. Plain echo
omits both queues and byte accounting. Its marginal heap slope may be zero.

Compare each new mode to its own historical strategy and to the other
implementation using the same strategy. Use per-trial pairs for confidence
intervals. The runner's summary percentages are ratios of marginal medians.
Do not interpret them as paired statistics. DHAT remains a separate 64/128
diagnostic when invoked with `--allocation-count 64`. Repeat independently
and rotate the order of the compared modes before claiming a difference.

With `--valgrind`, add `--allocation-trials 6` to rotate six independent
N/2N pairs. For both strategies the runner records the median of the
within-trial percentage changes against the matched strategy. At six or
more pairs it reports a 95% percentile interval from 10,000 paired bootstrap
draws (seed 52). A nonpositive reference has no percentage result.
