# E2 byte contracts and CLI acceptance

The canonical `Endpoint.contract` declares managed HTTP byte representations.
This is the same registration used by static `check`, `discover`, OpenAPI,
runtime admission and the CLI response checks. Execution evidence and the
remaining product/platform gates are recorded in [E2-BYTE-STREAMS](E2-BYTE-STREAMS.md).

## Declare the actual representation and budgets

```rust
use apikit::{ByteStreamContract, Contract};

let contract = Contract::default()
    .operation("transfer", "Bounded opaque transfer")
    .request_bytes(ByteStreamContract::new(1024 * 1024, 16 * 1024, 32 * 1024))
    .response_bytes(ByteStreamContract::new(1024 * 1024, 16 * 1024, 32 * 1024));
```

The three values are maximum cumulative bytes, maximum producer/body chunk
bytes, and managed retained-buffer bytes. Register application-wide and tenant
capacity with `Api::byte_capacity` as described in the main E2 guide. A chunk is
not an application record; native network framing may split or combine chunks.
Known and unknown lengths share these finite limits and the original absolute
request deadline. Before dispatch, admission reserves the declared request and
response buffer windows against the application's global and issuer-qualified
tenant capacity. A request that cannot reserve its complete windows receives
503; it cannot hold half a duplex window while waiting for the other half.
Per-frame permits then enforce the local direction's retained-byte limit.
Logical reserved-window accounting is not a hard RSS or allocator-byte bound.

Cloning or slicing a managed `Bytes` retains its capacity owner. Consume, drop
or copy a frame into separately bounded application storage before requesting
more than the local window can retain. A consumer that intentionally holds a
whole transfer larger than that window prevents further progress until the
original deadline, cancellation or credential expiry ends the transfer.
Dropping the response body alone does not release still-retained frame slices.

HTTP bytes use `application/octet-stream` and identity content encoding. Byte
and JSON declarations for the same representation, bodyless byte success
statuses, missing runtime feature/capacity and invalid limits fail during
configuration. Byte responses apply to `Endpoint.success`; separately declared
JSON problem responses keep their own schema contracts. HTTP cache/idempotency
cannot collect or replay a declared stream. JSON schema validation does not
reinterpret opaque octets as JSON or authenticate application-owned ciphertext.

OpenAPI exports `type: string, format: binary` under the octet media type. The
versioned `x-apikit-byte-stream` extension records actual byte/chunk/buffer
limits, opaque representation and length semantics. `maxLength` is deliberately
not used as an octet limit: string length and wire bytes are different units.
Discovery includes the same typed limits in `endpoints[].contract` and the exact
OpenAPI document. No separate schema or route registry is installed.

Managed binary WebSocket metadata records `opaque-binary`, `binary-message`,
maximum message bytes, connection-buffer bytes and installed aggregate/tenant
capacity. Existing JSON WebSocket and textual SSE retain their native framing.
Neither HTTP nor WS metadata advertises compression, payload encryption or
online credential revocation. Credential expiry means the immutable verified
principal's expiry; it does not mean an online session lookup.

## Bounded binary request fixtures

`RequestSpec::byte_body(ByteBody)` accepts arbitrary octets, including zero,
invalid UTF-8 and empty bodies. JSON fixture documents use:

```json
{
  "fixture_version": 1,
  "cases": [{
    "id": "bytes.echo",
    "request": {
      "method": "POST",
      "path": "/bytes",
      "byte_body": {
        "chunks": [[0, 255], [1, 128]],
        "known_length": false,
        "delay_ms": 0
      }
    },
    "expected": 200,
    "checks": {
      "headers": {"content-type": "application/octet-stream"},
      "bytes": [0, 255, 1, 128],
      "byte_length": 4
    }
  }]
}
```

This fixture requires an application that implements the declared echo route.
Protected routes use the existing environment/SecretProvider header sources;
the fixture never creates a trusted principal or bypasses the verifier.

`known_length` defaults to true. False leaves Content-Length absent and lets
the native HTTP client frame the stream. Local dispatch preserves the producer
through `reqwest` instead of collecting it before sending. Optional `delay_ms`
pauses between chunks within the existing case deadline, allowing slow-upload
failure tests without a second task owner. Fixture memory remains finite:
maximum 256 chunks, 64 KiB per chunk, 2 MiB input and 60 seconds per configured
inter-chunk pause. The normal case timeout can stop the transfer sooner.

`byte_body`, `body` and `raw_body` are mutually exclusive. Transport headers
remain client-owned; callers cannot inject Content-Length or Transfer-Encoding.
The file flags `--byte-body FILE` and `--unknown-byte-length` use the same path,
split a bounded local file into at most 64 KiB chunks, and preserve ordinary
write/isolation requirements. `--raw-body` remains UTF-8 text for malformed-JSON
or textual negative cases.

Response checks can assert exact `bytes`, `byte_length` and a `sha256` string
of 64 hexadecimal digits. Hashes apply to the complete body received by the
client, not to the upload or a producer's planned length. A digest check only
passes after successful response EOF. The ordinary CLI response bound remains
1 MiB, and aggregate prepared requests/byte assertions retain the 16 MiB suite
bound. Larger workload/performance acceptance belongs in the native reference
client, not in an unbounded fixture report. A producer error, timeout or partial
response is a runtime failure; it cannot pass as a shorter successful body.
The in-process CLI collector copies each received frame into its bounded
response buffer and releases the managed frame before polling the next one.
It therefore does not retain every producer permit until EOF. The local HTTP
client independently reads native network chunks under the same response bound.
Payload bytes and expected hashes are absent from assertion diagnostics and
test reports.

Run fixture cases through the existing runner:

```sh
application test --all --fixtures bytes.json --local --allow-write --json
application test POST /bytes --byte-body sample.bin --unknown-byte-length --local --allow-write --expect 200 --json
```

Mutating methods still require `--allow-write` and application-selected
isolated test resources. Setup/teardown and shutdown results retain report v1
semantics; failed/skipped/cleanup-failed cases are not success.

## Binary WebSocket fixtures

Enable both CLI features `websocket` and `byte-streams`. Bind the normal 101
fixture to `RealtimeExchange::WebSocketBinary`, or add this entry to the
existing top-level `exchanges` map:

```json
{
  "binary.echo": {
    "transport": "websocket_binary",
    "send": [[], [0, 255, 128]],
    "receive": [[], [0, 255, 128]]
  }
}
```

Each array is exactly one application message. The native Tungstenite client
requires binary frames; text containing an encoded byte array does not pass.
Control frames remain native. Limits remain 16 sent/received messages, 64 KiB
per message and 1 MiB total exchange content. Binary exchanges require local
mode, isolated resources and explicit write opt-in, even though the HTTP
handshake is GET. Expected body checks belong on the exchange rather than the
HTTP 101 response. JSON WebSocket fixtures keep `transport: "websocket"` and
their existing JSON-value assertions; SSE remains textual.

## Client support and intentional API changes

The supported E2 acceptance path uses real native Rust clients: the existing
CLI `reqwest` HTTP/1 loopback client and `tokio-tungstenite` binary-message client,
plus the separate reference application's native client. OpenAPI metadata
alone does not establish generated streaming-client acceptance.

`contract sdk` rejects an HTTP managed byte stream or opaque-binary WebSocket
document with `sdk_streaming_unsupported_use_native_client`, before invoking
OpenAPI Generator or creating output. The pinned Rust/TypeScript generators
are not represented as preserving APIKit's ownership, deadlines or streaming
budgets. Operations are not silently removed and a buffering implementation is
not reported as supported streaming. Existing non-stream SDK paths retain
their prior behavior.

Under ADR 0035's unpublished API policy, `Contract`, `RequestSpec` and
`ResponseChecks` gain typed optional fields; exhaustive struct literals outside
the repository must add these fields or use their constructors/default update
syntax. `RealtimeExchange` gains the feature-gated binary variant. These are
explicit source-contract changes, not a report-version reinterpretation or a
publication/license decision. Existing JSON/text fixtures and ordinary
HTTP/JSON/WS/SSE/gRPC execution paths keep their existing semantics.
`ConnectionContract` gains the actual codec/framing/capacity metadata and
`ConnectionPolicy` gains the retained-buffer bound. The exact native SemVer
findings and required migration are recorded in
[RELEASE-POLICY](RELEASE-POLICY.md#e2-unpublished-api-disposition).
