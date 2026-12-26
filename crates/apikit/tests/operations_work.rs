//! Work that outlives its caller, blocking functions, outcomes and deadlines.
#![cfg(feature = "operations")]
use apikit_rs::{
    axum::{
        body::Body,
        http::{Request, StatusCode},
    },
    core::metrics::OperationOutcome,
    operations::{Call, Operation, Operations},
    prelude::*,
    AppError, Config, LifecycleConfig, RunningApi,
};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::time::{sleep, timeout, Instant};
use tower::ServiceExt;

type Seen = Arc<Mutex<Vec<(String, OperationOutcome, bool)>>>;

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

fn public(name: &str) -> Operation {
    Operation::new(name, Access::Public)
}

fn observed(operations: Operations, seen: &Seen) -> Operations {
    let seen = seen.clone();
    operations.observe(move |event| {
        seen.lock()
            .unwrap()
            .push((event.name().into(), event.outcome(), event.abandoned()));
    })
}

async fn run(operations: Operations) -> RunningApi {
    Api::new("work")
        .operations(operations)
        .build()
        .await
        .unwrap()
}

async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    timeout(Duration::from_secs(5), async {
        while !done() {
            sleep(ms(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} did not happen"));
}

async fn code(running: &RunningApi, name: &str) -> String {
    running
        .operations()
        .unwrap()
        .call::<Value>(name, None, json!(null))
        .await
        .map_or_else(|error| error.code().to_owned(), |_| "ok".into())
}

/// Two steps that belong together; the second takes `rest`.
fn two_steps(steps: &Arc<AtomicUsize>, rest: Duration) -> impl Fn(Call, ()) -> Finish + Clone {
    let steps = steps.clone();
    move |call, ()| {
        let steps = steps.clone();
        Box::pin(async move {
            call.finish(Duration::from_secs(5), async move {
                steps.fetch_add(1, Ordering::SeqCst);
                sleep(rest).await;
                steps.fetch_add(1, Ordering::SeqCst);
                Ok(())
            })
            .await
        })
    }
}

type Finish = std::pin::Pin<Box<dyn std::future::Future<Output = ApiResult<()>> + Send>>;

#[tokio::test]
async fn begun_work_completes_without_its_caller_and_keeps_its_capacity() {
    let steps = Arc::new(AtomicUsize::new(0));
    let running = run(Operations::new().add(
        public("transfer").concurrency(1),
        two_steps(&steps, ms(150)),
    ))
    .await;
    // The caller goes away between the steps.
    assert!(timeout(ms(30), code(&running, "transfer")).await.is_err());
    assert_eq!(steps.load(Ordering::SeqCst), 1);
    assert_eq!(
        code(&running, "transfer").await,
        "endpoint_capacity_exceeded"
    );
    eventually("the second step", || steps.load(Ordering::SeqCst) == 2).await;
    sleep(ms(20)).await;
    assert_eq!(code(&running, "transfer").await, "ok");
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_http_client_that_leaves_does_not_stop_begun_work() {
    let steps = Arc::new(AtomicUsize::new(0));
    let running = run(Operations::new().add(
        public("transfer")
            .concurrency(1)
            .http(HttpMethod::Post, "/transfer", 204),
        two_steps(&steps, ms(150)),
    ))
    .await;
    let send = || {
        running
            .router()
            .oneshot(Request::post("/transfer").body(Body::empty()).unwrap())
    };
    assert!(timeout(ms(30), send()).await.is_err());
    assert_eq!(
        send().await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    // Shutdown is an ordinary drain: it waits instead of cutting the work.
    running.shutdown().await.unwrap();
    assert_eq!(steps.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_deadline_ends_the_wait_but_not_begun_work() {
    let steps = Arc::new(AtomicUsize::new(0));
    let running = run(Operations::new().add(
        public("transfer").timeout(ms(30)),
        two_steps(&steps, ms(100)),
    ))
    .await;
    assert_eq!(
        code(&running, "transfer").await,
        "endpoint_deadline_exceeded"
    );
    assert_eq!(steps.load(Ordering::SeqCst), 1);
    running.shutdown().await.unwrap();
    assert_eq!(steps.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn work_does_not_begin_for_a_call_that_may_no_longer_act() {
    let begun = Arc::new(AtomicUsize::new(0));
    let kept = Arc::new(Mutex::new(None));
    let running = run(Operations::new()
        .add(public("late").timeout(ms(20)), {
            let begun = begun.clone();
            move |call: Call, ()| {
                let begun = begun.clone();
                async move {
                    std::thread::sleep(ms(40));
                    call.finish(ms(100), async move {
                        begun.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .await
                }
            }
        })
        .add(public("keep"), {
            let kept = kept.clone();
            move |call: Call, ()| {
                *kept.lock().unwrap() = Some(call);
                async { Ok(()) }
            }
        }))
    .await;
    assert_eq!(code(&running, "late").await, "endpoint_deadline_exceeded");
    assert_eq!(code(&running, "keep").await, "ok");
    // A context kept beyond its call starts nothing and holds nothing.
    let call = kept.lock().unwrap().take().unwrap();
    let refused = call.blocking(|| Ok(())).await.unwrap_err();
    assert_eq!(refused.code(), "request_cancelled");
    assert_eq!(begun.load(Ordering::SeqCst), 0);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failure_nobody_waits_for_is_still_observed() {
    let seen = Seen::default();
    let failing = |call: Call, ()| async move {
        call.finish(Duration::from_secs(5), async {
            sleep(ms(60)).await;
            Err::<(), _>(ApiError::unexpected("disk full"))
        })
        .await
    };
    let endless = |call: Call, ()| async move {
        call.finish(ms(60), std::future::pending::<ApiResult<()>>())
            .await
    };
    let running = run(observed(
        Operations::new()
            .add(public("failing"), failing)
            .add(public("endless"), endless),
        &seen,
    ))
    .await;
    assert_eq!(
        code(&running, "endless").await,
        "completion_deadline_exceeded"
    );
    assert!(timeout(ms(20), code(&running, "failing")).await.is_err());
    running.shutdown().await.unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            ("endless".into(), OperationOutcome::Deadline, false),
            ("failing".into(), OperationOutcome::Cancelled, false),
            ("failing".into(), OperationOutcome::ServerError, true),
        ]
    );
}

#[tokio::test]
async fn shutdown_ends_work_that_outlasts_the_drain() {
    let running = Api::new("work")
        .lifecycle(LifecycleConfig {
            drain_timeout: ms(80),
            ..LifecycleConfig::default()
        })
        .operations(
            Operations::new().add(public("endless"), |call: Call, ()| async move {
                call.finish(
                    Duration::from_secs(60),
                    std::future::pending::<ApiResult<()>>(),
                )
                .await
            }),
        )
        .build()
        .await
        .unwrap();
    assert!(timeout(ms(20), code(&running, "endless")).await.is_err());
    let started = Instant::now();
    // The work was dropped inside the abort phase, so nothing is left behind.
    running.shutdown().await.unwrap();
    assert!((ms(60)..Duration::from_secs(3)).contains(&started.elapsed()));
}

#[tokio::test]
async fn blocking_functions_keep_async_threads_free_and_capacity_occupied() {
    let seen = Seen::default();
    let stopped = Arc::new(AtomicUsize::new(0));
    let running = run(observed(
        Operations::new()
            .blocking_threads(1)
            .add_blocking(public("sum"), |_, input: Value| {
                Ok(input.as_array().map_or(0, Vec::len))
            })
            .add_blocking(public("panic"), |_, ()| {
                if true {
                    panic!("secret");
                }
                Ok(())
            })
            .add_blocking(public("walk").concurrency(1), {
                let stopped = stopped.clone();
                move |call, ()| {
                    for _ in 0..200 {
                        std::thread::sleep(ms(5));
                        if let Err(error) = call.check() {
                            std::thread::sleep(ms(50));
                            stopped.fetch_add(1, Ordering::SeqCst);
                            return Err(error);
                        }
                    }
                    Ok(())
                }
            }),
        &seen,
    ))
    .await;
    let handle = running.operations().unwrap();
    let count: usize = handle.call("sum", None, json!([1, 2, 3])).await.unwrap();
    assert_eq!(count, 3);
    assert_eq!(code(&running, "panic").await, "internal_error");

    // The current-thread runtime stays responsive while the function blocks.
    assert!(timeout(ms(30), code(&running, "walk")).await.is_err());
    assert_eq!(code(&running, "walk").await, "endpoint_capacity_exceeded");
    // The single thread is still busy: another function waits, then runs.
    let count: usize = handle.call("sum", None, json!([1])).await.unwrap();
    assert_eq!((count, stopped.load(Ordering::SeqCst)), (1, 1));
    running.shutdown().await.unwrap();
    let seen = seen.lock().unwrap();
    // Stopping because the caller left is no failure to report.
    assert!(seen.iter().all(|(_, _, abandoned)| !abandoned));
    assert!(seen.contains(&("panic".into(), OperationOutcome::ServerError, false)));
}

#[tokio::test]
async fn an_outcome_comes_from_the_framework_not_from_the_text_of_a_code() {
    let seen = Seen::default();
    let fail = |status: StatusCode, code: &'static str| {
        move |_: Call, ()| async move { Err::<(), _>(ApiError::new(status, code, "own")) }
    };
    let running = run(observed(
        Operations::new()
            .add(
                public("a"),
                fail(StatusCode::CONFLICT, "auction_deadline_exceeded"),
            )
            .add(
                public("b"),
                fail(StatusCode::BAD_GATEWAY, "tank_capacity_exceeded"),
            )
            .add(public("c"), fail(StatusCode::GONE, "request_cancelled")),
        &seen,
    ))
    .await;
    for name in ["a", "b", "c"] {
        code(&running, name).await;
    }
    let outcomes: Vec<_> = seen.lock().unwrap().iter().map(|seen| seen.1).collect();
    assert_eq!(
        outcomes,
        [
            OperationOutcome::ClientError,
            OperationOutcome::ServerError,
            OperationOutcome::ClientError
        ]
    );
}

#[test]
fn most_operations_share_a_default_deadline_below_the_ceiling() {
    let nothing = |_: Call, ()| async { Ok(()) };
    let api = |ceiling: u64| {
        Api::new("work")
            .config(Config {
                request_timeout: Duration::from_secs(ceiling),
                ..Config::default()
            })
            .operations(
                Operations::new()
                    .add(public("quick"), nothing)
                    .add(public("export").timeout(Duration::from_secs(240)), nothing)
                    .default_timeout(Duration::from_secs(5)),
            )
    };
    api(300).check().unwrap();
    let timeouts: Vec<_> = api(300)
        .operation_contracts()
        .iter()
        .map(|contract| contract.timeout_ms)
        .collect();
    assert_eq!(timeouts, [5_000, 240_000]);
    assert!(matches!(
        api(60).check(),
        Err(AppError::InvalidAt { subject, .. }) if subject.starts_with("operation ")
    ));
    assert!(Api::new("work")
        .operations(Operations::new().blocking_threads(0))
        .check()
        .is_err());
}
