//! Bounded sustained ownership regression, executed explicitly by lifecycle-soak CI.
//! This is not a production-duration soak or a process-memory limit assertion.
use apikit::{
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
    // Keep both bounds finite, scaling the existing work cap with an explicitly
    // requested longer run. Exhausting a work cap before the requested deadline
    // is incomplete acceptance, not a successful shortened soak.
    let max_iterations =
        MAX_ITERATIONS_PER_WORKER * duration.as_secs().div_ceil(DEFAULT_SECONDS) as usize;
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
            for iteration in 0..max_iterations {
                if tokio::time::Instant::now() >= deadline {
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
                if completed == max_iterations {
                    assert!(
                        tokio::time::Instant::now() >= deadline,
                        "owned soak worker {worker} exhausted its {max_iterations}-request cap before the requested duration; soak acceptance is incomplete"
                    );
                }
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
    eprintln!(
        "owned lifecycle soak: requested_seconds={}, elapsed_seconds={:.3}, completed_requests={}, workers={}, work_cap_per_worker={}",
        duration.as_secs(),
        started.elapsed().as_secs_f64(),
        completed,
        WORKERS,
        max_iterations,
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
