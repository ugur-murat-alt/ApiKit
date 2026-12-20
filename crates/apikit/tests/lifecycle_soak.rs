//! Bounded paced ownership regression, executed explicitly by lifecycle-soak CI.
//! This is not a production-duration soak or a process-memory limit assertion.
use apikit_rs::{
    axum::{
        body::{to_bytes, Body, Bytes},
        extract::State,
        http::{Request, StatusCode},
    },
    core::{metrics::Metrics, Registry, Resource, ResourceError, ResourceSpec},
    Access, Api, AppState, Config, Endpoint, HttpMethod, RequestCancellation,
};
use async_trait::async_trait;
use futures_util::Stream;
use std::{
    pin::Pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::task::JoinSet;
use tower::ServiceExt;

const WORKERS: usize = 16;
const DEFAULT_SECONDS: u64 = 20;
const MAX_SECONDS: u64 = 3600;
const MAX_ITERATIONS_PER_WORKER: usize = 100_000;
const REQUESTS_PER_TICK: usize = 4;
const TICK_INTERVAL: Duration = Duration::from_millis(1);

fn duration() -> Duration {
    let seconds = match std::env::var("APIKIT_LIFECYCLE_SOAK_SECONDS") {
        Ok(value) => value
            .parse::<u64>()
            .expect("APIKIT_LIFECYCLE_SOAK_SECONDS must be a whole number"),
        Err(std::env::VarError::NotPresent) => DEFAULT_SECONDS,
        Err(error) => panic!("invalid APIKIT_LIFECYCLE_SOAK_SECONDS: {error}"),
    };
    assert!(
        (DEFAULT_SECONDS..=MAX_SECONDS).contains(&seconds),
        "APIKIT_LIFECYCLE_SOAK_SECONDS must be between 20 and 3600"
    );
    Duration::from_secs(seconds)
}

fn work_cap(duration: Duration) -> usize {
    MAX_ITERATIONS_PER_WORKER * duration.as_secs().div_ceil(DEFAULT_SECONDS) as usize
}

struct SoakPacer {
    ticks: tokio::time::Interval,
    deadline: tokio::time::Instant,
}

impl SoakPacer {
    fn new(started: tokio::time::Instant, duration: Duration) -> Self {
        let mut ticks = tokio::time::interval_at(started, TICK_INTERVAL);
        // A delayed worker must not accumulate an unbounded backlog to replay.
        // Tokio delays significantly late ticks; small timer jitter can still
        // produce a short catch-up burst and is not throughput acceptance.
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Self {
            ticks,
            deadline: started + duration,
        }
    }

    async fn admit(&mut self, completed: usize) -> bool {
        if tokio::time::Instant::now() >= self.deadline {
            return false;
        }
        if completed.is_multiple_of(REQUESTS_PER_TICK) {
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(self.deadline) => return false,
                _ = self.ticks.tick() => {}
            }
        }
        // A tick can become ready when the worker resumes at or after expiry.
        tokio::time::Instant::now() < self.deadline
    }
}

fn require_complete_cap(
    worker: usize,
    completed: usize,
    max_iterations: usize,
    observed: tokio::time::Instant,
    deadline: tokio::time::Instant,
) {
    if completed == max_iterations {
        assert!(
            observed >= deadline,
            "owned soak worker {worker} exhausted its {max_iterations}-request cap before the requested duration; soak acceptance is incomplete"
        );
    }
}

#[derive(Default)]
struct Counters {
    active: AtomicUsize,
    created: AtomicUsize,
    dropped: AtomicUsize,
    stops: AtomicUsize,
}

struct TrackedResource(Arc<Counters>);

#[async_trait]
impl Resource for TrackedResource {
    type Handle = Arc<Counters>;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        Ok(self.0.clone())
    }

    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError> {
        assert_eq!(handle.active.load(Ordering::SeqCst), 0);
        assert_eq!(
            handle.created.load(Ordering::SeqCst),
            handle.dropped.load(Ordering::SeqCst),
        );
        handle.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct TrackedStream {
    counters: Arc<Counters>,
    fail: bool,
}

impl TrackedStream {
    fn new(state: &AppState, fail: bool) -> Self {
        let handle = state.resources().get::<Arc<Counters>>("tracked").unwrap();
        let counters = Arc::clone(handle.as_ref());
        counters.active.fetch_add(1, Ordering::SeqCst);
        counters.created.fetch_add(1, Ordering::SeqCst);
        Self { counters, fail }
    }
}

impl Stream for TrackedStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.fail {
            Poll::Ready(Some(Err(std::io::Error::other("owned fixture failure"))))
        } else {
            Poll::Pending
        }
    }
}

impl Drop for TrackedStream {
    fn drop(&mut self) {
        self.counters.active.fetch_sub(1, Ordering::SeqCst);
        self.counters.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

fn request(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "owned load/cancellation soak (20 seconds by default); explicitly run by lifecycle-soak CI"]
async fn sustained_load_drops_every_body_and_returns_all_capacity_before_resource_stop() {
    let duration = duration();
    // The fixed cadence spreads work across the requested duration instead of
    // making a faster implementation exhaust a finite safety cap early. Four
    // requests per millisecond target 80,000 per worker in the default 20s,
    // below the unchanged 100,000 cap. Slow workers do not need to catch up;
    // this is an ownership soak, not a throughput requirement. Exhausting the
    // cap early still fails; finishing the work and then idling cannot pass.
    let max_iterations = work_cap(duration);
    let counters = Arc::new(Counters::default());
    let metrics = Metrics::new(16).unwrap();
    let running = Api::new("owned-soak")
        .config(Config {
            request_timeout: Duration::from_secs(2),
            max_concurrent_requests: WORKERS,
            max_body_bytes: 1024,
        })
        .metrics(metrics.clone())
        .resource(ResourceSpec::new(
            "tracked",
            TrackedResource(counters.clone()),
        ))
        .route(
            Endpoint::new(HttpMethod::Get, "/ok", Access::Public, 200),
            |State(state): State<AppState>| async move {
                assert!(state.resources().contains("tracked"));
                "ok"
            },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/stream", Access::Public, 200),
            |State(state): State<AppState>| async move {
                Body::from_stream(TrackedStream::new(&state, false))
            },
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/fail", Access::Public, 200),
            |State(state): State<AppState>| async move {
                Body::from_stream(TrackedStream::new(&state, true))
            },
        )
        .build()
        .await
        .unwrap();
    let router = running.router();
    let started = tokio::time::Instant::now();
    let deadline = started + duration;
    let mut workers = JoinSet::new();
    for worker in 0..WORKERS {
        let router = router.clone();
        workers.spawn(async move {
            let mut completed = 0usize;
            let mut pacer = SoakPacer::new(started, duration);
            for iteration in 0..max_iterations {
                if !pacer.admit(completed).await {
                    break;
                }
                let action = (iteration + worker) % 4;
                let parent = RequestCancellation::new();
                let mut request = request(match action {
                    0 => "/ok",
                    3 => "/fail",
                    _ => "/stream",
                });
                request.extensions_mut().insert(parent.clone());
                let response = router.clone().oneshot(request).await.unwrap();
                // Even after many cancellations there must be room for every
                // worker's one live request; a leaked lease produces a 503.
                assert_eq!(response.status(), StatusCode::OK);
                match action {
                    0 => assert_eq!(to_bytes(response.into_body(), 1024).await.unwrap(), "ok"),
                    1 => drop(response),
                    2 => {
                        parent.cancel();
                        assert!(to_bytes(response.into_body(), 1024).await.is_err());
                    }
                    _ => assert!(to_bytes(response.into_body(), 1024).await.is_err()),
                }
                if action != 2 {
                    assert!(
                        !parent.is_cancelled(),
                        "child completion must not cancel its parent"
                    );
                }
                completed += 1;
                require_complete_cap(
                    worker,
                    completed,
                    max_iterations,
                    tokio::time::Instant::now(),
                    deadline,
                );
                tokio::task::yield_now().await;
            }
            completed
        });
    }
    let completed = tokio::time::timeout(duration + Duration::from_secs(10), async {
        let mut total = 0;
        while let Some(result) = workers.join_next().await {
            let count = result.expect("owned load worker must complete");
            assert!(count >= 4, "each worker must execute every failure path");
            total += count;
        }
        total
    })
    .await
    .expect("load workers must finish within their fixed deadline");
    assert!(
        started.elapsed() >= duration,
        "paced work must cover the entire requested duration"
    );
    eprintln!(
        "owned lifecycle soak: requested_seconds={}, elapsed_seconds={:.3}, completed_requests={}, workers={}, work_cap_per_worker={}, requests_per_tick={}, tick_milliseconds={}",
        duration.as_secs(),
        started.elapsed().as_secs_f64(),
        completed,
        WORKERS,
        max_iterations,
        REQUESTS_PER_TICK,
        TICK_INTERVAL.as_millis(),
    );
    assert_eq!(counters.active.load(Ordering::SeqCst), 0);
    assert_eq!(
        counters.created.load(Ordering::SeqCst),
        counters.dropped.load(Ordering::SeqCst)
    );
    let snapshot = metrics.snapshot();
    assert_eq!(
        snapshot.operations.len(),
        12,
        "metric cardinality stays fixed"
    );
    assert!(snapshot
        .operations
        .iter()
        .all(|operation| operation.active == 0));
    assert_eq!(
        snapshot
            .operations
            .iter()
            .map(|operation| operation.started)
            .sum::<u64>(),
        completed as u64
    );
    assert_eq!(
        snapshot
            .operations
            .iter()
            .map(|operation| operation.completed)
            .sum::<u64>(),
        completed as u64
    );
    drop(router);
    running.shutdown().await.unwrap();
    assert_eq!(counters.stops.load(Ordering::SeqCst), 1);
    assert_eq!(
        Arc::strong_count(&counters),
        1,
        "no fixture resource handle survives cleanup"
    );
}

#[tokio::test(start_paused = true)]
async fn pacing_spreads_ready_work_through_the_full_duration_without_exhausting_cap() {
    let started = tokio::time::Instant::now();
    let duration = Duration::from_secs(DEFAULT_SECONDS);
    let deadline = started + duration;
    let cap = work_cap(duration);
    let mut pacer = SoakPacer::new(started, duration);
    let mut completed = 0;
    let mut last_admitted = started;
    while pacer.admit(completed).await {
        last_admitted = tokio::time::Instant::now();
        completed += 1;
        require_complete_cap(0, completed, cap, last_admitted, deadline);
    }
    assert!(started.elapsed() >= duration);
    assert!((4..cap).contains(&completed));
    assert!(
        last_admitted >= deadline - TICK_INTERVAL * 2,
        "ready work must continue near the end, not exhaust its cap and idle"
    );
}

#[tokio::test(start_paused = true)]
async fn pacing_delays_after_a_stall_instead_of_replaying_missed_ticks() {
    let started = tokio::time::Instant::now();
    let mut pacer = SoakPacer::new(started, Duration::from_secs(DEFAULT_SECONDS));
    for completed in 0..REQUESTS_PER_TICK {
        assert!(pacer.admit(completed).await);
    }
    // Exceed Tokio's documented five-millisecond missed-tick tolerance.
    tokio::time::advance(Duration::from_millis(100)).await;
    for completed in REQUESTS_PER_TICK..2 * REQUESTS_PER_TICK {
        assert!(pacer.admit(completed).await);
    }
    let next_batch = pacer.admit(2 * REQUESTS_PER_TICK);
    tokio::pin!(next_batch);
    assert!(futures_util::poll!(&mut next_batch).is_pending());
    tokio::time::advance(TICK_INTERVAL).await;
    assert!(next_batch.await);
}

#[tokio::test(start_paused = true)]
async fn pacing_never_admits_at_expiry_even_when_a_tick_is_ready() {
    let started = tokio::time::Instant::now();
    let mut pacer = SoakPacer::new(started, TICK_INTERVAL);
    for completed in 0..REQUESTS_PER_TICK {
        assert!(pacer.admit(completed).await);
    }
    // The next tick and duration expire together. Expiry must win the wait.
    assert!(!pacer.admit(REQUESTS_PER_TICK).await);
    assert!(started.elapsed() >= TICK_INTERVAL);
    assert!(!pacer.admit(REQUESTS_PER_TICK + 1).await);
}

#[test]
fn exhausting_work_cap_early_remains_failed_acceptance() {
    let now = tokio::time::Instant::now();
    let deadline = now + Duration::from_secs(DEFAULT_SECONDS);
    assert!(std::panic::catch_unwind(|| {
        require_complete_cap(
            2,
            MAX_ITERATIONS_PER_WORKER,
            MAX_ITERATIONS_PER_WORKER,
            now,
            deadline,
        );
    })
    .is_err());
    require_complete_cap(
        2,
        MAX_ITERATIONS_PER_WORKER,
        MAX_ITERATIONS_PER_WORKER,
        deadline,
        deadline,
    );
}

#[test]
fn pacing_profile_fits_the_unchanged_cap_for_all_supported_durations() {
    for seconds in DEFAULT_SECONDS..=MAX_SECONDS {
        let duration = Duration::from_secs(seconds);
        let ticks_with_initial_burst = duration.as_millis() / TICK_INTERVAL.as_millis() + 1;
        assert!(
            ticks_with_initial_burst * (REQUESTS_PER_TICK as u128) < work_cap(duration) as u128
        );
    }
}
