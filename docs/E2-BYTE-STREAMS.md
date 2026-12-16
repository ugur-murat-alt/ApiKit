# E2 managed byte and live data

Source base: `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`.
This continuation started from PR #45 head
`225f1c6c70c892e710e4d3bef80ecc4bd883c720`, after the initially reviewed
`a13488edfcdface0c55e77f5bf61f69ea8e46f85`.

The implementation uses the existing request/connection owners and native
Axum/Tokio transport. Executed acceptance, source identities, failures and
measurement limitations are recorded in [the E2 evidence](verification/e2/README.md).
This is not production-readiness, online-revocation or performance-target acceptance.

The later [transfer cost follow-up](performance/e2-transfer-costs/README.md)
records post-integration ownership/socket changes, current measurements and
unmet numerical targets; the original E2 provenance above remains historical.

## Supported representations

| Surface | Implemented contract | Boundary |
| --- | --- | --- |
| HTTP upload | Optional `byte-streams`; opaque `application/octet-stream`, known or unknown length; `ByteUpload<N>` or `Api::route_upload` | Successful EOF is required before accepting a complete input. No content encoding, multipart/form-data or application record framing. |
| HTTP download | `ByteDownload::bytes`, `stream`, `stream_with_length`; native HTTP/1.1 and HTTP/2 | No range/resume support. Producer errors after headers terminate the body; they cannot replace its HTTP status. |
| WebSocket | `byte-streams,websocket`; explicit `WebSocketCodec::OpaqueBinary`, `BinaryWebSocketConnection` | Native binary message boundaries, fragmentation and control frames; HTTP/1 upgrade. JSON remains a separate explicit codec. |
| SSE | Existing `sse` feature, textual UTF-8 events | SSE is not a binary transport. |
| gRPC | Existing native Tonic/Prost framing and four RPC forms | Byte helpers do not intercept native status, trailers or protobuf bodies. |
| Tooling | Discovery, OpenAPI binary metadata, bounded CLI fixtures, native Rust HTTP/WS client | Generated Rust/TypeScript streaming SDKs are explicitly rejected before generation. |

The route's canonical `Contract` declares optional `request_bytes` and
`response_bytes`, each a `ByteStreamContract::new(total, chunk, buffer)`.
Total, native producer frame and retained working-buffer limits are distinct.
The chunk bound must fit both total and buffer, and one direction's buffer is
capped at 64 MiB. `Api::byte_capacity(ByteCapacityPolicy)` explicitly supplies
shared HTTP transfer and byte capacity. See the compiled
[reference application](../examples/quickstart/examples/byte_streams.rs).

A protected byte route requires an actual authenticator. Static validation
rejects disabled features, invalid capacities, incompatible JSON/byte schema
combinations, byte metadata on a realtime/gRPC route, bodyless success statuses,
and cache/idempotency policies attached to either byte direction. The sum of
request/response working windows must fit the configured tenant/global pool.
An unregistered helper or a response that disagrees with its declared byte
contract fails closed as `byte_contract_violation`.

## Ownership and capacity

The coordinator authenticates and authorizes before byte admission and domain
work. It reuses the installed `OperationContext`, original deadline,
`PrincipalContext`, cancellation and request lease. Successful response
EOF/error/drop stays with `ManagedBody`; no background stream worker, new
runtime or independent request deadline is introduced.

HTTP admission reserves the entire declared request plus response working
window, and a transfer slot, before invoking the handler. This prevents two
concurrent duplex transfers from each holding one direction while waiting for
the other's global capacity. Exhausted global/tenant capacity fails promptly
with 503. Capacity is shared across routes. Tenant buckets use the verified
`(IssuerId, TenantId)` pair; public or unscoped requests use a bounded common
bucket. A bounded cache reuses idle HTTP tenant capacity; new scopes evict only
entries with no live transfer or retained payload. HTTP and realtime have
separate explicit pools, so a long-lived
connection does not silently consume a short-request pool.

The upload body stores the native HTTP limit and byte budget together.
Response validation checks the producer before the coordinator places the
download budget inside the managed body. A thread can reuse one HTTP
extension map containing only the private producer marker. Each reuse
overwrites its chunk limit. No application extensions, credentials, headers,
payloads or capacity leases enter this slot.

Each directional body reserves local space **before polling the native source**.
A frame larger than the declared chunk or cumulative total fails terminally.
For retained HTTP chunks, native `Bytes` ownership is converted into a
sized boxed payload, reusing unique buffers when possible and compacting shared
or oversized views. `Bytes::from_owner` couples it to its reservation. A clone or slice
keeps the original allocation and reservation until its final owner drops.
Even a one-byte slice therefore keeps its charged allocation; it does not gain
an unaccounted large native backing buffer.

Payload owners may outlive a request, keeping their byte reservation, but cannot
keep its request slot or extend its authority. Terminal and initially empty
body objects release unused windows even if application code retains the body
object. Declared native request `Body` consumers are wrapped too, so omitting
`ByteUpload` does not bypass consumed-byte/chunk/buffer enforcement. An escaped
native input body checks the original operation and credential lifetime and
cannot poll its producer after the request has ended.

Consumers must drop each returned frame after processing before requesting
more when their window is full. Collectors that retain all managed frames
until EOF can intentionally exhaust their finite window. The CLI's bounded
collector copies into its own existing response buffer and drops the managed
frame before the next poll. Application-owned output buffers and producer
allocations remain application responsibilities; these quotas are not hard
process-RSS limits or zero-copy claims. Native socket buffers, allocator
retention, metadata and OS mappings are measured separately.

For WebSocket, admission reserves the full connection window:
`max_buffered_bytes + 2 * max_message_bytes + 17 KiB`, including the native
working/control allowance. Existing item queues and the byte budget apply
together. Binary messages retain reservations through received `Bytes` clones
and slices. See [the realtime contract](REALTIME.md) for exact default limits,
codec rejection and terminal outcomes.

## Choosing how to consume bytes

Use `Api::route_upload(endpoint, &policy, handler)` for a synchronous digest,
parser or counter with bounded work per frame. The handler receives request
parts, state and a single-use `BorrowedUpload`. It gets the same endpoint
authorization, byte admission and policy limits as a regular route. Declare
`request_bytes` and configure byte capacity. The adapter exposes no raw body.

```rust,ignore
api.route_upload(endpoint, &policy, |_, _, input| async move {
    let mut digest = sha2::Sha256::new();
    input.for_each_chunk(|slice| {
        digest.update(slice);
        Ok(())
    }).await?;
    Ok::<_, apikit::ApiError>(format!("{:x}", digest.finalize()))
})
```

Import `sha2::Digest` for this example. The reader reserves one maximum chunk
before polling. Each slice expires when its callback returns. A visitor error
terminates the read. Only a successful return from `for_each_chunk` verifies
the final length and EOF. Commit effects after that point. For async processing
or retained slices use `ByteUpload<N>::next_chunk` and release each chunk as
soon as possible. Copying a borrowed slice creates application-owned memory.

On a binary WebSocket, `connection.recv_binary().await?` yields an optional
`BinaryMessage`. Inspect `message.as_bytes()` and call `message.forward().await?`
to return the same message to its sender. This moves the original compact
payload and byte reservation through the bounded outbound queue. Forwarding
success means queued. The message borrows its connection, so it cannot be
forwarded through another connection. Drop to discard. Use `recv` and `send`
for retained, edited or cross-connection payloads. The receiving connection
still charges retained clones and slices. The [benchmark example](../examples/quickstart/examples/byte_streams_bench.rs)
exercises both choices.

## Length, framing and errors

`Content-Type` is exactly `application/octet-stream` (case-insensitive, no
parameters). Encoded input, ambiguous/multiple invalid lengths, CL plus transfer
encoding, over-limit declared length and consumed length mismatch are rejected.
Native request trailers are not payload. An upload's failure is terminal; a
subsequent read cannot turn it into successful EOF. Input over-limit errors
retain their typed cause and map to 413 through the public extractor.

An HTTP frame is not an application record: an empty frame, arbitrary split or
coalescing has no business meaning. Unknown-length downloads remain unknown
length and use native framing. Known-length arbitrary streams withhold their
last payload until real producer EOF, so a later excess frame or error cannot
be hidden by reaching `Content-Length`. This can delay first-byte delivery for
a single-chunk stream. Use `ByteDownload::bytes(Bytes::new(), limit)` for empty
content; an arbitrary declared-zero-length producer is rejected.

The constructor's maximum chunk must fit the route contract **before producer
polling or final-frame copying**. Responses require the managed marker and
matching media/length. Application-supplied `Content-Encoding`, `Content-Range`
and `Transfer-Encoding` are rejected. Producer trailers are not supported by
the opaque download interface. HTTP success/EOF does not prove remote receipt,
persistence or a committed business transaction.

## Composition and lifecycle

| Concern | Behavior |
| --- | --- |
| Schema validation | A validated declared byte success response follows its byte contract without JSON/body collection. Ordinary error/problem envelopes still pass existing schema checks. |
| HTTP cache / idempotency | Configuration fails clearly for declared request or response bytes. Replay/cache collection cannot silently turn streaming into buffering. |
| Rate limiting | Existing request admission/rate policy can compose; it does not imply per-message business quota enforcement. |
| Deadline / cancellation | Original operation authority is checked before and after ready producer work, and pending body/local-buffer reads register the original wakeups. |
| Credential expiry | Immutable verified expiry ends pending upload, response and connection work; request outcome is a client error, not a successful 200 metric. |
| Slow HTTP writer / disconnect | Actual native tests cover pending request reads, deadline response and socket disconnect followed by resource readmission. |
| Slow HTTP reader / shutdown | Native backpressure stops producer polling. The existing server's bounded forced drain drops the stalled producer and reports `DrainTimeout`, not graceful success. |
| Slow WebSocket peer | Bounded queues/native send timeout, finite lifetime and shared connection owner produce terminal backpressure/expiry/cancellation outcomes. |

An HTTP body deadline is enforced when the native transport polls the body.
If Hyper is stalled writing an already-returned frame and no longer polls it,
this is **not an independent per-request socket watchdog**. Existing server
forced drain supplies bounded shutdown cleanup. E2 does not add a second socket
or stream owner to claim stronger semantics. A deployed proxy/client timeout
policy and dedicated TLS/long-soak acceptance remain separate work.

APIKit's owned TCP listener enables native `TCP_NODELAY` so small stream/control
writes do not wait for Nagle batching. Applications serving `running.router()`
through their own listener control their own socket options. This changes no
framing, buffer limit or producer-EOF requirement.

## Authorized reference and native acceptance

The reference exposes five useful operations: streaming SHA-256 upload,
known/unknown generated downloads, binary echo and a finite live feed. It uses
`ApiKeyAuthenticator` with `EnvironmentSecretProvider`, issuer-qualified tenant
identity and authoritative resource-tenant checks in each handler. It is a
transfer/digest/live-feed application, **not a persistent file store**; no
durable upload-commit or recovery claim follows. The existing managed storage
module remains the owner of storage-specific behavior.

The acceptance controller creates random per-run keys, checks output redaction
and owns all local listeners. It runs static check/discovery/OpenAPI, six
in-process HTTP fixtures, eight native-loopback HTTP/WS fixtures, six real
Hyper HTTP/1.1 scenarios, six HTTP/2 scenarios and four WebSocket scenarios.
The native client checks full payload integrity, empty/fragmented messages,
known/unknown input, unauthorized/cross-tenant rejection and codec close codes.

```sh
cargo build --locked -p quickstart --features byte-streams \
  --example byte_streams --example byte_streams_client
python3 scripts/verify-byte-streams.py \
  --binary target/debug/examples/byte_streams \
  --client target/debug/examples/byte_streams_client \
  --output target/e2-byte-acceptance
```

Use a new empty evidence directory on each attempt; failed results are retained.
CLI binary response fixtures keep the existing 1 MiB collector bound. Larger
transfer measurements use native streaming clients. See
[E2 tooling](E2-BYTE-TOOLING.md) for command/fixture syntax.

## Identity and future transforms

E1 PR #43 was inspected at
`c947fa4094b58e4ee1238bb7c8a4d44fad4207ce`. E2 reuses the existing
`PrincipalContext` / `OperationContext`, issuer-qualified tenant, auth metadata
and trace contracts; it does not depend on unmerged E1 helpers or a future
session service. Credential expiry is implemented. **Online revocation,
refresh-driven entitlement changes and provider session lifecycle are not.**
Metadata explicitly advertises `online_revocation: false`.

The versioned byte metadata states opaque representation, native body/message
framing and identity content encoding: encoded and decoded byte counts are
currently equal. Compression must add independent encoded/decoded/expansion,
CPU and working-memory limits under these same owners; HTTP negotiation/cache,
WS extension negotiation and native gRPC options remain distinct. Future
payload protection needs an explicit authenticated record/truncation format,
key/recipient scope and credential lifetime. No nonworking compression or
encryption feature flag is introduced, and transport TLS is not substituted by
payload protection.

## Measurement and acceptance

[The predeclared measurement protocol](../benchmarks/E2-BYTE-PROTOCOL.md) compares
bounded native Axum and APIKit successful tasks from the same executable, then
measures disabled/enabled-unused features separately. The independent client
checks every byte/message and records throughput, first-byte/message latency,
P99, server-only CPU, RSS and resource recovery. DHAT allocation runs are
separate from uninstrumented timings. Shared-host observations cannot declare
PRODUCT-TARGETS met or supersede Q1/Q2. Native SemVer incompatibilities from the
explicit pre-alpha contract redesign are enumerated separately from behavioral
acceptance; the actual-base gate and its native failure output remain visible.
