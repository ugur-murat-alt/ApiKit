use async_trait::async_trait;
use futures_util::future::join_all;
use serde::Serialize;
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use thiserror::Error;

type Handle = Arc<dyn Any + Send + Sync>;

/// Immutable snapshot. Names permit multiple instances of the same concrete type.
#[derive(Clone, Default)]
pub struct Registry {
    handles: BTreeMap<String, Handle>,
}

impl Registry {
    pub fn get<T: Send + Sync + 'static>(&self, name: &str) -> Option<Arc<T>> {
        self.handles.get(name)?.clone().downcast::<T>().ok()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.handles.contains_key(name)
    }
}

#[derive(Debug, Error)]
pub enum LifecycleError {
    #[error("invalid resource graph: {0}")]
    InvalidGraph(String),
    #[error("resource {name} failed to start; rollback: {rollback:?}")]
    Startup {
        name: String,
        rollback: Vec<StopFailure>,
    },
}

/// Adapter errors must contain a non-sensitive, stable code, never credentials.
#[derive(Debug, Error)]
#[error("resource operation failed")]
pub struct ResourceError;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResourceStatus {
    Ready,
    Failed,
    DependencyUnavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct ResourceReport {
    pub name: String,
    pub required: bool,
    pub status: ResourceStatus,
}

#[derive(Debug, Clone, Serialize)]
pub struct StopFailure {
    pub name: String,
    pub timed_out: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeStatus {
    Healthy,
    Unprobed,
    Unhealthy,
    TimedOut,
    StartupFailed,
    DependencyUnavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct HealthReport {
    pub name: String,
    pub required: bool,
    pub status: ProbeStatus,
}

impl HealthReport {
    pub fn available(&self) -> bool {
        matches!(self.status, ProbeStatus::Healthy | ProbeStatus::Unprobed)
    }
}

/// Start must be cancellation-safe and clean up its own partial initialization.
/// Stop must be bounded/cooperative and release external resources even if handles
/// were cloned; dropping a future is not a universal rollback mechanism.
#[async_trait]
pub trait Resource: Send + Sync + 'static {
    type Handle: Send + Sync + 'static;
    async fn start(&self, dependencies: &Registry) -> Result<Self::Handle, ResourceError>;
    async fn stop(&self, handle: Arc<Self::Handle>) -> Result<(), ResourceError>;
    /// `None` explicitly means no runtime probe; readiness relies on startup.
    /// Probes must be read-only, bounded and cancellation-safe.
    async fn health(&self, _handle: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        Ok(None)
    }
}

#[async_trait]
trait ErasedResource: Send + Sync {
    async fn start(&self, dependencies: &Registry) -> Result<Handle, ResourceError>;
    async fn stop(&self, handle: Handle) -> Result<(), ResourceError>;
    async fn health(&self, handle: Handle) -> Result<Option<()>, ResourceError>;
}

struct Adapter<R>(R);

#[async_trait]
impl<R: Resource> ErasedResource for Adapter<R> {
    async fn start(&self, dependencies: &Registry) -> Result<Handle, ResourceError> {
        Ok(Arc::new(self.0.start(dependencies).await?))
    }

    async fn stop(&self, handle: Handle) -> Result<(), ResourceError> {
        let typed = handle.downcast::<R::Handle>().map_err(|_| ResourceError)?;
        self.0.stop(typed).await
    }

    async fn health(&self, handle: Handle) -> Result<Option<()>, ResourceError> {
        let typed = handle.downcast::<R::Handle>().map_err(|_| ResourceError)?;
        self.0.health(typed).await
    }
}

pub struct ResourceSpec {
    name: String,
    dependencies: Vec<String>,
    required: bool,
    start_timeout: Duration,
    stop_timeout: Duration,
    health_timeout: Duration,
    adapter: Arc<dyn ErasedResource>,
}

impl ResourceSpec {
    pub fn new<R: Resource>(name: impl Into<String>, adapter: R) -> Self {
        Self {
            name: name.into(),
            dependencies: Vec::new(),
            required: true,
            start_timeout: Duration::from_secs(10),
            stop_timeout: Duration::from_secs(5),
            health_timeout: Duration::from_secs(2),
            adapter: Arc::new(Adapter(adapter)),
        }
    }

    pub fn depends_on(mut self, name: impl Into<String>) -> Self {
        self.dependencies.push(name.into());
        self
    }

    pub fn optional(mut self) -> Self {
        self.required = false;
        self
    }

    pub fn health_timeout(mut self, timeout: Duration) -> Self {
        self.health_timeout = timeout;
        self
    }

    pub fn timeouts(mut self, start: Duration, stop: Duration) -> Self {
        self.start_timeout = start;
        self.stop_timeout = stop;
        self
    }
}

pub struct ResourceGraph {
    specs: Vec<ResourceSpec>,
    parallelism: usize,
}

impl Default for ResourceGraph {
    fn default() -> Self {
        Self {
            specs: Vec::new(),
            parallelism: 4,
        }
    }
}

impl ResourceGraph {
    pub fn add(&mut self, spec: ResourceSpec) {
        self.specs.push(spec);
    }

    pub fn set_parallelism(&mut self, parallelism: usize) {
        self.parallelism = parallelism;
    }

    /// Stable topological order for inspection.
    pub fn order(&self) -> Result<Vec<String>, LifecycleError> {
        if !(1..=64).contains(&self.parallelism) {
            return Err(LifecycleError::InvalidGraph(
                "parallelism must be 1..=64".into(),
            ));
        }
        let mut index = BTreeMap::new();
        for spec in &self.specs {
            if spec.name.trim().is_empty()
                || spec.start_timeout.is_zero()
                || spec.stop_timeout.is_zero()
                || spec.health_timeout.is_zero()
            {
                return Err(LifecycleError::InvalidGraph(
                    "empty name or zero timeout".into(),
                ));
            }
            if index.insert(spec.name.clone(), spec).is_some() {
                return Err(LifecycleError::InvalidGraph(format!(
                    "duplicate resource: {}",
                    spec.name
                )));
            }
        }
        for spec in &self.specs {
            for dependency in &spec.dependencies {
                if !index.contains_key(dependency) {
                    return Err(LifecycleError::InvalidGraph(format!(
                        "{} depends on unknown {}",
                        spec.name, dependency
                    )));
                }
            }
        }
        let mut done = BTreeSet::new();
        let mut order = Vec::with_capacity(index.len());
        while order.len() < index.len() {
            let Some((name, _)) = index.iter().find(|(name, spec)| {
                !done.contains(*name) && spec.dependencies.iter().all(|dep| done.contains(dep))
            }) else {
                return Err(LifecycleError::InvalidGraph("dependency cycle".into()));
            };
            done.insert(name.clone());
            order.push(name.clone());
        }
        Ok(order)
    }

    /// Start independent resources in bounded waves. All futures in a wave
    /// finish before evaluating required failures, so successful siblings are
    /// included in rollback. The caller must await this operation to completion.
    pub async fn start(self) -> Result<RunningResources, LifecycleError> {
        self.order()?;
        let parallelism = self.parallelism;
        let mut pending: BTreeMap<_, _> = self
            .specs
            .into_iter()
            .map(|s| (s.name.clone(), s))
            .collect();
        let mut done = BTreeSet::new();
        let mut running = RunningResources::default();
        while !pending.is_empty() {
            let wave: Vec<_> = pending
                .iter()
                .filter(|(_, spec)| spec.dependencies.iter().all(|dep| done.contains(dep)))
                .take(parallelism)
                .map(|(name, _)| name.clone())
                .collect();
            debug_assert!(!wave.is_empty(), "validated graph has a ready vertex");
            let mut jobs = Vec::new();
            for name in wave {
                let spec = pending.remove(&name).expect("validated graph");
                let dependencies = Registry {
                    handles: spec
                        .dependencies
                        .iter()
                        .filter_map(|dep| {
                            running
                                .registry
                                .handles
                                .get(dep)
                                .map(|h| (dep.clone(), h.clone()))
                        })
                        .collect(),
                };
                jobs.push(async move {
                    let (status, handle) = if spec
                        .dependencies
                        .iter()
                        .all(|dep| dependencies.contains(dep))
                    {
                        match tokio::time::timeout(
                            spec.start_timeout,
                            spec.adapter.start(&dependencies),
                        )
                        .await
                        {
                            Ok(Ok(handle)) => (ResourceStatus::Ready, Some(handle)),
                            _ => (ResourceStatus::Failed, None),
                        }
                    } else {
                        (ResourceStatus::DependencyUnavailable, None)
                    };
                    (spec, status, handle)
                });
            }
            let mut required_failure = None;
            // join_all preserves the deterministic order of the wave.
            for (spec, status, handle) in join_all(jobs).await {
                let name = spec.name;
                if let Some(handle) = handle {
                    running
                        .registry
                        .handles
                        .insert(name.clone(), handle.clone());
                    running.started.push(Started {
                        handle,
                        adapter: spec.adapter,
                        name: name.clone(),
                        timeout: spec.stop_timeout,
                        health_timeout: spec.health_timeout,
                        dependencies: spec.dependencies,
                    });
                }
                if status != ResourceStatus::Ready && spec.required && required_failure.is_none() {
                    required_failure = Some(name.clone());
                }
                running.reports.push(ResourceReport {
                    name: name.clone(),
                    required: spec.required,
                    status,
                });
                done.insert(name);
            }
            if let Some(name) = required_failure {
                let rollback = running.shutdown().await;
                return Err(LifecycleError::Startup { name, rollback });
            }
        }
        Ok(running)
    }
}

#[derive(Clone)]
struct Started {
    handle: Handle,
    adapter: Arc<dyn ErasedResource>,
    name: String,
    timeout: Duration,
    health_timeout: Duration,
    dependencies: Vec<String>,
}

/// Owns initialized resources. Explicit shutdown is required (async Drop does not exist).
#[must_use = "call shutdown to release resources"]
pub struct RunningResources {
    registry: Registry,
    reports: Vec<ResourceReport>,
    started: Vec<Started>,
    health_gate: Arc<tokio::sync::Semaphore>,
}

impl Default for RunningResources {
    fn default() -> Self {
        Self {
            registry: Registry::default(),
            reports: Vec::new(),
            started: Vec::new(),
            health_gate: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }
}

impl RunningResources {
    pub fn registry(&self) -> Registry {
        self.registry.clone()
    }
    pub fn reports(&self) -> &[ResourceReport] {
        &self.reports
    }

    pub fn health_view(&self) -> HealthView {
        HealthView {
            started: Arc::new(self.started.clone()),
            reports: Arc::new(self.reports.clone()),
            gate: self.health_gate.clone(),
        }
    }

    /// Best-effort cleanup in reverse topological order, even after stop failures.
    pub async fn shutdown(mut self) -> Vec<StopFailure> {
        // Stop new probes and wait for the existing bounded probe operation.
        let _guard = self
            .health_gate
            .acquire()
            .await
            .expect("health gate is not closed");
        self.health_gate.close();
        self.registry.handles.clear();
        let mut failures = Vec::new();
        while let Some(resource) = self.started.pop() {
            match tokio::time::timeout(resource.timeout, resource.adapter.stop(resource.handle))
                .await
            {
                Ok(Ok(())) => {}
                other => failures.push(StopFailure {
                    name: resource.name,
                    timed_out: other.is_err(),
                }),
            }
        }
        failures
    }
}

/// Cheap clone of runtime probe metadata. No background polling is started.
#[derive(Clone)]
pub struct HealthView {
    started: Arc<Vec<Started>>,
    reports: Arc<Vec<ResourceReport>>,
    gate: Arc<tokio::sync::Semaphore>,
}

impl HealthView {
    /// None means another probe is active or resources have been stopped.
    /// Probe at most four independent adapters concurrently, then propagate
    /// unavailable dependencies in startup/topological order.
    pub async fn probe(&self) -> Option<Vec<HealthReport>> {
        let _permit = self.gate.try_acquire().ok()?;
        let mut observed = BTreeMap::new();
        for chunk in self.started.chunks(4) {
            let jobs = chunk.iter().map(|resource| async move {
                let status = match tokio::time::timeout(
                    resource.health_timeout,
                    resource.adapter.health(resource.handle.clone()),
                )
                .await
                {
                    Ok(Ok(Some(()))) => ProbeStatus::Healthy,
                    Ok(Ok(None)) => ProbeStatus::Unprobed,
                    Ok(Err(_)) => ProbeStatus::Unhealthy,
                    Err(_) => ProbeStatus::TimedOut,
                };
                (resource.name.clone(), status)
            });
            observed.extend(join_all(jobs).await);
        }
        let mut reports = Vec::with_capacity(self.reports.len());
        for report in self.reports.iter() {
            let mut status = match report.status {
                ResourceStatus::Ready => observed[&report.name],
                ResourceStatus::Failed => ProbeStatus::StartupFailed,
                ResourceStatus::DependencyUnavailable => ProbeStatus::DependencyUnavailable,
            };
            if let Some(resource) = self.started.iter().find(|r| r.name == report.name) {
                if resource.dependencies.iter().any(|dep| {
                    !matches!(
                        observed.get(dep),
                        Some(ProbeStatus::Healthy | ProbeStatus::Unprobed)
                    )
                }) {
                    status = ProbeStatus::DependencyUnavailable;
                }
            }
            observed.insert(report.name.clone(), status);
            reports.push(HealthReport {
                name: report.name.clone(),
                required: report.required,
                status,
            });
        }
        Some(reports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        name: &'static str,
        log: Arc<Mutex<Vec<String>>>,
        fail: bool,
    }
    #[async_trait]
    impl Resource for Fake {
        type Handle = u32;
        async fn start(&self, _: &Registry) -> Result<u32, ResourceError> {
            self.log
                .lock()
                .unwrap()
                .push(format!("start:{}", self.name));
            if self.fail {
                Err(ResourceError)
            } else {
                Ok(7)
            }
        }
        async fn stop(&self, _: Arc<u32>) -> Result<(), ResourceError> {
            self.log.lock().unwrap().push(format!("stop:{}", self.name));
            Ok(())
        }
    }
    fn spec(name: &'static str, log: &Arc<Mutex<Vec<String>>>, fail: bool) -> ResourceSpec {
        ResourceSpec::new(
            name,
            Fake {
                name,
                log: log.clone(),
                fail,
            },
        )
    }
    #[tokio::test]
    async fn starts_dependencies_and_stops_in_reverse() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("b", &log, false).depends_on("a"));
        graph.add(spec("a", &log, false));
        let running = graph.start().await.unwrap();
        assert_eq!(*running.registry().get::<u32>("a").unwrap(), 7);
        assert!(running.registry().get::<String>("a").is_none());
        assert!(running.shutdown().await.is_empty());
        assert_eq!(
            *log.lock().unwrap(),
            ["start:a", "start:b", "stop:b", "stop:a"]
        );
    }
    #[tokio::test]
    async fn required_failure_rolls_back() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, false));
        graph.add(spec("b", &log, true).depends_on("a"));
        assert!(matches!(
            graph.start().await,
            Err(LifecycleError::Startup { .. })
        ));
        assert_eq!(*log.lock().unwrap(), ["start:a", "start:b", "stop:a"]);
    }
    #[tokio::test]
    async fn optional_failure_degrades_and_skips_optional_dependents() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, true).optional());
        graph.add(spec("b", &log, false).depends_on("a").optional());
        let running = graph.start().await.unwrap();
        assert_eq!(
            running.reports()[1].status,
            ResourceStatus::DependencyUnavailable
        );
        assert!(!running.registry().contains("a"));
        assert!(running.shutdown().await.is_empty());
        assert_eq!(*log.lock().unwrap(), ["start:a"]);
    }
    #[test]
    fn rejects_cycles_and_unknown_dependencies() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, false).depends_on("b"));
        assert!(graph.order().is_err());
        graph.add(spec("b", &log, false).depends_on("a"));
        assert!(graph.order().is_err());
    }

    #[tokio::test]
    async fn required_failure_rolls_back_successful_sibling() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(spec("a", &log, true));
        graph.add(spec("b", &log, false));
        assert!(graph.start().await.is_err());
        assert!(log.lock().unwrap().contains(&"stop:b".to_string()));
    }

    struct Probe(Arc<std::sync::atomic::AtomicBool>);
    #[async_trait]
    impl Resource for Probe {
        type Handle = ();
        async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
            Ok(())
        }
        async fn health(&self, _: Arc<()>) -> Result<Option<()>, ResourceError> {
            if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                Ok(Some(()))
            } else {
                Err(ResourceError)
            }
        }
    }
    #[tokio::test]
    async fn health_reflects_failure_and_recovery_and_propagates_dependencies() {
        let healthy = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut graph = ResourceGraph::default();
        graph.add(ResourceSpec::new("a", Probe(healthy.clone())));
        graph.add(spec("b", &log, false).depends_on("a"));
        let running = graph.start().await.unwrap();
        let health = running.health_view();
        assert_eq!(
            health.probe().await.unwrap()[1].status,
            ProbeStatus::Unprobed
        );
        healthy.store(false, std::sync::atomic::Ordering::Relaxed);
        let reports = health.probe().await.unwrap();
        assert_eq!(reports[0].status, ProbeStatus::Unhealthy);
        assert_eq!(reports[1].status, ProbeStatus::DependencyUnavailable);
        healthy.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(health
            .probe()
            .await
            .unwrap()
            .iter()
            .all(HealthReport::available));
        assert!(running.shutdown().await.is_empty());
        assert!(health.probe().await.is_none());
    }
}
