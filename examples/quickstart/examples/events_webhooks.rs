//! Real event processing through the existing CLI fixture runner.
//! See webhook_delivery.rs for signed HTTP delivery to an owned local receiver.
use apikit::{
    axum::Extension,
    core::metrics::Metrics,
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, LocalEventBusBuilder,
    },
    prelude::*,
};
use apikit_cli::{FixtureStep, RequestSpec, TestFixture, TestSuite};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::Arc;
use tokio::sync::watch;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderPlaced {
    order_id: u64,
}

impl Event for OrderPlaced {
    const NAME: &'static str = "orders.placed";
    const VERSION: u32 = 1;
}

impl Validate for OrderPlaced {
    fn validate(&self) -> ApiResult<()> {
        if self.order_id == 0 {
            return Err(ApiError::invalid("order_id must be positive"));
        }
        Ok(())
    }
}

// One bounded observation slot, deliberately not a durable event store.
type Receipts = watch::Sender<u64>;
const RECEIPTS: ResourceKey<Receipts> = ResourceKey::new("receipts");
struct ReceiptResource;

#[async_trait]
impl Resource for ReceiptResource {
    type Handle = Receipts;

    async fn start(&self, _: &Registry) -> Result<Receipts, ResourceError> {
        Ok(watch::channel(0).0)
    }

    async fn stop(&self, _: Arc<Receipts>) -> Result<(), ResourceError> {
        Ok(())
    }

    async fn health(&self, receipts: Arc<Receipts>) -> Result<Option<()>, ResourceError> {
        let _observed = *receipts.borrow();
        Ok(Some(()))
    }
}

async fn publish_order(
    State(state): State<AppState>,
    Extension(request): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
    ValidatedJson(order): ValidatedJson<OrderPlaced>,
) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let event = EventEnvelope::new("orders-api", order).map_err(|_| ApiError::internal())?;
    let bus = state.events().ok_or_else(ApiError::internal)?;
    bus.publish(&request.operation_context(&cancellation), event)
        .await
        .map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "event_not_admitted",
                "Event was not admitted.",
            )
        })?;
    // This response proves admission only. The fixture separately observes the
    // real consumer after this request and its cancellation token have ended.
    Ok((StatusCode::ACCEPTED, Json(json!({"admitted": true}))))
}

async fn latest_receipt(
    State(state): State<AppState>,
    Extension(request): Extension<RequestContext>,
    Extension(cancellation): Extension<RequestCancellation>,
) -> ApiResult<Json<serde_json::Value>> {
    let receipts = RECEIPTS
        .require(state.resources())
        .map_err(|_| ApiError::internal())?;
    let mut updates = receipts.subscribe();
    request
        .run(&cancellation, async move {
            loop {
                let order_id = *updates.borrow_and_update();
                if order_id != 0 {
                    return Ok(Json(json!({"order_id": order_id, "handled": true})));
                }
                updates.changed().await.map_err(|_| ApiError::internal())?;
            }
        })
        .await
}

fn factory() -> Api {
    let metrics = Metrics::new(32).expect("finite catalog");
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .metrics(metrics.clone())
        .subscribe::<OrderPlaced, _, _>(
            "observe-order",
            EventHandlerPolicy::default(),
            |event, context| async move {
                let receipts = RECEIPTS
                    .require(context.resources())
                    .map_err(|_| EventError::HandlerFailed)?;
                receipts.send_replace(event.payload().order_id);
                Ok(())
            },
        )
        .expect("static event registration")
        .build()
        .expect("bounded event bus");
    Api::new("Events and webhook integration")
        .isolated_test_environment(true)
        .metrics(metrics)
        .resource_key(&RECEIPTS, ReceiptResource)
        .events(bus)
        .route(
            Endpoint::new(HttpMethod::Post, "/v1/orders", Access::Public, 202),
            publish_order,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/v1/receipts/latest", Access::Public, 200),
            latest_receipt,
        )
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut publish = RequestSpec::new("POST", "/v1/orders");
    publish.body = Some(json!({"order_id": 42}));
    let mut admission = TestFixture::new("orders.admitted", publish.clone(), 202);
    admission
        .checks
        .json
        .insert("/admitted".into(), json!(true));
    let mut handled = TestFixture::new(
        "orders.handled",
        RequestSpec::new("GET", "/v1/receipts/latest"),
        200,
    );
    handled.setup.push(FixtureStep::new(publish, 202));
    handled.checks.json.insert("/order_id".into(), json!(42));
    handled.checks.json.insert("/handled".into(), json!(true));
    let mut invalid = RequestSpec::new("POST", "/v1/orders");
    invalid.body = Some(json!({"order_id": 0}));
    let suite = TestSuite::new()
        .case(admission)
        .case(handled)
        .case(TestFixture::new("orders.invalid", invalid, 422));
    std::process::ExitCode::from(apikit_cli::run_with_factory(factory, suite).await)
}
