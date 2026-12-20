#![cfg(feature = "events")]

use apikit_rs::{
    core::{
        identity::{
            AuthenticationMethod, AuthorizationPolicy, IssuerId, PrincipalContext, PrincipalId,
            SubjectId, TenantId,
        },
        metrics::{Metrics, OperationKind},
        CancellationToken, OperationContext,
    },
    events::{
        Event, EventBusPolicy, EventEnvelope, EventError, EventHandlerPolicy, EventMessage,
        EventPublisher, LocalEventBusBuilder,
    },
    Api, LifecycleConfig,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, Semaphore},
    time::Instant,
};

#[derive(Serialize, Deserialize)]
struct Created {
    sequence: u32,
}
impl Event for Created {
    const NAME: &'static str = "order.created";
    const VERSION: u32 = 1;
}

fn event(sequence: u32) -> EventEnvelope<Created> {
    EventEnvelope::new("orders", Created { sequence }).unwrap()
}
fn budget() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}
fn principal(tenant: &str) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("issuer").unwrap(),
            SubjectId::new("subject").unwrap(),
        ),
        Some(TenantId::new(tenant).unwrap()),
        [],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap()
}

#[tokio::test]
async fn fanout_capacity_rejection_enqueues_nothing_to_any_handler() {
    let (fast_sender, mut fast_receiver) = mpsc::channel(8);
    let (started_sender, mut started_receiver) = mpsc::channel(8);
    let release = Arc::new(Semaphore::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy {
        queue_capacity: 1,
        ..EventBusPolicy::default()
    })
    .subscribe::<Created, _, _>("fast", EventHandlerPolicy::default(), move |event, _| {
        let sender = fast_sender.clone();
        async move {
            sender.send(event.payload().sequence).await.unwrap();
            Ok(())
        }
    })
    .unwrap()
    .subscribe::<Created, _, _>("slow", EventHandlerPolicy::default(), {
        let release = release.clone();
        move |event, _| {
            let sender = started_sender.clone();
            let release = release.clone();
            async move {
                sender.send(event.payload().sequence).await.unwrap();
                release.acquire().await.unwrap().forget();
                Ok(())
            }
        }
    })
    .unwrap()
    .build()
    .unwrap();
    let running = Api::new("fanout")
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    assert_eq!(
        bus.publish(&budget(), event(1))
            .await
            .unwrap()
            .accepted_handlers,
        2
    );
    assert_eq!(
        budget().run(started_receiver.recv()).await.unwrap(),
        Some(1)
    );
    assert_eq!(budget().run(fast_receiver.recv()).await.unwrap(), Some(1));
    bus.publish(&budget(), event(2)).await.unwrap();
    assert_eq!(budget().run(fast_receiver.recv()).await.unwrap(), Some(2));
    assert_eq!(
        bus.publish(&budget(), event(3)).await.unwrap_err(),
        EventError::Capacity
    );
    bus.close();
    release.add_permits(2);
    let snapshot = bus.drain(&budget()).await.unwrap();
    assert_eq!(snapshot.published, 2);
    assert_eq!(snapshot.enqueued, 4);
    assert_eq!(snapshot.completed, 4);
    assert_eq!(snapshot.pending, 0);
    assert_eq!(snapshot.rejected, 1);
    assert!(fast_receiver.try_recv().is_err());
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn accepted_delivery_has_owned_budget_and_completion_cancels_escaped_context() {
    let (sender, mut receiver) = mpsc::channel(1);
    let release = Arc::new(Semaphore::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Created, _, _>("owned", EventHandlerPolicy::default(), {
            let release = release.clone();
            move |_, context| {
                let sender = sender.clone();
                let release = release.clone();
                async move {
                    sender.send(context.operation().clone()).await.unwrap();
                    release.acquire().await.unwrap().forget();
                    context.operation().check()?;
                    Ok(())
                }
            }
        })
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("owned").events(bus.clone()).build().await.unwrap();
    let token = CancellationToken::new();
    let publisher = OperationContext::new(Instant::now() + Duration::from_secs(1), token.clone());
    bus.publish(&publisher, event(1)).await.unwrap();
    let retained = budget().run(receiver.recv()).await.unwrap().unwrap();
    token.cancel();
    assert!(publisher.check().is_err());
    assert!(retained.check().is_ok());
    release.add_permits(1);
    let snapshot = bus.drain(&budget()).await.unwrap();
    assert_eq!(snapshot.completed, 1);
    assert!(retained.check().is_err());
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn verified_tenant_routing_never_accepts_wire_attribution_as_identity() {
    let handled = Arc::new(AtomicUsize::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Created, _, _>(
            "tenant-a",
            EventHandlerPolicy::default().tenant(TenantId::new("a").unwrap()),
            {
                let handled = handled.clone();
                move |event, context| {
                    assert_eq!(context.principal().unwrap().tenant().unwrap().as_str(), "a");
                    assert_eq!(event.tenant(), Some("a"));
                    handled.fetch_add(1, Ordering::SeqCst);
                    async { Ok(()) }
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("tenant-events")
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    assert_eq!(
        bus.publish(&budget(), event(1).with_principal(&principal("b")).unwrap())
            .await
            .unwrap_err(),
        EventError::NoSubscribers
    );
    let bytes = event(2)
        .with_principal(&principal("a"))
        .unwrap()
        .to_json(2048)
        .unwrap();
    let untrusted = EventMessage::from_json(&bytes, 2048).unwrap();
    assert_eq!(
        bus.publish_message(&budget(), untrusted).await.unwrap_err(),
        EventError::NoSubscribers
    );
    bus.publish(&budget(), event(3).with_principal(&principal("a")).unwrap())
        .await
        .unwrap();
    let snapshot = bus.drain(&budget()).await.unwrap();
    assert_eq!(snapshot.completed, 1);
    assert_eq!(handled.load(Ordering::SeqCst), 1);
    assert!(!bus.inventory().to_string().contains("subject"));
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn protected_subscriptions_reject_unverified_input_and_default_deny_policy() {
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Created, _, _>(
            "protected",
            EventHandlerPolicy::default().authenticated(AuthorizationPolicy::default()),
            |_, _| async { Ok(()) },
        )
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("deny").events(bus.clone()).build().await.unwrap();
    assert_eq!(
        bus.publish(&budget(), event(1)).await.unwrap_err(),
        EventError::Unauthorized
    );
    assert_eq!(
        bus.publish(&budget(), event(2).with_principal(&principal("a")).unwrap())
            .await
            .unwrap_err(),
        EventError::Unauthorized
    );
    assert_eq!(bus.snapshot().enqueued, 0);
    running.shutdown().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn queue_wait_consumes_absolute_delivery_budget_and_concurrency_is_bounded() {
    let (sender, mut receiver) = mpsc::channel(8);
    let release = Arc::new(Semaphore::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let bus = LocalEventBusBuilder::new(EventBusPolicy {
        queue_capacity: 4,
        ..EventBusPolicy::default()
    })
    .subscribe::<Created, _, _>(
        "bounded",
        EventHandlerPolicy::default()
            .concurrency(2)
            .timeout(Duration::from_secs(1)),
        {
            let release = release.clone();
            let calls = calls.clone();
            move |_, _| {
                let sender = sender.clone();
                let release = release.clone();
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    sender.send(()).await.unwrap();
                    release.acquire().await.unwrap().forget();
                    Ok(())
                }
            }
        },
    )
    .unwrap()
    .build()
    .unwrap();
    let running = Api::new("bound").events(bus.clone()).build().await.unwrap();
    bus.publish(&budget(), event(1)).await.unwrap();
    bus.publish(&budget(), event(2)).await.unwrap();
    receiver.recv().await.unwrap();
    receiver.recv().await.unwrap();
    bus.publish(&budget(), event(3)).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    tokio::time::advance(Duration::from_secs(2)).await;
    let snapshot = bus.drain(&budget()).await.unwrap();
    assert_eq!(snapshot.timed_out, 3);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "expired queue item never invokes handler"
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn close_drains_and_failures_are_visible_without_stopping_other_handlers() {
    let metrics = Metrics::new(8).unwrap();
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .metrics(metrics.clone())
        .subscribe::<Created, _, _>(
            "result",
            EventHandlerPolicy::default(),
            |event, _| async move {
                if event.payload().sequence == 1 {
                    Err(EventError::HandlerFailed)
                } else {
                    Ok(())
                }
            },
        )
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("outcomes")
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    bus.publish(&budget(), event(1)).await.unwrap();
    bus.publish(&budget(), event(2)).await.unwrap();
    let snapshot = bus.drain(&budget()).await.unwrap();
    assert_eq!(snapshot.failed, 1);
    assert_eq!(snapshot.completed, 1);
    assert_eq!(
        bus.publish(&budget(), event(3)).await.unwrap_err(),
        EventError::Closed
    );
    let observation = metrics
        .operation(OperationKind::Resource, "events.handler.result")
        .unwrap()
        .snapshot();
    assert_eq!(observation.started, 2);
    assert_eq!(observation.active, 0);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn forced_shutdown_accounts_queued_and_active_cancellation() {
    let (sender, mut receiver) = mpsc::channel(1);
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Created, _, _>("blocked", EventHandlerPolicy::default(), move |_, _| {
            let sender = sender.clone();
            async move {
                sender.send(()).await.unwrap();
                std::future::pending::<Result<(), EventError>>().await
            }
        })
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("force")
        .lifecycle(LifecycleConfig {
            task_grace_timeout: Duration::from_millis(20),
            task_abort_timeout: Duration::from_secs(1),
            ..LifecycleConfig::default()
        })
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    bus.publish(&budget(), event(1)).await.unwrap();
    budget().run(receiver.recv()).await.unwrap().unwrap();
    bus.publish(&budget(), event(2)).await.unwrap();
    let _ = running.shutdown().await;
    let snapshot = bus.drain(&budget()).await.unwrap();
    assert_eq!(snapshot.pending, 0);
    assert_eq!(snapshot.cancelled, 2);
    assert_eq!(snapshot.completed, 0);
}

#[test]
fn invalid_registration_and_worker_limits_fail_without_runtime() {
    assert!(LocalEventBusBuilder::new(EventBusPolicy {
        queue_capacity: 0,
        ..EventBusPolicy::default()
    })
    .subscribe::<Created, _, _>("invalid", EventHandlerPolicy::default(), |_, _| async {
        Ok(())
    })
    .is_err());
    let builder = LocalEventBusBuilder::new(EventBusPolicy {
        max_consumers: 1,
        ..EventBusPolicy::default()
    });
    assert!(builder
        .subscribe::<Created, _, _>(
            "invalid",
            EventHandlerPolicy::default().concurrency(2),
            |_, _| async { Ok(()) }
        )
        .is_err());
    assert!(LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Created, _, _>(
            "invalid",
            EventHandlerPolicy::default().timeout(Duration::ZERO),
            |_, _| async { Ok(()) }
        )
        .is_err());

    // Independent per-field limits must not allow a huge aggregate buffer.
    assert!(LocalEventBusBuilder::new(EventBusPolicy {
        queue_capacity: 65_536,
        max_event_bytes: 16 * 1024 * 1024,
        ..EventBusPolicy::default()
    })
    .subscribe::<Created, _, _>("aggregate", EventHandlerPolicy::default(), |_, _| async {
        Ok(())
    })
    .is_err());
}

#[derive(Serialize, Deserialize)]
struct DifferentRustType {
    incompatible: String,
}
impl Event for DifferentRustType {
    const NAME: &'static str = Created::NAME;
    const VERSION: u32 = Created::VERSION;
}

#[tokio::test]
async fn typed_publish_rejects_a_different_rust_contract_and_counts_prequeue_failure() {
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Created, _, _>("typed", EventHandlerPolicy::default(), |_, _| async {
            Ok(())
        })
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("typed").events(bus.clone()).build().await.unwrap();
    let wrong = EventEnvelope::new(
        "orders",
        DifferentRustType {
            incompatible: "payload".into(),
        },
    )
    .unwrap();
    assert_eq!(
        bus.publish(&budget(), wrong).await.unwrap_err(),
        EventError::ContractMismatch
    );
    let token = CancellationToken::new();
    token.cancel();
    let cancelled = OperationContext::new(Instant::now() + Duration::from_secs(5), token);
    assert!(bus.publish(&cancelled, event(1)).await.is_err());
    assert_eq!(bus.snapshot().enqueued, 0);
    assert_eq!(bus.snapshot().rejected, 2);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_second_application_cannot_close_an_already_owned_bus() {
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<Created, _, _>("owned", EventHandlerPolicy::default(), |_, _| async {
            Ok(())
        })
        .unwrap()
        .build()
        .unwrap();
    let running = Api::new("first-owner")
        .events(bus.clone())
        .build()
        .await
        .unwrap();
    assert!(Api::new("second-owner")
        .events(bus.clone())
        .build()
        .await
        .is_err());
    assert!(bus.snapshot().running);
    bus.publish(&budget(), event(1)).await.unwrap();
    assert_eq!(bus.drain(&budget()).await.unwrap().completed, 1);
    running.shutdown().await.unwrap();
}
