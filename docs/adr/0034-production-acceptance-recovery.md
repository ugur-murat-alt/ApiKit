# ADR 0034: production acceptance, rotation and process-death evidence

Status: implemented for review; **production and release acceptance remain open**.

Date: 2026-12-13

Baseline: main after PR #38, `88d72022b2ab9764522ee0535f8651936162c27e`.
ADR 0034 did not exist on this baseline; this decision extends ADR 0031 without
rewriting the earlier results or allocating the intervening ADR identifiers.

## Context

PR #38 completed its historical candidate CI after one unchanged diagnostic
retry. Its first CLI compatibility failure remains evidence: the semantic test
coupled two synchronous durable writes and two OS processes to a one-second
deadline. The precise source of that hosted delay was not measured. A second
assertion accepted any runtime exit 3, allowing an unintended timeout to satisfy
the expected empty-findings failure. Neither a retry nor a larger timeout
establishes deterministic error classification.

The production matrix also distinguishes protocol doubles, pool reconstruction
and short in-process repetition from real HTTPS exchanges, killed application
processes, authoritative receiver state and independent scheduled network load.
Those distinctions remain necessary even when all functional tests pass.

## Decisions

### 1. CLI classification and absolute deadlines

Extract the existing private version/report classification into functions used
by the actual CLI. Exercise their exact exits, findings and error categories
without filesystem or child scheduling. Retain real-tool unchanged/additive/
breaking acceptance and add four native CLI failure fixtures, including proof
that the supplied arguments and both prepared OpenAPI files were inspected.
The existing real-child short deadline and output-size tests remain intact.

Reject an expired absolute command budget before attempting to start a child.
Preparation and both invocations still consume one budget; neither its start
nor the production timeout changes. The regression was executed before the
guard: an already expired budget with an absent executable returned
`tool_not_available`, demonstrating that spawn was attempted first. It now
requires `tool_deadline_exceeded` with exit 3. This is a reason-precedence fix,
not permission to retry a contract tool or to ignore a failed gate.

Also check that same deadline after collecting successful child output. Tokio
polls the inner future before its timeout, so a ready output first observed
after the deadline can otherwise be accepted. A deterministic ready-future
counterexample failed before this completion guard and passes with it. At this
boundary the child is reaped and both pipes consumed; the existing failure
path retains its bounded kill/reap behavior.

### 2. Real HTTPS rotation through the existing application boundaries

An opted-in fixture owns a temporary CA and loopback HTTPS discovery/JWKS,
entitlement and secret endpoints. Native reqwest/rustls verifies the chain,
hostname and validity before OIDC validation. Positive discovery and negative
native connection checks prevent an issuer mismatch from masquerading as a
certificate rejection. JWT signatures use the existing native library and
disposable test keys, never new cryptography.

The application supplies its existing private-CA `OidcDocumentSource`,
`SecretProvider` and per-request `Authorizer` implementations. The public-egress
default stays restrictive. A → A+B → B rotation preserves overlap and rejects
the retired key after the declared snapshot lifetime. Expired snapshots during
issuer failure cannot become stale success. The same valid token is denied
after entitlement revocation, with handler execution counted separately.
Secret rotation rejects the previous API key on the next resolution; provider
failure denies access and recovery works without rebuilding the application.

This accepts the tested extension contracts and wire behavior. It does not
accept a commercial/deployment issuer, default public-DNS interoperability,
instant JWT revocation, online reauthorization of an already open stream or
automatic credential replacement in existing SQL/Redis pools.

### 3. Application and outbox process death with authoritative reconciliation

Extend the existing PostgreSQL suite/owned-cluster runner. Kill a child APIKit
application during its actual router's POST transaction before commit and after
confirmed commit but before its response. The request is in-process inside the
child; this is process/transaction evidence, not a network-disconnect test.
Reopen state from a separate process/connection
and assert business and outbox state together. An unavailable HTTP response is
not evidence that a transaction rolled back.

Kill an actual supervised outbox worker after the receiver transaction has
committed its inbox and business effect but before acknowledgement/settlement.
Restart independently using the same database. The receiver's unique durable
delivery identity and payload comparison reconcile redelivery without a second
business effect. Assert lease/fence progression, stale settlement rejection,
durable attempt/unknown state and the explicitly disabled retry case.

The existing Resource Lifecycle, TaskSupervisor, SQLx transaction and outbox
protocol remain the only owners. Fencing protects outbox state; it does not
undo a receiver effect. This single-node process-death evidence does not accept
host/power loss, HA/failover, a production receiver, retention or unconditional
eventual/exactly-once delivery.

### 4. Lost multipart IDs and native provider cleanup

Use the existing owned native S3 runner to observe a real incomplete upload
after its client process is killed. Independently list the provider's multipart
state. Reopening an empty APIKit cleanup journal must not imply that the remote
orphan disappeared. Verify an unrelated committed sentinel object before and
after an exact-key native abort; cleanup cannot remove a possibly committed
application object to make counts pass.

Configure and read back an enabled, bucket-wide, multipart-only native lifecycle
rule. Match its semantics, including a provider's canonical omission of an
empty filter; reject tag/unrelated-prefix filters, disabled rules and rules
that expire or transition committed objects. Retain rule acceptance, explicit
native abort and automatic lifecycle execution as distinct evidence. Reading
back a one-day rule does not prove it has run; that longer provider/operator
acceptance remains open. No durable local journal or new cleanup daemon is
introduced.

### 5. Transport ownership over a real encrypted proxy hop

Reuse the existing temporary certificate fixture and native OpenSSL TLS byte
relay with finite connections, socket timeouts and joined workers. Actual
WebSocket/SSE clients and generated Tonic clients exercise encrypted-hop
messages, abrupt proxy loss, readmission, slow-reader backpressure and bounded
shutdown. Native gRPC framing/stream semantics remain Tonic's responsibility.
Observe producer drops and resource-stop ordering, not only status codes.

The actual slow WebSocket peer exposed a runtime inconsistency: native write
timeout reported `Backpressure` to metrics, but an escaped connection context
later reported `Cancelled`. Preserve the same terminal cause in that context,
as the queue-send timeout already does. Retain `Expired` for the tighter
connection deadline and `Cancelled` for explicit cancellation. A real TLS
regression and three deterministic timer/cancellation cases cover the repair;
queue sizes, timeouts, close codes and supervisor ownership do not change.

The test-only native clients reach an explicit loopback TLS bridge. This proves
the configured encrypted hop and protocol preservation; it does not test a
production ingress, native Tonic TLS configuration, mTLS, HTTP/2 WebSocket or
provider-specific proxy behavior. No product TLS stack or proxy is added.

### 6. Repeatable independent scheduled load and quiescence

Extend `scripts/run-transport-tests.py` rather than creating a load platform.
The application is a separate OS process from the generator/proxy. Predeclare
600–3600 seconds, a fixed arrival rate and finite worker/pending bounds. Arrival
times are independent of prior responses; omitted, late, rejected or invalid
arrivals fail acceptance. Consume and validate every full response body.

Sample actual application CPU, RSS, file descriptors and threads, then observe
a declared idle interval, require descriptor/thread reclamation, prove
readmission and retain graceful process/proxy cleanup. The generator CPU scope
includes its co-located TLS proxy and sampler. RSS is an observation, not a hard
bound, allocator-release promise or comparative performance verdict.

The existing CI lifecycle job explicitly runs a 600-second/10-arrival-per-second
profile with 16 maximum in-flight operations and 10 seconds of idle observation.
Its job budget includes that added duration and compilation; individual runtime
limits and the original lifecycle soak remain unchanged. This is finite local
acceptance on a shared host, not independent-host capacity or production-duration
deployment soak. The performance/productivity workstreams retain their targets.

## Compatibility and evidence

No public runtime API, default feature, dependency pin, persisted outbox schema,
cache/idempotency key format, report-v1 layout, package version or license is
changed. Existing pending/unknown records retain their interpretation; no
migration or destructive cleanup is implied. Actual-base Rust/OpenAPI/protobuf,
generated consumers, feature/MSRV/platform and supply-chain gates remain required.

Fast negative controls reject empty/skipped tests, incomplete check inventories,
unsafe/mis-scoped cleanup, shortened load and failed fixture teardown. Newly
ignored wire/service tests require explicit runner calls in the existing jobs;
their ordinary-suite ignore is not a pass. Failed attempts and environmental
blocks remain in the [candidate ledger](../verification/production-2026-12-13.json)
and [verification narrative](../../VERIFICATION.md).

[PRODUCTION-READINESS](../PRODUCTION-READINESS.md) keeps R1–R8 and all P0–P3 parent
criteria open wherever their remaining conditions are unproved. Source and
fixture success cannot authorize release. No merge, deployment, package
publication, new infrastructure platform or weakened quality gate is part of
this increment.
