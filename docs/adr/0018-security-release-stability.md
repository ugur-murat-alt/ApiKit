# ADR 0018: Security review and release stability

Status: accepted for implementation; candidate CI evidence is tracked in VERIFICATION.
Date: 2026-12-10.
Baseline: main `c001c292b458a05eda96ca9e6a4959d29339b39d`, after PR #16.

## Context

The integrated runtime has explicit authentication/authorization, tenant scopes,
secret references, cache/idempotency and bounded resource lifecycles. These
controls need a recorded threat model and enforceable release policy. MSRV was
undocumented, dependency/license gates were absent, and facade/workspace Clippy
allowed current warnings. Source completeness and earlier green integration jobs
do not establish a stable release or production deployment.

## Decision

1. Review owned source and isolated fixtures only. Record assets, trust
   boundaries, existing controls, concrete findings and residual assumptions in
   [THREAT-MODEL](../THREAT-MODEL.md). Preserve native cryptographic, transport,
   storage and lifecycle implementations; add no scanner, custom crypto, manager
   or alternate HTTP stack.
2. Preserve the existing request order and single ownership: admission/global
   quota, verification/authorization, scoped traffic, handler and response
   completion. Cache/replay/304 require current authorization. Unknown
   idempotency outcomes must not be cleared or automatically retried. Application
   object ownership and multi-issuer tenant mapping remain explicit.
3. Close observed input/diagnostic gaps with bounded changes: raw JSON CLI input
   contributes known sensitive values to redaction without changing transmitted
   bytes; production live target declarations require HTTPS before I/O. Existing
   malformed-input and development/test loopback behavior remains covered.
4. Declare Rust 1.95.0 in the shared package metadata and inherit it in all
   members. The existing AtomicU64::try_update API sets the source floor. Verify
   minimal-facade and all-target/all-feature workspace builds on the declared
   toolchain and supported platforms
   in CI; keep stable runtime/feature/service verification separate.
5. Use mature cargo-audit/cargo-deny tooling with committed configuration,
   explicit sources/licenses and narrowly justified, expiring advisory
   exceptions when required. Both advisory ignore lists are currently empty;
   the SQLx update removes the former RSA exception. Keep dependency features
   narrow and locks reproducible. Do not
   hide advisories by removing active-feature coverage or using broad ignores.
6. Fix observed deprecated/lint usage and make facade/workspace warnings fail
   CI. Add Rust public API compatibility verification alongside existing
   OpenAPI/SDK/macro checks; document each tool's limits rather than treating it
   as proof of behavioral compatibility.
7. Remediate the CI-discovered RUSTSEC-2026-0459 with official SQLx 0.9.1 and
   a direct patched libsqlite3-sys 0.40 requirement for SQLite. No compatible
   published old-line fix exists; do not suppress the finding or create a fork.
   Keep native migration ownership and fixed ledger behavior.
8. Adopt [RELEASE-POLICY](../RELEASE-POLICY.md) for Rust/HTTP/CLI/feature/storage
   surfaces, MSRV changes, deprecation and SemVer. Advance the unpublished candidate to 0.3.0 pre-alpha for the native SQLx
   public dependency boundary and retain
   `publish = false`; licensing, merge and publication are separate owner decisions.

## TLS and deployment boundary

APIKit's built-in listener remains plaintext and uses the existing native stack.
Production ingress TLS and origin reachability are deployment responsibilities.
SQL resources retain VerifyFull/VerifyIdentity; Redis and managed HTTP/OIDC
retain verified TLS defaults and explicit bounded exceptions for owned services.
No certificate/hostname verification is disabled to make a test pass. Provider
selection uses supported upstream facilities and respects application ownership.
Production CA/hostname/expiry and real issuer/proxy acceptance are not claimed
by configuration tests or this offline review.

## Compatibility and consequences

The production live cleartext rejection intentionally narrows accepted unsafe
configuration. Use HTTPS for production; explicit development/test literal
loopback remains available. Credential redaction affects diagnostics only.
APIKit public structures and existing response/CLI version contracts are retained.
Native SQLx types move from 0.8 to 0.9, an intentional breaking dependency
boundary recorded by the unpublished 0.3.0 version and
[MIGRATION-0.3](../MIGRATION-0.3.md). SQLite compilation and an owned in-memory
test verify the patched header/runtime version floor.
Applications enabling multiple/custom rustls providers must explicitly select
their provider before resource startup, following the upstream native contract;
plaintext resource configuration no longer chooses a global provider.
The declared MSRV records the already-used source floor, not a speculative floor
based on the newest stable runner.

Dependency audit/license/MSRV/API gates add bounded CI cost. They reuse mature
tools and existing verification rather than repeating large local builds.
The independent performance workstream, benchmark algorithms and its acceptance
criteria remain outside this change. The required SQLx update only changes its
baseline dependency audit to reconcile releases inactive in both measured graphs;
active pins and shared-release source/checksum integrity remain enforced, with
both inactive differences recorded. Shared-runner performance results and green
security tooling do not establish production readiness.

## Verification and follow-up

Keep the full existing platform/feature/service/CLI/SDK/lifecycle test contracts.
Added regressions are local configuration/redaction tests using synthetic data;
they do not target third-party systems. Exact candidate job links and unresolved
advisories are recorded in [VERIFICATION](../../VERIFICATION.md) and
[SUPPLY-CHAIN](../SUPPLY-CHAIN.md). A configured gate is distinct from a passing
gate. Production TLS/provider acceptance, external side-effect reconciliation,
secret rotation and performance/stress acceptance remain open.

## Integration with ADR 0017 and ADR 0019

The #17/#18/#19 integration keeps the 0.3.0 / SQLx 0.9.1 / patched SQLite boundary
across product, active benchmark and reference consumers. Reference package and
HTTP application versions remain independent. Rust 1.95.0 is declared in every
workspace and both SDK acceptance consumers; Linux/Windows MSRV jobs include the
product, benchmark and reference targets. Reference acceptance and generated
Rust SDK compilation also execute on 1.95.0.

All five tracked Rust locks are audited, including the reference and its SDK.
Product and reference graphs share the unchanged advisory/license/source policy.
The real-base patch-level public API comparison, 34 feature configurations,
service tests and generated clients remain required. No version increase,
advisory ignore or skipped test substitutes for these checks.

The request/schema optimizations preserve the original coordinator, trusted
identity and tenant scope, deadline/cancellation checks and response owner.
Local CLI fixture phases now retain one owned loopback listener per case, so
setup/request/teardown use one transport authority. Host remains part of the
idempotency fingerprint, forbidden caller Host overrides remain forbidden, and
unknown claims retain their existing fencing semantics.

The reference SQLx migration uses upstream `AssertSqlSafe` only for its four
bounded, revalidated operator-schema identifier statements. Business values stay
parameterized. The review adds no SQL builder, escaping layer, ORM or public
transaction API. Production TLS/issuer, durable business-outcome and dedicated
load/soak acceptance remain open. Candidate execution and historical failures
are separately recorded in [VERIFICATION](../../VERIFICATION.md).


### Native coordination expiry boundary

Index pruning must use the same strict expiry boundary as the supported
Redis/Valkey key owner: remove a timestamp only after it has passed, not at the
equal millisecond. TIME and relative PX share the native execution-unit clock.
Use an exclusive sorted-set upper bound without extending any quota window or
claim TTL. Missing namespace/index state still fails closed; uncertain pending
claims retain persistent ownership. The deterministic boundary assertion belongs
to the existing explicitly provisioned Redis/Valkey service test.

The source proof and prior quota acceptance failure are recorded separately in
VERIFICATION. That old assertion omitted actual status/implementation/time, so
its exact causal attribution is not claimed. Updated diagnostics retain the
same recovery bound and expected statuses.
