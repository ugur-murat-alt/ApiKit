//! Owned in-process cost probes, compared with a previous APIKit revision.
//!
//! Each invocation measures one explicitly selected operation after warmup.
//! This is not an Axum comparison, server-capacity result or production-service
//! benchmark. Storage uses a bounded deterministic sink/source, not S3. It
//! retains metadata only, consumes every byte and verifies download EOF.
//! Webhooks measure local signing/verification and bounded retained dedup state.
//! PostgreSQL requires `APIKIT_RUNTIME_COST_PG_URL` with a literal loopback IP
//! plus `--allow-disposable-postgres true`. It creates and removes one owned
//! fixture schema; it measures actual adapter transactions, not a dispatcher.
#![forbid(unsafe_code)]

use apikit::core::{
    Registry, Resource, ResourceError, ResourceGraph, ResourceSpec, ResourceStatus, TaskSupervisor,
};
use apikit::Api;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    error::Error,
    hint::black_box,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

type ProbeResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

const OPERATION_TIMEOUT: Duration = Duration::from_secs(5);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(3);

struct Options {
    scenario: String,
    operations: u64,
    warmup: u64,
    resources: usize,
    payload_bytes: usize,
    allow_disposable_postgres: bool,
    deadline: Instant,
}

impl Options {
    fn parse() -> ProbeResult<Self> {
        let mut args = std::env::args().skip(1);
        let mut scenario = None;
        let mut operations = 2000;
        let mut warmup = 100;
        let mut resources = 32;
        let mut payload_bytes = 16 * 1024;
        let mut allow_disposable_postgres = false;
        let mut deadline_seconds = 120;
        while let Some(flag) = args.next() {
            let value = args.next().ok_or("every argument requires a value")?;
            match flag.as_str() {
                "--scenario" => scenario = Some(value),
                "--operations" => operations = value.parse()?,
                "--warmup" => warmup = value.parse()?,
                "--resources" => resources = value.parse()?,
                "--payload-bytes" => payload_bytes = value.parse()?,
                "--allow-disposable-postgres" => allow_disposable_postgres = value.parse()?,
                "--deadline-seconds" => deadline_seconds = value.parse()?,
                _ => return Err("unknown probe argument".into()),
            }
        }
        if !(1..=1_000_000).contains(&operations)
            || warmup > 10_000
            || resources > 256
            || !(1..=16 * 1024 * 1024).contains(&payload_bytes)
            || !(1..=600).contains(&deadline_seconds)
        {
            return Err("probe argument exceeds its declared bound".into());
        }
        Ok(Self {
            scenario: scenario.ok_or("--scenario is required")?,
            operations,
            warmup,
            resources,
            payload_bytes,
            allow_disposable_postgres,
            deadline: Instant::now() + Duration::from_secs(deadline_seconds),
        })
    }

    fn check(&self) -> ProbeResult<()> {
        if Instant::now() >= self.deadline {
            return Err("probe command deadline elapsed".into());
        }
        Ok(())
    }

    fn operation_deadline(&self) -> tokio::time::Instant {
        tokio::time::Instant::from_std(self.deadline.min(Instant::now() + OPERATION_TIMEOUT))
    }
}

/// Sampling is outside the timed interval. These are process observations,
/// not allocation attribution; absent /proc fields stay null on other systems.
fn process_sample() -> Value {
    let memory = std::fs::read_to_string("/proc/self/status").ok();
    let field = |name: &str| -> Option<u64> {
        memory.as_ref()?.lines().find_map(|line| {
            let rest = line.strip_prefix(name)?;
            rest.split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()?
                .checked_mul(1024)
        })
    };
    let cpu = std::fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|stat| {
            let (_, rest) = stat.rsplit_once(") ")?;
            let columns: Vec<_> = rest.split_whitespace().collect();
            Some((
                columns.get(11)?.parse::<u64>().ok()?,
                columns.get(12)?.parse::<u64>().ok()?,
            ))
        });
    json!({
        "rss_bytes": field("VmRSS:"),
        "lifetime_peak_rss_bytes": field("VmHWM:"),
        "rss_anonymous_bytes": field("RssAnon:"),
        "rss_file_bytes": field("RssFile:"),
        "rss_shared_bytes": field("RssShmem:"),
        "user_cpu_ticks": cpu.map(|value| value.0),
        "system_cpu_ticks": cpu.map(|value| value.1),
    })
}

struct Measurement {
    started: Instant,
    before: Value,
}

impl Measurement {
    fn start() -> Self {
        let before = process_sample();
        Self {
            started: Instant::now(),
            before,
        }
    }

    fn finish(self, operations: u64) -> Value {
        let elapsed = self.started.elapsed();
        let after = process_sample();
        json!({
            "completed_operations": operations,
            "elapsed_ns": elapsed.as_nanos(),
            "ns_per_completed_operation": elapsed.as_nanos() as f64 / operations as f64,
            "process_before": self.before,
            "process_after": after,
        })
    }
}

#[derive(Default)]
struct ResourceCounters {
    starts: AtomicU64,
    stops: AtomicU64,
}

struct ProbeResource(Arc<ResourceCounters>);

#[async_trait]
impl Resource for ProbeResource {
    type Handle = u64;

    async fn start(&self, _: &Registry) -> Result<u64, ResourceError> {
        self.0.starts.fetch_add(1, Ordering::Relaxed);
        Ok(42)
    }

    async fn stop(&self, value: Arc<u64>) -> Result<(), ResourceError> {
        if *value != 42 {
            return Err(ResourceError);
        }
        self.0.stops.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn check_resource_counts(counters: &ResourceCounters, expected: u64) -> ProbeResult<()> {
    if counters.starts.load(Ordering::Relaxed) != expected
        || counters.stops.load(Ordering::Relaxed) != expected
    {
        return Err("resource startup/shutdown count mismatch".into());
    }
    Ok(())
}

async fn registry_probe(options: &Options, clone: bool) -> ProbeResult<Value> {
    let setup = Instant::now();
    let counters = Arc::new(ResourceCounters::default());
    let mut graph = ResourceGraph::default();
    graph.set_startup_timeout(OPERATION_TIMEOUT);
    graph.set_shutdown_timeout(CLEANUP_TIMEOUT);
    for index in 0..options.resources {
        graph.add(ResourceSpec::new(
            format!("probe-{index:03}"),
            ProbeResource(counters.clone()),
        ));
    }
    let running = graph.start().await?;
    let registry = running.registry();
    let setup_ns = setup.elapsed().as_nanos();
    let result = (|| {
        let operation = || -> ProbeResult<()> {
            options.check()?;
            if clone {
                let copy = black_box(registry.clone());
                if copy.contains("probe-000") != (options.resources > 0) {
                    return Err("cloned registry lost its resource".into());
                }
                black_box(copy);
            } else {
                let value = black_box(&registry).get::<u64>(black_box("probe-000"));
                let expected = (options.resources > 0).then_some(42);
                if value.as_deref().copied() != expected {
                    return Err("typed registry lookup mismatch".into());
                }
                black_box(value);
            }
            Ok(())
        };
        for _ in 0..options.warmup {
            operation()?;
        }
        let timer = Measurement::start();
        for _ in 0..options.operations {
            operation()?;
        }
        Ok::<_, Box<dyn Error + Send + Sync>>(timer.finish(options.operations))
    })();
    drop(registry);
    let cleanup = Instant::now();
    let failures = running.shutdown().await;
    let cleanup_ns = cleanup.elapsed().as_nanos();
    if !failures.is_empty() {
        return Err("registry resource cleanup failed".into());
    }
    check_resource_counts(&counters, options.resources as u64)?;
    Ok(json!({
        "measurement": result?, "setup_elapsed_ns": setup_ns,
        "cleanup_elapsed_ns": cleanup_ns, "registered_resources": options.resources,
        "operation": if clone { "Registry clone, membership assertion and drop" } else { "typed Registry get, value assertion and Arc drop" },
        "resources_started_and_stopped": options.resources,
    }))
}

async fn router_probe(options: &Options) -> ProbeResult<Value> {
    let setup = Instant::now();
    let counters = Arc::new(ResourceCounters::default());
    let mut api = Api::new("runtime-cost-router");
    for index in 0..options.resources {
        api = api.resource(ResourceSpec::new(
            format!("probe-{index:03}"),
            ProbeResource(counters.clone()),
        ));
    }
    let running = api.build().await?;
    let setup_ns = setup.elapsed().as_nanos();
    let result = (|| {
        if running.resource_reports().len() != options.resources
            || running
                .resource_reports()
                .iter()
                .any(|item| item.status != ResourceStatus::Ready)
        {
            return Err("router resource startup incomplete".into());
        }
        let operation = || -> ProbeResult<()> {
            options.check()?;
            drop(black_box(running.router()));
            Ok(())
        };
        for _ in 0..options.warmup {
            operation()?;
        }
        let timer = Measurement::start();
        for _ in 0..options.operations {
            operation()?;
        }
        Ok::<_, Box<dyn Error + Send + Sync>>(timer.finish(options.operations))
    })();
    let cleanup = Instant::now();
    let stopped = running.shutdown().await;
    let cleanup_ns = cleanup.elapsed().as_nanos();
    stopped?;
    check_resource_counts(&counters, options.resources as u64)?;
    Ok(json!({
        "measurement": result?, "setup_elapsed_ns": setup_ns,
        "cleanup_elapsed_ns": cleanup_ns, "registered_resources": options.resources,
        "operation": "RunningApi::router clone and drop; not an isolated AppState clone measurement",
    }))
}

async fn task_probe(options: &Options) -> ProbeResult<Value> {
    let setup = Instant::now();
    let mut tasks = TaskSupervisor::with_owner("runtime-cost", 1)?;
    let completed_effects = Arc::new(AtomicU64::new(0));
    let setup_ns = setup.elapsed().as_nanos();
    let result = async {
        let mut timer = None;
        for index in 0..options.warmup + options.operations {
            options.check()?;
            if index == options.warmup {
                timer = Some(Measurement::start());
            }
            let effects = completed_effects.clone();
            tasks.spawn_until(
                "increment",
                options.operation_deadline(),
                move |_| async move {
                    effects.fetch_add(1, Ordering::Relaxed);
                    Ok(())
                },
            )?;
            let report = tokio::time::timeout_at(options.operation_deadline(), async {
                loop {
                    let report = tasks.reap();
                    if report.unfinished == 0 {
                        break report;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await?;
            let completions = tasks.take_completions();
            if report.completed != index + 1
                || report.failed != 0
                || report.panicked != 0
                || report.cancelled != 0
                || report.timed_out != 0
                || report.dropped_completions != 0
                || completions.len() != 1
                || completions[0].outcome != apikit::core::TaskOutcome::Completed
            {
                return Err("task was admitted without a successful joined completion".into());
            }
        }
        Ok::<_, Box<dyn Error + Send + Sync>>(
            timer
                .ok_or("missing task timer")?
                .finish(options.operations),
        )
    }
    .await;
    let cleanup = Instant::now();
    let report = tasks.shutdown(CLEANUP_TIMEOUT, CLEANUP_TIMEOUT).await;
    let cleanup_ns = cleanup.elapsed().as_nanos();
    let measured = result?;
    let expected = options.warmup + options.operations;
    if report.completed != expected
        || report.unfinished != 0
        || completed_effects.load(Ordering::Relaxed) != expected
    {
        return Err("task shutdown or completed effect mismatch".into());
    }
    Ok(json!({
        "measurement": measured, "setup_elapsed_ns": setup_ns,
        "cleanup_elapsed_ns": cleanup_ns, "capacity": 1,
        "operation": "spawn_until, atomic callback, cooperative polling, joined completion and detail consumption",
        "outcomes_including_warmup": report,
    }))
}

#[cfg(feature = "jobs")]
async fn jobs_probe(options: &Options) -> ProbeResult<Value> {
    use apikit::jobs::{Job, JobConfig, JobPolicy, JobState, Jobs};

    const INCREMENT: Job<u64, u64> = Job::new("probe-increment");
    let setup = Instant::now();
    let jobs = Jobs::new(JobConfig {
        workers: 1,
        queue_capacity: 1,
        history_capacity: 1,
        max_payload_bytes: 64,
        max_result_bytes: 64,
    })
    .register(
        INCREMENT,
        JobPolicy {
            max_concurrency: 1,
            timeout_ms: 5000,
            attempt_timeout_ms: 5000,
            ..JobPolicy::default()
        },
        |context, value| async move {
            context
                .operation()
                .check()
                .map_err(|_| apikit::jobs::JobFailure::Permanent)?;
            Ok(value + 1)
        },
    );
    let running = Api::new("runtime-cost-jobs").jobs(jobs).build().await?;
    let setup_ns = setup.elapsed().as_nanos();
    let result = async {
        let handle = running.jobs().ok_or("job handle missing")?;
        let mut timer = None;
        for index in 0..options.warmup + options.operations {
            options.check()?;
            if index == options.warmup {
                timer = Some(Measurement::start());
            }
            let job = handle.submit(INCREMENT, index)?;
            let outcome =
                tokio::time::timeout_at(options.operation_deadline(), job.wait(OPERATION_TIMEOUT))
                    .await??;
            if outcome.state != JobState::Succeeded
                || outcome.attempts != 1
                || job.result()? != Some(index + 1)
            {
                return Err("job completion/result assertion failed".into());
            }
        }
        let measured = timer.ok_or("missing job timer")?.finish(options.operations);
        let snapshot = handle.snapshot();
        let expected = options.warmup + options.operations;
        if snapshot.accepted != expected
            || snapshot.completed != expected
            || snapshot.failed != 0
            || snapshot.cancelled != 0
            || snapshot.queued != 0
            || snapshot.running != 0
            || snapshot.retained > 1
        {
            return Err("job aggregate outcome assertion failed".into());
        }
        Ok::<_, Box<dyn Error + Send + Sync>>((measured, snapshot))
    }
    .await;
    let cleanup = Instant::now();
    let stopped = running.shutdown().await;
    let cleanup_ns = cleanup.elapsed().as_nanos();
    stopped?;
    let (measured, snapshot) = result?;
    Ok(json!({
        "measurement": measured, "setup_elapsed_ns": setup_ns,
        "cleanup_elapsed_ns": cleanup_ns, "workers": 1, "queue_capacity": 1,
        "history_capacity": 1,
        "operation": "typed volatile job submit, successful terminal wait and decoded result",
        "outcomes_including_warmup": snapshot,
    }))
}

#[cfg(feature = "events")]
async fn events_probe(options: &Options) -> ProbeResult<Value> {
    use apikit::{
        core::{
            events::{Event, EventEnvelope},
            OperationContext,
        },
        events::{EventBusPolicy, EventHandlerPolicy, LocalEventBusBuilder},
        RequestCancellation,
    };
    use serde::{Deserialize, Serialize};

    #[derive(Serialize, Deserialize)]
    struct ProbeEvent {
        value: u64,
    }
    impl Event for ProbeEvent {
        const NAME: &'static str = "probe.completed";
        const VERSION: u32 = 1;
    }
    let setup = Instant::now();
    let effects = Arc::new(AtomicU64::new(0));
    let observed = effects.clone();
    let bus = LocalEventBusBuilder::new(EventBusPolicy {
        queue_capacity: 1,
        max_event_bytes: 2048,
        max_handlers: 1,
        max_consumers: 1,
    })
    .subscribe::<ProbeEvent, _, _>(
        "probe-handler",
        EventHandlerPolicy::system().timeout(OPERATION_TIMEOUT),
        move |event, context| {
            let observed = observed.clone();
            async move {
                context.operation().check()?;
                if event.payload().value != 42 {
                    return Err(apikit::core::events::EventError::ContractMismatch);
                }
                observed.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
        },
    )?
    .build()?;
    let running = Api::new("runtime-cost-events")
        .events(bus.clone())
        .build()
        .await?;
    let setup_ns = setup.elapsed().as_nanos();
    let result = async {
        let mut timer = None;
        for index in 0..options.warmup + options.operations {
            options.check()?;
            if index == options.warmup {
                timer = Some(Measurement::start());
            }
            let context = OperationContext::new(
                options.operation_deadline(),
                RequestCancellation::new().child_token(),
            );
            let message =
                EventEnvelope::new("runtime-cost", ProbeEvent { value: 42 })?.into_message(2048)?;
            let receipt = bus.publish_message_and_wait(&context, message).await?;
            if receipt.accepted_handlers != 1 || effects.load(Ordering::Relaxed) != index + 1 {
                return Err("event acknowledgement did not match a completed handler".into());
            }
        }
        Ok::<_, Box<dyn Error + Send + Sync>>(
            timer
                .ok_or("missing event timer")?
                .finish(options.operations),
        )
    }
    .await;
    let cleanup = Instant::now();
    let stopped = running.shutdown().await;
    let cleanup_ns = cleanup.elapsed().as_nanos();
    stopped?;
    let measured = result?;
    let snapshot = bus.snapshot();
    let expected = options.warmup + options.operations;
    if snapshot.published != expected
        || snapshot.enqueued != expected
        || snapshot.completed != expected
        || snapshot.rejected != 0
        || snapshot.failed != 0
        || snapshot.timed_out != 0
        || snapshot.cancelled != 0
        || snapshot.pending != 0
        || snapshot.workers != 0
        || !snapshot.closed
    {
        return Err("event drain/completion count assertion failed".into());
    }
    Ok(json!({
        "measurement": measured, "setup_elapsed_ns": setup_ns,
        "cleanup_elapsed_ns": cleanup_ns, "workers": 1, "queue_capacity": 1,
        "operation": "typed envelope encoding, tracked publication and successful local callback acknowledgement",
        "outcomes_including_warmup": snapshot,
    }))
}

#[cfg(feature = "webhooks")]
async fn webhooks_probe(options: &Options) -> ProbeResult<Value> {
    use apikit::{
        core::{
            events::{Event, EventEnvelope},
            secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
            CancellationToken, OperationContext,
        },
        webhooks::{
            InMemoryWebhookDedup, WebhookDelivery, WebhookError, WebhookPolicy, WebhookScope,
            WebhookSigner, WebhookVerifier,
        },
    };
    use serde::{Deserialize, Serialize};

    struct FixtureSecrets;
    #[async_trait]
    impl SecretProvider for FixtureSecrets {
        async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
            if reference.provider() != "fixture" || reference.key() != "webhook" {
                return Err(SecretError::Missing);
            }
            // Public upstream conformance material, already used by the
            // disposable webhook example. It never authenticates a remote peer.
            SecretValue::new("whsec_C2FVsBQIhrscChlQIMV+b5sSYspob7oD".into())
        }
    }

    #[derive(Serialize, Deserialize)]
    struct SignedEvent {
        value: u64,
    }
    impl Event for SignedEvent {
        const NAME: &'static str = "probe.signed";
        const VERSION: u32 = 1;
    }

    let setup = Instant::now();
    let total = options.warmup + options.operations;
    if total > 65_536 {
        return Err("webhooks requires warmup + operations <= 65536 retained records".into());
    }
    let provider: Arc<dyn SecretProvider> = Arc::new(FixtureSecrets);
    let keys = vec![SecretRef::parse("fixture:webhook")?];
    let policy = WebhookPolicy {
        max_body_bytes: 2048,
        max_in_flight: 1,
        timestamp_tolerance: Duration::from_secs(300),
    };
    let signer = WebhookSigner::new(provider.clone(), keys.clone(), policy.clone())?;
    let new_verifier = |capacity| {
        WebhookVerifier::new(
            WebhookScope::new("runtime-probe", "disposable-conformance-key")?,
            provider.clone(),
            keys.clone(),
            policy.clone(),
            InMemoryWebhookDedup::new(capacity, Duration::from_secs(600))?,
        )
    };
    {
        // These checks are outside timing and use a separate one-entry owner.
        // An accepted signature alone never substitutes for body/contract checks.
        let verifier = new_verifier(1)?;
        let event = EventEnvelope::new("runtime-cost", SignedEvent { value: 42 })?;
        let delivery = WebhookDelivery::from_event(&event, policy.max_body_bytes)?;
        let context = OperationContext::new(options.operation_deadline(), CancellationToken::new());
        let headers = signer
            .sign(delivery.id(), delivery.body(), &context)
            .await?;
        let mut tampered = delivery.body().to_vec();
        *tampered.first_mut().ok_or("empty signed event")? ^= 1;
        if !matches!(
            verifier.verify(&headers, &tampered, &context).await,
            Err(WebhookError::Signature)
        ) {
            return Err("webhook tampered body was not rejected".into());
        }
        let mut missing = headers.clone();
        missing.remove("webhook-signature");
        if !matches!(
            verifier.verify(&missing, delivery.body(), &context).await,
            Err(WebhookError::InvalidHeaders)
        ) {
            return Err("webhook missing signature was not rejected".into());
        }
        let verified = verifier.verify(&headers, delivery.body(), &context).await?;
        if verified.event::<SignedEvent>()?.payload().value != 42 {
            return Err("webhook preflight event assertion failed".into());
        }
        verified.complete();
        if !matches!(
            verifier.verify(&headers, delivery.body(), &context).await,
            Err(WebhookError::Duplicate)
        ) {
            return Err("webhook completed duplicate was not rejected".into());
        }
    }
    let verifier = new_verifier(total as usize)?;
    let setup_ns = setup.elapsed().as_nanos();
    let mut timer = None;
    let mut completed = 0;
    for index in 0..total {
        options.check()?;
        if index == options.warmup {
            timer = Some(Measurement::start());
        }
        let context = OperationContext::new(options.operation_deadline(), CancellationToken::new());
        let event = EventEnvelope::new("runtime-cost", SignedEvent { value: index })?;
        let delivery = WebhookDelivery::from_event(&event, policy.max_body_bytes)?;
        let headers = signer
            .sign(delivery.id(), delivery.body(), &context)
            .await?;
        let verified = verifier.verify(&headers, delivery.body(), &context).await?;
        if verified.id() != delivery.id()
            || verified.body() != delivery.body()
            || verified.event::<SignedEvent>()?.payload().value != index
        {
            return Err("webhook signed envelope/result assertion failed".into());
        }
        verified.complete();
        completed += 1;
    }
    let measured = timer
        .ok_or("missing webhook timer")?
        .finish(options.operations);
    let cleanup = Instant::now();
    drop(verifier);
    drop(signer);
    let cleanup_ns = cleanup.elapsed().as_nanos();
    if completed != total {
        return Err("webhook successful completion count mismatch".into());
    }
    Ok(json!({
        "measurement": measured, "setup_elapsed_ns": setup_ns, "cleanup_elapsed_ns": cleanup_ns,
        "operation": "typed envelope encoding, current secret resolution, Standard Webhooks sign/verify, typed decode and local completion",
        "verified_and_completed_including_warmup": completed,
        "preflight": {"tampered_body_rejected": true, "missing_signature_rejected": true, "completed_duplicate_rejected": true},
        "dedup_capacity": total, "dedup_retention_seconds": 600,
        "dedup_scope": "process-local completed records grow from warmup count to warmup + operations; per-claim retained-state scans are included, final owner drop is reported separately; not an isolated cryptographic primitive benchmark",
        "transport": "none; no network request or receiver delivery is measured",
    }))
}

#[cfg(feature = "plugins")]
struct ProbePlugin(Arc<ResourceCounters>);

#[cfg(feature = "plugins")]
impl apikit::plugins::Plugin for ProbePlugin {
    fn manifest(&self) -> apikit::plugins::PluginManifest {
        apikit::plugins::PluginManifest::new("runtime-cost", "1.0.0", ">=0.3.0, <0.4.0")
            .capability(apikit::plugins::PluginCapability::Resource)
    }

    fn register(
        self,
        registration: &mut apikit::plugins::PluginRegistrar,
    ) -> Result<(), apikit::plugins::PluginError> {
        registration.resource(ResourceSpec::new("probe", ProbeResource(self.0)))
    }
}

async fn lifecycle_probe(options: &Options, plugin: bool) -> ProbeResult<Value> {
    let counters = Arc::new(ResourceCounters::default());
    let mut timer = None;
    for index in 0..options.warmup + options.operations {
        options.check()?;
        if index == options.warmup {
            timer = Some(Measurement::start());
        }
        let api = Api::new("runtime-cost-lifecycle");
        let api = if plugin {
            #[cfg(feature = "plugins")]
            {
                api.plugin(ProbePlugin(counters.clone()))
            }
            #[cfg(not(feature = "plugins"))]
            {
                return Err("plugin-lifecycle requires the plugins feature".into());
            }
        } else {
            api.resource(ResourceSpec::new("probe", ProbeResource(counters.clone())))
        };
        let running = api.build().await?;
        let ready = running.resource_reports().len() == 1
            && running.resource_reports()[0].status == ResourceStatus::Ready;
        let stopped = running.shutdown().await;
        stopped?;
        if !ready {
            return Err("lifecycle resource did not become ready".into());
        }
        check_resource_counts(&counters, index + 1)?;
    }
    Ok(json!({
        "measurement": timer.ok_or("missing lifecycle timer")?.finish(options.operations),
        "operation": "Api configuration, validated registration, one real resource start and awaited shutdown",
        "static_plugin_registration": plugin,
        "resources_started_and_stopped_including_warmup": options.warmup + options.operations,
        "scope": "static plugin setup and shared resource lifecycle; no runtime plugin loading or HTTP workload",
    }))
}

#[cfg(feature = "object-storage")]
mod storage_probe {
    use super::*;
    use apikit::{
        core::{
            identity::{
                AuthenticationMethod, IssuerId, Permission, PrincipalContext, PrincipalId,
                SubjectId, TenantId,
            },
            OperationContext,
        },
        object_storage::{
            AdapterPage, ByteStream, Bytes, ObjectDownload, ObjectMetadata, ObjectStorage,
            ObjectStorageAdapter, ObjectStorageResource, PresignOptions, PresignedRequest,
            PutReceipt, StorageError, StoragePolicy, UploadOptions,
        },
        RequestCancellation,
    };
    use futures_util::{stream, StreamExt};
    use std::sync::Mutex;

    const CHUNK: usize = 64 * 1024;
    const PART: usize = 5 * 1024 * 1024;
    static CONTENT: [u8; CHUNK] = [0x5a; CHUNK];

    struct Pending {
        key: String,
        expected: u64,
        received: u64,
        parts: usize,
    }

    #[derive(Default)]
    struct State {
        object: Option<(String, u64)>,
        pending: Option<Pending>,
        committed: u64,
        deleted: u64,
    }

    /// Trusted deterministic sink/source. It validates content while consuming
    /// uploads and regenerates the same bytes lazily; it is not durable storage.
    #[derive(Default)]
    struct SinkSource(Mutex<State>);

    fn body(size: usize) -> ByteStream {
        Box::pin(stream::unfold(size, |remaining| async move {
            if remaining == 0 {
                None
            } else {
                let take = remaining.min(CHUNK);
                Some((
                    Ok(Bytes::from_static(&CONTENT).slice(..take)),
                    remaining - take,
                ))
            }
        }))
    }

    fn valid_bytes(bytes: &[u8]) -> Result<(), StorageError> {
        if bytes.iter().all(|byte| *byte == 0x5a) {
            Ok(())
        } else {
            Err(StorageError::Integrity)
        }
    }

    #[async_trait]
    impl ObjectStorageAdapter for SinkSource {
        async fn put(
            &self,
            key: &str,
            bytes: Bytes,
            options: &UploadOptions,
        ) -> Result<PutReceipt, StorageError> {
            valid_bytes(&bytes)?;
            if bytes.len() as u64 != options.content_length {
                return Err(StorageError::LengthMismatch);
            }
            let mut state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            if state.object.is_some() || state.pending.is_some() {
                return Err(StorageError::AlreadyExists);
            }
            state.object = Some((key.into(), bytes.len() as u64));
            state.committed += 1;
            Ok(PutReceipt::default())
        }
        async fn get(&self, key: &str) -> Result<ObjectDownload, StorageError> {
            let state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            let (stored, size) = state.object.as_ref().ok_or(StorageError::NotFound)?;
            if stored != key {
                return Err(StorageError::NotFound);
            }
            Ok(ObjectDownload {
                metadata: ObjectMetadata::new(key, *size),
                body: body(*size as usize),
            })
        }
        async fn head(&self, key: &str) -> Result<ObjectMetadata, StorageError> {
            let state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            let (stored, size) = state.object.as_ref().ok_or(StorageError::NotFound)?;
            if stored != key {
                return Err(StorageError::NotFound);
            }
            Ok(ObjectMetadata::new(key, *size))
        }
        async fn list(
            &self,
            _: &str,
            _: usize,
            _: Option<&str>,
        ) -> Result<AdapterPage, StorageError> {
            Err(StorageError::Unsupported)
        }
        async fn delete(&self, key: &str) -> Result<(), StorageError> {
            let mut state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            if state
                .object
                .as_ref()
                .is_none_or(|(stored, _)| stored != key)
            {
                return Err(StorageError::NotFound);
            }
            state.object = None;
            state.deleted += 1;
            Ok(())
        }
        async fn begin_multipart(
            &self,
            key: &str,
            options: &UploadOptions,
        ) -> Result<String, StorageError> {
            let mut state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            if state.object.is_some() || state.pending.is_some() {
                return Err(StorageError::AlreadyExists);
            }
            state.pending = Some(Pending {
                key: key.into(),
                expected: options.content_length,
                received: 0,
                parts: 0,
            });
            Ok("probe-upload".into())
        }
        async fn upload_part(
            &self,
            key: &str,
            id: &str,
            index: usize,
            bytes: Bytes,
        ) -> Result<String, StorageError> {
            valid_bytes(&bytes)?;
            let mut state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            let pending = state.pending.as_mut().ok_or(StorageError::NotFound)?;
            if id != "probe-upload"
                || pending.key != key
                || pending.parts != index
                || bytes.len() > PART
            {
                return Err(StorageError::Integrity);
            }
            pending.received += bytes.len() as u64;
            pending.parts += 1;
            if pending.received > pending.expected {
                return Err(StorageError::LengthMismatch);
            }
            Ok(index.to_string())
        }
        async fn complete_multipart(
            &self,
            key: &str,
            id: &str,
            parts: Vec<String>,
        ) -> Result<PutReceipt, StorageError> {
            let mut state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            let pending = state.pending.as_ref().ok_or(StorageError::NotFound)?;
            if id != "probe-upload"
                || pending.key != key
                || pending.parts != parts.len()
                || pending.received != pending.expected
                || parts
                    .iter()
                    .enumerate()
                    .any(|(index, receipt)| receipt != &index.to_string())
            {
                return Err(StorageError::Integrity);
            }
            let received = pending.received;
            state.pending = None;
            state.object = Some((key.into(), received));
            state.committed += 1;
            Ok(PutReceipt::default())
        }
        async fn abort_multipart(&self, key: &str, id: &str) -> Result<(), StorageError> {
            let mut state = self.0.lock().map_err(|_| StorageError::Unavailable)?;
            if id != "probe-upload" || state.pending.as_ref().is_none_or(|value| value.key != key) {
                return Err(StorageError::NotFound);
            }
            state.pending = None;
            Ok(())
        }
        async fn presign(
            &self,
            _: &str,
            _: &PresignOptions,
        ) -> Result<PresignedRequest, StorageError> {
            Err(StorageError::Unsupported)
        }
    }

    pub(super) async fn run(options: &Options) -> ProbeResult<Value> {
        let setup = Instant::now();
        let adapter = Arc::new(SinkSource::default());
        let policy = StoragePolicy {
            namespace: "runtime-cost".into(),
            max_object_bytes: 16 * 1024 * 1024,
            max_upload_bytes: 16 * 1024 * 1024,
            max_download_bytes: 16 * 1024 * 1024,
            max_in_flight: 1,
            max_buffer_bytes: 2 * PART + CHUNK + 64 * 1024,
            part_size: PART,
            max_chunk_bytes: CHUNK,
            max_list_entries: 1,
            max_pending_uploads: 1,
            timeout: OPERATION_TIMEOUT,
            cleanup_timeout: CLEANUP_TIMEOUT,
            ..StoragePolicy::default()
        };
        let principal = PrincipalContext::from_verified(
            PrincipalId::new(IssuerId::new("runtime-cost")?, SubjectId::new("fixture")?),
            Some(TenantId::new("fixture")?),
            [],
            [
                Permission::new("objects:read")?,
                Permission::new("objects:write")?,
                Permission::new("objects:delete")?,
            ],
            AuthenticationMethod::Custom,
            None,
        )?;
        let mut graph = ResourceGraph::default();
        graph.set_startup_timeout(OPERATION_TIMEOUT);
        graph.set_shutdown_timeout(CLEANUP_TIMEOUT);
        graph.add(ResourceSpec::new(
            "storage",
            ObjectStorageResource::new(adapter.clone(), policy),
        ));
        let running = graph.start().await?;
        let registry = running.registry();
        let Some(storage) = registry.get::<ObjectStorage>("storage") else {
            drop(registry);
            let failures = running.shutdown().await;
            return Err(if failures.is_empty() {
                "storage resource missing"
            } else {
                "storage resource missing and shutdown failed"
            }
            .into());
        };
        let setup_ns = setup.elapsed().as_nanos();
        let result = async {
            let mut timer = None;
            for index in 0..options.warmup + options.operations {
                options.check()?;
                if index == options.warmup {
                    timer = Some(Measurement::start());
                }
                let context = OperationContext::new(
                    options.operation_deadline(),
                    RequestCancellation::new().child_token(),
                );
                storage
                    .upload(
                        &principal,
                        "probe.bin",
                        UploadOptions {
                            content_length: options.payload_bytes as u64,
                            content_type: Some("application/octet-stream".into()),
                        },
                        body(options.payload_bytes),
                        &context,
                    )
                    .await?;
                let mut download = storage.download(&principal, "probe.bin", &context).await?;
                if download.metadata.size != options.payload_bytes as u64
                    || download.metadata.key != "probe.bin"
                {
                    return Err("download metadata mismatch".into());
                }
                let mut received = 0;
                while let Some(chunk) = download.body.next().await {
                    let chunk = chunk?;
                    valid_bytes(&chunk)?;
                    received += chunk.len();
                    if received > options.payload_bytes {
                        return Err("download exceeded exact size".into());
                    }
                }
                if received != options.payload_bytes {
                    return Err("download reached an early EOF".into());
                }
                drop(download);
                storage.delete(&principal, "probe.bin", &context).await?;
            }
            Ok::<_, Box<dyn Error + Send + Sync>>(
                timer
                    .ok_or("missing storage timer")?
                    .finish(options.operations),
            )
        }
        .await;
        // A failed integrity check may leave an acknowledged object; remove our
        // one fixture object before closing, while preserving the failed result.
        let cleanup = Instant::now();
        let object_remains = adapter.0.lock().map(|state| state.object.is_some());
        let delete_result = match object_remains {
            Ok(true) => {
                let context = OperationContext::new(
                    tokio::time::Instant::now() + CLEANUP_TIMEOUT,
                    RequestCancellation::new().child_token(),
                );
                storage.delete(&principal, "probe.bin", &context).await
            }
            Ok(false) => Ok(()),
            Err(_) => Err(StorageError::Unavailable),
        };
        drop(registry);
        let failures = running.shutdown().await;
        let cleanup_ns = cleanup.elapsed().as_nanos();
        if !failures.is_empty() {
            return Err("storage resource shutdown failed".into());
        }
        delete_result?;
        let measured = result?;
        let snapshot = storage.snapshot();
        let expected = options.warmup + options.operations;
        let state = adapter.0.lock().map_err(|_| "fixture lock poisoned")?;
        if snapshot.active_operations != 0
            || snapshot.reserved_buffer_bytes != 0
            || snapshot.pending_multipart_uploads != 0
            || snapshot.cleanup_failures != 0
            || snapshot.unknown_multipart_outcomes != 0
            || !snapshot.closed
            || snapshot.uploaded_bytes != expected * options.payload_bytes as u64
            || snapshot.downloaded_bytes != expected * options.payload_bytes as u64
            || state.object.is_some()
            || state.pending.is_some()
            || state.committed != expected
            || state.deleted != expected
        {
            return Err("storage byte accounting or cleanup assertion failed".into());
        }
        Ok(json!({
            "measurement": measured, "setup_elapsed_ns": setup_ns, "cleanup_elapsed_ns": cleanup_ns,
            "operation": "managed upload commit, full verified download through EOF and acknowledged deletion",
            "payload_bytes": options.payload_bytes, "source_chunk_bytes": CHUNK,
            "part_bytes": PART, "multipart": options.payload_bytes > PART,
            "provider": "bounded deterministic metadata-only sink/source; no S3, network or durability claim",
            "outcomes_including_warmup": snapshot,
        }))
    }
}

#[cfg(feature = "outbox-postgres")]
mod outbox_probe {
    use super::*;
    use apikit::{
        core::{
            events::{Event, EventEnvelope},
            CancellationToken, OperationContext, ResourceKey,
        },
        integrations::{
            fixtures::{DisposableScope, PostgresFixture, PostgresFixtureHandle},
            sql::{sqlx, transaction_postgres_typed, MigrationApproval, PoolBudget, Postgres},
            OperationBudget,
        },
        outbox::{
            postgres::{PostgresOutbox, PostgresOutboxResource},
            Acknowledgement, ClaimRequest, DeliveryOutcome, OutboxError, OutboxRecord, OutboxRetry,
            OutboxState, OutboxStore, Settlement, StageReceipt,
        },
    };
    use serde::{Deserialize, Serialize};
    use sqlx::{ConnectOptions, Connection};

    const ROOT_POOL: &str = "runtime-probe-database";
    const SCOPED_POOL: ResourceKey<sqlx::PgPool> = ResourceKey::new("runtime-probe-scoped-pool");
    const FIXTURE: ResourceKey<PostgresFixtureHandle> =
        ResourceKey::new("runtime-probe-fixture-ready");
    const STORE: ResourceKey<PostgresOutbox> = ResourceKey::new("runtime-probe-outbox");
    const NAMESPACE: &str = "runtime-cost";
    const DESTINATION: &str = "local-durable-receipt";
    const SESSION_LIMITS: &str = "SELECT pg_catalog.set_config('statement_timeout', '5000', false), pg_catalog.set_config('lock_timeout', '2000', false), pg_catalog.set_config('idle_in_transaction_session_timeout', '5000', false), pg_catalog.set_config('synchronous_commit', 'on', false)";

    // Native SQLx owns at most three scoped connections. The fixture owner has
    // one additional root connection; no dispatcher or background consumer runs.
    struct ScopedPool;

    #[async_trait]
    impl Resource for ScopedPool {
        type Handle = sqlx::PgPool;

        async fn start(&self, registry: &Registry) -> Result<Self::Handle, ResourceError> {
            let parent = registry
                .get::<sqlx::PgPool>(ROOT_POOL)
                .ok_or(ResourceError)?;
            let fixture = FIXTURE.require(registry)?;
            let search_path = format!("\"{}\",pg_catalog", fixture.schema());
            sqlx::postgres::PgPoolOptions::new()
                .max_connections(3)
                .acquire_timeout(OPERATION_TIMEOUT)
                .after_connect(move |connection, _| {
                    let search_path = search_path.clone();
                    Box::pin(async move {
                        sqlx::query(SESSION_LIMITS)
                            .execute(&mut *connection)
                            .await?;
                        sqlx::query("SELECT pg_catalog.set_config('search_path', $1, false)")
                            .bind(search_path)
                            .execute(connection)
                            .await?;
                        Ok(())
                    })
                })
                .connect_with(parent.connect_options().as_ref().clone())
                .await
                .map_err(|_| ResourceError)
        }

        async fn stop(&self, pool: Arc<Self::Handle>) -> Result<(), ResourceError> {
            pool.close().await;
            Ok(())
        }
    }

    #[derive(Serialize, Deserialize)]
    struct BusinessCreated {
        id: i64,
    }

    impl Event for BusinessCreated {
        const NAME: &'static str = "probe.business.created";
        const VERSION: u32 = 1;
    }

    async fn verify_schema_absent(
        connection_options: &sqlx::postgres::PgConnectOptions,
        schema: &str,
    ) -> ProbeResult<()> {
        // This fresh connection is opened only after all graph pools closed.
        // The read-only check is parameterized; it never adopts or drops schemas.
        let mut connection = tokio::time::timeout(
            CLEANUP_TIMEOUT,
            sqlx::PgConnection::connect_with(connection_options),
        )
        .await
        .map_err(|_| "PostgreSQL cleanup verification connection deadline elapsed")?
        .map_err(|_| "PostgreSQL cleanup verification connection failed")?;
        let checked = tokio::time::timeout(
            CLEANUP_TIMEOUT,
            sqlx::query_scalar::<_, bool>(
                "SELECT NOT EXISTS (SELECT 1 FROM pg_catalog.pg_namespace WHERE nspname = $1)",
            )
            .bind(schema)
            .fetch_one(&mut connection),
        )
        .await;
        let closed = tokio::time::timeout(CLEANUP_TIMEOUT, connection.close()).await;
        closed
            .map_err(|_| "PostgreSQL cleanup verification connection close timed out")?
            .map_err(|_| "PostgreSQL cleanup verification connection close failed")?;
        let absent = checked
            .map_err(|_| "PostgreSQL schema cleanup verification deadline elapsed")?
            .map_err(|_| "PostgreSQL schema cleanup verification failed")?;
        if !absent {
            return Err("owned PostgreSQL fixture schema remains after awaited cleanup".into());
        }
        Ok(())
    }

    pub async fn run(options: &Options) -> ProbeResult<Value> {
        if !options.allow_disposable_postgres {
            return Err("outbox-postgres requires --allow-disposable-postgres true for an owned disposable loopback database".into());
        }
        let total = options.warmup + options.operations;
        if total > 10_000 {
            return Err(
                "outbox-postgres warmup plus measured operations must not exceed 10000".into(),
            );
        }
        let connection_options = std::env::var("APIKIT_RUNTIME_COST_PG_URL")
            .map_err(|_| "APIKIT_RUNTIME_COST_PG_URL is required for outbox-postgres")?
            .parse::<sqlx::postgres::PgConnectOptions>()
            .map_err(|_| "invalid PostgreSQL fixture connection options")?
            .disable_statement_logging();
        let host = connection_options
            .get_host()
            .trim_start_matches('[')
            .trim_end_matches(']');
        if !host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
        {
            return Err("outbox-postgres requires a literal loopback IP address".into());
        }
        options.check()?;
        let setup = Instant::now();
        let scope = DisposableScope::new();
        let schema = scope.name().to_owned();
        let mut graph = ResourceGraph::default();
        graph.set_parallelism(1);
        graph.set_startup_timeout(
            options
                .deadline
                .saturating_duration_since(Instant::now())
                .min(OPERATION_TIMEOUT),
        );
        graph.set_shutdown_timeout(CLEANUP_TIMEOUT);
        graph.add(ResourceSpec::new(
            ROOT_POOL,
            Postgres::from_options(
                connection_options.clone(),
                PoolBudget {
                    max_connections: 1,
                    acquire_timeout: OPERATION_TIMEOUT,
                    ..PoolBudget::default()
                },
            )
            .allow_unencrypted_test_connection()
            .with_pool_options(|pool| {
                pool.after_connect(|connection, _| {
                    Box::pin(async move {
                        sqlx::query(SESSION_LIMITS).execute(connection).await?;
                        Ok(())
                    })
                })
            }),
        ));
        let (owner, ready) = PostgresFixture::new(ROOT_POOL, scope)
            .acknowledge_disposable_database()
            .setup_sql("CREATE TABLE business (id BIGINT PRIMARY KEY, event_id TEXT NOT NULL UNIQUE)")
            .setup_sql("CREATE TABLE receipts (event_id TEXT PRIMARY KEY, business_id BIGINT NOT NULL REFERENCES business(id))")
            .resources("runtime-probe-fixture-owner", FIXTURE.name());
        graph.add(owner);
        graph.add(ready);
        graph.add(
            ResourceSpec::new(SCOPED_POOL.name(), ScopedPool)
                .depends_on_key(&FIXTURE)
                .depends_on(ROOT_POOL),
        );
        graph.add(
            ResourceSpec::new(
                STORE.name(),
                PostgresOutboxResource::new(SCOPED_POOL, NAMESPACE, total as u32)?,
            )
            .depends_on_key(&SCOPED_POOL),
        );
        let running = match graph.start().await {
            Ok(running) => running,
            Err(_) => {
                // ResourceGraph awaits rollback of already started owners.
                // Do not report a successful run when rollback is uncertain.
                verify_schema_absent(&connection_options, &schema).await?;
                return Err(
                    "PostgreSQL fixture resource startup failed; no performance result".into(),
                );
            }
        };
        let registry = running.registry();
        let result = async {
            let pool = SCOPED_POOL.require(&registry)?;
            let store = STORE.require(&registry)?;
            let context = OperationContext::new(options.operation_deadline(), CancellationToken::new());
            let settings: (String, String, String, String) = context.run(
                sqlx::query_as("SELECT current_setting('server_version'), current_setting('fsync'), current_setting('synchronous_commit'), current_setting('full_page_writes')")
                    .fetch_one(pool.as_ref()),
            ).await?.map_err(|_| "PostgreSQL durability settings query failed")?;
            if settings.1 != "on" || settings.2 != "on" || settings.3 != "on" {
                return Err("outbox-postgres requires fsync, synchronous_commit and full_page_writes enabled".into());
            }
            store.install(&context, MigrationApproval::reviewed_target_and_migrations()).await?;
            let setup_ns = setup.elapsed().as_nanos();
            let request = ClaimRequest { destination: DESTINATION.into(), limit: 1, lease_duration: OPERATION_TIMEOUT };
            let acknowledged = DeliveryOutcome::Acknowledged(Acknowledgement::DurablyAccepted);
            let mut timer = None;
            let mut phase_ns = [0_u128; 5];
            for index in 0..total {
                options.check()?;
                if index == options.warmup {
                    timer = Some(Measurement::start());
                }
                let started = Instant::now();
                let context = OperationContext::new(options.operation_deadline(), CancellationToken::new());
                let budget = OperationBudget::from_context(&context);
                let id = index as i64 + 1;
                let event = EventEnvelope::new("runtime-cost", BusinessCreated { id })?;
                let event_id = event.id().to_owned();
                let record = OutboxRecord::new(DESTINATION, &event, OutboxRetry::once())?;
                let key = record.key().clone();
                store.transaction(&budget, move |mut transaction| Box::pin(async move {
                    let inserted = sqlx::query("INSERT INTO business(id, event_id) VALUES ($1, $2)")
                        .bind(id).bind(event_id).execute(transaction.connection()).await
                        .map_err(|_| OutboxError::Storage)?;
                    if inserted.rows_affected() != 1 || transaction.stage(&record).await? != StageReceipt::Staged {
                        return Err(OutboxError::Conflict);
                    }
                    Ok::<_, OutboxError>(())
                })).await.map_err(|_| "business/outbox transaction was not confirmed; no automatic retry")?;
                let producer_ns = started.elapsed().as_nanos();

                let started = Instant::now();
                let mut leases = store.claim(&context, &request).await?;
                if leases.len() != 1 {
                    return Err("outbox claim did not return exactly the committed record".into());
                }
                let lease = leases.pop().ok_or("outbox claim missing lease")?;
                if lease.record.key() != &key || lease.attempt != 1 || lease.fencing_token != 1
                    || lease.record.event().decode::<BusinessCreated>()?.payload().id != id {
                    return Err("outbox claim identity, attempt, fence or envelope mismatch".into());
                }
                let claim_ns = started.elapsed().as_nanos();

                let started = Instant::now();
                let received_id = key.event_id().to_owned();
                transaction_postgres_typed(pool.as_ref(), &budget, move |connection| Box::pin(async move {
                    let inserted = sqlx::query("INSERT INTO receipts(event_id, business_id) SELECT event_id, id FROM business WHERE id = $1 AND event_id = $2")
                        .bind(id).bind(received_id).execute(connection).await
                        .map_err(|_| OutboxError::Storage)?;
                    if inserted.rows_affected() != 1 { return Err(OutboxError::Conflict); }
                    Ok::<_, OutboxError>(())
                })).await.map_err(|_| "local receiver receipt transaction was not confirmed; no automatic retry")?;
                let receipt_ns = started.elapsed().as_nanos();

                let started = Instant::now();
                if store.settle(&context, &lease, acknowledged).await? != Settlement::Delivered {
                    return Err("outbox settlement was not durably delivered".into());
                }
                let settlement_ns = started.elapsed().as_nanos();

                let started = Instant::now();
                let status = store.get(&context, &key).await?.ok_or("settled outbox record missing")?;
                if status.key != key || status.state != OutboxState::Delivered || status.attempts != 1
                    || status.last_fencing_token != lease.fencing_token || status.last_outcome != Some(acknowledged)
                    || status.lease_expires_at_unix_ms.is_some() || status.next_attempt_unix_ms.is_some()
                    || status.had_unknown_outcome {
                    return Err("durable outbox status readback mismatch".into());
                }
                let readback_ns = started.elapsed().as_nanos();
                if index >= options.warmup {
                    for (sum, value) in phase_ns.iter_mut().zip([producer_ns, claim_ns, receipt_ns, settlement_ns, readback_ns]) {
                        *sum += value;
                    }
                }
            }
            let measured = timer.ok_or("missing outbox timer")?.finish(options.operations);
            let context = OperationContext::new(options.operation_deadline(), CancellationToken::new());
            let counts: (i64, i64, i64, i64, i64) = context.run(sqlx::query_as(
                "SELECT (SELECT count(*) FROM business), (SELECT count(*) FROM receipts r JOIN business b ON r.business_id = b.id AND r.event_id = b.event_id), (SELECT count(*) FROM apikit_outbox_records_v1 WHERE namespace = $1 AND state = 'delivered'), (SELECT retained_records FROM apikit_outbox_namespaces_v1 WHERE namespace = $1), (SELECT count(*) FROM apikit_outbox_records_v1 WHERE namespace = $1 AND state <> 'delivered')"
            ).bind(NAMESPACE).fetch_one(pool.as_ref())).await?.map_err(|_| "PostgreSQL final durable counts query failed")?;
            let expected = total as i64;
            if counts != (expected, expected, expected, expected, 0) {
                return Err("PostgreSQL business/receiver/outbox durable counts mismatch".into());
            }
            Ok::<_, Box<dyn Error + Send + Sync>>(json!({
                "measurement": measured, "setup_elapsed_ns": setup_ns,
                "operation": "native PostgreSQL business+outbox transaction, claim/fence, local durable receiver transaction, fenced settlement and status readback",
                "server": {"version": settings.0, "fsync": settings.1, "synchronous_commit": settings.2, "full_page_writes": settings.3},
                "completed_including_warmup": {"business_rows": counts.0, "verified_receiver_receipts": counts.1, "delivered_outbox_rows": counts.2, "retained_outbox_rows": counts.3, "nonterminal_or_failed_rows": counts.4},
                "measured_phase_wall_ns": {"producer_transaction_and_envelope": phase_ns[0], "claim_and_envelope_assertion": phase_ns[1], "local_receiver_receipt_transaction": phase_ns[2], "settlement": phase_ns[3], "status_readback_and_assertions": phase_ns[4]},
                "phase_scope": "observed client wall time including PostgreSQL execution and loopback round trips; totals exclude inter-phase timer bookkeeping; not CPU attribution",
                "cpu_scope": "probe process only; PostgreSQL server CPU and memory are excluded from process samples",
                "connection_limit": 4, "claim_batch": 1, "maximum_total_records": 10000,
                "retention_scope": "business, receiver and delivered outbox rows grow from warmup count to total; owned schema is removed after measurement",
                "delivery_scope": "adapter transaction/claim/settlement and committed same-database receiver ledger; no dispatcher, remote receiver, transport or crash-recovery result",
                "disposable_loopback_explicitly_authorized": true,
            }))
        }.await;
        drop(registry);
        let cleanup = Instant::now();
        let failures = running.shutdown().await;
        // Always attempt the read-only verification, even when shutdown reports
        // an error. Cleanup failures suppress performance success JSON.
        let absent = verify_schema_absent(&connection_options, &schema).await;
        let cleanup_ns = cleanup.elapsed().as_nanos();
        if !failures.is_empty() {
            return Err("PostgreSQL owned fixture shutdown failed; no performance result".into());
        }
        absent?;
        let mut observation = result?;
        observation["cleanup_elapsed_ns"] = json!(cleanup_ns);
        observation["owned_schema"] = json!(schema);
        observation["owned_schema_absent_after_shutdown"] = json!(true);
        Ok(observation)
    }
}

async fn dispatch(options: &Options) -> ProbeResult<Value> {
    match options.scenario.as_str() {
        "registry-lookup" => registry_probe(options, false).await,
        "registry-clone" => registry_probe(options, true).await,
        "router-clone" => router_probe(options).await,
        "tasks" => task_probe(options).await,
        "resource-lifecycle" => lifecycle_probe(options, false).await,
        "plugin-lifecycle" => lifecycle_probe(options, true).await,
        #[cfg(feature = "jobs")]
        "jobs" => jobs_probe(options).await,
        #[cfg(feature = "events")]
        "events" => events_probe(options).await,
        #[cfg(feature = "webhooks")]
        "webhooks" => webhooks_probe(options).await,
        #[cfg(feature = "object-storage")]
        "storage" => storage_probe::run(options).await,
        #[cfg(feature = "outbox-postgres")]
        "outbox-postgres" => outbox_probe::run(options).await,
        _ => Err("unknown scenario or its required Cargo feature is disabled".into()),
    }
}

fn main() -> ProbeResult<()> {
    let options = Options::parse()?;
    let ticks_per_second = std::process::Command::new("getconf")
        .arg("CLK_TCK")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|value| value.trim().parse::<u64>().ok());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let observation = runtime.block_on(dispatch(&options))?;
    println!(
        "{}",
        serde_json::to_string(&json!({
            "schema_version": 1, "measurement_contract": "apikit-owned-runtime-probe-v1",
        "scenario": options.scenario, "operations": options.operations, "warmup_operations": options.warmup,
        "payload_bytes_requested": options.payload_bytes,
        "postgres_fixture_opt_in": options.allow_disposable_postgres,
            "runtime": "Tokio current-thread, one in-flight operation, no network listener",
        "timed_loop_scope": "includes operation deadline checks and result assertions; warmup, process sampling and final cleanup are outside timing except lifecycle scenarios",
            "comparison_lane": "descriptive previous-APIKit revision or explicitly named configuration comparison",
            "direct_axum_target_acceptance": "not_applicable",
            "production_acceptance": "unverified",
            "cpu_ticks_per_second": ticks_per_second,
        "cpu_scope": "coarse process ticks including process-sample overhead; short zero-tick runs do not establish CPU cost",
        "feature_scope": {"jobs": cfg!(feature = "jobs"), "events": cfg!(feature = "events"), "webhooks": cfg!(feature = "webhooks"), "plugins": cfg!(feature = "plugins"), "object_storage": cfg!(feature = "object-storage"), "outbox_postgres": cfg!(feature = "outbox-postgres")},
            "excluded": ["complete outbox dispatcher or remote receiver delivery", "remote S3 behavior", "gRPC/realtime transport", "maximum throughput", "whole-product target acceptance"],
            "observation": observation,
        }))?
    );
    Ok(())
}
