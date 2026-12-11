# Code-volume comparison: APIKit and bare Axum

Both applications execute the same `orders-domain` crate and PostgreSQL schema.
The Axum application depends directly on Axum, Tokio, SQLx, Redis, Moka, Serde and
established hash/comparison libraries; it has **no APIKit dependency**. This is
a direct Axum baseline application, not a competing APIKit-like package. It uses
real Redis commands and SQL transactions. Failed dependencies and uncertain
operations fail visibly, rather than returning simulated success.

## What is measured

From this directory run:

```sh
python3 scripts/measure_code.py --output measurements/code-volume-pr-27-28-29.json
python3 scripts/measure_code.py --check measurements/code-volume-pr-27-28-29.json
```

`comparison.json` is the reviewable input manifest. The output identifies every
counted file, its SHA-256 digest, physical lines, nonblank/noncomment source lines
and separately excluded trailing unit tests. The primary denominator is all
application-written Rust infrastructure, including routing, authentication,
configuration, resource startup, error handling, transactions, serialization,
pagination adaptation, traffic rules, caching, observability and shutdown.
APIKit's application wiring is counted; infrastructure does not disappear from
the numerator merely because it is example code.

All common DTOs, validation, parameterized business queries, transaction rules
and SQL schema are **business code**, counted equally for each implementation.
Dependency sources and generated SDK/OpenAPI output are excluded from both sides.
Cargo configuration and verification/fixture code are reported separately.
Physical source lines depend on formatting and are not a measure of complexity,
security, runtime performance or developer hours.

Infrastructure reduction is `100 × (1 − APIKit infrastructure / Axum
infrastructure)`. Total runtime reduction includes common business code in both
numerator and denominator. A negative percentage is retained if APIKit wiring is
larger. Neither the denominator nor file classification is adjusted to force the
historical 80% hypothesis or the new targets. The [current product methodology](../../docs/PRODUCT-TARGETS.md) sets a >=20% minimum for applicable comparable infrastructure and >=40% advanced.

## Recorded source result

The combined candidate's source measurement is calculated with the existing
nonblank/noncomment physical-line classification and per-file SHA-256 hashes.
The common formatting and measurement gate passed on product revision `d0d37ec`; see [verification](../../VERIFICATION.md).
Independent historical results were 1,333 / 1,440 (7.43%, #20), 1,272 / 1,440
(11.67%, #22) and 1,252 / 1,440 (13.06%, #24). These are not combined measurements.

| Application-written runtime source | APIKit | Raw Axum |
|---|---:|---:|
| Infrastructure | 1,198 | 1,440 |
| Shared business logic and schema, counted equally | 628 | 628 |
| Total runtime source | 1,826 | 2,068 |

The arithmetic infrastructure reduction is **16.81%**; including the identical
business code gives **11.70%**. The historical 80% hypothesis was not met;
this arithmetic is also below the new 20% minimum.
The scope differences below prevent treating this ratio as complete framework
equivalence, developer-time savings or runtime performance. Product revision
`d0d37ec` passed all five CI workflows; target-policy integration requires its
own CI, and whole-product target acceptance remains unestablished.

## Versioned assessment after the #27–#29 integration

The new `measurements/code-volume-pr-27-28-29.json` keeps the same runtime
counts and historical comparison fields, including the original 80% arithmetic
verdict. The older `measurements/code-volume.json` is retained unchanged.
The additive `product_targets` block identifies
`product-targets-2026-12-11-v1`, evaluation schema 1, the comparator, exclusions,
data and separate primary/advanced statuses.

Runtime infrastructure remains **1,198 / 1,440 lines (16.81% reduction)**.
Including authored Cargo configuration and the existing Rust wiring/manual
glue gives **1,218 / 1,466 nonblank/noncomment lines (16.92%)**, or **1,340 /
1,524 physical lines**. Shared domain code, verification/scripts/fixtures and
generated output retain their separately reported classifications. These are
source counts, not measured configuration operations or developer time.

Both arithmetic reductions are below the current 20% primary and 40% advanced
source objectives. The declared non-equivalent capabilities below prevent
matched product acceptance, so the versioned source verdict remains
**unverified**, with the actual counts visible. Development time, agent
tokens/tool calls, correction cycles and configuration operations were not
measured and also remain unverified. Neither workflow success nor added
framework capabilities changes those observations.

## Equivalence boundaries

The same owned-server acceptance sequence exercises both binaries against fresh
isolated schemas and cache namespaces. Its common profile includes verified
server-assigned tenant/grants; tenant-scoped catalog and stock; successful,
conflicting, replayed and concurrent orders; stock rollback and no oversell;
keyset filter/sort continuity; transactional redacted audit records; fail-closed
Redis quotas/claims; local/distributed immutable metadata cache; safe correlated
errors; dependency outage/recovery; and signal-driven exit.

The baseline intentionally uses the mature dependencies directly. Its native
SQLx pool reconnects and each bounded Redis operation opens a native client
connection; neither path retries application mutations. The uncertain claim is
retained until explicit reconciliation or disposable test-namespace cleanup.
A Redis sorted-set inventory caps admitted idempotency keys at 512; completed
entries leave it only after replay expiry. No HTTP endpoint resets storage.

The complete APIKit implementation includes capabilities outside this common
profile: registry-generated OpenAPI, runtime contract validation, generated SDKs,
embedded fixture/migration/live/dev commands, dependency metric/histogram
catalogues, resource state/hysteresis and the general streamed-body/connection
ownership contract. The raw example has a simpler metrics format, JSON-only
buffering and native Axum graceful serving. Its cursors preserve the same page
semantics but are not interchange tokens.

These differences are explicit in `comparison.json`. **A whole-product code
reduction claim remains unestablished**, even if a source-line ratio happens to
cross a target. Use predeclared equivalent scope for the new target assessment;
keep historical measurement fields and values unchanged. A common-profile
acceptance result establishes only the scenarios
actually executed. It does not certify general transport, cancellation, fault or
resource-state equivalence. Adding hand-written replacements for every APIKit
facility would inflate the baseline and defeat the purpose of evaluating the
actual developer experience.

The checked measurement is the reproducible arithmetic evidence. The reference
README and ADR 0019 explain the usability findings and open integration work.
