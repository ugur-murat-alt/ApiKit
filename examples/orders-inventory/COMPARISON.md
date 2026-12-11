# Code-volume comparison: APIKit and bare Axum

Both applications execute the same `orders-domain` crate and PostgreSQL schema.
The Axum application depends directly on Axum, Tokio, SQLx, Redis, Moka, Serde and
established hash/comparison libraries; it has **no APIKit dependency**. It uses
real Redis commands and SQL transactions. Failed dependencies and uncertain
operations fail visibly, rather than returning simulated success.

## What is measured

From this directory run:

```sh
python3 scripts/measure_code.py --output measurements/code-volume.json
python3 scripts/measure_code.py --check measurements/code-volume.json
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
roadmap's 80% target.

## Recorded source result

The combined candidate's source measurement is calculated with the existing
nonblank/noncomment physical-line classification and per-file SHA-256 hashes.
The common formatting and measurement gate must confirm the committed result.
Independent historical results were 1,333 / 1,440 (7.43%, #20), 1,272 / 1,440
(11.67%, #22) and 1,252 / 1,440 (13.06%, #24). These are not combined measurements.

| Application-written runtime source | APIKit | Raw Axum |
|---|---:|---:|
| Infrastructure | 1,199 | 1,440 |
| Shared business logic and schema, counted equally | 628 | 628 |
| Total runtime source | 1,827 | 2,068 |

The arithmetic infrastructure reduction is **16.74%**; including the identical
business code gives **11.65%**. The **80% target is not met** by this source measurement.
The scope differences below prevent treating this ratio as complete framework
equivalence, developer-time savings or runtime performance. Exact candidate
acceptance is pending combined CI.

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

These differences are explicit in `comparison.json`. **A whole-product 80% code
reduction claim remains unestablished**, even if a source-line ratio happens to
cross 80%. A common-profile acceptance result establishes only the scenarios
actually executed. It does not certify general transport, cancellation, fault or
resource-state equivalence. Adding hand-written replacements for every APIKit
facility would inflate the baseline and defeat the purpose of evaluating the
actual developer experience.

The checked measurement is the reproducible arithmetic evidence. The reference
README and ADR 0019 explain the usability findings and open integration work.
