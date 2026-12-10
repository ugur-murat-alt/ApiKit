# ADR 0021: Developer and agent discovery over existing contracts

Status: accepted implementation; exact-head verification recorded separately.

## Context

After PR #20 (`c59de8c`), route/test listings existed but agents still needed to
read framework internals for resources, compiled features, resolved policies and
input contracts. Check/doctor often reduced actionable failures to a generic
message. The real orders reference identified missing typed request headers,
generator incompatibility for referenced query scalars/enums and repeated SQL
fixture ownership code. Watch conservatively reran everything; benchmark tooling
had no CLI entry point.

## Decision

1. Add `Api::inventory()` and `discover --json`, derived from the existing
   route/resource graph, policy resolver, OpenAPI exporter and runner inventory.
   `inventory_version: 1` and additive report v1 fields are explicit. Features
   reflect actual compilation; installed runtime mechanisms are reported
   separately. Metadata inspection starts no resources and resolves no secrets.
2. Add safe diagnostics with stable codes, relevant contract paths and practical
   remediation. The original validators and AppError types stay authoritative;
   no second validator or public error-variant break is introduced. Compound
   startup/cleanup evidence remains compound. Existing top-level report codes,
   exits and field meanings remain intact.
3. Register typed `HeaderSpec` values in each existing private route entry.
   Required/optional extractors, macros, runtime validation and OpenAPI consume
   this metadata. Authorization precedes header processing; processing precedes
   cache/replay/handler effects. Input bounds and generic errors prevent header
   value disclosure. Existing public `Contract`/`Endpoint` fields are unchanged.
4. Normalize supported finite query scalar/enum aliases in the authoritative
   OpenAPI exporter for pinned upstream generators. Keep null omission and
   constraints explicit; preserve complex/recursive shapes rather than guessing.
   Generate and exercise actual Rust/TypeScript SDKs; never patch generated files.
5. Provide explicit disposable PostgreSQL scope/owner/setup resources on the
   current ResourceGraph. Native SQLx transactions, a same-scope commit fence,
   generated identity and ownership marker preserve cleanup across cancellation.
   Existing/preexisting foreign schemas and uncertain production coordination
   records are retained. The pool's TLS and migration VerifyFull rules remain.
6. Feed accumulated content changes from watch to the existing conservative
   selector after initial full coverage. Preserve failures/superseded changes,
   full fallback and fresh artifact provenance. Add `bench` as a bounded adapter
   to the existing local harness with new-output ownership and visible failures.

## Compatibility, verification and consequences

No second registry, test runner, SDK generator, ORM or process orchestrator is
added. No new dependency/default feature or package release is required. New
public items are additive; existing report v1 clients must tolerate additive
fields as already documented. New header contracts apply only where installed.
The orders header declaration corrects a previously undocumented requirement
already enforced by the base application; real base diffs remain visible and
must not be dismissed as general compatibility success.

Metadata does not establish dependency health or test success. Custom header
parsers and trusted static setup SQL remain application code. A local host is
not by itself disposable infrastructure, so writes retain explicit ownership
and runner opt-ins. The helper provides PostgreSQL schema isolation and existing
SQLite in-memory guidance, not generic transactional rollback for all backends
or automatic service disposal. Watch maps are explicit attestations, not
compiler analysis. Bench uses the existing Linux methodology; smoke success
establishes command behavior, not throughput/P99 acceptance.

Verification extends current workflows: discovery-driven CLI usage, negative
diagnostics/redaction, default/feature combinations, header/cache/replay and
query regressions, real generated SDK calls, disposable PostgreSQL setup/cleanup
failures, full Redis/Valkey reference acceptance, watch cycles and real bench
dispatch. Source implementation, execution evidence and unmet production gates
remain distinct in FEATURES, ROADMAP and VERIFICATION.
