use apikit_rs_core::{
    resilience::{
        AttemptError, CircuitPolicy, CircuitStatus, DependencyPolicy, OperationMode,
        ResilienceError, ResilienceManager, ResilienceResource, RetryPolicy,
    },
    CancellationToken, OperationContext, OperationError, ResourceGraph, ResourceSpec, TaskFailure,
    TaskSupervisor,
};
use futures_util::poll;
use std::{cell::Cell, collections::BTreeMap, future::pending, time::Duration};
use tokio::{sync::oneshot, time::Instant};

fn context(ms: u64) -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_millis(ms),
        CancellationToken::new(),
    )
}

fn policy() -> DependencyPolicy {
    DependencyPolicy {
        max_in_flight: 3,
        attempt_timeout_ms: 100,
        retry: RetryPolicy {
            max_attempts: 3,
            initial_backoff_ms: 10,
            max_backoff_ms: 20,
        },
        circuit: None,
    }
}

fn manager(policy: DependencyPolicy) -> ResilienceManager {
    ResilienceManager::new(BTreeMap::from([
        ("db".into(), policy),
        ("other".into(), DependencyPolicy::default()),
    ]))
    .unwrap()
}

fn breaker() -> DependencyPolicy {
    DependencyPolicy {
        circuit: Some(CircuitPolicy {
            failure_threshold: 1,
            cooldown_ms: 50,
        }),
        ..policy()
    }
}

#[tokio::test(start_paused = true)]
async fn retries_only_explicit_repeatable_transient_work() {
    let manager = manager(policy());
    let ctx = context(1_000);
    let calls = Cell::new(0);
    let start = Instant::now();
    let result = manager
        .execute("db", &ctx, OperationMode::Repeatable, || {
            calls.set(calls.get() + 1);
            let outcome = if calls.get() == 3 {
                Ok(42)
            } else {
                Err(AttemptError::Transient)
            };
            async move { outcome }
        })
        .await;
    assert_eq!(result, Ok(42));
    assert_eq!(calls.get(), 3);
    assert!(start.elapsed() >= Duration::from_millis(15));
    assert!(start.elapsed() <= Duration::from_millis(32));

    calls.set(0);
    let result = manager
        .execute("db", &ctx, OperationMode::Once, || {
            calls.set(calls.get() + 1);
            async { Err::<(), _>(AttemptError::Transient) }
        })
        .await;
    assert_eq!(result, Err(ResilienceError::Transient));
    assert_eq!(calls.get(), 1);

    let result = manager
        .execute("db", &ctx, OperationMode::Repeatable, || {
            calls.set(calls.get() + 1);
            async { Err::<(), _>(AttemptError::Permanent) }
        })
        .await;
    assert_eq!(result, Err(ResilienceError::Permanent));
    assert_eq!(calls.get(), 2);
}

#[tokio::test(start_paused = true)]
async fn retries_exhaust_at_configured_limit() {
    let manager = manager(policy());
    let calls = Cell::new(0);
    let result = manager
        .execute("db", &context(1_000), OperationMode::Repeatable, || {
            calls.set(calls.get() + 1);
            async { Err::<(), _>(AttemptError::Transient) }
        })
        .await;
    assert_eq!(result, Err(ResilienceError::Transient));
    assert_eq!(calls.get(), 3);
    assert_eq!(manager.snapshot("db").unwrap().available_permits, 3);
}

#[tokio::test(start_paused = true)]
async fn deadline_does_not_restart_and_attempt_timeout_is_distinct() {
    let manager = manager(policy());
    let result = manager
        .execute("db", &context(500), OperationMode::Once, || {
            pending::<Result<(), AttemptError>>()
        })
        .await;
    assert_eq!(result, Err(ResilienceError::AttemptTimeout));

    let calls = Cell::new(0);
    let result = manager
        .execute("db", &context(5), OperationMode::Repeatable, || {
            calls.set(calls.get() + 1);
            pending::<Result<(), AttemptError>>()
        })
        .await;
    assert_eq!(
        result,
        Err(ResilienceError::Operation(OperationError::Deadline))
    );
    assert_eq!(calls.get(), 1);
}

#[tokio::test(start_paused = true)]
async fn cancellation_during_backoff_releases_capacity() {
    let manager = manager(DependencyPolicy {
        max_in_flight: 1,
        ..policy()
    });
    let token = CancellationToken::new();
    let ctx = OperationContext::new(Instant::now() + Duration::from_secs(1), token.clone());
    let calls = Cell::new(0);
    let mut operation = Box::pin(manager.execute("db", &ctx, OperationMode::Repeatable, || {
        calls.set(calls.get() + 1);
        async { Err::<(), _>(AttemptError::Transient) }
    }));
    assert!(poll!(&mut operation).is_pending());
    assert_eq!(manager.snapshot("db").unwrap().available_permits, 0);
    token.cancel();
    assert_eq!(
        operation.await,
        Err(ResilienceError::Operation(OperationError::Cancelled))
    );
    assert_eq!(calls.get(), 1);
    assert_eq!(manager.snapshot("db").unwrap().available_permits, 1);
}

#[tokio::test(start_paused = true)]
async fn expired_or_cancelled_context_never_invokes_factory() {
    let manager = manager(policy());
    let token = CancellationToken::new();
    let expired = OperationContext::new(Instant::now(), token.clone());
    let calls = Cell::new(0);
    let result = manager
        .execute("db", &expired, OperationMode::Once, || {
            calls.set(calls.get() + 1);
            async { Ok::<(), AttemptError>(()) }
        })
        .await;
    assert_eq!(calls.get(), 0);
    assert_eq!(
        result,
        Err(ResilienceError::Operation(OperationError::Deadline))
    );
    token.cancel();
    let cancelled = OperationContext::new(Instant::now() + Duration::from_secs(1), token);
    let calls = Cell::new(0);
    let result = manager
        .execute("db", &cancelled, OperationMode::Once, || {
            calls.set(calls.get() + 1);
            async { Ok::<(), AttemptError>(()) }
        })
        .await;
    assert_eq!(
        result,
        Err(ResilienceError::Operation(OperationError::Cancelled))
    );
    assert_eq!(calls.get(), 0);
}

#[tokio::test(start_paused = true)]
async fn full_bulkhead_sheds_without_queue_and_other_dependency_is_available() {
    let manager = manager(DependencyPolicy {
        max_in_flight: 1,
        ..policy()
    });
    let ctx = context(1_000);
    let mut first = Box::pin(manager.execute("db", &ctx, OperationMode::Once, || {
        pending::<Result<(), AttemptError>>()
    }));
    assert!(poll!(&mut first).is_pending());
    let calls = Cell::new(0);
    let rejected = manager
        .execute("db", &ctx, OperationMode::Repeatable, || {
            calls.set(calls.get() + 1);
            async { Ok::<(), AttemptError>(()) }
        })
        .await;
    assert_eq!(rejected, Err(ResilienceError::Capacity));
    assert_eq!(calls.get(), 0);
    assert_eq!(
        manager
            .execute("other", &ctx, OperationMode::Once, || async { Ok(7) })
            .await,
        Ok(7)
    );
    drop(first);
    assert_eq!(manager.snapshot("db").unwrap().available_permits, 1);
}

#[tokio::test(start_paused = true)]
async fn breaker_opens_rejects_and_recovers_after_single_probe() {
    let manager = manager(breaker());
    let ctx = context(1_000);
    assert_eq!(
        manager
            .execute("db", &ctx, OperationMode::Once, || async {
                Err::<(), _>(AttemptError::Transient)
            })
            .await,
        Err(ResilienceError::Transient)
    );
    assert_eq!(manager.snapshot("db").unwrap().circuit, CircuitStatus::Open);
    let calls = Cell::new(0);
    assert_eq!(
        manager
            .execute("db", &ctx, OperationMode::Once, || {
                calls.set(calls.get() + 1);
                async { Ok::<(), AttemptError>(()) }
            })
            .await,
        Err(ResilienceError::CircuitOpen)
    );
    assert_eq!(calls.get(), 0);
    tokio::time::advance(Duration::from_millis(50)).await;
    let mut probe = Box::pin(manager.execute("db", &ctx, OperationMode::Once, || {
        pending::<Result<(), AttemptError>>()
    }));
    assert!(poll!(&mut probe).is_pending());
    assert_eq!(
        manager.snapshot("db").unwrap().circuit,
        CircuitStatus::HalfOpen
    );
    assert_eq!(
        manager
            .execute("db", &ctx, OperationMode::Once, || async { Ok(()) })
            .await,
        Err(ResilienceError::CircuitOpen)
    );
    // Abandonment must not strand the half-open slot or claim recovery.
    drop(probe);
    assert_eq!(manager.snapshot("db").unwrap().circuit, CircuitStatus::Open);
    tokio::time::advance(Duration::from_millis(50)).await;
    assert_eq!(
        manager
            .execute("db", &ctx, OperationMode::Once, || async { Ok(()) })
            .await,
        Ok(())
    );
    assert_eq!(
        manager.snapshot("db").unwrap().circuit,
        CircuitStatus::Closed
    );
}

#[tokio::test(start_paused = true)]
async fn late_closed_generation_success_cannot_close_open_circuit() {
    let manager = manager(breaker());
    let ctx = context(1_000);
    let (sender, receiver) = oneshot::channel();
    let mut receiver = Some(receiver);
    let mut stale = Box::pin(manager.execute("db", &ctx, OperationMode::Once, || {
        let receiver = receiver.take().unwrap();
        async move {
            receiver.await.unwrap();
            Ok::<(), AttemptError>(())
        }
    }));
    assert!(poll!(&mut stale).is_pending());
    assert_eq!(
        manager
            .execute("db", &ctx, OperationMode::Once, || async {
                Err::<(), _>(AttemptError::Transient)
            })
            .await,
        Err(ResilienceError::Transient)
    );
    sender.send(()).unwrap();
    assert_eq!(stale.await, Ok(()));
    assert_eq!(manager.snapshot("db").unwrap().circuit, CircuitStatus::Open);
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_is_neutral_and_attempt_timeout_trips_breaker() {
    let manager = manager(breaker());
    let result = manager
        .execute("db", &context(5), OperationMode::Once, || {
            pending::<Result<(), AttemptError>>()
        })
        .await;
    assert_eq!(
        result,
        Err(ResilienceError::Operation(OperationError::Deadline))
    );
    assert_eq!(
        manager.snapshot("db").unwrap().circuit,
        CircuitStatus::Closed
    );
    let result = manager
        .execute("db", &context(500), OperationMode::Once, || {
            pending::<Result<(), AttemptError>>()
        })
        .await;
    assert_eq!(result, Err(ResilienceError::AttemptTimeout));
    assert_eq!(manager.snapshot("db").unwrap().circuit, CircuitStatus::Open);
}

#[tokio::test(start_paused = true)]
async fn resource_stop_cancels_active_work_and_drains_leases() {
    let mut graph = ResourceGraph::default();
    let resource = ResilienceResource::new(BTreeMap::from([("db".into(), policy())])).unwrap();
    graph.add(ResourceSpec::new("resilience", resource));
    let running = graph.start().await.unwrap();
    let manager = running
        .registry()
        .get::<ResilienceManager>("resilience")
        .unwrap();
    let (started, ready) = oneshot::channel();
    let worker = {
        let manager = manager.clone();
        tokio::spawn(async move {
            let mut started = Some(started);
            manager
                .execute("db", &context(1_000), OperationMode::Once, || {
                    started.take().unwrap().send(()).unwrap();
                    pending::<Result<(), AttemptError>>()
                })
                .await
        })
    };
    ready.await.unwrap();
    assert!(running.shutdown().await.is_empty());
    assert_eq!(worker.await.unwrap(), Err(ResilienceError::Closed));
    let snapshot = manager.snapshot("db").unwrap();
    assert!(snapshot.closed);
    assert_eq!(snapshot.available_permits, 3);
    assert_eq!(
        manager
            .execute("db", &context(1_000), OperationMode::Once, || async {
                Ok(())
            })
            .await,
        Err(ResilienceError::Closed)
    );
}

#[tokio::test(start_paused = true)]
async fn supervisor_cancellation_flows_into_awaited_dependency_work() {
    let manager = manager(policy());
    let mut supervisor = TaskSupervisor::new(1).unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let (started, ready) = oneshot::channel();
    let worker_manager = manager.clone();
    supervisor
        .spawn_until("dependency", deadline, move |token| async move {
            let ctx = OperationContext::new(deadline, token);
            let mut started = Some(started);
            let result = worker_manager
                .execute("db", &ctx, OperationMode::Once, || {
                    started.take().unwrap().send(()).unwrap();
                    pending::<Result<(), AttemptError>>()
                })
                .await;
            if result == Err(ResilienceError::Operation(OperationError::Cancelled)) {
                Ok(())
            } else {
                Err(TaskFailure)
            }
        })
        .unwrap();
    ready.await.unwrap();
    let report = supervisor
        .shutdown(Duration::from_millis(100), Duration::from_millis(100))
        .await;
    assert_eq!(report.completed, 1);
    assert_eq!(report.unfinished, 0);
    assert_eq!(manager.snapshot("db").unwrap().available_permits, 3);
}

#[test]
fn invalid_policy_and_total_capacity_rejected() {
    let invalid = DependencyPolicy {
        max_in_flight: 0,
        ..policy()
    };
    assert_eq!(invalid.validate(), Err(ResilienceError::InvalidPolicy));
    let invalid = DependencyPolicy {
        retry: RetryPolicy {
            max_attempts: 9,
            ..RetryPolicy::default()
        },
        ..policy()
    };
    assert_eq!(invalid.validate(), Err(ResilienceError::InvalidPolicy));
    let big = DependencyPolicy {
        max_in_flight: 65_536,
        ..policy()
    };
    assert!(matches!(
        ResilienceManager::new(BTreeMap::from([
            ("db".into(), big.clone()),
            ("other".into(), big)
        ])),
        Err(ResilienceError::InvalidPolicy)
    ));
}
