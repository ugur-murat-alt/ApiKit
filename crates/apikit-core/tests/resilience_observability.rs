use apikit_core::{
    metrics::{CircuitMetricState, Metrics, OperationKind, OperationOutcome, ResilienceEvent},
    resilience::{
        AttemptError, CircuitPolicy, DependencyPolicy, OperationMode, ResilienceError,
        ResilienceManager, ResilienceResource, RetryPolicy,
    },
    CancellationToken, OperationContext, OperationError, ResourceGraph, ResourceSpec,
};
use futures_util::poll;
use std::{cell::Cell, collections::BTreeMap, future::pending, time::Duration};
use tokio::time::Instant;

fn context(milliseconds: u64) -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_millis(milliseconds),
        CancellationToken::new(),
    )
}

#[tokio::test(start_paused = true)]
async fn observed_resilience_counts_attempts_rejections_and_drop_without_new_deadlines() {
    let metrics = Metrics::new(1).unwrap();
    let manager = ResilienceManager::new(BTreeMap::from([(
        "storage".into(),
        DependencyPolicy {
            max_in_flight: 1,
            attempt_timeout_ms: 100,
            retry: RetryPolicy {
                max_attempts: 2,
                initial_backoff_ms: 1,
                max_backoff_ms: 1,
            },
            circuit: None,
        },
    )]))
    .unwrap()
    .with_metrics(&metrics)
    .unwrap();
    let observed = metrics
        .operation(OperationKind::Resilience, "storage")
        .unwrap();
    let calls = Cell::new(0);
    assert_eq!(
        manager
            .execute(
                "storage",
                &context(1_000),
                OperationMode::Repeatable,
                || {
                    calls.set(calls.get() + 1);
                    let result = if calls.get() == 1 {
                        Err(AttemptError::Transient)
                    } else {
                        Ok(7)
                    };
                    async move { result }
                }
            )
            .await,
        Ok(7)
    );
    let long = context(1_000);
    let mut held = Box::pin(manager.execute("storage", &long, OperationMode::Once, || {
        pending::<Result<(), AttemptError>>()
    }));
    assert!(poll!(&mut held).is_pending());
    assert_eq!(observed.snapshot().active, 1);
    assert_eq!(observed.snapshot().resilience_state.unwrap().available, 0);
    assert_eq!(
        manager
            .execute("storage", &long, OperationMode::Once, || async { Ok(()) })
            .await,
        Err(ResilienceError::Capacity)
    );
    drop(held);

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancelled = OperationContext::new(long.deadline(), cancelled);
    assert_eq!(
        manager
            .execute("storage", &cancelled, OperationMode::Once, || async {
                Ok(())
            })
            .await,
        Err(ResilienceError::Operation(OperationError::Cancelled))
    );
    assert_eq!(
        manager
            .execute("storage", &context(0), OperationMode::Once, || async {
                Ok(())
            })
            .await,
        Err(ResilienceError::Operation(OperationError::Deadline))
    );

    let snapshot = observed.snapshot();
    assert_eq!(snapshot.started, 5);
    assert_eq!(snapshot.completed, 5);
    assert_eq!(snapshot.active, 0);
    assert_eq!(
        snapshot.resilience_events[ResilienceEvent::Attempt as usize],
        3
    );
    assert_eq!(
        snapshot.resilience_events[ResilienceEvent::Retry as usize],
        1
    );
    assert_eq!(
        snapshot.resilience_events[ResilienceEvent::BulkheadRejected as usize],
        1
    );
    assert_eq!(snapshot.outcomes[OperationOutcome::Success as usize], 1);
    assert_eq!(snapshot.outcomes[OperationOutcome::Rejected as usize], 1);
    assert_eq!(snapshot.outcomes[OperationOutcome::Cancelled as usize], 2);
    assert_eq!(snapshot.outcomes[OperationOutcome::Deadline as usize], 1);
    assert_eq!(snapshot.resilience_state.unwrap().available, 1);
    assert_eq!(metrics.snapshot().operations.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn observed_attempt_timeout_and_circuit_rejection_match_native_state() {
    let metrics = Metrics::new(1).unwrap();
    let manager = ResilienceManager::new(BTreeMap::from([(
        "dependency".into(),
        DependencyPolicy {
            attempt_timeout_ms: 5,
            circuit: Some(CircuitPolicy {
                failure_threshold: 1,
                cooldown_ms: 100,
            }),
            ..DependencyPolicy::default()
        },
    )]))
    .unwrap()
    .with_metrics(&metrics)
    .unwrap();
    assert_eq!(
        manager
            .execute(
                "dependency",
                &context(50),
                OperationMode::Once,
                || pending::<Result<(), AttemptError>>()
            )
            .await,
        Err(ResilienceError::AttemptTimeout)
    );
    assert_eq!(
        manager
            .execute("dependency", &context(50), OperationMode::Once, || async {
                Ok(())
            })
            .await,
        Err(ResilienceError::CircuitOpen)
    );
    let snapshot = metrics.snapshot().operations.pop().unwrap();
    assert_eq!(
        snapshot.resilience_events[ResilienceEvent::Attempt as usize],
        1
    );
    assert_eq!(
        snapshot.resilience_events[ResilienceEvent::AttemptTimeout as usize],
        1
    );
    assert_eq!(
        snapshot.resilience_events[ResilienceEvent::CircuitRejected as usize],
        1
    );
    assert_eq!(
        snapshot.resilience_state.unwrap().circuit,
        CircuitMetricState::Open
    );
    assert_eq!(snapshot.active, 0);
}

#[tokio::test]
async fn resource_owned_resilience_reuses_reserved_series_and_observes_shutdown() {
    let metrics = Metrics::new(1).unwrap();
    let resource = ResilienceResource::new(BTreeMap::from([(
        "storage".into(),
        DependencyPolicy::default(),
    )]))
    .unwrap()
    .with_metrics(&metrics)
    .unwrap();
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("resilience", resource));
    let running = graph.start().await.unwrap();
    let manager = running
        .registry()
        .get::<ResilienceManager>("resilience")
        .unwrap();
    manager
        .execute("storage", &context(1_000), OperationMode::Once, || async {
            Ok(())
        })
        .await
        .unwrap();
    assert!(running.shutdown().await.is_empty());
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.operations.len(), 1);
    assert_eq!(snapshot.operations[0].completed, 1);
    assert!(snapshot.operations[0].resilience_state.unwrap().closed);
}
