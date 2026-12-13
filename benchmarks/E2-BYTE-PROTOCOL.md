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
