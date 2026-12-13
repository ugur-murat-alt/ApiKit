# Typed infrastructure composition

APIKit's existing `Api` builder and ResourceGraph remain the owners. These helpers
reduce application setup and error plumbing without requiring an ORM, a DI
container, new runtime tasks or any optional service. See [ADR 0020](adr/0020-typed-infrastructure-composition.md).

## Minimal and SQL applications

Minimal applications continue to use `Api::new(...).route(...)`. For a managed
SQL resource, declare one typed name and use it for registration and retrieval:

```rust
use apikit::{prelude::*, integrations::sql::{sqlx, Sqlite}};

const DATABASE: ResourceKey<sqlx::SqlitePool> = ResourceKey::new("database");
let api = Api::new("Catalog").resource_key(&DATABASE, Sqlite::in_memory());
// In a handler: state.require(&DATABASE)?
```

For timeouts/recovery/dependencies use
`api.resource(DATABASE.spec(adapter).depends_on_key(&OTHER))`. Adapter output
must match the key's type. A wrong dependency handle type is rejected by graph
preflight before I/O, including a resource registered with the old string API.
`ResourceKey::named` supports explicit dynamic instance names. Keys do not imply
existence, optional availability, authorization or ownership; `get`/`require`
still report absence. A Resource receives only declared dependencies.

`AppState::require(&key)` returns the same `Arc<T>` as the underlying registry
and maps a missing or wrong-type handle to the existing categorical internal
`ApiError`. It does not initialize, authorize or replace a resource and does not
expose the name or driver details. This removes repeated handler-side error
mapping. `key.get(state.resources())` and `key.require(...)` remain available
when the application needs optional availability or its own error policy.

## Shared provider and observation configuration

```rust
use apikit::{Infrastructure, metrics::Metrics, secrets::{EnvironmentSecretProvider, SecretRef}};
use apikit::integrations::sql::PoolBudget;
use std::sync::Arc;

let metrics = Metrics::new(64)?;
let infrastructure = Infrastructure::new(Arc::new(EnvironmentSecretProvider))
    .with_metrics(metrics.clone());
let database = infrastructure.postgres(
    SecretRef::parse("env:DATABASE_URL")?, PoolBudget::default(),
);
let api = infrastructure.api("Service").resource_key(&DATABASE, database);
```

`postgres`, `mysql`, `redis` and `api_keys` use the supplied provider. Their
features remain independently optional. Constructors/checks do not resolve a
secret or open a connection. Native adapter startup resolves under the graph's
remaining deadline; authentication resolves under the request's original
OperationContext. Redis recovery uses the existing recovery budget and resolves
the reference afresh. SQL pool credential rotation is not implemented.

Provider/native-hook constructors return the additive `ConfiguredPostgres`,
`ConfiguredMysql` and `ConfiguredRedisCacheResource` types. Existing environment
constructors retain their original concrete types and auto-traits. Both forms
implement the same Resource contract and publish the same native handle types;
ResourceKey declarations and consuming handlers do not change.

`infrastructure.api`/`configure` installs the same Metrics catalog for requests.
`operation_metrics(kind, static_name)` reserves an optional adapter handle;
`resilience(policies)` reserves that catalog's dependency metrics and returns the
ordinary ResilienceResource. Register it with typed dependencies on drivers that
must outlive it. Retry remains explicitly selected per operation; a builder never
asserts repeatability for the application. No observation is installed unless
`with_metrics` was used, and no exporter/server is started.

## Advanced native resources on the same builder

The following additive helpers return ordinary `ResourceSpec` values. Continue
to use `.startup_timeout(...)`, `.health_timeout(...)`, further typed dependencies
and existing `Api::resource`/plugin registration to customize their lifecycle.

| Helper | Required facade feature | Repeated wiring handled | Explicit application responsibility |
|---|---|---|---|
| `managed_http(&client_key, policy, destinations, Some(&resilience_key))` | `http-client` | Shared metrics, native resilience resource name and its typed dependency edge | Destination/egress, capacities and per-operation retry policy; register the resilience resource separately |
| `postgres_outbox(&store_key, &pool_key, namespace, capacity)?` | `outbox-postgres` | Native pool key and matching typed graph dependency | Register the pool, explicitly migrate the store, select destinations and call `RunningApi::start_outbox` only in the serving path |
| `s3(&storage_key, config, credentials, policy)?` | `object-storage-s3` | Existing SecretProvider and optional static metrics binding | Tenant permissions, native provider configuration, transfer/memory bounds and bucket lifecycle |

Passing `None` for managed HTTP's resilience argument adds no dependency or
retry behavior. Neither outbox construction nor discovery activates dispatch.
S3 credentials resolve only during the existing resource startup. The original
`ManagedHttpClient`, `PostgresOutboxResource` and `S3Resource` constructors remain
available, including native customization. There is no second resource/task
owner, implicit migration, credential fallback or default retry.

The [outbox example](../examples/quickstart/examples/transactional_outbox.rs)
and [file API](../examples/quickstart/examples/object_storage.rs) consume these
helpers. The feature-gated composition regressions verify dependency typing,
pre-startup validation and no secret resolution during construction/discovery.
See [ADR 0030](adr/0030-developer-agent-ergonomics.md).

## Scoped cache resources

With `cache-memory`/`cache-layered`/`cache-redis` as needed:

```rust
use apikit::{CacheAsideConfig, core::ResourceKey};
use apikit::integrations::{cache::CacheAside, layered::LayeredCache};

const LAYERS: ResourceKey<LayeredCache> = ResourceKey::new("catalog-layers");
const CATALOG: ResourceKey<CacheAside> = ResourceKey::new("catalog");
let api = api
    .resource(infrastructure.layered_cache(&LAYERS, &LOCAL, &REMOTE))
    .resource(infrastructure.cache_aside(&CATALOG, &LAYERS, CacheAsideConfig::default())?);
```

`LOCAL` and `REMOTE` are typed keys for independently registered CacheStore
resources. The specs include those dependency edges, so consumers can depend on
`CATALOG` instead of repeating internal wiring. L1 TTL must not exceed L2 TTL;
invalid binding fails startup and uses ordinary rollback. Default configuration
is Strict, 16 lock stripes and 64 admitted calls. Explicit bounded settings can
replace those defaults. Cache keys still require an authorized public/tenant/
principal scope. No response, permission or stock value is cached automatically.
Stopping the cache resource closes admission, including queued loaders; already
accepted work is owned by its request budget and normal application drain.

## Reuse route policy without changing access

```rust
use apikit::{RoutePolicy, RequestLimits};
let reads = RoutePolicy::new()
    .authorization(read_authorization)
    .limits(RequestLimits::new().concurrency(16));
let api = api
    .route_with_policy(first_endpoint, &reads, first_handler)
    .route_with_policy(second_endpoint, &reads, second_handler);
```

Optional `.traffic(...)` composes the existing TrafficPolicy. Endpoint access
must still be declared explicitly. Public access plus typed authorization,
missing verifier/profile, or limits wider than the parent are rejected by the
same preflight as the older registration methods. Authorization, tenant scope,
fresh credential checks and cache/replay order do not change. A RoutePolicy
shares declarations, not endpoint concurrency permits; use an existing named
PolicyProfile when a shared capacity pool is required.

## Typed transaction and cache failures

`transaction_postgres_typed`, `transaction_mysql_typed` and
`transaction_sqlite_typed` accept a boxed borrowed-connection future returning
`Result<T, E>`. Match `TransactionError::Body(domain_error)` to retain a business
409/404 classification. It is available only after rollback succeeded. Handle
`TransactionError::Sql(SqlError::CommitOutcomeUnknown | SqlError::RollbackUnconfirmed)`
conservatively; these take precedence over the callback error. A timeout never
establishes that a mutation had no effect. The old SQL helpers remain available.

`CacheAside::get_or_try_load(key, budget, async { ... })` returns
`CacheLoadError::Loader(domain_error)` or `CacheLoadError::Cache(cache_error)`.
Cache hits do not poll the loader; loader failures are not stored. Under Strict,
a failed write remains a cache error even after a successful load. No extra
Mutex/result slot, Clone/Error bound on the domain error or new deadline is
required. Both error families redact their Debug/Display payloads; choose a safe
public API error explicitly. See [DATA-CACHE](DATA-CACHE.md) for native examples.

## Transactional audit and native SQL options

`event.prepare(&operation)` returns the existing serializable, default-redacted
AuditRecord without a staging sink. `trail.prepare(event, &operation)` applies
the configured policy and rejects a closed trail. Neither call appends, holds a
delivery permit or produces a durability receipt. Insert the record using the
same native transaction as the business change; handle its commit outcome with
the typed transaction API. Retention and authorized audit readback remain domain
responsibilities. See [audit preparation](OBSERVABILITY-OUTBOUND.md).

PostgreSQL/MySQL offer `from_options`, `with_connect_options` and
`with_pool_options`; SQLite also accepts pool customization. These are trusted
native configuration hooks for such things as application name, CA paths or
after-connect initialization. APIKit reapplies verified network TLS, disables
SQL statement logging and reapplies PoolBudget after hooks. SQLite in-memory
retention stays enforced. Do not use connection-global mutable settings to infer
request tenancy. Driver hooks are cooperative application code, not a sandbox;
direct raw-driver APIs retain their original caller-owned policies. No migration
or tenant lookup is implicit.

## Adoption and evidence

The SQL and enterprise templates exercise typed resources/shared provider setup;
the full [orders reference](../examples/orders-inventory/README.md) also uses
typed failures, prepared audit and managed layered cache. Its fixture cleanup,
domain SQL and authorization remain explicit. Current implementation status is
in [FEATURES](FEATURES.md), residual findings in [REFERENCE-API](REFERENCE-API.md),
and actual checks in [VERIFICATION](../VERIFICATION.md). These APIs do not by
themselves establish source-reduction, latency or production acceptance targets.

## Post-PR-38 consumer composition (ADR 0033)

The following additive APIs build on main
`88d72022b2ab9764522ee0535f8651936162c27e` after PR #38. They extend the
earlier ADR 0020/0030 APIs; historical measurements and their acceptance
boundaries are unchanged. See [ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md).

### Extend an existing endpoint contract

`Endpoint::map_contract` passes the existing `Contract` to a build-time
`FnOnce` and stores its returned value. Extending that value keeps the operation,
response, version, path parameters and problem declarations already supplied by
an application helper. It avoids reconstructing the entire contract just to add
one query or body schema. This API is available without optional features:

```rust
use apikit::Endpoint;
use serde_json::json;

fn with_page_query(endpoint: Endpoint) -> Endpoint {
    endpoint.map_contract(|contract| {
        contract.query(json!({
            "type": "object",
            "properties": {"limit": {"type": "integer", "minimum": 1, "maximum": 50}}
        }))
    })
}
```

The handler still implements and validates the declared query behavior. Access,
route policies and request-header registrations are separate and unchanged.
The returned contract goes through the same registration validation. The closure
can deliberately replace metadata, so extend the supplied value when preservation
is intended. `Endpoint::contract` remains available for explicit replacement.
With `macros` enabled, `request_schema::<T>()` and `response_schema::<T>()` can
supply generated schemas instead of a manually authored JSON schema.

### Bind Redis coordination to its native dependency

With both `cache-redis` and `traffic`, the resource can produce its ordinary
typed spec from the Redis name it already holds:

```rust
use apikit::core::{ResourceKey, ResourceSpec};
use apikit::integrations::{
    coordination::CoordinationConfig,
    redis::RedisCache,
    redis_coordination::{RedisCoordinationResource, RedisCoordinationStore},
};

const REDIS: ResourceKey<RedisCache> = ResourceKey::new("redis");
const QUOTA: ResourceKey<RedisCoordinationStore> = ResourceKey::new("quota");

fn quota_resource() -> ResourceSpec {
    RedisCoordinationResource::new(REDIS.name(), "service-quota", CoordinationConfig::default())
        .acknowledge_noeviction()
        .into_spec(&QUOTA)
}
```

Register the native Redis resource separately, then register this spec through
`Api::resource` or the existing plugin registrar. `into_spec` adds the matching
`RedisCache` dependency type as well as its name; missing or wrong-type
dependencies fail the existing graph preflight. Further resource deadlines,
recovery and dependency customization remain on `ResourceSpec`. Construction
does not resolve credentials or open sockets. The explicit noeviction
acknowledgement still requires the application's reviewed deployment settings;
`into_spec` does not supply that acknowledgement or configure Redis.

### Reuse safe operation and transaction error categories

`core::OperationError` converts into `ApiError` using the existing managed
request categories. A handler can await its installed `OperationContext` with
`.await?`; no renewed deadline, task owner or retry is added. SQL helpers expose
`SqlError` conversion and `TransactionError<E>::into_api_error(map_domain)`.
The latter invokes the application mapping only for `Body(E)` and keeps SQL
infrastructure and uncertain transaction outcomes separate. Domain decisions,
native SQL and custom error policies remain available. See the exact categories
and feature requirements in [DATA-CACHE](DATA-CACHE.md#http-error-bridges-after-pr-38-adr-0033).

These changes remove repeated consumer declarations and mappings. They do not
establish development-time, token, tool-call or runtime savings by themselves;
the [productivity evidence](DEVELOPER-PRODUCTIVITY.md) reports those separately.
