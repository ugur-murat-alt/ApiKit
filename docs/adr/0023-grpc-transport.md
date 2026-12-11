# ADR 0023: Optional native gRPC with shared application ownership

- Status: Accepted implementation decision; executed candidate evidence remains separate in VERIFICATION.
- Date: 2026-12-11
- Baseline: main `b6eeae7`, after PR #25 and its PR #26 product-target integration.
- Scope: bounded gRPC capability increment in P2; other phase and product acceptance gates remain open.

## Context

The distributed-services product profile needs protobuf contracts, generated
clients and unary/streaming RPCs. APIKit already has verified PrincipalContext,
typed authorization, operation budgets, request admission, Resource Lifecycle,
TaskSupervisor and graceful shutdown. A second lifecycle or protocol engine
would duplicate owners and make REST/gRPC domain behavior harder to share.
Treating protobuf as JSON HTTP would lose native gRPC status/trailer, streaming
and client-timeout semantics.

## Decision

1. Add one default-disabled facade `grpc` feature using Tonic/Prost and native
   generated server code. Narrow dependency features; enable HTTP/2 on the
   existing native transport only through this opt-in. Core remains
   transport-neutral and no default gRPC task, codec, listener or provider is
   installed. CLI client/channel dependencies are separately opt-in.
2. Register a generated service factory, its descriptor set and explicit
   `GrpcServicePolicy` through `Api::grpc_service` and `grpc_service!`. The
   macro applies native encoding/decoding message limits. Descriptor methods
   populate canonical POST registrations in the existing application metadata,
   including client/server-streaming flags and explicit access/RoutePolicy.
   `GrpcServicePolicy::profile` binds all methods to an existing named profile's
   shared capacity/deadline; its Access must match every bound method. Explicit
   method overrides replace the service's access/route defaults and remain
   subject to application/profile tightening checks. Registration is checked
   before resource startup.
3. Use the existing request budget/admission and authentication path to install
   the same verified principal/OperationContext. A client gRPC timeout may
   shorten the configured server deadline, never widen it. Existing typed
   authorization and any additional Authorizer remain restrictions, not a
   second identity system. Domain object checks remain application-owned.
4. Preserve the budget and capacity owner through response-stream termination.
   Tonic owns framing and codec backpressure. `GrpcContext::spawn_stream`
   supplies a bounded producer stream through the existing TaskSupervisor;
   cancellation/drop/shutdown stop cooperative work before managed resources.
   Native upstream streams remain explicit escape hatches with application
   responsibility for their own domain production.
   The producer's existing OperationContext owns its RPC deadline; the task
   supervisor retains admission/shutdown ownership without a second timer at
   the same instant that could turn a normal RPC timeout into task failure.
   Supervised producer futures retain the calling tracing span and the shared
   operation's validated trace context.
5. Keep gRPC outcomes as native statuses/trailers. Do not apply HTTP JSON
   problem normalization, JSON-schema buffering or implicit HTTP cache/replay
   to protobuf bodies. HTTP success alone cannot prove RPC success.
6. Reuse the finite observation catalog and validated trace context. Registered
   method identities/categorical outcomes are labels; credentials, payloads,
   principals and tenants are not. Application-provided Status details remain
   the application's redaction responsibility.
7. Expose registered protobuf contracts through `Api::grpc_contracts`,
   `protobuf_descriptor_sets`, `discover --json` and an additive
   `contract protobuf --out FILE [--check]` exporter. Merge descriptor files
   deterministically, reject conflicting definitions, and retain offline
   ownership. Native `tonic-prost-build` supplies Rust generation; no reflection
   service, schema fetcher or new SDK compiler is added.
8. Add typed native gRPC exchanges to the existing CLI fixture runner. All four
   RPC forms use an owned HTTP/2 loopback listener, existing credentials,
   setup/teardown and resource cleanup. `--local`, `--allow-write` and the
   isolated factory attestation are required. Preserve report v1/exit semantics;
   report native status separately and do not fabricate an observed HTTP code.
9. Provide an executable quote example where REST and gRPC call shared domain
   behavior against one managed resource. Generate and exercise actual native
   Rust clients. Keep HTTP/OpenAPI and protobuf contracts distinct.

## Ownership and transport differences

The factory receives AppState only after the existing resource graph builds.
The same registry supplies native handles to both transports. There is no
second pool, recovery loop, application supervisor or shutdown coordinator.
The #27–#29 composition tests also exercise this ownership with installed jobs,
event consumers and signed managed-HTTP webhooks. Their static worker reservation
reduces the existing supervisor capacity available to native stream producers;
capacity exhaustion remains a visible native `ResourceExhausted` outcome.
Explicit `serve_listener_with_shutdown` retains the existing server owner for
an externally bound listener, including the CLI's owned ephemeral loopback.

Unary lifetime includes its response. Server-streaming lifetime includes all
output and terminal status; client-streaming input remains native Tonic
Streaming; bidirectional input/output progress independently under the same
bounded operation. Message byte caps and bounded output queues complement the
server's existing concurrency/deadline controls. They are not hard process-RSS,
CPU or cross-process quota guarantees. Blocking work must not bypass the
cooperative runtime contract.

Producer capacity is 1..=1024 messages and its configured encoded budget
(`capacity * max_encoding_message_bytes`) cannot exceed 64 MiB. Native codec
limits retain upstream `OutOfRange`; APIKit capacity/producer admission uses
`ResourceExhausted`. Operation cancellation/deadline and authentication map to
their native codes, with provider outage `Unavailable`. Malformed/ambiguous
client timeout metadata is `InvalidArgument`. HTTP/2 and native gRPC protobuf
content types are required; raw internal/provider diagnostics are not returned.

Queue acceptance is not remote delivery. Cancellation/deadline cannot prove
rollback of committed database or external effects. No automatic retries,
idempotency, response cache, online revocation or per-message business policy
is inferred from a method name. Use the existing domain authorization and
explicit resilience/transaction mechanisms where applicable.

The built-in example uses owned plaintext HTTP/2. Production ingress TLS,
certificate/hostname trust, mTLS identity mapping and proxy behavior require
separate deployment acceptance. gRPC-Web and arbitrary remote CLI calls are
outside this increment. Headers/metadata are not trusted identity or tenant
assertions; only the configured verifier establishes PrincipalContext.

## Compatibility and optional costs

The addition preserves existing HTTP APIs and default feature sets. Native
Tonic/Prost public types are a documented upstream dependency boundary. CLI
reports add gRPC metadata while retaining existing field meanings and exit
precedence; skipped/incomplete/cleanup-failed results cannot count as success.
Protobuf schema evolution remains application-owned, distinct from existing
OpenAPI snapshot/breaking checks.

Default consumer normal/build dependency graphs must exclude Tonic/Prost and
protoc/codegen dependencies. Enabling an unused feature is measured separately
from disabling it and from actively serving gRPC. The existing optional-feature
performance workflow adds a gRPC profile and retains provenance/uncertainty.
A feature tree, linker elimination or small noisy difference does not prove
literal zero cost. No defaults are expanded to make a test compile.

## Product targets and validation

[PRODUCT-TARGETS](../PRODUCT-TARGETS.md) remains authoritative. The guide
predeclares a shared-domain distributed-services capability profile; functional
success is independent of infrastructure reduction or performance acceptance.
No direct-Tonic comparator, productivity percentage or active gRPC runtime
result is invented. The >=20% applicable recurring-infrastructure target,
advanced >=40% target and runtime target levels need matched measurements.

Required source/locked-resolution/format, default/all-feature, isolated grpc,
platform/MSRV, dependency/license, public API and existing REST/SDK gates remain.
Real owned loopback tests exercise all four generated RPC forms, policy and
lifecycle failures; existing CLI tests cover typed response/status assertions,
descriptor export and visible incomplete/error outcomes. Broad verification
belongs in GitHub CI rather than repeated local Cargo runs. Record actual
candidate results/failures separately; correction artifacts are not passing CI.

Production TLS/proxy/load, online revocation, reflection, additional generated
languages, comprehensive protobuf breaking analysis, dedicated active gRPC
benchmarks and long-soak acceptance remain open. This ADR does not authorize
merge, publication, license changes or a production-readiness claim.

## Alternatives considered

- A new protocol/serialization engine would duplicate Tonic/Prost.
- A parallel resource/task lifecycle would permit divergent cleanup ownership.
- Treating gRPC as JSON routes would erase native status/trailer and streaming
  semantics and expose incompatible HTTP body/cache behavior.
- A custom SDK generator or reflection scanner would add another contract
  implementation and unnecessary network behavior.
- Unconditionally compiling gRPC/codegen would charge default REST consumers
  for an unused optional transport.

## References

- [Tonic 0.14.9 features](https://docs.rs/crate/tonic/0.14.9/source/Cargo.toml.orig)
- [Tonic native server codec limits](https://docs.rs/tonic/0.14.9/tonic/server/struct.Grpc.html)
- [Tonic generation and transport](https://github.com/grpc/grpc-rust)
- [Prost](https://github.com/tokio-rs/prost)
- ADRs [0006](0006-core-lifecycle-supervision.md), [0007](0007-http-request-lifecycle.md),
  [0011](0011-authentication-authorization.md), [0013](0013-observability-audit-outbound.md),
  [0016](0016-performance-lifecycle.md), [0018](0018-security-release-stability.md),
  [0020](0020-typed-infrastructure-composition.md), [0021](0021-developer-agent-discovery.md).
