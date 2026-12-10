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

Migrations: separately enable sql-migrate and the driver. From a deployment/admin process, resolve the trusted migration directory with sqlx::migrate::Migrator::new, verify target and source, then call migrate_postgres/migrate_sqlite/migrate_mysql with MigrationApproval::reviewed_target_and_migrations() and an explicit standalone OperationBudget. Inspect migration ledger after any failure. No migration runs as a side effect of API construction, startup, or readiness. Native driver constraints apply (e.g. MySQL DDL implicit commits).

## Cache

Use ScopedKey::public only for genuinely public data. For tenant-wide data use ScopedKey::tenant, and for per-user data use ScopedKey::principal. Supply verified tenant/principal identifiers after authorization and a namespace incorporating application/environment/schema version; never derive identity from untrusted headers, nor include credentials or raw sensitive data in keys. Keep key and value sizes within backend limits. Raw Moka string methods are legacy escape hatches and do not enforce isolation.

Register MemoryCacheResource or RedisCacheResource with the resource graph. Redis requires rediss:// by default; configure TLS trust and server ACLs externally. Plain redis:// is explicitly for isolated tests only. Each socket slot permits one nonblocking command at a time, with no hidden retry; a lost socket is unavailable until explicit graph recovery. Readiness probes every slot and shutdown closes admission and drops sockets. Cache capacity budgets are logical, not process RSS or server quotas.

Compose Arc<dyn CacheStore> handles with LayeredCache::new when local TTL staleness is acceptable. L1 TTL cannot exceed L2; an L2 hit is returned without promotion to avoid renewing unknown remaining freshness. Writes invalidate L1, write L2, then L1. Invalidations attempt both; failure is never treated as success. Other replicas' L1 entries are not broadcast-invalidated; do not use layered cache for strict-consistency or authorization data. For strict freshness use the authoritative database.

Share one CacheAside instance per namespace/consistency boundary, select Strict or BypassUnavailable explicitly, and use get_or_load with the request budget and already authorized origin loader. A cache failure under bypass can return the origin value, but never bypass authorization, invalid scope, oversized values, cancellation or closed resources. Admission saturation rejects even in bypass mode. Invoke invalidate after successful mutation through that same instance; failed invalidation is a real application error, not proof of rollback. Loads/invalidation are serialized only inside that instance; cross-process races and stale replica reads need an application-owned version/consistency protocol.

Configuration/secret integration remains explicit: Settings references are not plaintext DSNs. PostgreSQL/MySQL and Redis constructors keep env-based startup/recovery resolution and do not accept an arbitrary SecretProvider automatically; only pass an env key after checking the reference provider is env. Custom provider adoption and rotation remain separate work. No production writes or migrations are performed by ordinary tests. See ADR 0009 and VERIFICATION for verification status.

## Traffic coordination and HTTP representations

[ADR 0012](adr/0012-traffic-idempotency-http-cache.md) adds a stronger optional atomic coordination contract over the same Moka/Redis engines and opt-in origin HTTP caching over CacheStore/CacheAside. Ordinary evicting data caches and LayeredCache must not hold idempotency claims or quota state. See [TRAFFIC](TRAFFIC.md) for resource registration, trusted scope, explicit expiry/reconciliation and exact response invalidation.
