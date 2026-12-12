//! Native PostgreSQL transaction -> durable outbox -> completed local handler.
//!
//! Set APIKIT_TEST_POSTGRES_URL to an owned disposable loopback database.
//! `demo --allow-write` and `test --all --local --allow-write` create a fresh
//! schema through the existing PostgresFixture and remove it on shutdown.
//! Discovery/check/list do no I/O. Ordinary `outbox status` only reads the
//! configured existing namespace; it never creates schema or starts delivery.

use apikit::{
    axum::{body::Body, http::Request, Extension},
    core::{events::Event, CancellationToken, OperationContext},
    events::{EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, LocalEventBusBuilder},
    integrations::{
        fixtures::{DisposableScope, PostgresFixture, PostgresFixtureHandle},
        sql::{sqlx, MigrationApproval, PoolBudget, Postgres},
        OperationBudget,
    },
    outbox::{
        postgres::{PostgresOutbox, PostgresOutboxResource},
        LocalEventDelivery, Outbox, OutboxError, OutboxPolicy, OutboxRecord, OutboxRetry,
        OutboxState, OutboxStore,
    },
    prelude::*,
};
use apikit_cli::{FixtureStep, RequestSpec, TestFixture, TestSuite};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{error::Error, sync::Arc, time::Duration};
use tokio::time::Instant;
use tower::ServiceExt;

const SQL: ResourceKey<sqlx::PgPool> = ResourceKey::new("outbox-database");
const STORE: ResourceKey<PostgresOutbox> = ResourceKey::new("orders-outbox");
const FIXTURE: ResourceKey<PostgresFixtureHandle> = ResourceKey::new("outbox-fixture-ready");

fn operation() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(10),
        CancellationToken::new(),
    )
}

// This is fixture-only native pool configuration. SQLx owns every connection;
// the existing ResourceGraph closes it before removing the owned schema.
struct ScopedPool;

#[async_trait]
impl Resource for ScopedPool {
    type Handle = sqlx::PgPool;

    async fn start(&self, resources: &Registry) -> Result<Self::Handle, ResourceError> {
        let parent = resources
            .get::<sqlx::PgPool>("fixture-database")
            .ok_or(ResourceError)?;
        let fixture = FIXTURE.require(resources)?;
        let search_path = format!("\"{}\",pg_catalog", fixture.schema());
        sqlx::postgres::PgPoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(5))
            .after_connect(move |connection, _| {
                let search_path = search_path.clone();
                Box::pin(async move {
                    sqlx::query("SELECT pg_catalog.set_config('search_path', $1, false)")
                        .bind(search_path)
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(parent.connect_options().as_ref().clone())
            .await
            .map_err(|_| ResourceError)
    }

    async fn stop(&self, pool: Arc<Self::Handle>) -> Result<(), ResourceError> {
        pool.close().await;
        Ok(())
    }
}

// Installation is explicitly confined to the approved disposable fixture.
// The production-shaped PostgresOutboxResource itself never migrates.
struct FixtureMigration;

#[async_trait]
impl Resource for FixtureMigration {
    type Handle = ();

    async fn start(&self, resources: &Registry) -> Result<(), ResourceError> {
        self.start_with_context(resources, &operation()).await
    }

    async fn start_with_context(
        &self,
        resources: &Registry,
        context: &OperationContext,
    ) -> Result<(), ResourceError> {
        STORE
            .require(resources)?
            .install(context, MigrationApproval::reviewed_target_and_migrations())
            .await
            .map_err(|_| ResourceError)
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderCreated {
    order_id: i64,
}

impl Event for OrderCreated {
    const NAME: &'static str = "orders.created";
    const VERSION: u32 = 1;
}

impl Validate for OrderCreated {
    fn validate(&self) -> ApiResult<()> {
        if self.order_id <= 0 {
            return Err(ApiError::invalid("order_id must be positive"));
        }
        Ok(())
    }
}

async fn create_order(
    State(state): State<AppState>,
    Extension(request): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
    ValidatedJson(order): ValidatedJson<OrderCreated>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let event = EventEnvelope::new("outbox-example", order).map_err(|_| ApiError::internal())?;
    let event_id = event.id().to_owned();
    let order_id = event.payload().order_id;
    let record = OutboxRecord::new(
        "order-receiver",
        &event,
        OutboxRetry::at_least_once(3, Duration::from_millis(20))
            .map_err(|_| ApiError::internal())?,
    )
    .map_err(|_| ApiError::internal())?;
    let store = STORE
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    // Existing APIKit typed SQL owner handles commit/rollback and unknown
    // outcomes. No side-channel publication or automatic transaction retry.
    store
        .transaction(
            &OperationBudget::from_request(&request, &cancellation),
            move |mut transaction| {
                Box::pin(async move {
                    sqlx::query("INSERT INTO orders(id) VALUES ($1)")
                        .bind(order_id)
                        .execute(transaction.connection())
                        .await
                        .map_err(|_| OutboxError::Storage)?;
                    transaction.stage(&record).await?;
                    Ok::<_, OutboxError>(())
                })
            },
        )
        .await
        .map_err(|_| {
            ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE, "order_commit_unconfirmed",
        "Order commit was not confirmed; reconcile the stable business identifier before retrying.",
    )
        })?;
    // This fixture write route explicitly activates delivery. Application
    // build and observation commands never do so implicitly.
    match state.start_outbox() {
        Ok(()) | Err(OutboxError::AlreadyStarted) => {}
        Err(_) => return Err(ApiError::internal()),
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({"persisted": true, "event_id": event_id})),
    ))
}

async fn receipt(
    State(state): State<AppState>,
    Extension(request): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<Json<Value>> {
    let operation = request.operation_context(&cancellation);
    let store = STORE
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    let pool = SQL
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    operation
        .run(async {
            loop {
                let statuses = store
                    .list(&operation, 16)
                    .await
                    .map_err(|_| ApiError::internal())?;
                let delivered = statuses
                    .iter()
                    .filter(|status| status.state == OutboxState::Delivered)
                    .count();
                if delivered > 0 {
                    let orders: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM orders")
                        .fetch_one(pool.as_ref())
                        .await
                        .map_err(|_| ApiError::internal())?;
                    let received: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM received_orders")
                        .fetch_one(pool.as_ref())
                        .await
                        .map_err(|_| ApiError::internal())?;
                    return Ok(Json(json!({
                        "orders": orders, "received": received, "delivered": delivered,
                        "acknowledgement": "handler_completed", "exactly_once": false,
                    })));
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| ApiError::internal())?
}

fn factory(disposable: bool) -> Api {
    let mut api =
        Api::new("Transactional outbox PostgreSQL example").isolated_test_environment(disposable);
    if disposable {
        api = api.resource(ResourceSpec::new(
            "fixture-database",
            Postgres::from_env(
                "APIKIT_TEST_POSTGRES_URL",
                PoolBudget {
                    max_connections: 2,
                    ..PoolBudget::default()
                },
            )
            .allow_unencrypted_test_connection(),
        ));
        let (owner, setup) = PostgresFixture::new("fixture-database", DisposableScope::new())
            .acknowledge_disposable_database()
            .setup_sql("CREATE TABLE orders(id BIGINT PRIMARY KEY)")
            .setup_sql(
                "CREATE TABLE received_orders(event_id TEXT PRIMARY KEY, order_id BIGINT NOT NULL)",
            )
            .resources("outbox-fixture-owner", FIXTURE.name());
        api = api.resource(owner).resource(setup).resource(
            ResourceSpec::new(SQL.name(), ScopedPool)
                .depends_on_key(&FIXTURE)
                .depends_on("fixture-database"),
        );
    } else {
        // Read-only status requires an existing, explicitly migrated database.
        api = api.resource_key(
            &SQL,
            Postgres::from_env(
                "APIKIT_TEST_POSTGRES_URL",
                PoolBudget {
                    max_connections: 4,
                    ..PoolBudget::default()
                },
            )
            .allow_unencrypted_test_connection(),
        );
    }
    api = api.resource(
        ResourceSpec::new(
            STORE.name(),
            PostgresOutboxResource::new(SQL.clone(), "outbox-example", 64)
                .expect("static outbox configuration"),
        )
        .depends_on_key(&SQL),
    );
    if disposable {
        api = api.resource(
            ResourceSpec::new("outbox-fixture-migration", FixtureMigration).depends_on_key(&STORE),
        );
    }
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<OrderCreated, _, _>("order-receiver", EventHandlerPolicy::system(), |event, context| async move {
            let pool = SQL.require(context.resources()).map_err(|_| EventError::HandlerFailed)?;
            context.operation().run(async {
                let mut transaction = pool.begin().await.map_err(|_| EventError::HandlerFailed)?;
                // Stable event-ID dedup and the receiver's business effect are
                // one native transaction. A repeated delivery is expected.
                sqlx::query("INSERT INTO received_orders(event_id,order_id) VALUES($1,$2) ON CONFLICT(event_id) DO NOTHING")
                    .bind(event.id()).bind(event.payload().order_id).execute(&mut *transaction)
                    .await.map_err(|_| EventError::HandlerFailed)?;
                transaction.commit().await.map_err(|_| EventError::HandlerFailed)
            }).await.map_err(EventError::from)?
        }).expect("static typed receiver").build().expect("bounded local bus");
    let outbox = Outbox::new(
        &STORE,
        OutboxPolicy {
            workers: 2,
            batch_size: 2,
            lease_duration: Duration::from_secs(15),
            delivery_timeout: Duration::from_secs(5),
            storage_timeout: Duration::from_secs(2),
            poll_interval: Duration::from_millis(20),
        },
    )
    .destination(
        "order-receiver",
        Arc::new(LocalEventDelivery::new(bus.clone())),
    )
    .expect("static delivery registration");
    api.events(bus)
        .outbox(outbox)
        .route(
            Endpoint::new(HttpMethod::Post, "/v1/orders", Access::Public, 201),
            create_order,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/v1/receipts/latest", Access::Public, 200),
            receipt,
        )
}

fn suite() -> TestSuite {
    let mut request = RequestSpec::new("POST", "/v1/orders");
    request.body = Some(json!({"order_id": 42}));
    let mut stored = TestFixture::new("outbox.atomic-storage", request.clone(), 201);
    stored.checks.json.insert("/persisted".into(), json!(true));
    let mut completed = TestFixture::new(
        "outbox.completed-handler",
        RequestSpec::new("GET", "/v1/receipts/latest"),
        200,
    );
    completed.setup.push(FixtureStep::new(request, 201));
    completed.checks.json.insert("/orders".into(), json!(1));
    completed.checks.json.insert("/received".into(), json!(1));
    completed.checks.json.insert("/delivered".into(), json!(1));
    completed
        .checks
        .json
        .insert("/exactly_once".into(), json!(false));
    TestSuite::new().case(stored).case(completed)
}

async fn demo() -> Result<Value, Box<dyn Error>> {
    let running = factory(true).build().await?;
    let result = async {
        running.start_outbox()?;
        let response = running
            .router()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/orders")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"order_id":42}"#))?,
            )
            .await?;
        if response.status() != StatusCode::CREATED {
            return Err("order creation failed".into());
        }
        let response = running
            .router()
            .oneshot(
                Request::builder()
                    .uri("/v1/receipts/latest")
                    .body(Body::empty())?,
            )
            .await?;
        if response.status() != StatusCode::OK {
            return Err("durable receipt missing".into());
        }
        let receipt: Value = serde_json::from_slice(
            &apikit::axum::body::to_bytes(response.into_body(), 4096).await?,
        )?;
        let persisted = running
            .outbox()
            .ok_or("outbox missing")?
            .status(&operation(), 16)
            .await?;
        if receipt["orders"] != 1
            || receipt["received"] != 1
            || receipt["delivered"] != 1
            || persisted.len() != 1
            || persisted[0].state != OutboxState::Delivered
        {
            return Err("transactional outbox acceptance failed".into());
        }
        Ok::<_, Box<dyn Error>>(
            json!({"ok": true, "receipt": receipt, "persisted_status": persisted,
            "storage": "postgresql", "queue_admission_is_delivery": false, "exactly_once": false}),
        )
    }
    .await;
    // The existing task owner joins dispatch/handlers before the SQL pools and
    // fixture schema are closed, including after a failed assertion.
    let cleanup = running.shutdown().await;
    cleanup?;
    result
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let arguments: Vec<_> = std::env::args().collect();
    let allow_write = arguments.iter().any(|argument| argument == "--allow-write");
    let code = if arguments.get(1).map(String::as_str) == Some("demo") {
        if !allow_write {
            eprintln!("The disposable PostgreSQL demo requires --allow-write.");
            2
        } else {
            match demo().await {
                Ok(report) => {
                    println!("{report}");
                    0
                }
                Err(_) => {
                    eprintln!("Transactional outbox fixture failed; inspect owned test resources.");
                    3
                }
            }
        }
    } else {
        let disposable = arguments.get(1).map(String::as_str) == Some("test") && allow_write;
        apikit_cli::run_with_factory(|| factory(disposable), suite()).await
    };
    std::process::ExitCode::from(code)
}
