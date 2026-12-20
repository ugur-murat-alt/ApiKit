use apikit_rs_core::metrics::*;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[test]
fn finite_catalog_reuses_registration_without_evicting_history() {
    assert_eq!(Metrics::new(0).unwrap_err(), MetricsError::InvalidCapacity);
    assert!(Metrics::new(MAX_METRIC_SERIES + 1).is_err());
    let metrics = Metrics::new(1).unwrap();
    let first = metrics
        .operation(OperationKind::Inbound, "GET /items/{id}")
        .unwrap();
    first.start().finish(OperationOutcome::Success);
    let same = metrics
        .operation(OperationKind::Inbound, "GET /items/{id}")
        .unwrap();
    assert_eq!(same.snapshot().completed, 1);
    assert_eq!(
        metrics
            .operation(OperationKind::Inbound, "GET /other")
            .unwrap_err(),
        MetricsError::Capacity
    );
    for name in [
        "",
        "path?secret=value",
        "header\nvalue",
        "bad\"label",
        "back\\slash",
    ] {
        assert_eq!(
            metrics.operation(OperationKind::Cache, name).unwrap_err(),
            MetricsError::InvalidName
        );
    }
    assert_eq!(
        metrics
            .operation(OperationKind::Cache, &"x".repeat(MAX_METRIC_NAME_BYTES + 1))
            .unwrap_err(),
        MetricsError::InvalidName
    );
    assert_eq!(metrics.snapshot().operations.len(), 1);
}

#[tokio::test(start_paused = true)]
async fn histogram_counts_boundaries_and_percentiles_without_keeping_samples() {
    let metrics = Metrics::new(1).unwrap();
    let operation = metrics
        .operation(OperationKind::Inbound, "GET /items")
        .unwrap();
    assert_eq!(operation.snapshot().latency.percentiles().p50_seconds, None);
    for millis in [1, 5, 10, 500, 75_000] {
        let guard = operation.start();
        tokio::time::advance(Duration::from_millis(millis)).await;
        guard.finish(OperationOutcome::Success);
    }
    let snapshot = operation.snapshot();
    assert_eq!(snapshot.started, 5);
    assert_eq!(snapshot.completed, 5);
    assert_eq!(snapshot.active, 0);
    assert_eq!(snapshot.latency.cumulative_buckets[0], 1);
    assert_eq!(snapshot.latency.cumulative_buckets[1], 2);
    assert_eq!(snapshot.latency.cumulative_buckets[2], 3);
    assert_eq!(snapshot.latency.cumulative_buckets.last(), Some(&5));
    assert!(snapshot
        .latency
        .cumulative_buckets
        .windows(2)
        .all(|pair| pair[0] <= pair[1]));
    let percentiles = snapshot.latency.percentiles();
    assert_eq!(percentiles.p50_seconds, Some(0.01));
    assert_eq!(percentiles.p95_seconds, Some(75.0));
    assert_eq!(percentiles.p99_seconds, Some(75.0));
    assert_eq!(snapshot.latency.quantile_upper_bound(f64::NAN), None);
    assert_eq!(snapshot.latency.quantile_upper_bound(1.01), None);
    assert!((snapshot.latency.sum_seconds - 75.516).abs() < 0.000_001);
}

#[tokio::test]
async fn aborting_a_pending_task_records_cancellation_and_releases_active() {
    let metrics = Metrics::new(1).unwrap();
    let operation = metrics
        .operation(OperationKind::Outbound, "billing")
        .unwrap();
    let (ready, started) = tokio::sync::oneshot::channel();
    let pending = operation.clone();
    let task = tokio::spawn(async move {
        let _observation = pending.start();
        let _ = ready.send(());
        std::future::pending::<()>().await;
    });
    started.await.unwrap();
    assert_eq!(operation.snapshot().active, 1);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let snapshot = operation.snapshot();
    assert_eq!(snapshot.active, 0);
    assert_eq!(snapshot.completed, 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::Cancelled), 1);
    assert_eq!(snapshot.errors, 0);
}

#[test]
fn concurrent_completion_and_catalog_registration_preserve_counts() {
    let metrics = Metrics::new(2).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let metrics = metrics.clone();
            scope.spawn(move || {
                let operation = metrics
                    .operation(OperationKind::Inbound, "GET /items/{id}")
                    .unwrap();
                for index in 0..100 {
                    let guard = operation.start();
                    if index % 2 == 0 {
                        guard.finish(OperationOutcome::Success);
                    }
                }
            });
        }
    });
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.operations.len(), 1);
    let operation = &snapshot.operations[0];
    assert_eq!(operation.started, 800);
    assert_eq!(operation.completed, 800);
    assert_eq!(operation.active, 0);
    assert_eq!(operation.outcome_count(OperationOutcome::Success), 400);
    assert_eq!(operation.outcome_count(OperationOutcome::Cancelled), 400);
    assert_eq!(operation.latency.cumulative_buckets.last(), Some(&800));
}

#[test]
fn error_ratio_is_explicit_and_not_an_error_rate_per_second() {
    let metrics = Metrics::new(1).unwrap();
    let operation = metrics
        .operation(OperationKind::Inbound, "GET /items")
        .unwrap();
    assert_eq!(operation.snapshot().error_ratio(), None);
    for outcome in OperationOutcome::ALL {
        operation.start().finish(outcome);
    }
    let snapshot = operation.snapshot();
    assert_eq!(snapshot.errors, 4);
    assert_eq!(snapshot.error_ratio(), Some(4.0 / 7.0));
    assert_eq!(snapshot.outcome_count(OperationOutcome::ClientError), 1);
    assert_eq!(snapshot.outcome_count(OperationOutcome::Cancelled), 1);
}

#[test]
fn typed_samples_validate_invariants_and_do_not_mutate_other_engines() {
    let metrics = Metrics::new(4).unwrap();
    let sql = metrics.operation(OperationKind::Sql, "primary").unwrap();
    assert_eq!(
        sql.record_pool(PoolSample {
            capacity: 4,
            connections: 5,
            idle: 0,
            waiting: Some(1)
        }),
        Err(MetricsError::InvalidSample)
    );
    assert_eq!(
        sql.record_pool(PoolSample {
            capacity: 4,
            connections: 2,
            idle: 3,
            waiting: Some(1)
        }),
        Err(MetricsError::InvalidSample)
    );
    sql.record_pool(PoolSample {
        capacity: 4,
        connections: 3,
        idle: 2,
        waiting: Some(1),
    })
    .unwrap();
    assert_eq!(sql.snapshot().pool.unwrap().idle, 2);
    assert_eq!(
        sql.record_cache(CacheEvent::Hit),
        Err(MetricsError::WrongKind)
    );
    let cache = metrics.operation(OperationKind::Cache, "products").unwrap();
    cache.record_cache(CacheEvent::Hit).unwrap();
    cache.record_cache(CacheEvent::Miss).unwrap();
    assert_eq!(cache.snapshot().cache_events[CacheEvent::Hit as usize], 1);
    let resource = metrics
        .operation(OperationKind::Resource, "primary")
        .unwrap();
    resource
        .record_lifecycle_state(apikit_rs_core::LifecycleState::Ready)
        .unwrap();
    resource
        .record_lifecycle_state(apikit_rs_core::LifecycleState::Ready)
        .unwrap();
    resource
        .record_lifecycle_state(apikit_rs_core::LifecycleState::Recovering)
        .unwrap();
    resource
        .record_lifecycle_state(apikit_rs_core::LifecycleState::StopFailed)
        .unwrap();
    assert_eq!(
        resource.snapshot().resource_state,
        Some(ResourceMetricState::StopFailed)
    );
    assert_eq!(resource.snapshot().resource_transitions, 2);
    let resilience = metrics
        .operation(OperationKind::Resilience, "billing")
        .unwrap();
    resilience
        .record_dependency_snapshot(
            apikit_rs_core::resilience::DependencySnapshot {
                circuit: apikit_rs_core::resilience::CircuitStatus::HalfOpen,
                available_permits: 3,
                closed: false,
            },
            4,
        )
        .unwrap();
    resilience
        .record_resilience(ResilienceEvent::Retry)
        .unwrap();
    assert_eq!(
        resilience.snapshot().resilience_state.unwrap().circuit,
        CircuitMetricState::HalfOpen
    );
    assert_eq!(
        resilience.snapshot().resilience_events[ResilienceEvent::Retry as usize],
        1
    );
}

struct RecordingSink(Mutex<Vec<MetricEvent>>);
impl MetricsSink for RecordingSink {
    fn record(&self, _: OperationKind, _: &str, event: MetricEvent) -> Result<(), MetricSinkError> {
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}
#[test]
fn snapshot_reads_do_not_replay_measurements_into_a_sink() {
    let sink = Arc::new(RecordingSink(Mutex::new(Vec::new())));
    let metrics = Metrics::with_sink(1, sink.clone()).unwrap();
    let operation = metrics
        .operation(OperationKind::Outbound, "billing")
        .unwrap();
    operation.start().finish(OperationOutcome::Failure);
    let _ = metrics.snapshot();
    let _ = metrics.snapshot();
    let events = sink.0.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], MetricEvent::Started));
    assert!(matches!(
        events[1],
        MetricEvent::Finished {
            outcome: OperationOutcome::Failure,
            ..
        }
    ));
}
struct UnavailableSink;
impl MetricsSink for UnavailableSink {
    fn record(&self, _: OperationKind, _: &str, _: MetricEvent) -> Result<(), MetricSinkError> {
        Err(MetricSinkError)
    }
}
struct PanickingSink;
impl MetricsSink for PanickingSink {
    fn record(&self, _: OperationKind, _: &str, _: MetricEvent) -> Result<(), MetricSinkError> {
        panic!("test sink panic")
    }
}
#[test]
fn sink_error_and_unwinding_do_not_break_operation_accounting() {
    for sink in [
        Arc::new(UnavailableSink) as Arc<dyn MetricsSink>,
        Arc::new(PanickingSink),
    ] {
        let metrics = Metrics::with_sink(1, sink).unwrap();
        let operation = metrics
            .operation(OperationKind::Outbound, "billing")
            .unwrap();
        operation.start().finish(OperationOutcome::Success);
        let snapshot = metrics.snapshot();
        assert_eq!(snapshot.sink_failures, 2);
        assert_eq!(snapshot.operations[0].completed, 1);
        assert_eq!(snapshot.operations[0].active, 0);
    }
}
