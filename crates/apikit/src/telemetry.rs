//! Explicit observability adapters. These install no HTTP endpoint, provider,
//! exporter, background worker or global tracing subscriber.
//!
//! Metric registration is a bounded deployment-time catalog. The application
//! decides who can scrape metrics and owns SDK exporter capacity/shutdown.
pub use apikit_core::metrics::*;
#[cfg(feature = "opentelemetry")]
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard},
};

/// Prometheus 0.0.4 exposition from a coherent-per-series cumulative snapshot.
/// Calling `render` twice never records a measurement or resets a counter.
#[cfg(feature = "prometheus")]
#[derive(Clone, Debug)]
pub struct PrometheusExporter {
    metrics: Metrics,
}
#[cfg(feature = "prometheus")]
impl PrometheusExporter {
    pub const CONTENT_TYPE: &'static str = "text/plain; version=0.0.4; charset=utf-8";

    pub fn new(metrics: Metrics) -> Self {
        Self { metrics }
    }

    pub fn render(&self) -> String {
        use std::fmt::Write;
        let snapshot = self.metrics.snapshot();
        let definitions = [
            ("apikit_operation_started_total", "counter", "Operations started since registry creation."),
            ("apikit_operation_completed_total", "counter", "Completed operations by fixed outcome."),
            ("apikit_operation_active", "gauge", "Operations whose observation guard remains active."),
            ("apikit_operation_errors_total", "counter", "Server, deadline, rejection and dependency failures."),
            ("apikit_operation_error_ratio", "gauge", "Cumulative error fraction; use counter rates for windowed ratios."),
            ("apikit_operation_duration_seconds", "histogram", "Observed operation duration in seconds."),
            ("apikit_operation_latency_upper_bound_seconds", "gauge", "Cumulative bucket upper-bound estimates, not exact quantiles."),
            ("apikit_pool_connections", "gauge", "Last explicit native pool sample by fixed state."),
            ("apikit_pool_waiting_known", "gauge", "Whether the current sample contains a native waiter measurement."),
            ("apikit_cache_events_total", "counter", "Explicit cache observations by fixed event."),
            ("apikit_resilience_events_total", "counter", "Explicit resilience observations by fixed event."),
            ("apikit_resilience_capacity", "gauge", "Last configured dependency capacity sample."),
            ("apikit_resilience_available", "gauge", "Last available dependency capacity sample."),
            ("apikit_resilience_closed", "gauge", "Last manager admission closed state."),
            ("apikit_resilience_circuit_state", "gauge", "Disabled=0, closed=1, open=2, half-open=3."),
            ("apikit_resource_state", "gauge", "Registered=0, starting=1, ready=2, degraded=3, failed=4, stopping=5, stopped=6, unhealthy=7, dependency-unavailable=8, recovering=9, stop-failed=10."),
            ("apikit_resource_transitions_total", "counter", "Observed state changes after the initial resource sample."),
            ("apikit_live_receivers", "gauge", "Followers of the live streams of one name."),
            ("apikit_live_feeds", "gauge", "Open live streams of one name."),
            ("apikit_live_kept", "gauge", "Events and bytes kept for followers that are behind or return."),
            ("apikit_live_pending", "gauge", "Events and bytes the slowest follower has not been sent."),
            ("apikit_live_events_total", "counter", "Published, delivered and skipped events."),
            ("apikit_live_ended_total", "counter", "Ended followers by fixed reason."),
            ("apikit_metric_sink_failures_total", "counter", "Rejected or unwinding custom metric sink calls."),
        ];
        let mut groups = std::collections::BTreeMap::<&'static str, String>::new();
        macro_rules! sample {
            ($family:literal, $($arguments:tt)*) => {{
                let _ = writeln!(groups.entry($family).or_default(), $($arguments)*);
            }};
        }
        sample!(
            "apikit_metric_sink_failures_total",
            "apikit_metric_sink_failures_total {}",
            snapshot.sink_failures
        );
        for operation in snapshot.operations {
            // Names were validated once at registration: no quote, backslash,
            // newline or arbitrary runtime values can appear in these labels.
            let labels = format!(
                "kind=\"{}\",name=\"{}\"",
                operation.kind.as_str(),
                operation.name
            );
            sample!(
                "apikit_operation_started_total",
                "apikit_operation_started_total{{{labels}}} {}",
                operation.started
            );
            sample!(
                "apikit_operation_active",
                "apikit_operation_active{{{labels}}} {}",
                operation.active
            );
            sample!(
                "apikit_operation_errors_total",
                "apikit_operation_errors_total{{{labels}}} {}",
                operation.errors
            );
            if let Some(ratio) = operation.error_ratio() {
                sample!(
                    "apikit_operation_error_ratio",
                    "apikit_operation_error_ratio{{{labels}}} {ratio}"
                );
            }
            for outcome in OperationOutcome::ALL {
                sample!(
                    "apikit_operation_completed_total",
                    "apikit_operation_completed_total{{{labels},outcome=\"{}\"}} {}",
                    outcome.as_str(),
                    operation.outcome_count(outcome)
                );
            }
            for (index, count) in operation.latency.cumulative_buckets.iter().enumerate() {
                let bound = operation
                    .latency
                    .bounds_seconds
                    .get(index)
                    .map_or_else(|| "+Inf".to_string(), |bound| bound.to_string());
                sample!(
                    "apikit_operation_duration_seconds",
                    "apikit_operation_duration_seconds_bucket{{{labels},le=\"{bound}\"}} {count}"
                );
            }
            sample!(
                "apikit_operation_duration_seconds",
                "apikit_operation_duration_seconds_sum{{{labels}}} {}",
                operation.latency.sum_seconds
            );
            sample!(
                "apikit_operation_duration_seconds",
                "apikit_operation_duration_seconds_count{{{labels}}} {}",
                operation.latency.count
            );
            for quantile in [0.50, 0.95, 0.99] {
                if let Some(value) = operation.latency.quantile_upper_bound(quantile) {
                    sample!("apikit_operation_latency_upper_bound_seconds", "apikit_operation_latency_upper_bound_seconds{{{labels},quantile=\"{quantile}\"}} {value}");
                }
            }
            if let Some(pool) = operation.pool {
                sample!(
                    "apikit_pool_waiting_known",
                    "apikit_pool_waiting_known{{{labels}}} {}",
                    u8::from(pool.waiting.is_some())
                );
                for (state, value) in [
                    ("capacity", pool.capacity),
                    ("connections", pool.connections),
                    ("idle", pool.idle),
                ] {
                    sample!(
                        "apikit_pool_connections",
                        "apikit_pool_connections{{{labels},state=\"{state}\"}} {value}"
                    );
                }
                if let Some(waiting) = pool.waiting {
                    sample!(
                        "apikit_pool_connections",
                        "apikit_pool_connections{{{labels},state=\"waiting\"}} {waiting}"
                    );
                }
            }
            if operation.kind == OperationKind::Cache {
                for event in CacheEvent::ALL {
                    sample!(
                        "apikit_cache_events_total",
                        "apikit_cache_events_total{{{labels},event=\"{}\"}} {}",
                        event.as_str(),
                        operation.cache_events[event as usize]
                    );
                }
            }
            if operation.kind == OperationKind::Resilience {
                for event in ResilienceEvent::ALL {
                    sample!(
                        "apikit_resilience_events_total",
                        "apikit_resilience_events_total{{{labels},event=\"{}\"}} {}",
                        event.as_str(),
                        operation.resilience_events[event as usize]
                    );
                }
            }
            if let Some(sample) = operation.resilience_state {
                sample!(
                    "apikit_resilience_capacity",
                    "apikit_resilience_capacity{{{labels}}} {}",
                    sample.capacity
                );
                sample!(
                    "apikit_resilience_available",
                    "apikit_resilience_available{{{labels}}} {}",
                    sample.available
                );
                sample!(
                    "apikit_resilience_closed",
                    "apikit_resilience_closed{{{labels}}} {}",
                    u8::from(sample.closed)
                );
                sample!(
                    "apikit_resilience_circuit_state",
                    "apikit_resilience_circuit_state{{{labels}}} {}",
                    sample.circuit as u8
                );
            }
            if let Some(live) = operation.live {
                sample!(
                    "apikit_live_receivers",
                    "apikit_live_receivers{{{labels}}} {}",
                    live.receivers
                );
                sample!(
                    "apikit_live_feeds",
                    "apikit_live_feeds{{{labels}}} {}",
                    live.feeds
                );
                for (unit, kept, pending) in [
                    ("events", live.kept_events, live.pending_events),
                    ("bytes", live.kept_bytes, live.pending_bytes),
                ] {
                    sample!(
                        "apikit_live_kept",
                        "apikit_live_kept{{{labels},unit=\"{unit}\"}} {kept}"
                    );
                    sample!(
                        "apikit_live_pending",
                        "apikit_live_pending{{{labels},unit=\"{unit}\"}} {pending}"
                    );
                }
                for (event, count) in live_events(&live) {
                    sample!(
                        "apikit_live_events_total",
                        "apikit_live_events_total{{{labels},event=\"{event}\"}} {count}"
                    );
                }
                for end in LiveEnd::ALL {
                    sample!(
                        "apikit_live_ended_total",
                        "apikit_live_ended_total{{{labels},reason=\"{}\"}} {}",
                        end.as_str(),
                        live.ended[end as usize]
                    );
                }
            }
            if let Some(state) = operation.resource_state {
                sample!(
                    "apikit_resource_state",
                    "apikit_resource_state{{{labels}}} {}",
                    state as u8
                );
                sample!(
                    "apikit_resource_transitions_total",
                    "apikit_resource_transitions_total{{{labels}}} {}",
                    operation.resource_transitions
                );
            }
        }
        let mut output = String::new();
        for (name, kind, help) in definitions {
            let _ = writeln!(output, "# HELP {name} {help}\n# TYPE {name} {kind}");
            if let Some(samples) = groups.remove(name) {
                output.push_str(&samples);
            }
        }
        output
    }
}

#[cfg(any(feature = "prometheus", feature = "opentelemetry"))]
fn live_events(live: &LiveSample) -> [(&'static str, u64); 3] {
    [
        ("published", live.published),
        ("delivered", live.delivered),
        ("skipped", live.skipped),
    ]
}

/// Native OpenTelemetry API instruments. The supplied Meter comes from the
/// application's provider; APIKit does not construct an SDK or exporter.
/// Gauge publication rejects stale revisions. At most 4096 named sample slots
/// retain one latest pending value each; callbacks run outside all locks. A
/// sustained reentrant publisher is bounded to eight drain passes per call and
/// reports a visible sink failure if another pending sample must await a later
/// call. Resource transition counters are not coalesced with state gauges.
/// `apikit.pool.waiting.known=0` invalidates any older waiting gauge retained by
/// the SDK; absence of native waiter data never fabricates a zero count.
#[cfg(feature = "opentelemetry")]
pub struct OpenTelemetryMetrics {
    started: opentelemetry::metrics::Counter<u64>,
    completed: opentelemetry::metrics::Counter<u64>,
    active: opentelemetry::metrics::UpDownCounter<i64>,
    errors: opentelemetry::metrics::Counter<u64>,
    duration: opentelemetry::metrics::Histogram<f64>,
    pool: opentelemetry::metrics::Gauge<u64>,
    pool_waiting_known: opentelemetry::metrics::Gauge<u64>,
    cache: opentelemetry::metrics::Counter<u64>,
    resilience: opentelemetry::metrics::Counter<u64>,
    resilience_capacity: opentelemetry::metrics::Gauge<u64>,
    resilience_available: opentelemetry::metrics::Gauge<u64>,
    circuit: opentelemetry::metrics::Gauge<u64>,
    closed: opentelemetry::metrics::Gauge<u64>,
    resource: opentelemetry::metrics::Gauge<u64>,
    resource_transitions: opentelemetry::metrics::Counter<u64>,
    live: opentelemetry::metrics::Gauge<u64>,
    live_events: opentelemetry::metrics::Counter<u64>,
    live_ended: opentelemetry::metrics::Counter<u64>,
    samples: Mutex<BTreeMap<(OperationKind, String), Arc<GaugeSlot>>>,
}
#[cfg(feature = "opentelemetry")]
impl OpenTelemetryMetrics {
    pub fn new(meter: opentelemetry::metrics::Meter) -> Self {
        Self {
            started: meter.u64_counter("apikit.operation.started").build(),
            completed: meter.u64_counter("apikit.operation.completed").build(),
            active: meter.i64_up_down_counter("apikit.operation.active").build(),
            errors: meter.u64_counter("apikit.operation.errors").build(),
            duration: meter
                .f64_histogram("apikit.operation.duration")
                .with_unit("s")
                .with_boundaries(LATENCY_BUCKETS_SECONDS.to_vec())
                .build(),
            pool: meter.u64_gauge("apikit.pool.connections").build(),
            pool_waiting_known: meter.u64_gauge("apikit.pool.waiting.known").build(),
            cache: meter.u64_counter("apikit.cache.events").build(),
            resilience: meter.u64_counter("apikit.resilience.events").build(),
            resilience_capacity: meter.u64_gauge("apikit.resilience.capacity").build(),
            resilience_available: meter.u64_gauge("apikit.resilience.available").build(),
            circuit: meter.u64_gauge("apikit.resilience.circuit.state").build(),
            closed: meter.u64_gauge("apikit.resilience.closed").build(),
            resource: meter.u64_gauge("apikit.resource.state").build(),
            resource_transitions: meter.u64_counter("apikit.resource.transitions").build(),
            live: meter.u64_gauge("apikit.live.state").build(),
            live_events: meter.u64_counter("apikit.live.events").build(),
            live_ended: meter.u64_counter("apikit.live.ended").build(),
            samples: Mutex::new(BTreeMap::new()),
        }
    }
}
#[cfg(feature = "opentelemetry")]
impl MetricsSink for OpenTelemetryMetrics {
    fn record(
        &self,
        kind: OperationKind,
        name: &str,
        event: MetricEvent,
    ) -> Result<(), MetricSinkError> {
        use opentelemetry::KeyValue;
        let attributes = [
            KeyValue::new("apikit.kind", kind.as_str()),
            KeyValue::new("apikit.name", name.to_owned()),
        ];
        match event {
            MetricEvent::Started => {
                self.started.add(1, &attributes);
                self.active.add(1, &attributes);
            }
            MetricEvent::Finished { duration, outcome } => {
                self.active.add(-1, &attributes);
                self.duration.record(duration.as_secs_f64(), &attributes);
                if outcome.is_error() {
                    self.errors.add(1, &attributes);
                }
                let mut attributes = attributes.to_vec();
                attributes.push(KeyValue::new("apikit.outcome", outcome.as_str()));
                self.completed.add(1, &attributes);
            }
            MetricEvent::Pool { sample, revision } => {
                self.record_gauge(kind, name, revision, GaugeValue::Pool(sample))?;
            }
            MetricEvent::Cache(event) => {
                let mut attributes = attributes.to_vec();
                attributes.push(KeyValue::new("apikit.event", event.as_str()));
                self.cache.add(1, &attributes);
            }
            MetricEvent::Resilience(event) => {
                let mut attributes = attributes.to_vec();
                attributes.push(KeyValue::new("apikit.event", event.as_str()));
                self.resilience.add(1, &attributes);
            }
            MetricEvent::ResilienceState { sample, revision } => {
                self.record_gauge(kind, name, revision, GaugeValue::Resilience(sample))?;
            }
            MetricEvent::ResourceState {
                state,
                changed,
                revision,
            } => {
                // Every actual transition counts, even if a newer sample made
                // this state gauge stale or coalesced it while publishing.
                if changed {
                    self.resource_transitions.add(1, &attributes);
                }
                self.record_gauge(kind, name, revision, GaugeValue::Resource(state))?;
            }
            MetricEvent::Live {
                sample,
                added,
                revision,
            } => {
                // Counters add what is new, whether or not the gauges below
                // are already outdated.
                for (event, count) in live_events(&added) {
                    let mut attributes = attributes.to_vec();
                    attributes.push(KeyValue::new("apikit.event", event));
                    self.live_events.add(count, &attributes);
                }
                for end in LiveEnd::ALL {
                    let mut attributes = attributes.to_vec();
                    attributes.push(KeyValue::new("apikit.reason", end.as_str()));
                    self.live_ended.add(added.ended[end as usize], &attributes);
                }
                self.record_gauge(kind, name, revision, GaugeValue::Live(sample))?;
            }
        }
        Ok(())
    }
}

#[cfg(feature = "opentelemetry")]
#[derive(Clone, Copy)]
enum GaugeValue {
    Pool(PoolSample),
    Resilience(ResilienceSample),
    Resource(ResourceMetricState),
    Live(LiveSample),
}
#[cfg(feature = "opentelemetry")]
#[derive(Default)]
struct GaugeState {
    latest: Option<SampleRevision>,
    pending: Option<GaugeValue>,
    dispatching: bool,
}
#[cfg(feature = "opentelemetry")]
#[derive(Default)]
struct GaugeSlot(Mutex<GaugeState>);
#[cfg(feature = "opentelemetry")]
fn telemetry_lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

// Unwinding SDK callbacks cannot permanently strand this series' dispatcher.
#[cfg(feature = "opentelemetry")]
struct GaugeDispatcher {
    slot: Arc<GaugeSlot>,
    active: bool,
}
#[cfg(feature = "opentelemetry")]
impl Drop for GaugeDispatcher {
    fn drop(&mut self) {
        if self.active {
            telemetry_lock(&self.slot.0).dispatching = false;
        }
    }
}

#[cfg(feature = "opentelemetry")]
impl OpenTelemetryMetrics {
    fn record_gauge(
        &self,
        kind: OperationKind,
        name: &str,
        revision: SampleRevision,
        value: GaugeValue,
    ) -> Result<(), MetricSinkError> {
        let slot = {
            let mut samples = telemetry_lock(&self.samples);
            let key = (kind, name.to_owned());
            if let Some(slot) = samples.get(&key) {
                slot.clone()
            } else {
                if samples.len() >= MAX_METRIC_SERIES {
                    return Err(MetricSinkError);
                }
                let slot = Arc::new(GaugeSlot::default());
                samples.insert(key, slot.clone());
                slot
            }
        };
        {
            let mut state = telemetry_lock(&slot.0);
            if state.latest < Some(revision) {
                state.latest = Some(revision);
                state.pending = Some(value);
            }
            if state.dispatching || state.pending.is_none() {
                return Ok(());
            }
            state.dispatching = true;
        }
        let mut dispatcher = GaugeDispatcher {
            slot: slot.clone(),
            active: true,
        };
        for _ in 0..8 {
            let pending = {
                let mut state = telemetry_lock(&slot.0);
                match state.pending.take() {
                    Some(pending) => pending,
                    None => {
                        state.dispatching = false;
                        dispatcher.active = false;
                        return Ok(());
                    }
                }
            };
            self.publish_gauge(kind, name, pending);
        }
        // Bounded work even when an instrument callback continuously reenters.
        let mut state = telemetry_lock(&slot.0);
        state.dispatching = false;
        dispatcher.active = false;
        if state.pending.is_some() {
            Err(MetricSinkError)
        } else {
            Ok(())
        }
    }

    fn publish_gauge(&self, kind: OperationKind, name: &str, value: GaugeValue) {
        use opentelemetry::KeyValue;
        let attributes = [
            KeyValue::new("apikit.kind", kind.as_str()),
            KeyValue::new("apikit.name", name.to_owned()),
        ];
        match value {
            GaugeValue::Pool(sample) => {
                self.pool_waiting_known
                    .record(u64::from(sample.waiting.is_some()), &attributes);
                for (state, value) in [
                    ("capacity", sample.capacity),
                    ("connections", sample.connections),
                    ("idle", sample.idle),
                ] {
                    let mut attributes = attributes.to_vec();
                    attributes.push(KeyValue::new("apikit.pool.state", state));
                    self.pool.record(value, &attributes);
                }
                if let Some(waiting) = sample.waiting {
                    let mut attributes = attributes.to_vec();
                    attributes.push(KeyValue::new("apikit.pool.state", "waiting"));
                    self.pool.record(waiting, &attributes);
                }
            }
            GaugeValue::Resilience(sample) => {
                self.resilience_capacity
                    .record(sample.capacity, &attributes);
                self.resilience_available
                    .record(sample.available, &attributes);
                self.circuit.record(sample.circuit as u64, &attributes);
                self.closed.record(u64::from(sample.closed), &attributes);
            }
            GaugeValue::Resource(state) => self.resource.record(state as u64, &attributes),
            GaugeValue::Live(sample) => {
                for (state, value) in [
                    ("feeds", sample.feeds),
                    ("receivers", sample.receivers),
                    ("kept_events", sample.kept_events),
                    ("kept_bytes", sample.kept_bytes),
                    ("pending_events", sample.pending_events),
                    ("pending_bytes", sample.pending_bytes),
                ] {
                    let mut attributes = attributes.to_vec();
                    attributes.push(KeyValue::new("apikit.live.state", state));
                    self.live.record(value, &attributes);
                }
            }
        }
    }
}

/// Convert an already validated W3C context without copying arbitrary baggage.
/// `remote` must describe whether this context came from a remote parent. The
/// returned context is explicit; no thread-local attach guard crosses an await.
#[cfg(feature = "opentelemetry")]
pub fn opentelemetry_context(
    trace: &crate::core::trace_context::TraceContext,
    remote: bool,
) -> opentelemetry::Context {
    use opentelemetry::trace::{
        SpanContext, SpanId, TraceContextExt, TraceFlags, TraceId, TraceState,
    };
    let state = trace
        .tracestate()
        .and_then(|state| state.parse::<TraceState>().ok())
        .unwrap_or_default();
    let span = SpanContext::new(
        TraceId::from_bytes(*trace.trace_id().as_bytes()),
        SpanId::from_bytes(*trace.span_id().as_bytes()),
        if trace.sampled() {
            TraceFlags::SAMPLED
        } else {
            TraceFlags::default()
        },
        remote,
        state,
    );
    opentelemetry::Context::new().with_remote_span_context(span)
}

/// Start an explicitly owned native OTel span with APIKit's propagation IDs.
/// The caller must end the returned span, or use the SDK span's Drop behavior.
/// The application supplies its tracer/provider and controls sampling/export.
/// It must align its SDK sampler with outbound sampled flags; this helper does
/// not change the supplied propagation context when an SDK samples a span.
/// Span names and supplied attributes must be static schema data, not payloads.
#[cfg(feature = "opentelemetry")]
pub fn start_opentelemetry_span<T: opentelemetry::trace::Tracer>(
    tracer: &T,
    name: &'static str,
    kind: opentelemetry::trace::SpanKind,
    trace: &crate::core::trace_context::TraceContext,
    parent: Option<(&crate::core::trace_context::TraceContext, bool)>,
) -> T::Span {
    use opentelemetry::trace::{SpanBuilder, SpanId, TraceId};
    let parent = parent
        .map(|(parent, remote)| opentelemetry_context(parent, remote))
        .unwrap_or_default();
    SpanBuilder::from_name(name)
        .with_kind(kind)
        .with_trace_id(TraceId::from_bytes(*trace.trace_id().as_bytes()))
        .with_span_id(SpanId::from_bytes(*trace.span_id().as_bytes()))
        .start_with_context(tracer, &parent)
}
