# Orders/inventory reference: integration findings

Baseline: merged PR #16, `c001c292b458a05eda96ca9e6a4959d29339b39d`.
Implementation: [examples/orders-inventory](../examples/orders-inventory).
Decision: [ADR 0019](adr/0019-orders-inventory-reference.md).

## Post-PR #20 implementation (ADR 0021)

[ADR 0021](adr/0021-developer-agent-discovery.md) addresses findings **2, 4 and 11**
in the actual reference: typed Idempotency-Key request metadata/extraction and
generated SDK arguments; reusable PostgreSQL scope/owner/setup resources; and
referenced query scalar/enum normalization in the single OpenAPI exporter.
The existing missing-key error, auth/tenant policy, commit fence, verified TLS,
20-case in-process/local acceptance and service ownership remain required.
The former global SDK header and query schema_with workarounds are removed.
The generated create-order method now requires its typed `idempotency_key`
argument; callers migrate from the global-header workaround. This corrects the
old snapshot's omission of an already-enforced runtime requirement. The raw
oasdiff result remains incompatible and is retained with a narrowly scoped
review record; unrelated findings still fail the reference compatibility gate.
Already-inline nullable query schemas, including `min_price`, remain unchanged.
[SQL-FIXTURES](SQL-FIXTURES.md) documents the reusable boundary. Finding 7 retains
explicit disposal of the owned Redis/Valkey service; it does not authorize
clearing uncertain production claims. Findings 1, 3, 5, 6 and the broader
infrastructure-reduction target remain open. Exact candidate CI evidence belongs
in VERIFICATION, separately from this implementation description.

The table and numbered descriptions below retain the original PR #19/#20
findings as historical context; they do not override this current disposition.

## General ergonomics follow-up after PR #20

On main `c59de8c`, [ADR 0020](adr/0020-typed-infrastructure-composition.md) provides
general API solutions for findings 1, 3, 5 and 6. The reference now uses typed
transaction/cache failures, direct redacted audit preparation, shared explicit
SecretProvider/metrics construction and typed graph-owned cache composition.
Native SQL option hooks are available for operator configuration; this example
keeps transaction-local schema selection and its fixture cleanup fence.
[COMPOSITION](COMPOSITION.md) covers minimal/SQL/enterprise use. Implementation
and exact candidate CI results remain distinct in VERIFICATION.

## Existing capabilities exercised together

| Concern | Existing public mechanism | Application responsibility |
|---|---|---|
| SQL | Provider-backed `Postgres`, `PoolBudget`, `transaction_postgres_typed`, original `OperationBudget` | Tenant predicates, row lock order, unique business command key, schema/search path, native SQL and constraints |
| Migration | Embedded CLI `migrate` and native SQLx migration ledger | Explicit test target, verified TLS, migration review and isolated schema |
| Identity | `ApiKeyAuthenticator`, environment `SecretProvider`, `PrincipalContext` | Trusted service-user assignments and grants; no credential literals |
| Authorization | `AuthorizationPolicy`, roles, permissions and `require_tenant` | Access-controlled relational queries; never tenant authority from headers/cursors |
| Caching | Managed Moka/Redis, `LayeredCache`, `CacheAside`, `ScopedKey` | Metadata-only data selection, TTL policy and environment/tenant namespace |
| Traffic | `RedisCoordinationResource`, principal rate policy, route idempotency | No-eviction deployment, separate bounded namespaces, authoritative recovery investigation |
| Pagination | `CursorQuery`, `CursorCodec`, `StableSort`, `FilterSet`, overfetch verification | Parameterized SQL, UUID tie-breaker, PostgreSQL C collation, filter/scope binding |
| Audit | `AuditActor::from_principal`, typed event, sink-free `AuditEvent::prepare` | Same-transaction persistence of the redacted record and tenant-restricted readback; preparation is not durability |
| Observation | `Metrics`, SQL/cache metric handles, `PrometheusExporter`, W3C context | Explicit scrape authorization; no unbounded per-user labels |
| Ownership | Typed ResourceKey/ResourceSpec dependencies, shared Infrastructure builder, finite recovery, supervised health polling, bounded server drain | Fixture schema lifetime and application-owned external process acceptance |
| Contracts | Registry JSON schemas, typed request headers, `SchemaValidation`, snapshots, oasdiff, existing generator adapters | UUID-string and bounded-money DTOs and typed generated client consumption |
| CLI | Existing factory fixture runner, migrations, local/live, build/dev and contract commands | Disposable targets, complete fixture inventory, explicit writes and business assertions |

The reference is deliberately separate from quickstart and the minimal/SQL/
enterprise generators. Quickstart remains useful without services; current SQL
templates demonstrate SQLite. The reference provides the PostgreSQL/Redis
composition and failure evidence that templates alone cannot establish.

## Confirmed findings and current disposition

These findings were recorded by the PR #19 application against merged PR #16.
The #17–#19 integration evaluates each one below. Existing domain workarounds
remain explicit; this integration does not add new general-purpose framework
modules merely to reduce the application line count.

| Finding | Integration disposition |
|---|---|
| 1. Transaction body errors | Addressed by `transaction_*_typed` / `TransactionError<E>`; reference side channel removed. Domain error requires confirmed rollback; unknown outcomes retain precedence. |
| 2. Typed request-header contract | Open contract/SDK work. The registry remains authoritative; use the generated clients' supported header extension and keep missing-key rejection. |
| 3. Transactional audit preparation | Addressed by `AuditEvent::prepare` / `AuditTrail::prepare`; temporary sink removed. Default redaction and same-business-transaction persistence remain. |
| 4. Fixture scope owner | Application-owned by design in this reference; generic support remains open. Preserve bounded cleanup and the setup-commit fence. |
| 5. Native pool options | Addressed by explicit native connect/pool hooks with final TLS/budget enforcement. The reference retains per-transaction schema selection and verified migration TLS. |
| 6. Typed cache loader errors | Addressed by `get_or_try_load` / `CacheLoadError<E>`; reference result slot removed. Strict failures, pin/drop ordering and original deadline remain. |
| 7. Disposable coordination cleanup | Explicit owned-service disposal remains required. Unknown production claims must survive shutdown. |
| 8. Migration TLS | Retained security requirement, not a gate to relax. Both reference profiles use a verified local PostgreSQL certificate. |
| 9. Infrastructure volume | The historical 80% hypothesis was not met. New assessments use the [current >=20% applicable minimum](PRODUCT-TARGETS.md) with comparable scope; no convenience claim substitutes for counted evidence. |
| 10. Local fixture authority | Direct integration fix: one reserved real loopback listener across setup/main/teardown. Require all 20 local cases and single-effect replay in CI. |
| 11. Referenced query generator shapes | Existing field-level schema workaround retained; general shared SDK fixture/export support remains open. No generated source or snapshot patching. |

### Historical evidence from the original reference

The numbered descriptions below retain the original PR #19 findings and
workarounds. For current implementation status, use the disposition table above;
the old transaction/cache slots and audit staging sink have been removed by
ADR 0020. Header/SDK and fixture responsibilities remain as stated.

1. **Transaction callbacks erase business errors.** `TransactionFuture<T>` is
   fixed to `Result<T, SqlError>`. Rejecting insufficient stock must both roll
   back and retain its 409 domain classification. The example uses a bounded
   result slot, and releases that error only after rollback is confirmed.
   A generic body-error mapping contract could remove this glue while preserving
   `CommitOutcomeUnknown` and `RollbackUnconfirmed` precedence.
2. **Typed request headers are absent from `Contract`.** Required
   `Idempotency-Key` is enforced at runtime but cannot become an OpenAPI header
   parameter or typed generated method argument. Global SDK header configuration
   works, but clients cannot discover the complete operation contract from the
   current schema alone. The general typed header/export addition remains open; do not patch generated JSON or client sources to conceal this gap.
3. **Transactional audit needs a preparation boundary.** `AuditRecord` can be
   obtained only through an `AuditSink`; `AuditTrail` owns redaction, and its sink
   is `'static` rather than borrowing a transaction. One-record Buffered staging
   then same-transaction SQL persistence is truthful but verbose. A public typed
   redaction/preparation contract or documented transaction adapter would reduce
   application code without claiming independent appends are atomic with orders.
4. **Real database fixtures have no supplied scope owner.** The synchronous
   `Fn() -> Api` factory correctly isolates runtime owners but does not create or
   dispose PostgreSQL schemas. The reference adds an application resource for
   this purpose and explicitly fences cleanup against a setup COMMIT with a
   lost reply. No public reset endpoint or production mutation attestation is
   introduced.
5. **Native pool configuration has a narrow boundary.** `Postgres::from_env`
   exposes pool budgets and TLS selection but not a native options/after-connect
   hook. The reference sets its validated schema locally inside every
   transaction, and separately configures the CLI migration DSN search path.
   An explicit options factory could unify trusted application settings without
   hiding tenant selection in connection-global mutable state.
6. **Data cache loader errors are untyped.** `CacheAside` accepts `CacheError`,
   so distinguishing a domain 404 from backend uncertainty requires a second
   bounded result slot. A typed load error contract could keep not-found behavior
   while preserving strict cache failure and shared request deadlines.
7. **Disposable coordination namespace cleanup is not public.** Shutdown
   intentionally preserves pending/unknown idempotency records. Per-case
   namespaces isolate tests but require disposal of the owned Redis/Valkey
   instance afterwards. This must not become automatic deletion of uncertain
   production work. A fixture-only lifecycle API requires explicit ownership.
8. **SQL migration TLS differs from the optional adapter test switch.** The CLI
   PostgreSQL migration path enforces VerifyFull. The reference provisions a
   real ephemeral TLS service and trusted local certificate; it does not weaken
   the production or CLI check to make a plaintext CI service pass.
9. **A feature-rich example still needs substantial infrastructure glue.**
   DTO schemas, route grants, error bridges, fixture cleanup and transaction audit
   each add code. The committed raw counts and behavior scope are the evidence
   for the historical 80% hypothesis; framework convenience alone is not its proof.
   Use the current product-target methodology for new assessments.
10. **CLI loopback fixture phases originally changed HTTP authority.**
    In PR #19, [`dispatch_local`](../crates/apikit-cli/src/transport.rs) bound a
    new ephemeral port for every setup/main/teardown request. The unchanged
    `orders.replay` assertion therefore observed expected 201 / actual 409.
    The #17–#19 integration reserves one real loopback listener for each
    isolated fixture case, and keeps it bound throughout setup, main, teardown
    and resource shutdown. Every dispatch still owns just one HTTP/1 connection,
    deadline and cancellation/join path; the next phase cannot race a rebind.
    The [fingerprint](../crates/apikit/src/idempotency.rs) still includes `Host`,
    and the [input contract](../crates/apikit-cli/src/inputs.rs) still rejects
    arbitrary Host/proxy/transport-control headers. The complete 20-case
    inventory now runs locally, preserving expected 201 replay plus a teardown
    assertion that stock was decremented once. A runner regression also checks
    phase authority, per-case state isolation and teardown after failed main
    assertions. Exact execution results belong to VERIFICATION; the earlier
    failing evidence remains historical and is not rewritten as a success.
11. **Referenced query scalars/enums fail with the pinned Rust generator.**
    The real registry export represented optional `CursorToken` as a nullable
    reference and `SortDirection` as an enum reference. OpenAPI Generator 7.20.0
    emitted unresolved `models::String` and doubly qualified `models::models`
    types in query arguments; the generated TypeScript client compiled. The
    application uses Schemars' field-level `schema_with` to embed each existing
    type's actual `JsonSchema` directly. Runtime `Option<CursorToken>` and
    `SortDirection`, cursor pattern/length, enum values and optionality remain
    enforced. Omission represents an absent query parameter; JSON `null` is not
    advertised as a wire value. This changes neither generated client source
    nor an exported specification by hand. The typed Rust consumer also uses
    `reqwest` 0.13, matching the pinned generator's real configuration type.
    Integration follow-up: include referenced scalar/enum query cases in the
    shared SDK compatibility fixtures and define their supported export shape.

## Real failure semantics

The acceptance suite asserts tenant isolation, strict scoped cursor continuity,
idempotency replay/conflict, a concurrent same-key order and oversell prevention.
It injects a constraint rejecting mandatory audit persistence after stock and
order-line writes; stock, command ledger, order and audit counts must remain
unchanged. It also interrupts owned cache/database services and checks truthful
unavailability followed by recovery, using the same business request keys where
outcomes can be ambiguous. Process shutdown is bounded and SQL resources close
after accepted work. Failed cleanup or a missing dependency never counts as a
successful skipped case.

The integration's `cli-capabilities.json` is written only after all 20 in-process
and all 20 local cases pass without skips, failures or runtime errors. It checks
the local replay's actual 201 status, successful setup and single-stock-effect
teardown before setting `all_cli_capabilities_passed: true`. A new replay failure
fails acceptance; there is no supported-subset exception. PR #19's original
`fixtures-loopback-replay-limitation.json` remains evidence in that earlier run,
linked from the verification history.

The existing core idempotency mechanism remains conservative after ambiguous
effects. This example does not install an automatic reconciliation API, delete
unknown claims or retry arbitrary transactions. The business ledger prevents
duplicate orders if a previously completed replay record is absent; this is not
proof of exactly-once distributed execution or Redis failover durability.

## Integrated acceptance results

Exact source commit `f9a826f1b2bbada624464148f6eae1d681f0f933` passed
[reference run 48627550004](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550004)
on the recorded Rust 1.95.0 compiler:

| Service profile | In-process fixtures | Local HTTP fixtures | Explicit scenario groups |
|---|---:|---:|---:|
| [Redis](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550004/job/149442599153) | 20/20 | 20/20 | 33 |
| [Valkey](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550004/job/149442599058) | 20/20 | 20/20 | 33 |

Both profiles recorded zero fixture skips, failures or runtime errors, actual
201 local replay and one stock effect. The existing acceptance gates also passed
transaction rollback, tenant/business isolation, dependency and quota recovery,
process restart with an empty cache namespace, and bounded graceful drain of an
in-flight SQL write. The groups are the same bounded profile repeated across
backends, not a claim of production failover coverage.

The Redis job additionally passed registry export, snapshot/compatibility gates,
unmodified generated Rust/TypeScript SDK compilation and real SQL-backed client
acceptance, plus CLI build/dev readiness and cleanup. These results retain the
eleven dispositions above: typed headers, generator export shapes and the other
general API ergonomics remain open.

The earlier catalog stack abort and `33bfcbe` Redis quota-recovery failure remain
recorded in [VERIFICATION](../VERIFICATION.md). The old quota assertion lacked
status detail, so its exact cause remains unknown. The later successful run
includes the independently justified Redis expiry-boundary correction; that
sequence alone does not prove the earlier failure's cause.

## Measurement interpretation

The integrated measurement records **1,333 APIKit infrastructure lines** versus
**1,440 raw Axum lines**, plus **628 shared business lines** for each. This is
**7.43% infrastructure reduction** and **5.17% total runtime-source reduction**.
The former **80% hypothesis was not met** at that checkpoint. The subsequent
combined product `d0d37ec` records 1,198 / 1,440 infrastructure lines (16.81%),
628 shared business lines per application and 11.70% total runtime-source
reduction. This arithmetic is below the current 20% minimum and does not
establish matched whole-product acceptance. These figures measure source size, not runtime
speed or reduced security responsibilities.

Both servers call exactly the same `orders-domain` functions and use the same
schema and seed. Infrastructure counts include handlers' wiring, public contract
registration, authentication assignments, cache/traffic integration and lifecycle
glue. Business SQL/DTOs and migrations are counted equally for each application;
tests, fixtures, manifests and generated sources are reported separately.

The raw Axum implementation supplies the declared bounded JSON business profile.
APIKit additionally supplies its CLI/OpenAPI registry, runtime schema checks,
full metrics catalog, ResourceGraph health/recovery records and general
response-body/drain lifecycle. These capabilities are explicitly unequal in
the comparison manifest. Therefore an arithmetic line reduction is neither
complete product parity nor acceptance of the current [product targets](PRODUCT-TARGETS.md).
The former 80% target is historical. No runtime
throughput/latency claim is inferred from this source-size experiment.

See [comparison methodology](../examples/orders-inventory/COMPARISON.md),
[per-file measurements](../examples/orders-inventory/measurements/code-volume.json)
and [verification](../VERIFICATION.md) for the recorded result.

The #27–#29 integration preserves that historical file and adds a
[versioned current assessment](../examples/orders-inventory/measurements/code-volume-pr-27-28-29.json).
Runtime infrastructure stays 1,198 / 1,440 lines (16.81%). Including authored
configuration yields 1,218 / 1,466 (16.92%). Separate primary/advanced statuses
remain unverified because the counted whole-application scopes are unequal;
unmeasured task/agent productivity is not inferred from either count.
