# Changelog

## Unreleased

- `live::Log`: numbered events for servers that distribute them themselves, for example
  behind a relay. Batches are appended as a whole or not at all, with the numbers known
  while they are encoded; a client that returns reads on, or hears why not.
  `LiveLimits::max_events` bounds kept events by number, and `Share::OldestFirst` drops
  the oldest event of all feeds and logs instead of one's own. **Changed:** the two new
  fields have to be named where `LiveLimits` is written without
  `..LiveLimits::default()`.
  [Guide](docs/LIVE.md#events-you-distribute-yourself),
  [ADR 0042](docs/adr/0042-numbered-log.md), `examples/chat`.
- `ConnectionContext::origin` and `age`: from which site or desktop application a
  connection was opened and how long it has been, or was, open; for a list of
  devices, a log and `OperationSocket::on_end`.
  [Guide](docs/REALTIME.md#verified-identity-and-message-authorization), `examples/chat`.
- For servers that move existing clients to an operation socket:
  - `Relay::poll_ready`: a relay that passes calls on can hold the client back instead
    of collecting its messages.
  - `ConnectionPolicy::min_bytes_per_second`: how slow a client may be, 16 KiB per
    second as before. **Changed:** the new field has to be named where a policy is
    written without `..ConnectionPolicy::default()`. **Changed:** a WebSocket client
    that takes nothing has at least the time one write of up to 33 KiB needs at this
    pace. That is 2.1 seconds unless set, and only matters with a shorter
    `send_timeout`.
  - `OperationSocket::on_end`: how each connection ended, with the client's close code.
  - `OperationSocket::max_id_bytes`: ids of up to 1024 bytes.
  - `SignIn::silent_when`: close without an error message. **Changed:** when the
    operation that signs in fails with 429, 503 or 504, or is refused because it is
    full, the close code is 1013 and no longer 1008; another server error gives 1011.
  - `CloseReason::new` takes the standard codes a server may send.
  - **Changed:** with `SignIn::or_headers` a relay begins nothing new until a call of
    the operation that signs in is answered, also when the caller was known before.

  [Guide](docs/OPERATIONS.md#answer-calls-yourself-in-one-order),
  [ADR 0040](docs/adr/0040-ordered-relay.md), `examples/chat`.
- Compressed WebSocket messages (feature `websocket-compression`), off by default:
  `OperationSocket::compression` agrees to the `permessage-deflate` that browsers
  offer, and `Operation::compressed`, `FeedBuilder::compressed`,
  `EncodedText::compressed` and `RelayedCall::compressed` name what may be
  compressed. An event or shared text is compressed once for all clients. Received
  messages count with their full length against the message and memory limits.
  **Changed:** `ConnectionContract` has the new field `compression`.
  [Guide](docs/OPERATIONS.md#compressed-messages),
  [ADR 0039](docs/adr/0039-websocket-compression.md), `examples/chat`.
- **Changed:** a client that is refused while it still sends the body gets the answer
  instead of a broken connection: over HTTP/1 the server takes the rest and throws it
  away, for at most 5 seconds without a byte and 30 in all, much less once the
  application ends. The connection keeps its place meanwhile.
  [Guide](docs/OPERATIONS.md#clients-that-are-refused-while-they-send).
- Uploads from the program itself: `RunningApi::state` gives the `AppState` outside
  handlers, `Uploads::list_where` lists unfinished uploads, `UploadOwner::of` tells whose
  they are. **Changed:** `Uploads::create` finishes an empty file at once and may return
  what `UploadRules::finish` refuses. [Guide](docs/UPLOADS.md#from-the-program-itself),
  `examples/recordings`.
- `AppError::part`: which part `Api::build` failed for, such as `uploads /files` or
  `folder /`. **Changed:** the resource of uploads has that name (before
  `uploads.files`), and a missing folder is `AppError::InvalidAt`.
- `async_trait` comes with the crate and its prelude; applications need no dependency
  of their own for it.
- Errors in a form that others decided, such as OAuth or S3: `OwnError` sends one
  answer of a handler as it is, and `ErrorFormat` gives the errors of the package
  another form, for a route (`Contract::errors`) or the application (`Api::errors`).
  OpenAPI and the CLI describe and check what is sent. Without them nothing changes.
  Schema validation and the CLI can now check XML as text. `Contract` has the new
  field `errors`. [Guide](docs/ERRORS.md), `examples/chat`.
- **Changed:** a client that sends no request is let go, so that unfinished ones no
  longer keep others out: `LifecycleConfig::head_timeout` (30 seconds for the head of a
  request) and `idle_timeout` (130 seconds without a request). Both are new fields, on
  by default, and concern `serve*`. A proxy has to close its unused connections sooner
  than `idle_timeout`. A program with its own server gets both by answering with the
  new `RunningApi::make_service`. Over HTTP/2 an answer counts until the client took
  the last of it, and one of which it takes nothing ends with the connection after
  `stall_timeout`.
  [Guide](docs/OPERATIONS.md#clients-that-send-no-request).
- Uploads that go on where they stopped (feature `uploads`): `Api::uploads` speaks
  tus 1.0, for which browsers and phones have clients. Bytes go to disk, belong to
  their owner, have reserved room, one writer at a time and an end; a restart keeps
  them. `UploadRules` of the application say who may begin and where the file goes.
  [Guide](docs/UPLOADS.md), [ADR 0041](docs/adr/0041-resumable-uploads.md).
- `Api::folder(path, access, StaticFolder)`: a built web interface, with headers by
  file, long caching for names with a hash and, if asked for, one page for all.
  [Guide](docs/FILES.md#a-folder-such-as-a-web-interface).
- `Api::read_links` and `ReadLinks`: a short-lived address for one file, for `<img>`
  and `<video>`. The application decides again on each use and can revoke it, also
  while the file is sent.
  [Guide](docs/FILES.md#an-address-for-img-and-video). `examples/recordings` uses all
  three.
- Files (feature `files`): a handler returns a `FileReply` for a file or any other
  source that is read by position. Parts, versions, 304, 412, 416 and `HEAD` are
  answered without code of the application; the content is never held as a whole,
  and a file that changes meanwhile is a broken transfer, not a wrong one.
  Transfers have their own limit (`LifecycleConfig::max_file_transfers`) and take no
  place from requests. [Guide](docs/FILES.md), `examples/recordings`.
- **Changed:** a connection whose client takes nothing of what is ready for it is
  closed after `LifecycleConfig::stall_timeout`, 300 seconds unless set. Before, it
  was kept until the end of the application. A slow network is not concerned, nor is
  a connection with nothing to send. On Linux at most 128 KiB
  that were not sent yet wait in the kernel for each connection. `LifecycleConfig`
  has the new fields `stall_timeout` and `max_file_transfers`.
- `Api::allowed_hosts(AllowedHosts)`: answer only for the names of this server, so
  that a page whose domain was pointed at it (DNS rebinding) gets nothing. Checked
  before anything else on routes, unknown paths, preflights and WebSocket
  handshakes: 421 `host_not_allowed`, 400 `invalid_host`. Off unless asked for.
  `AllowedHosts::check` does the same for other routes of the program.
- `RunningApi::listener`: a program that serves `running.router()` with its own
  server accepts connections as `serve` does (`max_connections`, socket options,
  end). `shutdown` then waits for these connections, cuts off what is left after
  `drain_timeout` (`DrainTimeout`) and only then stops the resources. **Changed:**
  with `serve` it also waits, as long, for a connection that a handler upgraded
  itself and kept in a task of its own.
  [What each way gives](docs/OPERATIONS.md#inside-another-program).
- `Call::end_connection(code, detail)`: an operation ends the connection it was
  called on after its reply, for a sign-out or a removed device. No further call
  starts from then on (`connection_ending`), and a client that does not take the
  reply is closed in bounded time. `end_where` remains for all other connections.
- `Api::client_info(TrustedProxies)`: the address of a caller and the name of its
  program for authenticators, handlers, operations and open connections, the same
  on every way in. `X-Forwarded-For` counts only from proxies the application
  names. Off unless asked for. `Connections::list` gives the open connections.
- An authenticator can say why and for how long it turns a caller away
  (`AuthenticationRefusal`, `AuthenticationError::too_many_attempts`): 429 with
  `Retry-After` or 403 over HTTP, the same error with `retry_after` on a socket,
  `ConnectionError::Refused` for a `close_rule`. `ApiError::with_retry_after` does
  it for any error; the TypeScript client has `retryAfter`. **Changed:**
  `AuthenticationError` has the variant `Refused` and is `#[non_exhaustive]`.
- Fixed: a WebSocket on a slow line was closed for a missing pong while it was
  sending many small messages or still receiving data the ping was behind.
  Whatever arrives now proves the client alive, and an answer has the time the
  data before it needs. A client that is gone is still closed in bounded time.
- `OperationSocket::relay` (ADR 0040): calls of names nobody registered go, in the
  order they arrived, to an object of the application, which is also the one
  ordered source of what this connection is sent: events, answers and its end.
  Calls keep their limits, deadline and observation, and may outlive the
  connection. `examples/chat` uses it.
- `OperationSocket::max_in_flight`: bound the bytes a client has not confirmed, so
  that a proxy on a slow line does not collect megabytes ahead of a short reply.
- `AppTasks::spawn_admitted` owns work that something else bounds, such as a
  relayed call that is completed without its client.
- `ConnectionPolicy`: `allowed_origins` takes any scheme (`app://localhost`),
  `origin_rule` decides about origins that are not listed, `close_rule` gives the
  application its own close codes. **Changed:** `max_lifetime` is an `Option`;
  `None` is unlimited, and values above a day are allowed.
- `SignIn::or_headers`: one path for callers with a credential in the handshake
  and those who send it with the first message. **Changed:** a connection that
  did not sign in in time ends with the new `ConnectionError::SignInTimeout`
  instead of `Expired`; `OperationTransport::WebSocket` and `ConnectionContract`
  have `or_headers`.
- **Changed:** the rule of `OperationSocket::session` also gets the name the
  caller used, `|session, name, operation|`, so that it can judge a name only the
  fallback serves.
- `AppState::connections().end_where(code, detail, selects)` ends the open
  WebSocket and SSE connections of a caller whose access was taken away,
  including those whose caller is just being verified. The code is the reason of
  the close; handlers see the new `ConnectionError::Revoked`. **Changed:**
  `closed` of the TypeScript client gives the close code and reason.
- `OperationSocket::sign_in(SignIn::new(operation, credential))`: a caller that
  cannot send headers, such as a browser, proves who it is with its first call.
  Nothing else runs before; time, size, attempts and the number of waiting
  connections are bounded.
- `Operation::in_order(lane)`: calls of one connection to the operations of one
  lane run one after another in the order they arrived. The lane is part of the
  contract snapshot; losing it is a breaking change.
- Realtime memory is counted as it is used instead of reserved at the handshake.
  A default server accepts all 128 connections of a route instead of 31, and
  `queue_capacity` times `max_message_bytes` is no longer limited to 64 MiB. The
  totals stay exact. A refusal names its limit in the log
  (`realtime_limit_reached`) and in the metric `rt.limit NAME`. Limits that
  contradict each other fail `check`. **Changed:** WebSocket and SSE connections
  no longer use `LifecycleConfig::max_background_tasks`;
  `OperationSocket::long_replies` sets bytes apart that smaller long replies
  share; a request more than 16 KiB above the bound ends the connection (before:
  more than twice the bound); large messages need 16 KiB per second.
- `TaskSupervisor::spawn_admitted` owns jobs that something else bounds.
- Typed operations (`operations` feature, ADR 0036): define an operation once,
  write one `async fn(Call, Input) -> ApiResult<Output>`, call it in process
  and expose it as a managed HTTP endpoint.
- `Api::operation_socket` serves the same operations over a WebSocket: many calls
  at once, answers in the order they finish, cancellation per call, bounded
  memory per connection, long replies in parts, a replaceable message format
  (`Envelope`) and a rule per connection (`OperationSocket::session`).
- Live streams (`live` feature, ADR 0038): `Feed::publish` encodes an event once
  for every follower; `Operations::add_live` and `Call::follow` send a reply and
  then the events, over the operation WebSocket or as server-sent events.
  Positions resume without a gap or a repetition, slow followers follow the rule
  of the feed, `Feed::end_where` revokes open subscriptions.
- `Incoming::Call` has `after`; pieces of long replies are 16 KiB instead of 64,
  and replies, events and pieces share a connection by bytes. On Linux the
  kernel holds at most 32 KiB unsent for them, so a short reply no longer waits
  behind megabytes on a slow link.
- Test cases can follow a live operation (`then`, `events`), and the TypeScript
  client has `follow` when the application has live operations.
- CLI support for operations (`operations` feature of the CLI): `call NAME` and
  `test NAME`, `CALL` cases in process and over a real WebSocket, operations
  without a case as missing coverage, a `discover` section, and `contract
  typescript`, which writes types and a client without an external generator.
- CLI `preflight` (ADR 0037): every release check with one verdict, a remedy for
  each problem, and `--fix` for generated files only. `contract.released` names
  the contract clients were given last; without it the verdict is never `ready`.
- `contract breaking --revision` reads the baseline from a Git revision.
- `Authenticator::check_credentials` lets `doctor` find a configured key that no
  request can succeed with. Unexpected 401 responses point at the credential.
- `contract snapshot` and `contract breaking` cover the operations of a socket.
- `AppError::InvalidAt` names the route or operation of an invalid registration;
  diagnostics carry it as their subject.
- `Call::finish` completes begun work without its caller, bounded and awaited by
  shutdown. `Operations::add_blocking` and `Call::blocking` run blocking
  functions on bounded threads; both keep the call's concurrency permits until
  the work ends. `Operations::default_timeout` covers operations that name none.
- `ApiError` has public `status`, `code`, `detail` and `data` readers, accepts
  owned codes, and separates a private cause (`ApiError::unexpected`,
  `with_source`) from what a client sees. Problem documents may carry `data`.
  `Debug` no longer has access to a cause's text.
- `ApiModel` gains `check_model`; the derive forwards it to the type's
  `Validate` implementation.
- `OperationContext::cancelled` lets work that outlives a dropped future see
  that its caller stopped waiting.
- Embedding: only `RunningApi::serve` listens for process signals.
  `serve_with_shutdown` and `serve_listener_with_shutdown` stop on the caller's
  token alone; an application that wants signals there cancels the token after
  `apikit::shutdown_signal()`.

## 1.0.0-beta — first public release

This is the first public release; no previous APIKit version was
published. Earlier version labels below describe unpublished development only.
The beta is not a production-acceptance claim.

### Product scope

APIKit provides modular Rust API infrastructure on Axum and Tokio: explicit
access and request policies, managed resource and task lifecycles, typed
endpoint contracts and OpenAPI, and a CLI for discovery and testing. Optional
integrations cover SQL, caches, authentication, realtime, gRPC, jobs, events,
outbox, webhooks, object storage and static plugins.

### Changes since the earlier unpublished development history

- PRs #43–#46 integrate the E1 identity workflow, Q1 runtime work and E2
  bounded HTTP byte transfers and binary WebSocket support, retaining one
  request/deadline owner and the canonical contract inventory. Generated
  streaming SDKs remain unsupported.
- PRs #47–#50 integrate an optional maintained OIDC code-flow client, typed
  authenticated context, shared immutable error schemas, bounded byte-buffer
  reuse and shared pending-operation work. Application-owned session and
  authorization policy remain with the application.
- PRs #51–#52 reduce HTTP dispatch and body allocation work, consolidate
  managed request data, reuse byte windows and improve realtime wait handling.
  These changes do not establish a general CPU, memory or latency advantage.
- `a9559a6` starts the request deadline budget on the Tokio clock and makes
  the byte lifecycle deadline test deterministic, without changing the public
  `RequestContext.deadline` type.

### Intentional pre-release contract changes

The approved first-release package names are `apikit-rs`, `apikit-rs-core`,
`apikit-rs-macros` and `apikit-rs-cli`; Cargo dependency renaming can preserve
`apikit` imports. There is no previous published APIKit package to migrate.
Earlier unpublished API changes include `ResponseContract.schema` becoming
`Arc<Value>`; see [E1 API changes](docs/E1-API-CHANGES.md).

### Known limitations

- R1: candidate-wide platform, feature, CLI, contract, SDK, service and
  compatibility evidence must be verified on the actual release commit.
- R2–R4: production identity, TLS and authorization, durable recovery across
  host/HA failures, and independent-host sustained-load recovery remain open.
- R5–R6: contract evolution and actual package, notice, independent-build and
  signing/provenance evidence still need their respective release reviews.
- R7–R8: maintenance responsibility and remaining risk disposition, and
  separately recorded met/missed/unverified product targets, remain open.
- Experiment 5: reproduce small-download and WebSocket throughput on other
  machines with a separate capable load generator.
- Experiment 6: independently measure real user and agent task productivity.
- Experiment 8: the packaging rehearsal passed before publication; a clean
  external installation from crates.io is verified right after publication.
- Experiment 4 (SQLite active adapter): APIKit executes 14.5% fewer
  instructions and makes fewer allocations than the matched Axum fixture but
  allocates about 650 more bytes per request (larger boxed request futures);
  a user-space CPU gap (+5.94 µs per request) remains unexplained
  ([measurement](docs/performance/sqlite-cpu-2026-12-20/README.md)).
- Experiment 7 (Outbox duration): no difference between versions was shown;
  the same binary against itself varied by about ±10%, so effects of 5% or
  less are unresolved on this setup
  ([measurement](docs/performance/outbox-duration-2026-12-20/README.md)).
- 64 KiB upload: a fixed per-request CPU cost of about 10 µs versus matched
  Axum, mostly waiter registration and the managed request lifecycle
  ([measurement](docs/performance/upload-cpu-2026-12-20/README.md)).

## Unpublished development history — request deadline clock and byte lifecycle test

- Start the request budget on the Tokio clock. Admission, `OperationContext`
  and `ManagedBody` now check one clock; previously admission used
  `std::time::Instant`, so a paused Tokio test clock made later requests look
  expired. No behaviour change without a paused clock; not benchmarked.
  `RequestContext.deadline` keeps its `std::time::Instant` type and documents
  the clock.
- Make `deadline_cancellation_and_shutdown_drop_parked_producer_and_release_slots`
  deterministic (CI run 49604543790 at `1e8b206`): a 50 ms budget could expire
  before the consumer's first poll, dropping the producer unpolled. The parked
  deadline case uses virtual time; the unpolled case is a separate asserted mode.

## Unreleased — PR #39–#41 integration and product direction (ADR 0035)

- Integrate runtime, production-reliability and consumer-productivity work
  while preserving their histories, failed evidence and remaining targets.
- Fix the SDK command's finalization deadline gap: metadata writes and publish
  use the original deadline; a late successful rename returns an explicit
  failed-command category while retaining the complete output safely.
- Pace the bounded ownership soak from its start so a fast request path cannot
  exhaust the existing work cap before the required duration. Preserve the
  early-exhaustion failure, all cleanup assertions and the first failed CI run.
- Record the owner's unpublished/pre-alpha redesign policy. Inadequate APIs
  and examples may be replaced without compatibility shims; contract/data
  correctness, real checks and historical measurements remain required.
- Reorganize ROADMAP into current state, ordered work and completion evidence;
  retain earlier checkpoint text in ROADMAP-HISTORY. Plan coherent byte/live
  data, compression and optional payload protection on the existing owners.
  These planned capabilities are not new implemented features in this merge.

## Unreleased — production reliability after PR #38 (ADR 0034)

- Remove the CLI semantic compatibility test's filesystem/process clock race;
  require exact failure reasons in deterministic classifier and real CLI tests.
  Expired absolute budgets now fail before attempting to start another tool
  and before accepting collected output observed after the deadline.
  Existing production deadlines, fsync, output caps and report-v1 fields remain.
- Preserve native WebSocket write timeout as `Backpressure` in escaped
  connection contexts instead of losing that reason to `Cancelled`; tighter
  connection expiry and explicit cancellation retain their own categories.
- Add owned real-HTTPS JWKS/key retirement, entitlement revocation, secret
  rotation and provider failure/recovery acceptance with native TLS negatives.
- Extend PostgreSQL acceptance to killed application/outbox worker processes,
  durable inbox/business-effect reconciliation, unknown outcomes and fencing.
- Observe orphan multipart uploads after native S3 client process death;
  distinguish local journal cleanup, exact-key provider abort and configured
  lifecycle rules while protecting committed objects. Automatic age-based
  provider execution remains a separate acceptance condition.
- Add encrypted WS/SSE/generated-gRPC disconnect/backpressure/shutdown tests
  and a repeatable 600-second independent-process fixed-arrival network soak
  with full-body validation and post-idle native resource accounting.
- Update ADR 0034 and the R1–R8 matrix without declaring a phase, production
  deployment or release accepted. No publication or new platform is introduced.

## Unreleased — consumer cost and independent experiments (ADR 0033)

- Add `Endpoint::map_contract`, preserving canonical operation/response metadata
  while applying explicit request/query customization through the same validator.
- Add `RedisCoordinationResource::into_spec` with the existing native typed
  dependency; retain explicit deployment acknowledgement and normal graph ownership.
- Add controlled HTTP conversions for operation/SQL failures and
  `TransactionError::into_api_error` with application-owned domain mapping.
  Unknown commit/rollback/migration outcomes remain explicit; no automatic retry.
- Adopt the APIs in SQLite and enterprise references without changing shared
  business code, direct-Axum baselines or authored configuration. The SQLite
  example uses existing request cancellation/deadline codes instead of its local
  `operation_unavailable` code; enterprise failure contracts are preserved.
- Add independent maintenance-task experiment infrastructure, retaining failed
  attempts, missing telemetry and separate source/command/task evidence.
  Historical reports and all product thresholds remain unchanged.

## Unreleased — production acceptance preparation (ADR 0031)

- Preserve uncertain small-upload outcomes: after dispatch, an invalid adapter
  receipt now maps to the existing `StorageError::OutcomeUnknown` instead of
  `StorageError::Integrity`. HTTP remains 502 with code
  `storage_outcome_unknown` instead of `storage_failed`; reconcile the object
  before any application retry. This matches multipart finalization behavior.
- Add real peer-disconnect/partial-body/service-restart regressions, an owned
  verified-TLS proxy fixture and configurable bounded lifecycle soak. Keep
  request/task/connection cleanup and backpressure assertions explicit.
- Add an opt-in native PostgreSQL immediate-stop/restart fixture with retained
  business/outbox state and fencing checks. Isolate expiry test variants from
  SQLx's asynchronous rollback on drop, and regress fixture process-group
  cleanup, failed graceful stop and optimized-Python handling.
- Add local, non-publishing source candidate preparation from a clean exact Git
  commit, with normalized archive metadata, executable modes, per-file SHA-256
  inventory and artifact checksums. Ignore local ignored files, reject dirty or
  incomplete source trees, and preserve `publish = false`.
- Record reproducibility and source-integrity regressions in the existing
  source-check job; no registry access, tag, release or deployment automation is
  enabled. Source archives do not establish Cargo-package, binary, signature,
  platform or production acceptance.
- Add native Buf protobuf compatibility to the existing contract job: verify the
  pinned tool checksum, compare generated descriptors against the actual Git
  base, check registry/source scope in both directions, and exercise successful
  additions plus rejected field-number/RPC-streaming changes. Preserve separate
  generated-client, runtime policy and transport acceptance.

## Unreleased — integrated capabilities present at PR #34

This inventory records already integrated source capabilities, not a new
release or production acceptance. Exact execution evidence remains in
[VERIFICATION](VERIFICATION.md).

- **Typed composition and discovery (ADRs 0020/0021):** shared infrastructure
  builder and typed resource keys, provider-backed adapters, typed transaction
  and cache-loader errors, prepared audit records, machine-readable inventories,
  actionable check/doctor diagnostics, typed request headers, owned PostgreSQL
  fixtures and discovery-driven examples.
- **gRPC (ADR 0023):** optional native Tonic/Prost unary and all streaming forms,
  shared principal/tenant policy, bounded deadlines/messages/concurrency, owned
  shutdown, descriptor export and generated-client fixtures.
- **Jobs, events and webhooks (ADRs 0024/0025):** bounded supervised in-memory
  scheduling and local event delivery, explicit retry and deduplication, native
  Standard Webhooks verification/signing, managed HTTP and isolated CLI tests.
  These local queues and deduplication records do not survive process restart.
- **Transactional outbox (ADR 0026):** same-transaction PostgreSQL persistence,
  bounded dispatch, lease/fencing, durable delivery/retry/unknown states and
  recovery. At-least-once delivery is conditional; duplicates remain possible.
- **Object storage (ADR 0027):** optional OpenDAL S3 adapter, tenant-scoped
  exact-length streaming, finite transfer/buffer budgets, multipart ownership
  and cleanup, GET presigning and disposable-service tests. PUT presigning
  remains unsupported; crash leftovers require provider lifecycle cleanup.
- **Static plugins and integration (ADR 0028, PR #34):** typed manifests,
  dependency/feature compatibility and registration of existing resources,
  policies, transports, outbox and storage. One Resource Lifecycle and
  TaskSupervisor retain ownership; there is no dynamic loader or plugin sandbox.

## Unreleased — optional realtime (ADR 0022)

- Add independent `websocket`/`sse` features, typed JSON connection API and existing verified principal/tenant policy integration.
- Separate HTTP handshake budgets from bounded session lifetime/idle/heartbeat/queue policies; share existing TaskSupervisor and resource shutdown.
- Add real local WS/SSE fixture exchanges, discovery metadata, finite metrics and protected notification/stream example.
- Keep default features and existing public fixture/endpoint shapes unchanged; document HTTP/1 WS, no automatic replay/cache/idempotency and remaining production limits.


## Unreleased — 0.3.0 security and release stability (ADR 0018)

- Record the bounded defensive source review, threat model, private disclosure
  guidance and public Rust/HTTP/CLI compatibility policy.
- Fix raw-JSON CLI credential redaction while preserving transmitted bytes;
  require HTTPS for production live-target declarations. Keep explicit isolated
  development/test loopback behavior and version-1 CLI reports.
- Add MSRV, dependency advisory/license/source and public API gates; remove
  observed deprecated provider initialization and compiler warnings.
- Replace the affected SQLx 0.8 SQLite dependency graph with published SQLx 0.9.1
  and an optional `libsqlite3-sys 0.40` floor for
  [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html).
  The advisory is not ignored. SQLite compilation and the isolated in-memory
  regression require version 3.54.0 or newer.
- **Compatibility:** native SQLx types are public API; direct SQLx consumers
  must align with 0.9.1. This intentional boundary moves the unpublished workspace
  to 0.3.0. HTTP application versions and CLI report versions are independent.
  Packages remain `publish = false`, and the license is unchanged. Exact candidate
  verification, including the first failed dependency gate, is recorded in
  [VERIFICATION](VERIFICATION.md); this entry is not a passing-CI claim.

## Unreleased — PR #9–#11 integration

- Unite verified PrincipalContext, issuer-safe traffic scope and default-redacted audit actor identity; retain the explicit legacy trust adapter only when no Authenticator is configured.
- Compose typed authorization and traffic policy, reauthorize cache/replay/304 on every request and recheck principal lifetime after traffic waits.
- Reuse one OperationContext/TraceContext across admission, verification, traffic, handlers, managed HTTP and OIDC. Record early rejection and completion once.
- Wire the existing SQL, CacheAside/HttpCache, resilience and traffic observation contracts; replace normal HTTP-cache bypass error sentinels with explicit uncached results.
- Preserve all source features, services, trybuild and CLI gates; the union has 31 feature configurations and 42 jobs. New tests target cross-module invariants; exact execution evidence remains in VERIFICATION.

## Unreleased — observability, audit and outbound operations

- Add bounded common operation/dependency metrics, request lifecycle accounting, cumulative latency histograms/percentile estimates and independently optional Prometheus/OpenTelemetry API adapters.
- Validate and propagate typed W3C trace context while preserving existing request IDs, TraceCapture and RequestContext contracts.
- Add opt-in typed/redacted audit events and bounded persistence/flush contracts with explicit durability and existing resource/supervisor ownership.
- Preserve native HttpClient and add a managed named-destination HTTP/1 path with egress/DNS/redirect, request/exchange/body limits, shared deadlines/cancellation and explicit existing resilience binding.
- Add regression sources, seventeen feature configurations and ADR 0013; retain the independent source-PR scope; the integration above binds its contracts to the other engines. CI evidence is recorded separately.
## Unreleased — traffic, idempotency and HTTP cache (ADR 0012)

- Optional global/profile/endpoint/principal quotas, strict bounded coordination key admission, Moka/Redis atomic compare-exchange and 429/Retry-After. Existing cache engines and Redis connection ownership are reused.
- Opt-in scoped request fingerprints, atomic claim/completed replay TTL and persistent uncertain outcomes. Explicit fenced reconciliation; no handler retries, lease takeover or exactly-once guarantee.
- Conservative RFC 9111 origin cache over CacheStore/CacheAside: explicit privacy, Vary, freshness, ETag/GET/HEAD/304 and same-instance exact invalidation.
- Additive trusted-scope integration boundary, typed resource-backed traffic policies, shared OperationContext and Once-only ResilienceManager calls. Existing public Config/Endpoint/PolicyProfile/Authorizer shapes stay unchanged.
- Post-start policy-binding errors await cleanup; additive AppError::BuildCleanup retains both causes when shutdown also fails (downstream exhaustive error matches must include the new variant).
- Preserve existing CI and add traffic feature isolation, router failure/isolation regressions and isolated Redis/Valkey coordination tests. Verification is recorded separately; P1 remains open.

## PR #5–#7 integration

- Preserve native SQL/cache, typed configuration/secrets/resilience, endpoint macros, OpenAPI and CLI capabilities on merged PR #4.
- Share operation deadline/cancellation and completion checks across request and adapter budgets; preserve explicit Once/Repeatable semantics.
- Correct explicit CLI text-response schemas and verify dependency problems/HEAD in both transports.
- Reconcile the source-generated lockfile/docs and extend independent feature coverage without relaxing CI gates.

## Unreleased — configuration, secrets and dependency resilience

- Add transport-independent typed settings with explicit JSON/base/profile/environment precedence; adapt to existing HTTP Config without changing its fields.
- Add validated provider:key references, async secret provider contract and environment provider, zeroizing secret values, bounded resolution and opt-in exact-value redaction.
- Add explicit bounded repeatable retry with exponential equal jitter, per-dependency fail-fast bulkheads and generation-safe circuit breaker with one half-open probe. No automatic adapter replay.
- Preserve absolute request and supervisor deadlines/cancellation; optional resource graph ownership closes and drains managed operations. Add safe facade problem mapping and regression sources. CI evidence is tracked separately; no phase is declared complete.

## Unreleased — integration of PRs #1, #2 and #3

### Core lifecycle and task supervision

- Cancellation-safe startup coordinator/result handoff; successful-sibling rollback and separate global startup/cleanup deadlines.
- Shutdown continues under its bounded owner after a caller drops the wait; stop/panic/timeout failures remain visible. Current state snapshots preserve startup evidence and protect terminal shutdown states.
- Explicit opt-in, bounded, one-attempt in-place recovery with positive post-health verification; immutable handles remain unchanged.
- Task ownership/names/IDs, bounded completion records and visible eviction, timeout/panic/abort distinctions, opt-in sibling cancellation and resumable absolute-deadline shutdown.

### HTTP lifecycle and policies

- Central method/fallback request coordinator with scoped admission, authorization, one absolute deadline, cancellation and completion.
- Additive `RequestLimits` / `Api::route_with_limits`: application → named shared profile → endpoint overrides only tighten timeout/concurrency/body budgets and never relax access.
- Correlated RFC 9457 normalization for 404/405/413 and raw extractor errors; protocol headers, native HEAD, explicit application problems and readiness JSON are preserved.
- Bounded stage traces and request spans; cancellation helpers for app-owned dependency futures.

### CLI and test runner

- Registered positive/negative fixtures, strict fixture v1 files, listing/selection and per-case resource factories; legacy `run(Api)` retains explicitly shared isolation.
- Environment-backed credential/header references, real authorizer/extractor execution, header/JSON/offline Draft 2020-12 response checks and registered success-schema inference.
- Additive version-1 reports and stable exit precedence; skipped/empty/unprobed coverage stays incomplete and cleanup failure retains assertion evidence.
- Owned HTTP/1 loopback transport; conservative changed-map selection and serial fresh-artifact watch with stale-result suppression.

### Integration corrections

- Preserve cleanup ownership when Core hands resources to Runtime and when facade/CLI callers are cancelled or dropped. Serving retains the owner through graceful drain; its total stream/server drain is still unbounded.
- Retain the application while cancelled loopback handler/body tasks finish dropping, preventing managed-resource cleanup from racing active request work.
- Align CLI inference/coverage with built-in static health-route precedence; verify normalized HTTP errors and endpoint budgets through both CLI transports.
- Reconcile Cargo dependency declarations and the committed lockfile; consolidate CI while retaining independent core/HTTP, full-workspace, CLI smoke and PostgreSQL gates. Full workspace formatting/lock validation remains blocking.
- Keep core ADR 0006 and renumber HTTP lifecycle to ADR 0007; reconcile roadmap/features/current architecture and historical verification evidence. Existing `main` license and package metadata are retained; this integration introduces no licensing decision.

### Compatibility

Existing required Resource methods and facade/CLI entry points remain. New core error variants affect exhaustive downstream matches; additional TaskReport fields affect struct literals. Task capacity is limited to 65,536 and default global startup/cleanup budgets are 30 seconds each. CLI factory isolation does not reset shared external databases.

Custom non-problem 4xx/5xx bodies now become generic safe problems; use controlled `ApiError` detail or an explicitly application-owned `application/problem+json` contract. Request cancellation ends at response creation and cannot undo committed effects. Automatic recovery/task restarts, streaming/CPU/process-memory guarantees, MSRV and production-readiness remain open. See [verification](VERIFICATION.md) and [integration provenance](docs/INTEGRATION-PRS-1-2-3.md) for exact source and CI scope.

## Unpublished development history — initial pre-alpha (internal 0.2.0 label)

- Bounded startup waves, deterministic sibling rollback, on-demand health/dependency propagation; shared policy profiles and cooperative task supervision.
- Validated JSON/query/path, bounded offset pagination, explicit OpenAPI 3.1 metadata/schemas, operation IDs and version/deprecation.
- Optional native SQLx PostgreSQL/SQLite, Moka cache and reqwest HTTP client.
- Embedded CLI inferred status, JSON-pointer/duration assertions, loopback/trace/health/OpenAPI and versioned reports.
- Default/all-feature Linux/Windows CI and disposable PostgreSQL service smoke. Initial source-only delivery was followed by the baseline verification recorded in [VERIFICATION.md](VERIFICATION.md).

## Unpublished development history — initial seed (internal 0.1.0 label)

- Workspace, resource graph/registry, managed HTTP runtime, validation, policy hook and request budgets.
- CLI launcher/in-process smoke runner, example, initial regressions, roadmap and architectural records.
- No registry publication; roadmap scope has never implied a stable or production-ready release.

## Unreleased: endpoint macros and typed contracts

- Optional `apikit-macros` crate and facade `macros` feature: attribute endpoints, typed route registration and explicit model validation adapter.
- Schemars Draft 2020-12 schemas, OpenAPI 3.1 status/media and explicit security declarations; CLI selection from the same registered contracts.
- Quickstart converted to macro registration; trybuild and router/contract regressions added. Verification pending.
