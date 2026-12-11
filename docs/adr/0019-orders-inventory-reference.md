# ADR 0019: A real multi-tenant reference API and measured infrastructure cost

Status: implemented example; exact execution evidence belongs in VERIFICATION.md.
Baseline: main after PR #16, `c001c292b458a05eda96ca9e6a4959d29339b39d`.

## Context

Quickstart and the minimal, SQLite and enterprise templates demonstrate bounded
individual capabilities. They do not show PostgreSQL transactions, verified
tenant permissions, cache/idempotency, audit, generated consumers and failure
recovery working together in one nontrivial application. The roadmap's 80%
recurring infrastructure code reduction target also lacks a comparable real
domain implementation. Other development sessions own core improvements; this
increment must expose blockers without broad runtime changes.

## Decisions

1. Keep a real unpublished orders/inventory API under `examples`, in an isolated
   Cargo workspace. Keep SQL, DTOs and business constraints in a shared domain
   crate. APIKit and raw Axum consumers call that exact same domain code. Do not
   expand default framework dependencies or replace quickstart/templates.
2. Use existing APIKit owners for verification, authorization, request context,
   native pools, cache composition, traffic coordination, metrics and lifecycle.
   Application resources own only domain configuration and fixture scope. Add
   no parallel manager, ORM, SDK compiler or replacement CLI runner.
3. Treat tenant identity as a verified credential assignment. Enforce role and
   permission gates before domain access, bind tenant on every native query,
   and preserve tenant relationships with composite database keys. UUID strings
   and checked integer minor units form a practical Rust/TypeScript contract.
4. Combine APIKit's exact HTTP idempotency semantics with a transactionally
   unique business request key. They have different responsibilities: bounded
   transport replay versus a durable order identity. Lock stock rows in a stable
   order; commit stock, order lines, request ledger and mandatory audit together.
   Do not automatically retry uncertain writes or reinterpret a timeout as proof
   that no effect occurred.
5. Cache immutable catalog metadata only. Keep available stock and access grants
   authoritative. Use explicit local/distributed TTLs, strict failure and
   verified tenant keys. No cross-process stock coherence or invalidation
   guarantee is fabricated.
6. Preserve typed audit redaction. The current sink contract requires a bounded
   one-record Buffered adapter to obtain the redacted record before transactional
   persistence. Only successful SQL commit makes that record durable. Record
   this ergonomics issue for integration rather than exposing redaction internals
   or writing a second audit framework.
7. Keep all ordinary migrations explicit. Only an explicitly enabled disposable
   test factory creates schema/seed state, through an already owned cleanup
   resource and a transaction advisory fence. Verified PostgreSQL TLS is used by
   CLI migration tests. Dependency faults affect only owned local services.
8. Exercise public contracts through actual CLI fixture/local/live/migration/
   build/dev/contract commands and generated Rust/TypeScript consumers. The
   route registry is the only OpenAPI source. Configure the generated clients'
   supported header extension for Idempotency-Key until a typed request-header
   contract exists; never conceal that gap with a separate patched specification.
9. Measure nonblank/noncomment physical source lines after common rustfmt,
   with explicit per-file classification and hashes. Count business logic
   equally for both apps. Report manifests, fixtures/tests and generated sources
   separately; never pad the raw implementation or exclude inconvenient APIKit
   glue to reach 80%.
10. Establish a bounded common Axum business profile and disclose unequal
    tooling, metric and lifecycle capabilities. A numerical reduction alone does
    not establish whole-product behavioral equivalence, production readiness or
    the roadmap target. CI produces genuine failure/concurrency/client evidence;
    no empty/ignored test becomes a green substitute.

## Consequences

The reference provides a reviewable application composition and concrete
integration findings, not a new core workstream. Fixed SQL callback errors,
missing typed request-header contracts, audit preparation, fixture ownership,
native pool options and typed cache loader errors remain integration tasks.
Existing APIKit public semantics are preserved; this branch does not merge or
publish packages.

The independently implemented raw Axum infrastructure is intentionally explicit
and uses established native libraries. It is not a general APIKit clone. General
streamed-body lifecycle, complete metrics semantics and framework tooling remain
outside the common profile and cannot be claimed as measured equivalence.

Failure tests exercise local PostgreSQL/Redis/Valkey boundaries, not production
topology, cluster failover or long-duration soak. Runtime performance remains a
separate benchmark question. Source-size and acceptance outcomes must retain
their exact commit and original failed runs in the verification record.

## Evidence and follow-up

[ADR 0020](0020-typed-infrastructure-composition.md), based on merged PR #20,
replaces the historical transaction/cache error slots and temporary audit sink
with general typed APIs. The reference adopts shared provider/metrics setup and
typed graph dependencies while retaining domain SQL, fixture cleanup and tenant
semantics. Native options are available but do not replace transaction-local
schema selection. Header/query SDK findings remain open. Current measurement
and candidate execution are reported separately from this original evidence.

- [Reference application](../../examples/orders-inventory/README.md)
- [API composition and integration findings](../REFERENCE-API.md)
- [Comparison method](../../examples/orders-inventory/COMPARISON.md)
- [Code measurements](../../examples/orders-inventory/measurements/code-volume.json)
- [Reference CI](../../.github/workflows/reference-api.yml)
- [Verification ledger](../../VERIFICATION.md)

ADR numbering 0019 follows the explicit product request; this increment does not
reserve or edit ADR 0017/0018 work owned by other sessions.

## Integration on APIKit 0.3.0

The #17/#18/#19 integration keeps this independent application workspace while
aligning its native SQLx types to 0.9.1 and framework dependencies to 0.3.0.
Application packages remain 0.1.0 and the HTTP contract keeps its own version.
All reference members inherit Rust 1.95.0; generated-client acceptance manifests
also declare the floor. The existing PostgreSQL/Redis/Valkey business acceptance
runs on 1.95.0, with Linux/Windows source compatibility checked in the shared
MSRV workflow.

SQLx 0.9 rejects unasserted dynamic SQL strings. The four operator-schema
statements use upstream `AssertSqlSafe` only after the existing bounded
identifier validation succeeds at startup, cleanup or health execution.
Tenant/business values remain bind parameters. A small identifier regression
checks the accepted grammar and its length bound; no database attack fixture is
introduced. Existing transactional stock, order, ledger and audit behavior stays
with the same domain and native SQL owners.

The CLI now keeps one owned local listener per selected fixture case across
setup, request and teardown. The original replay fixture must pass with 201 and
a teardown read proving only one stock change. Both in-process and local modes
must execute all 20 cases with zero skipped cases; the former supported-subset
19-case workaround no longer counts as acceptance. The historical expected201 /
actual409 failure remains in the evidence ledger. Production fingerprint,
Host-header prohibition, write opt-in, per-case resources and cleanup semantics
remain enforced.

Source measurement is rechecked before expensive acceptance builds. Any
Cargo/rustfmt/measurement correction from a failed source gate is an artifact,
not a successful check; the corrected sources and actual lock must be committed
before downstream acceptance is eligible. The source-size result is recomputed
from the integrated files and cannot reuse this PR's older 1,321-line count.
Neither 80% infrastructure reduction nor throughput/P99 acceptance is claimed.

The original 11 ergonomics findings are classified in [REFERENCE-API](../REFERENCE-API.md).
The local transport integration defect and native dependency incompatibilities
are repaired in this integration. Broader typed-header, transaction-domain-error,
audit preparation, fixture ownership, cache-error and schema-generator API work
remains explicitly scoped follow-up; no advanced module is added here.

The actual MSRV-selected composition also exposed a catalog cache-loader stack
abort. Its sanitized debug frames and failed cleanup are preserved in the
verification history. The existing cache owner is corrected without a larger
thread stack, a second loader task or weakened budget/authorization checks.
The passing generated SDK consumers do not exercise the catalog endpoint and
therefore cannot substitute for all twenty local fixtures. Job-owned generated
SDK output is reset before regeneration; symlinks and arbitrary output overwrite
remain forbidden. Fresh job and per-invocation reports prevent cached historical
success or failure markers from being attributed to the current candidate.

### Recorded combined-source acceptance

At source commit `f9a826f1b2bbada624464148f6eae1d681f0f933`,
[reference run 48627550004](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550004)
passed its source, Redis and Valkey jobs using the recorded Rust 1.95.0 compiler.
Each backend passed all **20 in-process and 20 local fixtures**, with zero skips,
failures or runtime errors, and **33 explicit scenario groups**. The local replay
returned 201 and its teardown proved one stock effect. Both application profiles
passed their existing dependency/quota recovery and bounded in-flight SQL drain
assertions. These are repeated backend profiles, not 66 distinct scenarios.

The Redis job also passed real generated Rust/TypeScript SDK consumers against
the owned PostgreSQL-backed application, registry/snapshot/compatibility gates,
and the CLI build/dev readiness and cleanup checks. This does not close the
documented typed-header or referenced-query generator gaps.

The earlier catalog stack abort and `33bfcbe` Redis quota-recovery failure remain
in the verification history. The latter did not record its HTTP status, so its
exact cause is unknown; success after the independently justified expiry-boundary
correction does not prove that historical failure's cause. The original gates,
deadlines and fail-closed behavior remain enforced.

The integrated count is **1,333 APIKit / 1,440 raw Axum infrastructure lines**,
with **628 shared business lines** counted for each: **7.43% infrastructure** and
**5.17% total runtime-source reduction**. The 80% target is not met and the
declared capability differences remain. Runtime performance is evaluated in
[PERFORMANCE](../PERFORMANCE.md), independently of source size. All eleven
ergonomics dispositions above remain unchanged; the cache ownership repair does
not add a typed loader-error contract or a new advanced module.
