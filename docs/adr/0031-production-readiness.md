# ADR 0031: production acceptance and failure evidence

Status: accepted for this bounded implementation; **production/release acceptance remains open**.

Date: 2026-12-12

Baseline: PR #34 main `ee4dee40d00299459775b8f365f397d57842059f`.

## Context

The integrated APIKit source has real lifecycle, native-service, protocol,
security and compatibility gates, but the P0–P3 roadmap still distinguishes
implemented slices from production acceptance. Prior green CI does not prove a
new candidate, a long soak, actual deployment TLS/identity, native failover,
or reproducible signed distribution. Outbox and object storage also have
external effects whose acknowledgement can be lost after they commit.

This work prepares existing capabilities for review without adding a platform,
replacing native drivers, taking over the performance/productivity workstreams,
or publishing an unapproved version.

## Decision

1. Evaluate every open phase criterion in [PRODUCTION-READINESS](../PRODUCTION-READINESS.md).
   Keep capability, candidate test evidence, deployment acceptance and owner
   release approval separate. Missing, failed, skipped and inconclusive gates
   remain non-green. Preserve existing roadmap checkboxes and product targets.
2. Extend existing isolated tests at the actual failure boundary: native peer
   disconnect before headers/while streaming, outbound partial-body failure and
   same-address restart, lost storage/outbox acknowledgements and cancelled
   cleanup ownership. Continue using the existing Resource Lifecycle,
   TaskSupervisor, operation deadlines and byte/connection permits.
3. Conservatively classify a small PUT's invalid post-dispatch receipt as
   `StorageError::OutcomeUnknown`, using the same mutation-error mapping as
   multipart completion. A remote object may already exist. Do not count the
   operation as successful, infer rollback or automatically retry a write.
4. Exercise verified TLS through an owned loopback terminating proxy and the
   actual APIKit application, including certificate/hostname rejection and
   backend outage/restart. This is fixture ingress evidence, not native inbound
   TLS support or acceptance of a production ingress, OIDC provider, mTLS,
   WebSocket/gRPC proxy or private-CA client configuration.
5. Prepare an unpublished source archive from a clean exact commit with
   normalized metadata, Git-blob integrity, SHA-256 inventory and refusal of
   dirty/ambiguous source. Reuse the existing source CI job for fast integrity
   tests. No tag, package, registry mutation, signature or release is created.
6. Preserve Rust, CLI v1, OpenAPI, protobuf, macro, Cargo feature and persisted
   outcome compatibility as distinct surfaces. A freshly exported descriptor
   compared to itself is not historical protobuf compatibility evidence. Add
   SHA-256-pinned native Buf 1.76.0 FILE checks to the existing contract job:
   actual generated current descriptor versus the exact base's committed
   descriptor, or complete base proto sources for the first bootstrap. Validate
   current source/generated scope in both directions and exercise six native
   positive/negative fixtures. Keep current export drift and generated-client
   acceptance separately required; no custom protobuf compatibility engine.
7. Run bounded local checks first and record their exact scope. Do not consume
   full CI repeatedly to update documentation or mislabel budget-skipped jobs.
   The selected release candidate still requires all existing mandatory gates.
8. Make PostgreSQL process-crash recovery repeatable with an explicitly opted-in
   owned native cluster, durability settings enabled, immediate stop/restart,
   a changed server-start timestamp and retained business/outbox/fencing state.
   Retain ordinary pool-reconstruction coverage without relabeling it process
   recovery. The POSIX helper owns process groups and bounded teardown; failed
   graceful cleanup stays failed after a successful force stop. Fast negative
   controls reuse the existing source-check job.

## Compatibility

No public Rust signature, feature default, dependency pin, lockfile, package
version, license or report-v1 layout is changed by the storage fix. For an
invalid receipt after small PUT dispatch, HTTP status remains 502; the safe
machine error changes from `storage_failed` to `storage_outcome_unknown`.
Consumers must reconcile authoritative state and must not blindly repeat the
write. This aligns the already-existing multipart and mutation contract and is
documented in [MIGRATION-0.3](../MIGRATION-0.3.md) and the changelog.

The source-candidate tool is separate from the embedded application CLI and its
report schema. It never authorizes publication and does not satisfy native Cargo
package, binary/SDK reproducibility, signing or support-policy acceptance.

## Verification and consequences

The invalid-receipt regression was executed before the fix: 17 storage tests
passed and the new test failed because `Integrity` was returned instead of
`OutcomeUnknown`. After the minimal mapping fix all 18 passed. The outbox runtime
suite passed 13 tests including lost settlement after destination acknowledgement.
These are adapter-contract tests, not native database/S3 durability proof.
Separately, the owned PostgreSQL 16.4 process-crash run passed 13 outbox and five
SQL fixture tests plus the outbox CLI acceptance; it left zero fixture schemas,
stopped the cluster and removed its data. The first native run exposed a test
race: dropping a SQLx transaction queues rollback, so immediate reuse of the
same row can legitimately be skipped while its lock remains. Independent test
variants now use separate fixtures; the expiry and fencing assertions remain.
The native S3 run passed three storage tests and eight file API cases with zero
pending multipart uploads and remaining objects after cleanup.
Generated Rust and TypeScript clients compiled and passed their acceptance
against the same owned API. The 120.004-second ownership soak completed
1,417,072 request/error/cancellation cycles across 16 workers; it is not real
network load or process-RSS evidence.
Remaining exact command results, native services, compiler/platform scope and
unavailable checks are recorded in [VERIFICATION](../../VERIFICATION.md).

The new source/transport fixtures do not weaken assertions, hide failures, fetch
external runtime schemas or target third-party deployments. Real services and
protocol doubles remain separately identified. Repeated short tests and the
owned soak (20-second default; locally also executed for 120 seconds) cannot
establish long-duration deployment safety or RSS/CPU limits. Early exhaustion
of the requested soak's finite per-worker work cap fails as incomplete.

Production TLS/identity/IAM, application-worker death and HA/failover/host-loss recovery, orphan upload
lifecycle, independent long soak, all-platform compatibility, release naming,
complete registry packaging/signatures and product-owner approval remain
explicit release gates. No phase is marked complete by this ADR.
