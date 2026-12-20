#![cfg(any(
    feature = "http-client",
    feature = "outbox-postgres",
    feature = "object-storage-s3"
))]

#[cfg(any(feature = "http-client", feature = "outbox-postgres"))]
use apikit_rs::core::{Registry, Resource, ResourceError, ResourceSpec};
use apikit_rs::{
    core::{ResourceGraph, ResourceKey},
    secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    Infrastructure,
};
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[derive(Default)]
struct Provider {
    calls: AtomicUsize,
}
#[async_trait]
impl SecretProvider for Provider {
    async fn resolve(&self, _: &SecretRef) -> Result<SecretValue, SecretError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        SecretValue::new("disposable-fixture-credential".into())
    }
}

#[cfg(any(feature = "http-client", feature = "outbox-postgres"))]
struct WrongHandle(Arc<AtomicUsize>);
#[cfg(any(feature = "http-client", feature = "outbox-postgres"))]
#[async_trait]
impl Resource for WrongHandle {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

#[cfg(feature = "http-client")]
#[tokio::test]
async fn managed_http_uses_typed_dependencies_shared_metrics_and_graph_shutdown() {
    use apikit_rs::{
        core::{
            metrics::Metrics,
            resilience::{DependencyPolicy, ResilienceManager},
        },
        integrations::http::{Destination, OutboundClient, OutboundPolicy, RetryOn},
    };
    use std::{
        collections::BTreeMap,
        net::{IpAddr, Ipv4Addr},
    };
    const CLIENT: ResourceKey<OutboundClient> = ResourceKey::new("client");
    const MANAGER: ResourceKey<ResilienceManager> = ResourceKey::new("resilience");
    let provider = Arc::new(Provider::default());
    let metrics = Metrics::new(8).unwrap();
    let infrastructure = Infrastructure::new(provider.clone()).with_metrics(metrics.clone());
    let destination = || {
        Destination::private_service(
            "service",
            "http://127.0.0.1:1",
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            1,
        )
        .unwrap()
        .resilience("service", RetryOn::TransportAndGateway)
        .unwrap()
    };
    let client = || {
        infrastructure.managed_http(
            &CLIENT,
            OutboundPolicy::default(),
            vec![destination()],
            Some(&MANAGER),
        )
    };
    let starts = Arc::new(AtomicUsize::new(0));
    let mut wrong = ResourceGraph::default();
    wrong.add(client());
    wrong.add(ResourceSpec::new(
        MANAGER.name(),
        WrongHandle(starts.clone()),
    ));
    assert!(wrong.start().await.is_err());
    assert_eq!(
        starts.load(Ordering::SeqCst),
        0,
        "typed mismatch fails before I/O"
    );
    let mut missing_manager = ResourceGraph::default();
    missing_manager.add(infrastructure.managed_http(
        &CLIENT,
        OutboundPolicy::default(),
        vec![destination()],
        None,
    ));
    assert!(
        missing_manager.start().await.is_err(),
        "an explicit destination retry binding cannot install an implicit manager"
    );
    let mut graph = ResourceGraph::default();
    graph.add(client()); // Register consumer first; ordering comes from the typed edge.
    graph.add(
        MANAGER.spec(
            infrastructure
                .resilience(BTreeMap::from([(
                    "service".into(),
                    DependencyPolicy::default(),
                )]))
                .unwrap(),
        ),
    );
    assert_eq!(graph.order().unwrap(), vec![MANAGER.name(), CLIENT.name()]);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    let running = graph.start().await.unwrap();
    let client = CLIENT.require(&running.registry()).unwrap();
    let manager = MANAGER.require(&running.registry()).unwrap();
    assert!(!client.snapshot().closed);
    assert!(metrics
        .snapshot()
        .operations
        .iter()
        .any(|entry| entry.name == "service"));
    assert!(running.shutdown().await.is_empty());
    assert!(client.snapshot().closed);
    assert!(manager.snapshot("service").unwrap().closed);
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[cfg(feature = "outbox-postgres")]
#[tokio::test]
async fn outbox_composition_is_inert_and_keeps_native_pool_type_and_lifetime() {
    use apikit_rs::{integrations::sql::sqlx, outbox::postgres::PostgresOutbox};
    const POOL: ResourceKey<sqlx::PgPool> = ResourceKey::new("database");
    const STORE: ResourceKey<PostgresOutbox> = ResourceKey::new("outbox");
    struct LazyPool;
    #[async_trait]
    impl Resource for LazyPool {
        type Handle = sqlx::PgPool;
        async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
            sqlx::postgres::PgPoolOptions::new()
                .min_connections(0)
                .connect_lazy("postgres://fixture:fixture@127.0.0.1:1/fixture")
                .map_err(|_| ResourceError)
        }
        async fn stop(&self, pool: Arc<Self::Handle>) -> Result<(), ResourceError> {
            pool.close().await;
            Ok(())
        }
    }
    let provider = Arc::new(Provider::default());
    let infrastructure = Infrastructure::new(provider.clone());
    assert!(infrastructure
        .postgres_outbox(&STORE, &POOL, "scope", 0)
        .is_err());
    let starts = Arc::new(AtomicUsize::new(0));
    let mut wrong = ResourceGraph::default();
    wrong.add(
        infrastructure
            .postgres_outbox(&STORE, &POOL, "scope", 16)
            .unwrap(),
    );
    wrong.add(ResourceSpec::new(POOL.name(), WrongHandle(starts.clone())));
    assert!(wrong.start().await.is_err());
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    let mut graph = ResourceGraph::default();
    graph.add(
        infrastructure
            .postgres_outbox(&STORE, &POOL, "scope", 16)
            .unwrap(),
    );
    graph.add(POOL.spec(LazyPool));
    assert_eq!(graph.order().unwrap(), vec![POOL.name(), STORE.name()]);
    let running = graph.start().await.unwrap();
    let pool = POOL.require(&running.registry()).unwrap();
    assert!(STORE.get(&running.registry()).is_some());
    assert_eq!(
        pool.size(),
        0,
        "registration and startup must not migrate or dispatch"
    );
    assert!(running.shutdown().await.is_empty());
    assert!(pool.is_closed());
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
}

#[cfg(feature = "object-storage-s3")]
#[tokio::test]
async fn s3_composition_defers_secrets_and_preserves_validation_metrics_and_shutdown() {
    use apikit_rs::{
        core::metrics::{Metrics, OperationKind},
        object_storage::{
            s3::{S3Config, S3Credentials},
            ObjectStorage, StoragePolicy,
        },
    };
    const FILES: ResourceKey<ObjectStorage> = ResourceKey::new("files");
    let provider = Arc::new(Provider::default());
    let metrics = Metrics::new(4).unwrap();
    let infrastructure = Infrastructure::new(provider.clone()).with_metrics(metrics.clone());
    let credentials = || {
        S3Credentials::new(
            SecretRef::parse("fixture:access").unwrap(),
            SecretRef::parse("fixture:secret").unwrap(),
        )
    };
    let mut invalid = ResourceGraph::default();
    invalid.add(
        infrastructure
            .s3(
                &FILES,
                S3Config::new("INVALID BUCKET", "us-east-1"),
                credentials(),
                StoragePolicy::default(),
            )
            .unwrap(),
    );
    assert!(invalid.start().await.is_err());
    assert_eq!(
        provider.calls.load(Ordering::SeqCst),
        0,
        "invalid configuration must precede secrets"
    );
    let mut graph = ResourceGraph::default();
    graph.add(
        infrastructure
            .s3(
                &FILES,
                S3Config::new("apikit-fixture", "us-east-1"),
                credentials(),
                StoragePolicy::default(),
            )
            .unwrap(),
    );
    graph.order().unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 0);
    let running = graph.start().await.unwrap(); // Builds native client; performs no request.
    let storage = FILES.require(&running.registry()).unwrap();
    assert_eq!(provider.calls.load(Ordering::SeqCst), 2);
    let snapshot = metrics.snapshot();
    assert_eq!(snapshot.operations.len(), 1);
    assert_eq!(snapshot.operations[0].kind, OperationKind::Outbound);
    assert_eq!(snapshot.operations[0].name, FILES.name());
    assert_eq!(snapshot.operations[0].started, 0);
    assert!(running.shutdown().await.is_empty());
    assert!(storage.snapshot().closed);
}
