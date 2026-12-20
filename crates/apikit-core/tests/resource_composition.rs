use apikit_rs_core::{
    OperationContext, RecoveryOutcome, RecoveryStatus, Registry, Resource, ResourceError,
    ResourceGraph, ResourceKey, ResourceSpec,
};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

struct Number(Arc<AtomicUsize>);

#[async_trait]
impl Resource for Number {
    type Handle = usize;
    async fn start(&self, _: &Registry) -> Result<usize, ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(7)
    }
    async fn stop(&self, _: Arc<usize>) -> Result<(), ResourceError> {
        Ok(())
    }
}

struct Reader(ResourceKey<usize>);

#[test]
fn typed_resource_binding_checks_never_start_resources() {
    let starts = Arc::new(AtomicUsize::new(0));
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("number", Number(starts.clone())));
    assert!(graph
        .check_key(&ResourceKey::<usize>::new("number"))
        .is_ok());
    assert!(graph
        .check_key(&ResourceKey::<String>::new("number"))
        .is_err());
    assert!(graph
        .check_key(&ResourceKey::<usize>::new("missing"))
        .is_err());
    graph.add(ResourceSpec::new("number", Number(starts.clone())));
    assert!(graph
        .check_key(&ResourceKey::<usize>::new("number"))
        .is_err());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[async_trait]
impl Resource for Reader {
    type Handle = String;
    async fn start(&self, dependencies: &Registry) -> Result<String, ResourceError> {
        assert!(!dependencies.contains("unrelated"));
        Ok(self.0.require(dependencies)?.to_string())
    }
    async fn stop(&self, _: Arc<String>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[tokio::test]
async fn typed_dependencies_validate_before_start_and_keep_registry_scope() {
    let starts = Arc::new(AtomicUsize::new(0));
    let wrong = ResourceKey::<String>::new("number");
    let mut invalid = ResourceGraph::default();
    invalid.add(ResourceSpec::new("number", Number(starts.clone())));
    invalid.add(ResourceSpec::new("consumer", Number(starts.clone())).depends_on_key(&wrong));
    assert!(invalid.start().await.is_err());
    assert_eq!(starts.load(Ordering::SeqCst), 0);

    const NUMBER: ResourceKey<usize> = ResourceKey::new("number");
    const READER: ResourceKey<String> = ResourceKey::new("reader");
    let mut valid = ResourceGraph::default();
    valid.add(NUMBER.spec(Number(starts.clone())));
    valid.add(ResourceSpec::new("unrelated", Number(starts.clone())));
    valid.add(READER.spec(Reader(NUMBER.clone())).depends_on_key(&NUMBER));
    let running = valid.start().await.unwrap();
    assert_eq!(READER.require(&running.registry()).unwrap().as_str(), "7");
    assert!(running.shutdown().await.is_empty());
}

struct Delayed(Arc<AtomicUsize>);

#[async_trait]
impl Resource for Delayed {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        tokio::time::sleep(Duration::from_secs(1)).await;
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct ContextConsumer(Arc<Mutex<Option<tokio::time::Instant>>>);

#[async_trait]
impl Resource for ContextConsumer {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        panic!("graph must use context-aware hook")
    }
    async fn start_with_context(
        &self,
        _: &Registry,
        context: &OperationContext,
    ) -> Result<(), ResourceError> {
        *self.0.lock().unwrap() = Some(context.deadline());
        context
            .run(std::future::pending::<()>())
            .await
            .map_err(|_| ResourceError)
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn provider_work_receives_remaining_graph_budget_without_renewal() {
    let start = tokio::time::Instant::now();
    let stops = Arc::new(AtomicUsize::new(0));
    let observed = Arc::new(Mutex::new(None));
    let mut graph = ResourceGraph::default();
    graph.set_startup_timeout(Duration::from_secs(3));
    graph.add(ResourceSpec::new("first", Delayed(stops.clone())));
    graph.add(ResourceSpec::new("provider", ContextConsumer(observed.clone())).depends_on("first"));
    assert!(graph.start().await.is_err());
    assert_eq!(
        *observed.lock().unwrap(),
        Some(start + Duration::from_secs(3))
    );
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(tokio::time::Instant::now() <= start + Duration::from_secs(3));
}

struct Recoverable {
    ready: Arc<AtomicBool>,
    cutoff: Arc<Mutex<Option<tokio::time::Instant>>>,
}

#[async_trait]
impl Resource for Recoverable {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
    async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if self.ready.load(Ordering::SeqCst) {
            Ok(Some(()))
        } else {
            Err(ResourceError)
        }
    }
    async fn recover_with_context(
        &self,
        _: Arc<()>,
        context: &OperationContext,
    ) -> Result<RecoveryOutcome, ResourceError> {
        context.check().map_err(|_| ResourceError)?;
        *self.cutoff.lock().unwrap() = Some(context.deadline());
        self.ready.store(true, Ordering::SeqCst);
        Ok(RecoveryOutcome::Recovered)
    }
}

#[tokio::test(start_paused = true)]
async fn recovery_context_includes_time_already_spent_on_health() {
    let cutoff = Arc::new(Mutex::new(None));
    let mut graph = ResourceGraph::default();
    graph.add(
        ResourceSpec::new(
            "service",
            Recoverable {
                ready: Arc::new(AtomicBool::new(false)),
                cutoff: cutoff.clone(),
            },
        )
        .recovery_timeout(Duration::from_secs(3)),
    );
    let running = graph.start().await.unwrap();
    let start = tokio::time::Instant::now();
    assert_eq!(
        running.health_view().recover("service").await.status,
        RecoveryStatus::Recovered
    );
    assert_eq!(
        *cutoff.lock().unwrap(),
        Some(start + Duration::from_secs(3))
    );
    assert!(running.shutdown().await.is_empty());
}

struct CompletesWhileCancelled {
    cancellation: apikit_rs_core::CancellationToken,
    stops: Arc<AtomicUsize>,
}

#[async_trait]
impl Resource for CompletesWhileCancelled {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        panic!("context-aware entry must be selected")
    }
    async fn start_with_context(
        &self,
        _: &Registry,
        context: &OperationContext,
    ) -> Result<(), ResourceError> {
        context.check().map_err(|_| ResourceError)?;
        self.cancellation.cancel();
        // A successful native creation in this poll must still transfer its
        // cleanup owner; a post-completion check would discard the handle.
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn context_hook_completion_transfers_cleanup_before_cancellation() {
    let cancellation = apikit_rs_core::CancellationToken::new();
    let stops = Arc::new(AtomicUsize::new(0));
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new(
        "native",
        CompletesWhileCancelled {
            cancellation: cancellation.clone(),
            stops: stops.clone(),
        },
    ));
    assert!(graph.start_with_cancellation(cancellation).await.is_err());
    assert_eq!(stops.load(Ordering::SeqCst), 1);
}
