#![cfg(feature = "events")]

use apikit_rs::{
    core::{CancellationToken, OperationContext, Registry, Resource, ResourceError, ResourceSpec},
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, LocalEventBusBuilder,
    },
    Api, LifecycleConfig,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::time::Instant;

#[derive(Serialize, Deserialize)]
struct Message {
    number: u64,
}

impl Event for Message {
    const NAME: &'static str = "integration.message";
    const VERSION: u32 = 1;
}

struct TrackedResource {
    starts: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
}

#[async_trait]
impl Resource for TrackedResource {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.stopped.store(true, Ordering::SeqCst);
        Ok(())
    }
}

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}

#[tokio::test]
async fn event_worker_capacity_is_checked_before_any_resource_io() {
    let starts = Arc::new(AtomicUsize::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Message, _, _>("first", EventHandlerPolicy::default(), |_, _| async {
            Ok(())
        })
        .unwrap()
        .subscribe::<Message, _, _>("second", EventHandlerPolicy::default(), |_, _| async {
            Ok(())
        })
        .unwrap()
        .build()
        .unwrap();
    let api = Api::new("capacity")
        .lifecycle(LifecycleConfig {
            max_background_tasks: 1,
            ..LifecycleConfig::default()
        })
        .resource(ResourceSpec::new(
            "fixture",
            TrackedResource {
                starts: starts.clone(),
                stopped: Arc::new(AtomicBool::new(false)),
            },
        ))
        .events(bus);
    let error = api.check().unwrap_err();
    assert_eq!(error.diagnostics()[0].code, "AK_EVENT_TASK_CAPACITY");
    assert!(api.build().await.is_err());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn application_shutdown_drains_accepted_events_before_stopping_resources() {
    let stopped = Arc::new(AtomicBool::new(false));
    let handled = Arc::new(AtomicUsize::new(0));
    let handler_stopped = stopped.clone();
    let handler_handled = handled.clone();
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Message, _, _>(
            "record",
            EventHandlerPolicy::default(),
            move |event, context| {
                let stopped = handler_stopped.clone();
                let handled = handler_handled.clone();
                async move {
                    assert!(context.resources().contains("fixture"));
                    tokio::task::yield_now().await;
                    assert!(!stopped.load(Ordering::SeqCst));
                    assert_eq!(event.payload().number, 7);
                    handled.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let retained = bus.clone();
    let running = Api::new("drain")
        .resource(ResourceSpec::new(
            "fixture",
            TrackedResource {
                starts: Arc::new(AtomicUsize::new(0)),
                stopped: stopped.clone(),
            },
        ))
        .events(bus)
        .build()
        .await
        .unwrap();
    running
        .events()
        .unwrap()
        .publish(
            &context(),
            EventEnvelope::new("test", Message { number: 7 }).unwrap(),
        )
        .await
        .unwrap();
    running.shutdown().await.unwrap();
    assert_eq!(handled.load(Ordering::SeqCst), 1);
    assert!(stopped.load(Ordering::SeqCst));
    assert_eq!(
        retained
            .publish(
                &context(),
                EventEnvelope::new("test", Message { number: 8 }).unwrap()
            )
            .await
            .unwrap_err(),
        EventError::Closed
    );
}

#[test]
fn event_inventory_is_static_and_describes_installed_consumers() {
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Message, _, _>(
            "inventory-consumer",
            EventHandlerPolicy::default(),
            move |_, _| {
                observed.fetch_add(1, Ordering::SeqCst);
                async { Ok(()) }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let api = Api::new("inventory").events(bus);
    let first = api.inventory().unwrap();
    assert_eq!(first, api.inventory().unwrap());
    assert!(first["events"].is_object());
    assert!(first["events"].to_string().contains("inventory-consumer"));
    assert!(first["events"].to_string().contains("integration.message"));
    assert_eq!(first["executed"], false);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[cfg(feature = "webhooks")]
#[test]
fn webhook_declarations_are_validated_and_safe_to_discover_without_secrets() {
    use apikit_rs::webhooks::{WebhookContract, WebhookPolicy};
    let contract =
        WebhookContract::outbound("orders-delivery", &WebhookPolicy::default(), true).unwrap();
    let api = Api::new("webhook inventory").webhook(contract.clone());
    let document = api.inventory().unwrap();
    assert_eq!(document["webhooks"][0]["name"], "orders-delivery");
    assert_eq!(document["webhooks"][0]["retry_opt_in"], true);
    assert_eq!(document["executed"], false);
    let invalid = api.webhook(contract).check().unwrap_err();
    assert_eq!(invalid.diagnostics()[0].code, "AK_WEBHOOK_CONTRACT");
}
