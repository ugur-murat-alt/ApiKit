# E2 HTTP byte increment (draft, unverified)

Source baseline: `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`. This is a partial implementation
candidate, not completed E2 acceptance. The public syntax is reviewable and
may change when the byte/transport contracts and E1 identity work integrate.

## Candidate contract

The optional facade feature `byte-streams` adds
`apikit::byte_streams::{ByteUpload, ByteDownload}`.
It selects an already locked native http-body-util dependency to identify
native body-limit errors. No new stream runtime or task owner is introduced.

- `ByteUpload<N>` is a managed request extractor for exactly
  `application/octet-stream` (case-insensitive, no parameters). It rejects
  Content-Encoding, ambiguous length, a declared length above N, consumed
  octets beyond N and a length mismatch at EOF. The existing route/app
  request-body limits also apply. Read until successful EOF before accepting
  a complete upload. Errors are terminal; a subsequent read cannot report
  a successful EOF. Native trailers are not payload.
- `ByteDownload::bytes(bytes, max_bytes)` uses a finite existing Bytes
  value and native exact length. `ByteDownload::stream(body, max_bytes,
  max_chunk_bytes)` uses native polling, bounds emitted producer frames
  and cumulative logical bytes, does not collect and intentionally exposes
  unknown length for arbitrary producers. Producer trailers are rejected by
  this opaque interface. Post-header failure terminates the body; it cannot
  be converted into a new HTTP problem status.
- Native chunks are not records. No queue, detached task, storage-specific
  owner, implicit codec, content transform or crypto option is added.
  Returned Bytes may retain a larger allocation; neither byte limit is a
  hard process-memory budget. Producer-owned buffers, OS/native buffers and
  application-held slices need separate accounting and measurements.
- Upload reads reuse the installed OperationContext, check the verified
  principal's existing expiry and wake a pending read at expiry. The response
  marker selects the existing ManagedBody credential timer and original
  cancellation/deadline/lease; no new request deadline is introduced.
  These are immutable principal-expiry checks, not online session revocation.
  No change to JSON WebSocket, SSE or native gRPC framing is intended.
- Explicit access policy, authorization, tenant/object checks, durable effects
  and producer-task supervision remain application/registered-policy
  obligations. A successful EOF is not remote receipt or durable commit.

## Candidate tests and evidence

`cargo test --locked -p apikit --no-default-features --features byte-streams --test byte_streams`
covers in-process binary/empty/fragmented/unknown-length upload, explicit and
native request limits, encoding rejection, partial length, response producer
error/total-limit and request re-admission. A bounded native TCP HTTP/1.1
loopback fixture sends a chunked upload and validates a SHA-256 digest and
binary download.

The GitHub connector could read/write repository files, but the execution
environment had no Cargo executable and could not resolve github.com for a
local checkout. **These test sources have not been executed.** Formatting,
compilation, Clippy, lock resolution, CI/platform/MSRV, failure and
performance gates are unverified. Lockfile edits only reference the already
present http-body-util package, not a resolved-build result.

## Remaining E2 scope

- Explicit route/contract metadata, OpenAPI request and response binary
  support, schema-validation/traffic compatibility, discovery/CLI bounded
  byte fixtures and honest SDK capability reporting. This increment does
  not advertise any of those capabilities.
- A runnable authorized application (tenant/object authorization, isolated
  persistence, supervised streaming producers), managed WebSocket binary
  and selected codec, byte/item and aggregate connection/tenant capacity.
- Native negative slow-peer/disconnect/deadline/credential-expiry/shutdown
  tests, upload chunk/working-buffer budgeting, successful unknown-length
  download and known-length streaming beyond already-owned Bytes.
- Matched native/base/candidate wire-byte and message throughput, first
  byte/message, P99, CPU per byte/message, allocations, queued/working
  buffer accounting and post-load recovery; disabled/enabled-unused/active
  profiles. No performance or zero-copy claim is established.
- E1 integration only after actual public contracts exist; E3/E4 may build
  on accepted byte/framing contracts, not hypothetical flags.
