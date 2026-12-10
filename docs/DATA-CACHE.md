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

For optional observation, register an `OperationKind::Sql` handle once in the common `Metrics` catalog and attach it with `budget.with_sql_metrics(handle)?`. The existing `acquire_*` and `transaction_*` helpers then record bounded operation outcomes and native pool samples; their signatures and lifecycle remain unchanged. Budget clones and `tightened()` preserve this handle and the original deadline/cancellation. Pool waiter counts remain unknown (`None`); inconsistent concurrent counter samples are omitted. Acquisition timing ends when a connection is returned and does not measure its later retention. Raw driver statements and migration calls are not automatically instrumented. Use `ResilienceManager::with_metrics(&metrics)` or `ResilienceResource::with_metrics(&metrics)` to observe the same configured dependency's actual attempts, retry, rejection and state. See [the operation guide](OBSERVABILITY-OUTBOUND.md#shared-dependency-contracts).

Migrations: separately enable sql-migrate and the driver. From a deployment/admin process, resolve the trusted migration directory with sqlx::migrate::Migrator::new, verify target and source, then call migrate_postgres/migrate_sqlite/migrate_mysql with MigrationApproval::reviewed_target_and_migrations() and an explicit standalone OperationBudget. Inspect migration ledger after any failure. No migration runs as a side effect of API construction, startup, or readiness. Native driver constraints apply (e.g. MySQL DDL implicit commits).

## Cache

Use ScopedKey::public only for genuinely public data. For tenant-wide data use ScopedKey::tenant, and for per-user data use ScopedKey::principal. Supply verified tenant/principal identifiers after authorization and a namespace incorporating application/environment/schema version; never derive identity from untrusted headers, nor include credentials or raw sensitive data in keys. Keep key and value sizes within backend limits. Raw Moka string methods are legacy escape hatches and do not enforce isolation.

With managed authentication, `PrincipalContext` is the identity source. A subject is local to its issuer: use `principal.identity().opaque_key()` for a bounded issuer-qualified principal component and its verified canonical tenant. The traffic projection `TrustedScope::from_principal` uses those same values and rejects missing tenant for scoped work; it is not an alternative authenticator. Applications must map external issuer-local tenant claims to their intended canonical tenant namespace before constructing the verified context.

Register MemoryCacheResource or RedisCacheResource with the resource graph. Redis requires rediss:// by default; configure TLS trust and server ACLs externally. Plain redis:// is explicitly for isolated tests only. Each socket slot permits one nonblocking command at a time, with no hidden retry; a lost socket is unavailable until explicit graph recovery. Readiness probes every slot and shutdown closes admission and drops sockets. Cache capacity budgets are logical, not process RSS or server quotas.

Compose Arc<dyn CacheStore> handles with LayeredCache::new when local TTL staleness is acceptable. L1 TTL cannot exceed L2; an L2 hit is returned without promotion to avoid renewing unknown remaining freshness. Writes invalidate L1, write L2, then L1. Invalidations attempt both; failure is never treated as success. Other replicas' L1 entries are not broadcast-invalidated; do not use layered cache for strict-consistency or authorization data. For strict freshness use the authoritative database.

Share one CacheAside instance per namespace/consistency boundary, select Strict or BypassUnavailable explicitly, and use get_or_load with the request budget and already authorized origin loader. A cache failure under bypass can return the origin value, but never bypass authorization, invalid scope, oversized values, cancellation or closed resources. Admission saturation rejects even in bypass mode. Invoke invalidate after successful mutation through that same instance; failed invalidation is a real application error, not proof of rollback. Loads/invalidation are serialized only inside that instance; cross-process races and stale replica reads need an application-owned version/consistency protocol.

Attach `CacheAside::with_metrics(cache_handle)?` using a pre-registered `OperationKind::Cache` handle to record hit/miss, successful storage/invalidation, loader failure, rejected capacity and terminal outcomes. No cache key, user or tenant is a label. Cancellation and dropped futures release active accounting without changing cache policy. HTTP response caching forwards its configured route handle into that same cache-aside instance; normal non-storable responses and HEAD/cache-only misses are not reported as loader failures. Successful cache lookup accounting and the enclosing HTTP status remain separate measurements. Native Moka/Redis escape hatches and custom `CacheStore` calls are not intercepted automatically.

Configuration/secret integration remains explicit: Settings references are not plaintext DSNs. PostgreSQL/MySQL and Redis constructors keep env-based startup/recovery resolution and do not accept an arbitrary SecretProvider automatically; only pass an env key after checking the reference provider is env. Custom provider adoption and rotation remain separate work. No production writes or migrations are performed by ordinary tests. See ADR 0009 and VERIFICATION for verification status.

## Explicit CLI migration workflow

ADR 0014 adds `migrate` to the embedded CLI without changing these native helper contracts. Applications enable `apikit-cli/migrate-sqlite`, `migrate-postgres` or `migrate-mysql`; the standalone launcher forwards the command to the built app. Versioned configuration names an authorized target and a SecretProvider DSN reference. Offline plan performs no provider/network work; status only reads the native ledger; apply requires a development/test target, configuration write permission, `--allow-write` and matching `--confirm-target`. Production apply and down/reset operations are not supplied. Operation and cleanup deadlines remain finite, native SQL statement logging is disabled and uncertain apply outcomes require ledger inspection. See [CLI-RUNNER](CLI-RUNNER.md#explicit-sqlx-migration-commands).

## Traffic coordination and HTTP representations

[ADR 0012](adr/0012-traffic-idempotency-http-cache.md) adds a stronger optional atomic coordination contract over the same Moka/Redis engines and opt-in origin HTTP caching over CacheStore/CacheAside. Ordinary evicting data caches and LayeredCache must not hold idempotency claims or quota state. See [TRAFFIC](TRAFFIC.md) for resource registration, trusted scope, explicit expiry/reconciliation and exact response invalidation.
