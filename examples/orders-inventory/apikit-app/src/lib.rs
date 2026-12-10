#![forbid(unsafe_code)]
mod audit;
mod authentication;
pub mod config;
mod database;
mod handlers;
mod queries;
mod resources;

use apikit::{
    core::{HealthPollingPolicy, RecoveryPolicy},
    idempotency::IdempotencyPolicy,
    integrations::{
        coordination::CoordinationConfig,
        fixtures::PostgresFixture,
        memory::{MemoryCacheConfig, MemoryCacheResource},
        redis::{RedisCacheConfig, RedisCacheResource},
        redis_coordination::{RedisCoordinationResource, RedisCoordinationStore},
        sql::{PoolBudget, Postgres},
    },
    metrics::Metrics,
    prelude::*,
    rate_limit::RatePolicy,
    traffic::{
        CoordinationBackend, IdempotencyRule, IdempotencyScope, KeyScope, RateRule, TrafficConfig,
        TrafficPolicy,
    },
    Config, LifecycleConfig,
};
use config::Settings;
use orders_domain::{AdjustStock, AuditEntry, CatalogProduct, CreateOrder, Order, Product};
use std::time::Duration;

/// Construction is offline. Native adapters begin I/O only when APIKit starts
/// resources; normal server startup never creates schema or seed data.
pub fn application(settings: Settings) -> Api {
    let settings = if settings.isolated && settings.fixture_scope.is_none() {
        settings.for_factory()
    } else {
        settings
    };
    let metrics = Metrics::new(64).expect("finite static metrics catalog");
    let mut database = Postgres::from_env(
        "ORDER_DATABASE_URL",
        PoolBudget {
            max_connections: 8,
            min_connections: 0,
            acquire_timeout: Duration::from_secs(2),
            idle_timeout: Duration::from_secs(30),
        },
    );
    let mut redis = RedisCacheResource::from_env(
        "ORDER_REDIS_URL",
        RedisCacheConfig {
            connections: 16,
            connect_timeout: Duration::from_millis(750),
            command_timeout: Duration::from_millis(750),
            ttl: Duration::from_secs(30),
            max_key_bytes: 2048,
            max_value_bytes: 256 * 1024,
        },
    );
    if settings.allow_test {
        database = database.allow_unencrypted_test_connection();
        redis = redis.allow_unencrypted_test_connection();
    }
    let coordination = CoordinationConfig {
        max_keys: 512,
        max_key_bytes: 1024,
        max_value_bytes: 256 * 1024,
        default_ttl: Duration::from_secs(600),
        max_inflight: 64,
    };
    let quota = CoordinationBackend::resource::<RedisCoordinationStore>("quota");
    let idempotency = CoordinationBackend::resource::<RedisCoordinationStore>("idempotency");
    let namespace = settings.namespace.clone();
    let mut application_resource = ResourceSpec::new(
        "application",
        resources::ApplicationResource {
            settings: settings.clone(),
            metrics: metrics.clone(),
        },
    )
    .depends_on("database")
    .depends_on("redis")
    .depends_on("catalog-local")
    .health_timeout(Duration::from_secs(1));
    if settings.isolated {
        application_resource = application_resource.depends_on("fixture-ready");
    }
    let api = Api::new("Orders and inventory reference")
        .version("1.0.0")
        .path_versioning()
        .config(Config {
            request_timeout: Duration::from_secs(5),
            max_concurrent_requests: 64,
            max_body_bytes: 64 * 1024,
        })
        .lifecycle(LifecycleConfig {
            startup_timeout: Duration::from_secs(15),
            shutdown_timeout: Duration::from_secs(10),
            drain_timeout: Duration::from_secs(6),
            abort_timeout: Duration::from_secs(1),
            task_grace_timeout: Duration::from_secs(2),
            task_abort_timeout: Duration::from_secs(1),
            max_connections: 128,
            max_background_tasks: 4,
        })
        .health_polling(HealthPollingPolicy {
            interval: Duration::from_secs(1),
            cycle_timeout: Duration::from_secs(5),
            unhealthy_threshold: 1,
            healthy_threshold: 2,
        })
        .isolated_test_environment(settings.isolated)
        .authenticator(authentication::authenticator())
        .metrics(metrics.clone())
        .schema_validation(SchemaValidation::new(256 * 1024))
        .resource(ResourceSpec::new(
            "target-guard",
            resources::TargetGuard(settings.allow_test),
        ))
        .resource(
            ResourceSpec::new("database", database)
                .depends_on("target-guard")
                .health_timeout(Duration::from_secs(1)),
        )
        .resource(
            ResourceSpec::new("redis", redis)
                .depends_on("target-guard")
                .health_timeout(Duration::from_secs(1))
                .recovery_timeout(Duration::from_secs(3))
                .automatic_recovery(RecoveryPolicy {
                    initial_backoff: Duration::from_millis(250),
                    max_backoff: Duration::from_secs(2),
                    max_attempts: 10,
                }),
        )
        .resource(ResourceSpec::new(
            "catalog-local",
            MemoryCacheResource(MemoryCacheConfig {
                capacity_bytes: 1024 * 1024,
                max_key_bytes: 512,
                max_value_bytes: 16 * 1024,
                ttl: Duration::from_secs(2),
                tti: None,
            }),
        ))
        .resource(
            ResourceSpec::new(
                "quota",
                RedisCoordinationResource::new(
                    "redis",
                    format!("{namespace}-quota"),
                    coordination.clone(),
                )
                .acknowledge_noeviction(),
            )
            .depends_on("redis"),
        )
        .resource(
            ResourceSpec::new(
                "idempotency",
                RedisCoordinationResource::new(
                    "redis",
                    format!("{namespace}-orders"),
                    coordination,
                )
                .acknowledge_noeviction(),
            )
            .depends_on("redis"),
        )
        .resource(application_resource)
        .traffic(
            TrafficConfig::new(namespace).principal_rate_limit(RateRule::new(
                quota,
                RatePolicy::new(settings.rate_limit, settings.rate_window)
                    .expect("validated quota"),
                KeyScope::Principal,
            )),
        );

    let api = if let Some(scope) = settings.fixture_scope {
        let (owner, setup) = PostgresFixture::new("database", scope)
            .acknowledge_disposable_database()
            .setup_sql(include_str!("../../migrations/0001_orders.sql"))
            .setup_sql(orders_domain::SEED_SQL)
            .resources("fixture-owner", "fixture-ready");
        api.resource(owner).resource(setup)
    } else {
        api
    };

    let api = api
        .route_authorized(
            endpoint::<CursorPage<Product>>(
                HttpMethod::Get,
                "/v1/products",
                200,
                "listProducts",
                "List current stock, filtered and stably sorted by price and ID",
            )
            .contract(
                contract::<CursorPage<Product>>(
                    "listProducts",
                    "List current stock, filtered and stably sorted by price and ID",
                )
                .query(apikit::request_schema::<queries::ProductQuery>()),
            ),
            authentication::policy("products:read", false),
            handlers::products,
        )
        .route_authorized(
            endpoint::<Product>(
                HttpMethod::Get,
                "/v1/products/{id}",
                200,
                "getProduct",
                "Read authoritative product stock",
            ),
            authentication::policy("products:read", false),
            handlers::product,
        )
        .route_authorized(
            endpoint::<CatalogProduct>(
                HttpMethod::Get,
                "/v1/catalog/{id}",
                200,
                "getCatalogProduct",
                "Read metadata through local and distributed cache; stock is excluded",
            ),
            authentication::policy("products:read", false),
            handlers::catalog,
        )
        .route_authorized_with_traffic(
            endpoint::<Order>(
                HttpMethod::Post,
                "/v1/orders",
                201,
                "createOrder",
                "Create an order; a single Idempotency-Key header is required",
            )
            .contract(
                contract::<Order>(
                    "createOrder",
                    "Create an order; a single Idempotency-Key header is required",
                )
                .request_json(apikit::request_schema::<CreateOrder>()),
            ),
            authentication::policy("orders:create", false),
            TrafficPolicy::new().idempotency(IdempotencyRule::new(
                idempotency,
                IdempotencyPolicy {
                    replay_ttl: Duration::from_secs(600),
                    processing_timeout: Duration::from_secs(10),
                    max_request_body_bytes: 64 * 1024,
                    max_response_body_bytes: 64 * 1024,
                    ..IdempotencyPolicy::default()
                },
                IdempotencyScope::Principal,
            )),
            handlers::create_order,
        )
        .request_header::<handlers::OrderKey>(HttpMethod::Post, "/v1/orders")
        .route_authorized(
            endpoint::<CursorPage<Order>>(
                HttpMethod::Get,
                "/v1/orders",
                200,
                "listOrders",
                "List tenant orders in stable ID order",
            )
            .contract(
                contract::<CursorPage<Order>>(
                    "listOrders",
                    "List tenant orders in stable ID order",
                )
                .query(apikit::request_schema::<queries::PageParams>()),
            ),
            authentication::policy("orders:read", false),
            handlers::orders,
        )
        .route_authorized(
            endpoint::<Order>(
                HttpMethod::Get,
                "/v1/orders/{id}",
                200,
                "getOrder",
                "Read an order within the verified tenant",
            ),
            authentication::policy("orders:read", false),
            handlers::order,
        )
        .route_authorized(
            endpoint::<Product>(
                HttpMethod::Post,
                "/v1/inventory/{id}/adjust",
                200,
                "adjustInventory",
                "Adjust stock and persist its audit record in one transaction",
            )
            .contract(
                contract::<Product>(
                    "adjustInventory",
                    "Adjust stock and persist its audit record in one transaction",
                )
                .path_parameter("id", apikit::request_schema::<String>())
                .request_json(apikit::request_schema::<AdjustStock>()),
            ),
            authentication::policy("inventory:write", true),
            handlers::adjust_stock,
        )
        .route_authorized(
            endpoint::<CursorPage<AuditEntry>>(
                HttpMethod::Get,
                "/v1/audit",
                200,
                "listAudit",
                "Read the tenant's committed, redacted audit records",
            )
            .contract(
                contract::<CursorPage<AuditEntry>>(
                    "listAudit",
                    "Read the tenant's committed, redacted audit records",
                )
                .query(apikit::request_schema::<queries::PageParams>()),
            ),
            authentication::policy("audit:read", true),
            handlers::audit_log,
        );
    api.route_authorized(
        Endpoint::new(HttpMethod::Get, "/v1/metrics", Access::Authenticated, 200).contract(
            common_contract("getMetrics", "Read bounded aggregate Prometheus metrics").response(
                200,
                "text/plain",
                apikit::response_schema::<String>(),
            ),
        ),
        authentication::policy("metrics:read", true),
        handlers::metrics,
    )
}

fn common_contract(operation: &str, summary: &str) -> Contract {
    let mut contract = Contract::default()
        .operation(operation, summary)
        .version(ApiVersion::new(1).expect("static version"));
    for status in [400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504] {
        contract = contract.problem(status);
    }
    contract
}

fn contract<T: JsonSchema>(operation: &str, summary: &str) -> Contract {
    common_contract(operation, summary).response_json(apikit::response_schema::<T>())
}

fn endpoint<T: JsonSchema>(
    method: HttpMethod,
    path: &str,
    status: u16,
    operation: &str,
    summary: &str,
) -> Endpoint {
    let mut contract = contract::<T>(operation, summary);
    if path.contains("{id}") {
        contract = contract.path_parameter("id", apikit::request_schema::<String>());
    }
    Endpoint::new(method, path, Access::Authenticated, status).contract(contract)
}
