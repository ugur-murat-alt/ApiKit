# ADR 0035: Product evolution and managed API data flows

Date: 2026-12-13.
Status: accepted product direction and design constraints; the new capabilities
below are **planned**, not implemented by this decision.
Baseline: PR #38 main `88d72022b2ab9764522ee0535f8651936162c27e`, reviewed together
with PRs #39, #40 and #41. Exact integration evidence belongs in
[the integration record](../INTEGRATION-PRS-39-40-41.md).

## Product decision

The product owner states that this is an unpublished, pre-alpha package without
current users. Existing public APIs, macros, builders and examples may be
replaced when a reviewed design better serves APIKit's purpose. Compatibility
shims and deprecation periods are not prerequisites in this development stage.
This supersedes the preservation-first requirement in ADR 0018 for current
unpublished source, not its historical decisions or future published releases.

The purpose remains comprehensive modular Rust API infrastructure for humans
and coding agents: less recurring integration work, explicit correct behavior,
useful capabilities and low measured runtime cost. A shorter demonstration,
more helpers, or a new syntax alone does not establish progress. Existing
REST, SQL/cache, realtime, gRPC, jobs, events, outbox, storage and plugin work
remains in scope. APIKit continues to use mature native libraries rather than
building another HTTP engine, ORM, identity server or orchestration platform.

An intentional redesign must document the problem and affected contracts,
update repository-owned consumers and generation templates together, and retain
negative/failure tests. Historical experiments keep their source identities;
rewritten examples receive new matched reference tasks and measurements.
Stored pending/unknown effects, verified identity, tenant isolation and bounded
ownership are correctness obligations, not obsolete API compatibility costs.
No package publication, deployment, license change or 1.0 acceptance follows.

## Reviewed starting point

| Concern | Implemented foundation | Gap this direction addresses |
| --- | --- | --- |
| Composition | `Api`, typed `ResourceKey`/`ResourceSpec`, `Infrastructure`, `OperationContext`, route policies and one canonical registry | Repeated application/module/context wiring and limited macro signatures; audit complete consumer workflows before choosing new syntax. |
| Identity | API-key, asymmetric JWT and OIDC verification; immutable issuer-qualified principal, tenant and resource authorization | Login/session/refresh/logout, opaque tokens, multiple issuers, ongoing entitlement changes and provider flow ergonomics remain incomplete. |
| HTTP | Native Axum body frames under `ManagedBody`; completion/EOF/error/drop retain the original request lease | A coherent public byte-stream contract, response/decoded-byte quotas, media metadata and CLI/consumer support are incomplete. |
| WebSocket | Managed JSON text, bounded connection/queue lifetime, heartbeat and expiry | Managed application binary messages are currently rejected as `InvalidMessage`; binary/codec and per-message policy need real implementation. |
| SSE | JSON events encoded as UTF-8 `text/event-stream` | Flush/reconnect/replay contracts and ongoing authorization need explicit scope. SSE is not a raw binary channel. |
| gRPC | Native Tonic/Prost unary, server, client and bidirectional streaming, statuses/trailers and descriptors | Production native TLS/mTLS, entitlement lifecycle, additional consumers and measured costs remain open. Do not reimplement framing/codegen. |
| Storage | Managed upload/download and a storage-specific `ByteStream`, native OpenDAL S3, finite multipart buffers | Reuse transfer experience without making `StorageError` or a storage owner mandatory for ordinary API streams. |
| Transforms | No common APIKit-managed compression or payload-encryption contract | Define optional, protocol-aware transforms and their resource/security costs before advertising support. Native-library options alone are not integrated acceptance. |

Source anchors: [request owner](../../crates/apikit/src/request.rs),
[WebSocket](../../crates/apikit/src/realtime/websocket.rs),
[SSE](../../crates/apikit/src/realtime/sse.rs),
[gRPC](../../crates/apikit/src/grpc.rs),
[storage types](../../crates/apikit/src/object_storage/types.rs),
[module audit](../ERGONOMICS-AUDIT.md). Prior conversational API sketches are
design ideas, not public API documentation or proof of compilation.

## Decisions

### 1. Design around complete application tasks

Freeze acceptance for a reference API with more than ten useful endpoints:
provider-backed login/callback, refresh/logout, current user/profile/preferences,
session list/revocation, user list/detail and explicit tenant/object permissions.
Include real failures and cleanup. Add a SQL mutation with transactional audit/
outbox, a bounded file transfer and an authorized live feed as compositional
scenarios; these need not all become mandatory dependencies of a minimal app.

Use the same requirements for a reasonable native comparator. Record initial
configuration, generated edits, validation, debugging and final acceptance for
humans and independent coding-agent sessions. Source arithmetic, command
latency and task productivity are separate evidence.

Evaluate typed handler context, module registration, shared policy and
request-aware SQL against these tasks. Reuse the current resource/operation
owners. No hidden database lookup in an identity extractor, inferred object
permission, global mutable dependency container or runtime reflection is
required. Macro and explicit-builder paths must share one contract source.
Identity flows use mature provider/session adapters; browser cookie/CSRF/PKCE
and bearer/mobile flows need their own explicit behavior.

### 2. Keep five data-flow choices independent

| Choice | Meaning and design boundary |
| --- | --- |
| Transport | HTTP, WebSocket, SSE or gRPC; preserve each protocol's native control and failure semantics. |
| Representation and framing | Opaque bytes, text, JSON, protobuf or an explicitly supported codec. A network/body chunk is not an application record. |
| Compression | Optional transformation of an allowed representation; negotiate and bound encoded bytes, decoded bytes, working memory and CPU. |
| Transport protection | TLS and its actual termination/proxy trust boundary; plaintext transport requires explicit deployment policy and never follows from a payload option. |
| Payload protection | Optional application-level authenticated encryption with a declared recipient/trust boundary, format and key lifecycle. Ordinary unencrypted payloads can still travel over TLS. |

Dynamic selection means choosing among server-declared, validated capabilities
at configuration or protocol negotiation. It does not permit request-controlled
code loading, algorithm changes, a weaker authorization policy or silent
downgrade. Existing static plugins may contribute adapters through their current
registrar; there is no second plugin or stream runtime.

### 3. Retain ownership while completing byte and message support

Use the existing request owner for finite HTTP transfers and existing connection
and supervised-task owners for long-lived sessions. Handshake, connection,
message operation and shutdown budgets stay distinct and may only narrow the
remaining authoritative lifetime. Authentication/tenant/resource checks apply
regardless of JSON, text or binary representation.

Define finite message/chunk sizes, queued bytes as well as item counts,
encoded/decoded limits, working buffers and global/connection/tenant capacity.
Reserve capacity before expensive work. Unknown-length streams need explicit
rate/lifetime/in-flight policy, not a fictional complete-file size. Check retained
backing allocations when a small `Bytes` slice holds a larger allocation. Avoid
collecting an entire file and do not claim zero-copy without measurement.

Cancellation, disconnect, partial records and shutdown must close the producer,
codec and dependent work under the same owner. Blocking or non-yielding codec
work is not preempted by an async timeout; select bounded work units or an
explicitly owned bounded blocking executor. Queue admission, native write,
remote receipt and application acknowledgement remain different outcomes.
Resume cursors do not imply a replay store or exactly-once delivery.

First extend ordinary HTTP byte upload/download and managed WebSocket binary
messages, including contracts and fixtures. Keep WS control frames native,
SSE textual and gRPC framing/status/trailers native. New TCP/QUIC engines,
durable brokers and a universal codec DSL are not prerequisites.

### 4. Compression requires protocol and resource acceptance

Reuse maintained libraries with narrow optional features. HTTP must correctly
handle content negotiation, `Content-Encoding`, `Vary`, representation/ETag,
content length and range behavior. Reject unsupported combinations explicitly.
WS compression requires actual native extension negotiation; gzipping payloads
is not RFC 7692 `permessage-deflate`. Native gRPC compression retains native
message limits and status behavior. Compression stays off unless selected.

Bound decompression expansion, decoded size, buffers and computation. Exercise
already-compressed and incompressible data, tiny events, slow peers and EOF
errors. Establish flush policy for SSE/heartbeats and test the real proxy path.
Do not automatically compress secrets together with attacker-controlled data;
compression history and observable lengths require an explicit threat decision.
Report wire-byte savings together with CPU, P99, first-event latency and memory;
compression is not presumed faster or cheaper for every payload.

### 5. Payload encryption is an optional adapter, not a new cryptosystem

First define who may inspect the content, where TLS terminates and which
clients must interoperate. Select a reviewed standard format and maintained
cryptographic implementation for that use case. This ADR deliberately selects
no new algorithm, dependency, ad hoc envelope or key-distribution protocol.

The implementation acceptance must cover tenant/purpose-bound key access via
the existing SecretProvider/resource lifecycle, key IDs/versions, rotation,
revocation, nonce/record sequencing, replay/truncation behavior and midstream
key epochs where the selected standard supports them. Do not expose plaintext
before its applicable authentication unit is verified. Opaque end-to-end
ciphertext cannot receive a claim that the server validated the hidden schema.
Define cache/idempotency/signature and audit boundaries for the chosen bytes;
never silently transform already-signed webhook input or discard unknown effects.

### 6. Tooling and performance ship with each usable capability

Discovery/check must describe actual supported transport, representation,
limits and transform choices. Export what OpenAPI/protobuf can express and use
explicit versioned metadata for what they cannot. Unsupported SDK streaming
must be reported rather than replaced with fake generated success.
Use the existing CLI fixture lifecycle for byte assertions, partial records,
stream cancellation and credential capture with redaction. Test credentials
must traverse the real verifier; no `authenticated_as` bypass masquerades as
login acceptance.

Each workstream includes a runnable consumer, negative/failure cases,
discovery/contract/CLI coverage, appropriate generated/native consumers,
supported-feature validation and actual cost observations. Required streams
cover slow reader/writer, fragmentation, bad codec, decoded limits, expiry/
revocation, key changes, proxy loss, drop and shutdown. Human/agent trials retain
failed attempts and unknown provider-token data.

## Ordering and completion

The actionable workstreams and dependencies are in [ROADMAP](../../ROADMAP.md).
Integration establishes the current source baseline. Complete consumer-task and
contract design comes before freezing new public syntax. Byte/framing/ownership
comes before compression or payload-encryption acceptance. Identity/transport
reliability and the measured performance backlog proceed alongside those steps.
This ordering does not remove any larger module or excuse incomplete slices.

All [PRODUCT-TARGETS](../PRODUCT-TARGETS.md) numeric thresholds stay unchanged.
Public RSS, enabled-unused feature residency/startup, active allocation
tradeoffs, historical Outbox causality and unavailable PR #39 local raw evidence
remain explicit. Measure disabled, enabled-unused and active configurations
separately. Stream profiles add bytes/messages per second, first-byte/event
latency, CPU per byte/message, queued/live allocation and post-load recovery;
they do not reuse request metrics as if the units were identical.

## Standards informing the design

- [HTTP semantics, RFC 9110](https://www.rfc-editor.org/rfc/rfc9110.html#section-8.4): content coding and representation semantics; negotiation is in section 12.5.3.
- [WebSocket compression, RFC 7692](https://www.rfc-editor.org/rfc/rfc7692.html): negotiated extensions and section 8 compression security considerations.
- [TLS 1.3, RFC 8446](https://www.rfc-editor.org/rfc/rfc8446.html): transport protection; TLS 1.3 does not negotiate record compression.
- [WHATWG server-sent events](https://html.spec.whatwg.org/multipage/server-sent-events.html): UTF-8 event framing, reconnect information and buffering behavior.

These sources constrain protocol behavior. The chosen APIKit abstractions,
priorities and performance hypotheses are product design decisions to validate.

## E1 consumer-efficiency application of this decision

The E1 comparison exposed 599 recurring lines of application-owned OIDC
provider glue and repeated authenticator/context/contract declarations. The
optional `auth-oidc-client` adapter moves the reusable, already reviewed native
library integration into the facade. Local session SQL, membership policy,
refresh fences and protected-state formats stay with the application. The
independent native provider remains in the comparison; a small neutral provider
interface and every APIKit bridge/configuration line remain counted.

Context authenticators now implement the combined verifier once. The existing
endpoint macro explicitly supports custom verified request-parts contexts via
`#[api_context]`; typed handler inputs/returns replace duplicate manual schema
and endpoint registration in E1. Public access and body/wire misuse are rejected. Contract
validation borrows registered schemas instead of duplicating the exported
inventory at startup. The example's CLI is an explicit default feature so the
serving executable can be built without embedding development commands; both
variants retain the same HTTP/domain/resource behavior and have separate cost
observations. These changes add no second lifecycle, native crypto algorithm,
implicit retry, persisted-data migration or publication permission.

Repeated standard error schemas also use shared `Arc<Value>` storage, with a
bounded lazy slot per error status. This intentionally changes the unpublished
`ResponseContract.schema` field type; ordinary Value-taking builders and JSON
exports remain unchanged. Direct mutation uses `Arc::make_mut` to preserve
contract isolation. The exact migration and native checker's field-type
coverage limit are recorded in [E1 API changes](../E1-API-CHANGES.md).

The new source scope/report is v2; historical v1 reports retain their original
bytes and meaning. The current native comparator and the earlier 2,584-line
native denominator are both reported so growth of comparison glue cannot hide
a missed source target. Functional, browser, source, task-productivity and
runtime verdicts remain separate in [E1 execution](../E1-IDENTITY-EXECUTION.md).
