# Orders and inventory reference API

This unpublished example was introduced against the post-PR-16 `main` baseline
(`c001c292b458a05eda96ca9e6a4959d29339b39d`). The #17–#19 integration uses APIKit
0.3.0, SQLx 0.9.1 and Rust 1.95.0. It remains an isolated workspace: its real
database/cache dependencies do not widen quickstart or the framework's default
Cargo features. Framework changes and exact combined-source execution results
are recorded in [VERIFICATION](../../VERIFICATION.md).

The composed reference also adopts typed infrastructure and disposable PostgreSQL fixtures; the integration's execution evidence is tracked separately in VERIFICATION.md.

| Directory | Responsibility |
|---|---|
| `domain` | Shared DTOs, business validation, parameterized PostgreSQL queries and disposable historical data |
| `apikit-app` | Existing APIKit authentication, policies, transactions, cache, traffic, lifecycle, contracts and CLI integration |
| `axum-app` | Independently written raw Axum infrastructure around the same business functions |
| `migrations` | Explicit SQLx migration source; no migration on ordinary server startup |
| `fixtures` | The embedded CLI's single registered positive/negative fixture inventory |
| `scripts`, `sdk` | Owned-process acceptance, real generated client consumers and reproducible code counting |

## What the API does

All domain routes require a verified `x-api-key`. Server configuration assigns
the credential's tenant, subject, role and permissions. Neither request headers
nor cursor contents establish tenant identity. Every query binds the verified
tenant; composite foreign keys preserve tenant relationships in PostgreSQL.

| Method and route | Required permission | Result |
|---|---|---|
| `GET /v1/products` | `products:read` | Current stock with `limit`, `cursor`, `min_price` and `sort=asc\|desc` |
| `GET /v1/products/{id}` | `products:read` | Authoritative product and available quantity |
| `GET /v1/catalog/{id}` | `products:read` | Product metadata through Moka L1 and Redis/Valkey L2; stock is excluded |
| `POST /v1/orders` | `orders:create` | Transactional order; a single `Idempotency-Key` header is required |
| `GET /v1/orders` and `/{id}` | `orders:read` | Tenant orders; lists use bounded ID continuation |
| `POST /v1/inventory/{id}/adjust` | `inventory:write` and role `admin` | Stock adjustment and its atomic audit record |
| `GET /v1/audit` | `audit:read` and role `admin` | Committed audit records in the verified tenant |
| `GET /v1/metrics` | `metrics:read` and role `admin` | Deployment-wide aggregate Prometheus metrics, without identity labels |
| `GET /health/live`, `/health/ready` | Public | APIKit's actual liveness and resource probes |

The three configured identities are tenant A's admin and reader, and tenant B's
admin. They represent operator-assigned service users; this example does not
implement password storage, login or account administration. Reader credentials
can read products/orders and cannot mutate inventory, create orders or read
audit/metrics. The metrics permission explicitly authorizes aggregate operational
data, rather than a tenant-filtered business report.

Order input is `{"items":[{"product_id":"<UUID>","quantity":2}]}`. An order
contains 1–20 distinct products. UUIDs are strings; monetary values use bounded
integer minor units, so generated TypeScript clients do not truncate large IDs.
The only order state exposed by this slice is `confirmed`.

### Transaction and idempotency boundaries

APIKit's Redis coordination owns exact HTTP request fingerprints, pending
claims, bounded completed response replay and uncertain outcomes. Its quota and
idempotency namespaces are separate, bounded and configured for no eviction.
An unsuccessful or interrupted handler never releases an uncertain claim for an
automatic second execution. A 409 in-progress result may be retried with the
same key; an unknown outcome requires authoritative investigation.

PostgreSQL additionally owns a durable business uniqueness constraint on
`(tenant_id, principal_id, request_key)`. This ledger outlives a response-cache
TTL or process restart. A matching validated request returns the already
committed order; different items conflict. This is application business
identity, not a second implementation of APIKit's HTTP replay engine.

Products are locked in deterministic UUID order. All availability checks,
decrements, order lines, the command ledger and audit INSERT share one native
SQL transaction. A failed audit INSERT rolls back stock already changed in that
transaction. The application invokes APIKit's `transaction_postgres` with the
original `OperationContext`; server-side statement/lock timeouts are explicit.
Unknown commit or unconfirmed rollback returns an explicit 503 and never triggers
an automatic mutation retry. Inventory adjustment has no idempotency policy;
callers must not retry an ambiguous adjustment as if failure proved rollback.

### Cache and audit boundaries

`CacheAside` and `LayeredCache` compose managed Moka and Redis/Valkey resources.
L1 retains metadata for 2 seconds and L2 for 30 seconds. The namespace includes
the environment and the scoped key includes the verified tenant. Product
metadata is immutable through this example's routes; stock and authorization
always come from their authoritative sources. External catalog edits can remain
stale until TTL: cross-replica coherence is not claimed. Strict cache failure and
Redis-backed quotas fail closed.

`AuditEvent::prepare` applies the existing default identifier redaction and W3C
trace correlation to a typed event without a temporary sink or delivery receipt.
The handler persists that record inside the business SQL transaction; preparing
a record is not durability. A successful commit
persists business state and audit together. Relational tenant/principal/resource
columns are access-controlled business identifiers; the delivered audit payload
remains redacted. The historical fixture audit is explicitly fixture data.

The application shares one explicit SecretProvider and Metrics catalog through
`Infrastructure`, binds native/cache resources with `ResourceKey`, and uses
typed transaction/cache errors without Mutex result slots. General mechanisms,
security boundaries and native SQL customization are documented in
[COMPOSITION](../../docs/COMPOSITION.md) and [ADR 0020](../../docs/adr/0020-typed-infrastructure-composition.md).

## Run with disposable local services

Prerequisites: Rust 1.95.0 or newer, Docker Compose, Python 3, OpenSSL, and `psql`. Contract
generation additionally needs the repository's pinned oasdiff/OpenAPI Generator
tools, Java 17 and Node 22; CI installs them. No generated package is published.

From this directory:

```sh
python3 scripts/prepare_environment.py --output .runtime/local
. .runtime/local/reference.env
docker compose -p orders-ref-local up -d --wait
cargo build --locked --workspace
```

The setup script generates fresh credentials, a temporary trusted CA and a
separate PostgreSQL server certificate with `CA:FALSE`, server-auth usage and
localhost/IP SANs. PostgreSQL migration uses verified TLS;
plain Redis is permitted only by the explicit disposable-loopback setting.
The compose ports bind to `127.0.0.1`. Never upload `.runtime` credentials.

For the complete owned test run, from the repository root:

```sh
python3 examples/orders-inventory/scripts/acceptance.py \
  --apikit examples/orders-inventory/target/debug/orders-apikit \
  --axum examples/orders-inventory/target/debug/orders-axum \
  --reports examples/orders-inventory/target/acceptance \
  --compose-project orders-ref-local --allow-write
```

This starts and stops its own loopback API processes, creates uniquely named
schemas through actual CLI migration commands, and removes those schemas.
It accepts no arbitrary API URL. Dependency fault scenarios stop/restart only
the selected owned Compose services. Use a dedicated Compose project and
disposable services because fault tests deliberately interrupt them.

For a manual APIKit factory session after the environment is loaded, run from
`examples/orders-inventory`:

```sh
export ORDER_TEST_ISOLATION=1
./target/debug/orders-apikit discover --json
./target/debug/orders-apikit check --json
./target/debug/orders-apikit routes --json
./target/debug/orders-apikit test --all --allow-write --json
./target/debug/orders-apikit test --case products.read --local --json
./target/debug/orders-apikit serve --addr 127.0.0.1:8080
```

`ORDER_TEST_ISOLATION=1` requires `ORDER_ALLOW_TEST_DATABASE=1` and loopback
database/cache URLs. Each API factory has its own schema and cache namespaces.
`PostgresFixture` and a fresh `DisposableScope` reuse the existing resource graph.
A fixture cleanup resource is already owned before schema setup can commit;
an advisory transaction fence prevents cleanup racing an uncertain setup commit.
Native SQLx rollback handles uncommitted setup, and bounded shutdown reports
cleanup failure rather than declaring success. Persistent uncertain Redis
records intentionally survive resource stop; remove the disposable Compose
volumes after a test session. Process termination can still leave a fixture
schema; the owned test database is the final disposal boundary.

The full fixture suite contains 20 cases and runs in both in-process and local
HTTP modes. The #17–#19 integration reserves a real loopback listener throughout
each fixture's setup/main/teardown phases, keeping its actual Host/port stable.
Idempotency still fingerprints `Host`; user Host overrides remain prohibited.
Acceptance requires all 20 local cases with zero skips, including expected 201
for `orders.replay` and a final stock assertion that proves one business effect.
A replay failure fails the job. The original PR #19 expected 201 / actual 409
run remains in the historical verification record; current exact-commit results
are reported separately in [VERIFICATION](../../VERIFICATION.md).

Without `ORDER_TEST_ISOLATION`, the server requires an already migrated schema
and performs no DDL or seed writes. `apikit.migrations.json` illustrates the
existing CLI's offline plan, read-only status and explicitly confirmed test
apply. Configure `ORDER_DATABASE_URL` search path for that migration target;
handlers independently select the validated `ORDER_SCHEMA` locally in each
transaction. The acceptance script demonstrates this without putting DSNs in
command arguments. Deployment migrations and real credential provisioning
remain operator decisions.

Cleanup, from this example directory with its environment still loaded:

```sh
docker compose -p orders-ref-local down --volumes
```

## Contracts, SDKs and developer workflow

`orders-apikit contract snapshot`, `contract breaking` and `contract sdk` use
the same registered endpoint contracts as the running application. The reference
workflow generates real Rust and TypeScript clients, compiles typed consumers,
and exercises them against an owned APIKit process. UUID fields and exact
integer totals are asserted through those clients, along with readback, replay,
permission denial and a missing resource.

The typed `OrderKey: HeaderSpec` and `RequestHeader<OrderKey>` share the required
header contract with OpenAPI. Unmodified generated clients now receive the
idempotency key as a typed method argument; API-key credentials retain the
existing client configuration. Regenerating the reference SDK therefore replaces
the previous global idempotency-header workaround with `idempotency_key`.
The server already required that key. The old snapshot's omission produces a
real oasdiff finding, preserved with the narrowly reviewed metadata correction
in ADR 0021; unrelated incompatibilities still fail.

The real `CursorToken` and `SortDirection` query types now use the shared
exporter's bounded referenced-scalar normalization. Their Rust validation and
schema constraints remain intact, with no field-level `schema_with` workaround.
Absent referenced optional parameters are omitted on the wire; existing inline
nullable fields such as `min_price` keep their published schemas. Neither the
snapshot nor generated source is patched manually. The Rust consumer matches
the generator's actual `reqwest` 0.13 dependency.

The registered CLI suite covers every route plus authorization, bad input,
rollback, duplicate isolation and actual setup/teardown requests. The live
scenario uses the existing named, authorized read-only target mechanism.
`dev --once`, `build`, migrations, contract snapshots and compatibility fixtures
are exercised with the real CLI launcher. Application acceptance adds business
invariant assertions across requests; it does not replace the framework's
fixture runner or turn status codes into proof of stock correctness.

## Verification and comparison

[COMPARISON.md](COMPARISON.md) defines the raw Axum profile and exclusions.
`scripts/measure_code.py` reports developer-authored infrastructure and shared
business code separately, records each source hash, and checks committed
measurements for drift. It does not force the result to reach 80%.

The dedicated [reference workflow](../../.github/workflows/reference-api.yml)
is the executable evidence boundary: real PostgreSQL, Redis and Valkey, isolated
CLI fixtures, cross-request concurrency/rollback, dependency recovery, graceful
shutdown, and generated SDK consumers. Source presence alone is not execution
evidence. Exact results and initial failures are recorded in
[the verification ledger](../../VERIFICATION.md) and the PR.

Known API gaps and integration follow-ups are in
[REFERENCE-API.md](../../docs/REFERENCE-API.md) and
[ADR 0019](../../docs/adr/0019-orders-inventory-reference.md).
