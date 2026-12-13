# Data and cache adapters

All optional, disabled by default. Activate only the needed Cargo features:

| Feature | API |
|---|---|
| postgres | Postgres, PgPool, acquire_postgres, transaction_postgres |
| sqlite | Sqlite, SqlitePool, acquire_sqlite, transaction_sqlite |
| mysql | Mysql, MySqlPool, acquire_mysql, transaction_mysql |
| sql-migrate | Adds migrate_* only to enabled SQL drivers |
| cache | ScopedKey, CacheStore, CacheAside, FailurePolicy |
| cache-memory | cache + Moka managed resource |
| cache-redis | cache + Redis/Valkey managed resource |
| cache-layered | cache + generic LayeredCache (select the stores separately) |

## SQL

Register named resources with ResourceSpec and retrieve the typed handle from Registry. Use PoolBudget::validate and validate_connection_budget for the full list of named pool maxima; multiply by replicas when planning server capacity. Network adapters require VerifyFull/VerifyIdentity. Only disposable local tests should opt out. SQLite file options are explicit; Sqlite::in_memory retains one connection and disables idle/lifetime eviction, but a failed connection can still destroy a private in-memory database.

Construct OperationBudget::from_request(&context, &cancellation) in a handler, or OperationBudget::from_context(&operation_context) after secret resolution, inside an explicit resilience operation or in a supervisor job. Both use the core OperationContext clock, original deadline and cancellation, including completion checks. Tighten with a local duration if needed; never create a fresh standalone budget for an ongoing request. The acquisition helpers and transaction helpers share this deadline. Direct driver statements can be awaited using budget.run(query_future). No server-side statement timeout is implicitly installed. For example:

~~~rust
use apikit::integrations::{OperationBudget, sql::{transaction_sqlite, SqlError}};
let budget = OperationBudget::from_request(&context, &cancellation);
transaction_sqlite(&pool, &budget, |conn| Box::pin(async move {
    sqlx::query("INSERT INTO entries (id) VALUES (?)")
        .bind(7_i64)
        .execute(conn)
        .await
        .map_err(|_| SqlError::Driver)?;
    Ok(())
})).await?;
~~~

Import SQLx using apikit::integrations::sql::sqlx or a direct compatible dependency. Do not execute COMMIT/ROLLBACK, change transaction mode or use MySQL implicit-commit DDL in the callback. Handle CommitOutcomeUnknown and RollbackUnconfirmed explicitly; never blindly retry. Dropping a future is not proof a write did not happen. Use OperationMode::Once around a mutation/invalidation sequence unless the whole operation is proven repeatable. A transient cache invalidation error after commit must not cause a second SQL write. Resilience bulkheads bound logical operations, while PoolBudget bounds native connections; neither silently resizes the other.

### Typed transaction errors

`transaction_postgres_typed`, `transaction_sqlite_typed` and
`transaction_mysql_typed` accept `TransactionFuture<'a, T, E>` and return
`Result<T, TransactionError<E>>`. `E` only needs to be `Send`; it does not need
`Clone`, `Debug` or a conversion into `SqlError`. The existing `transaction_*`
functions and two-argument `TransactionFuture<'a, T>` remain available.

```rust,ignore
let result = transaction_postgres_typed(&pool, &budget, |connection| {
    Box::pin(async move { domain::reserve_inventory(connection, command).await })
}).await;
match result {
    Ok(order) => Ok(order),
    Err(TransactionError::Body(domain)) => Err(map_domain_error(domain)),
    Err(TransactionError::Sql(SqlError::CommitOutcomeUnknown
        | SqlError::RollbackUnconfirmed)) => Err(require_reconciliation()),
    Err(TransactionError::Sql(error)) => Err(map_database_error(error)),
}
```

A body error is returned only after confirmed rollback. Timeout, cancellation or
rollback failure must never release a domain error that would imply a safe
retry. An uncertain commit remains `Sql(CommitOutcomeUnknown)` and is never
retried. The wrapper's `Debug`, `Display` and `Error::source` do not disclose
body contents; applications explicitly map their safe public error categories.
Both helper families share one implementation, original budget and observation
owner. Callback SQL and domain-error mapping remain application code.

### HTTP error bridges after PR #38 (ADR 0033)

The additive error bridges build on main
`88d72022b2ab9764522ee0535f8651936162c27e`. With any existing SQL driver
feature, `ApiError::from(SqlError)` supplies safe infrastructure categories.
`TransactionError<E>::into_api_error(map_domain)` applies the application's
domain mapping only to `Body(E)`; the native typed transaction helper produces
that variant only after confirmed rollback. Infrastructure failures take
precedence as before. No bound on the domain error's formatting or cloning is
introduced. The existing enums, transaction functions and manual matches remain.

| SQL category | HTTP status / code | Required interpretation |
|---|---|---|
| `Driver` | `503 dependency_unavailable` | A required dependency failed; no driver text is included. |
| `Budget(Deadline)` or `Budget(Cancelled)` | `504 database_deadline` | The existing public database-budget category covers both; the native enum retains their distinction for custom handling. |
| `CommitOutcomeUnknown` or `RollbackUnconfirmed` | `503 transaction_outcome_unknown` | Inspect authoritative state; do not repeat a mutation with a new key. |
| `MigrationUnconfirmed` | `503 migration_outcome_unknown` | With `sql-migrate` and a SQL driver, inspect the native migration ledger; this conversion does not apply or retry a migration. |

For example, this function uses the `sqlite` feature and native SQLx. Its table
must already exist through the application's explicit schema/migration policy:

```rust
use apikit::{ApiError, ApiResult};
use apikit::integrations::{
    sql::{sqlx, transaction_sqlite_typed, SqlError},
    OperationBudget,
};

async fn insert_entry(
    pool: &sqlx::SqlitePool,
    budget: &OperationBudget,
    id: i64,
) -> ApiResult<()> {
    transaction_sqlite_typed(pool, budget, move |connection| {
        Box::pin(async move {
            if id <= 0 {
                return Err(ApiError::invalid("Entry ID must be positive."));
            }
            sqlx::query("INSERT INTO entries (id) VALUES (?)")
                .bind(id)
                .execute(connection)
                .await
                .map_err(|_| ApiError::from(SqlError::Driver))?;
            Ok(())
        })
    })
    .await
    .map_err(|error| error.into_api_error(|domain| domain))
}
```

Applications with an independent domain error use their own mapping in the
last closure. An uncertain rollback or commit never reaches that closure, even
when the callback has an application error. Transaction begin/body/completion,
server-side limits, tenant predicates, observation and native connection access
are unchanged. Timeout/cancellation does not establish that a side effect was
rolled back; no retry is implicit.

Without any optional feature, `core::OperationError` also converts to `ApiError`:
`Cancelled` becomes `503 request_cancelled`, and `Deadline` becomes
`503 request_deadline_exceeded`. These are the existing managed HTTP lifecycle
categories. `operation.run(native_or_domain_future).await?` reuses the installed
context; any inner domain/driver `Result` still needs its explicit mapping.
The SQLite productivity consumer adopts these categories instead of its local
`operation_unavailable` mapping and retains the global request/body limits.
This is a change to that consumer's local mapping, not a rewrite of existing
framework endpoints or native gRPC/job/event errors. See
[ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md) for scope and evidence limits.

### Provider references and native options

`Postgres::from_secret(reference, provider, budget)` and
`Mysql::from_secret(reference, provider, budget)` resolve any explicit
`Arc<dyn SecretProvider>` at resource startup. The graph supplies the original
resource `OperationContext` to both secret resolution and connection creation;
resolving a secret does not renew the startup deadline. The existing `from_env`
constructors remain available and retain their original concrete types and
unwind-safety auto traits. Provider/native factories and opt-in customization
return `ConfiguredPostgres` / `ConfiguredMysql`, which implement `Resource`
with the same native pool handle. These explicit types contain the trusted
provider/hook state; the old resource types are not marked unwind-safe by fiat. Direct low-level `Resource::start` calls use a
finite `PoolBudget::acquire_timeout`; use the graph for application ownership.
`start_with_context` is the graph's adapter entry point: the graph bounds the
complete future and retains successful handles for shutdown/rollback, even if
cancellation arrives in the same completion poll.
Native SQLx reconnection uses the configured pool options: this does not rotate
credentials or replace an already published pool.

For trusted native configuration, PostgreSQL/MySQL also accept `from_options`
and `with_connect_options`. All three drivers accept `with_pool_options`, which
can install SQLx's native `after_connect` callback. No connection is opened by
these builders. For example, process-wide, operator-controlled settings can be
installed without repeating a custom resource adapter:

```rust,ignore
let database = Postgres::from_secret(database_ref, provider, PoolBudget::default())
    .with_connect_options(|options| options.application_name("inventory-api"))
    .with_pool_options(|options| options.after_connect(|connection, _metadata| {
        Box::pin(async move {
            sqlx::query("SET statement_timeout = '5s'").execute(connection).await
                .map_err(|_| sqlx::Error::Protocol("connection initialization failed".into()))?;
            Ok(())
        })
    }));
```

After customization APIKit reapplies PostgreSQL `VerifyFull` / MySQL
`VerifyIdentity`, disables native statement logging, and reapplies the explicit
pool maximum/minimum, acquisition deadline and idle lifetime. SQLite's
`in_memory` still owns one non-evicting connection even if a hook tries to change
those settings. The existing test-only plaintext opt-out stays explicit.
Callbacks are trusted, cooperative application code inside the native driver.
SQLx can log callback errors and repeat connection initialization under its
native connection budget: return safe static error categories and restrict
these callbacks to repeatable session setup, never business transactions.
They must not spawn detached work or turn per-request tenant identity into
connection-global mutable state. Reference schema selection remains
transaction-local. Raw pools and native SQLx still exist as lower-level escape
hatches with their own responsibilities.

For optional observation, register an `OperationKind::Sql` handle once in the common `Metrics` catalog and attach it with `budget.with_sql_metrics(handle)?`. The existing `acquire_*` and `transaction_*` helpers then record bounded operation outcomes and native pool samples; their signatures and lifecycle remain unchanged. Budget clones and `tightened()` preserve this handle and the original deadline/cancellation. Pool waiter counts remain unknown (`None`); inconsistent concurrent counter samples are omitted. Acquisition timing ends when a connection is returned and does not measure its later retention. Raw driver statements and migration calls are not automatically instrumented. Use `ResilienceManager::with_metrics(&metrics)` or `ResilienceResource::with_metrics(&metrics)` to observe the same configured dependency's actual attempts, retry, rejection and state. See [the operation guide](OBSERVABILITY-OUTBOUND.md#shared-dependency-contracts).

Migrations: separately enable sql-migrate and the driver. From a deployment/admin process, resolve the trusted migration directory with sqlx::migrate::Migrator::new, verify target and source, then call migrate_postgres/migrate_sqlite/migrate_mysql with MigrationApproval::reviewed_target_and_migrations() and an explicit standalone OperationBudget. Inspect migration ledger after any failure. No migration runs as a side effect of API construction, startup, or readiness. Native driver constraints apply (e.g. MySQL DDL implicit commits).

## Cache

Use ScopedKey::public only for genuinely public data. For tenant-wide data use ScopedKey::tenant, and for per-user data use ScopedKey::principal. Supply verified tenant/principal identifiers after authorization and a namespace incorporating application/environment/schema version; never derive identity from untrusted headers, nor include credentials or raw sensitive data in keys. Keep key and value sizes within backend limits. Raw Moka string methods are legacy escape hatches and do not enforce isolation.

With managed authentication, `PrincipalContext` is the identity source. A subject is local to its issuer: use `principal.identity().opaque_key()` for a bounded issuer-qualified principal component and its verified canonical tenant. The traffic projection `TrustedScope::from_principal` uses those same values and rejects missing tenant for scoped work; it is not an alternative authenticator. Applications must map external issuer-local tenant claims to their intended canonical tenant namespace before constructing the verified context.

Register MemoryCacheResource or RedisCacheResource with the resource graph. Redis requires rediss:// by default; configure TLS trust and server ACLs externally. Plain redis:// is explicitly for isolated tests only. Each socket slot permits one nonblocking command at a time, with no hidden retry; a lost socket is unavailable until explicit graph recovery. Readiness probes every slot and shutdown closes admission and drops sockets. Cache capacity budgets are logical, not process RSS or server quotas.

Compose Arc<dyn CacheStore> handles with LayeredCache::new when local TTL staleness is acceptable. L1 TTL cannot exceed L2; an L2 hit is returned without promotion to avoid renewing unknown remaining freshness. Writes invalidate L1, write L2, then L1. Invalidations attempt both; failure is never treated as success. Other replicas' L1 entries are not broadcast-invalidated; do not use layered cache for strict-consistency or authorization data. For strict freshness use the authoritative database.

Share one CacheAside instance per namespace/consistency boundary, select Strict or BypassUnavailable explicitly, and use get_or_load with the request budget and already authorized origin loader. A cache failure under bypass can return the origin value, but never bypass authorization, invalid scope, oversized values, cancellation or closed resources. Admission saturation rejects even in bypass mode. Invoke invalidate after successful mutation through that same instance; failed invalidation is a real application error, not proof of rollback. Loads/invalidation are serialized only inside that instance; cross-process races and stale replica reads need an application-owned version/consistency protocol.

`get_or_try_load` accepts a loader with its own error type and returns
`CacheLoadError<E>::Loader(E)` for a domain/loader failure or
`CacheLoadError<E>::Cache(CacheError)` for the cache, admission and operation
boundary. Existing `get_or_load` keeps its `CacheError` contract.

```rust,ignore
match cache.get_or_try_load(&key, &budget, async {
    domain::load_public_catalog_bytes(&database, product_id).await
}).await {
    Ok(bytes) => Ok(bytes),
    Err(CacheLoadError::Loader(domain)) => Err(map_domain_error(domain)),
    Err(CacheLoadError::Cache(error)) => Err(map_cache_error(error)),
}
```

The caller still supplies an already authorized loader and correctly scoped key.
Loader errors are not stored or retried, strict cache errors are not translated
into domain failures, and the original deadline/cancellation takes precedence.
The same admission, lock stripes, value limits, failure policy and metrics apply
to both methods. Loader payloads are omitted from `Debug`, `Display` and
`Error::source`; inspect the enum deliberately when translating domain errors.
No application side-channel or additional task is needed.

`RedisCacheResource::from_secret(reference, provider, config)` selects an explicit
SecretProvider for startup and in-place recovery. The same graph operation
context bounds resolution and native reconnect; no new lifecycle is introduced.
The env constructor remains available. Verified TLS and native connection slot
bounds still apply after secret resolution; a provider failure cannot select a
fallback credential. This opt-in API does not provide background rotation or
replay uncertain commands.

Attach `CacheAside::with_metrics(cache_handle)?` using a pre-registered `OperationKind::Cache` handle to record hit/miss, successful storage/invalidation, loader failure, rejected capacity and terminal outcomes. No cache key, user or tenant is a label. Cancellation and dropped futures release active accounting without changing cache policy. HTTP response caching forwards its configured route handle into that same cache-aside instance; normal non-storable responses and HEAD/cache-only misses are not reported as loader failures. Successful cache lookup accounting and the enclosing HTTP status remain separate measurements. Native Moka/Redis escape hatches and custom `CacheStore` calls are not intercepted automatically.

Configuration/secret integration remains explicit: Settings references are not plaintext DSNs. SQL provider-backed startup and native options are described above; existing env constructors remain compatible. Credentials are never resolved while merely constructing a resource. Rotation of already published pools remains separate work. No production writes or migrations are performed by ordinary tests. See ADR 0009, ADR 0020 and VERIFICATION for verification status.

## Explicit CLI migration workflow

ADR 0014 adds `migrate` to the embedded CLI without changing these native helper contracts. Applications enable `apikit-cli/migrate-sqlite`, `migrate-postgres` or `migrate-mysql`; the standalone launcher forwards the command to the built app. Versioned configuration names an authorized target and a SecretProvider DSN reference. Offline plan performs no provider/network work; status only reads the native ledger; apply requires a development/test target, configuration write permission, `--allow-write` and matching `--confirm-target`. Production apply and down/reset operations are not supplied. Operation and cleanup deadlines remain finite, native SQL statement logging is disabled and uncertain apply outcomes require ledger inspection. See [CLI-RUNNER](CLI-RUNNER.md#explicit-sqlx-migration-commands).

## Traffic coordination and HTTP representations

[ADR 0012](adr/0012-traffic-idempotency-http-cache.md) adds a stronger optional atomic coordination contract over the same Moka/Redis engines and opt-in origin HTTP caching over CacheStore/CacheAside. Ordinary evicting data caches and LayeredCache must not hold idempotency claims or quota state. See [TRAFFIC](TRAFFIC.md) for resource registration, trusted scope, explicit expiry/reconciliation and exact response invalidation.
