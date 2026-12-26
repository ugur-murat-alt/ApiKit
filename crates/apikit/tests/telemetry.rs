#[cfg(feature = "prometheus")]
mod prometheus {
    use apikit_rs::telemetry::*;

    #[tokio::test(start_paused = true)]
    async fn exposition_is_repeatable_with_cumulative_histogram_and_fixed_labels() {
        let metrics = Metrics::new(3).unwrap();
        let operation = metrics
            .operation(OperationKind::Inbound, "GET /items/{id}")
            .unwrap();
        let guard = operation.start();
        tokio::time::advance(std::time::Duration::from_millis(5)).await;
        guard.finish(OperationOutcome::Success);
        operation.start().finish(OperationOutcome::ServerError);
        let sql = metrics.operation(OperationKind::Sql, "primary").unwrap();
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: Some(3),
        })
        .unwrap();
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: None,
        })
        .unwrap();
        assert_eq!(sql.snapshot().pool.unwrap().waiting, None);
        let exporter = PrometheusExporter::new(metrics);
        let first = exporter.render();
        assert_eq!(first, exporter.render());
        let labels = "kind=\"inbound\",name=\"GET /items/{id}\"";
        assert!(first.contains(&format!("apikit_operation_started_total{{{labels}}} 2\n")));
        assert!(first.contains(&format!("apikit_operation_active{{{labels}}} 0\n")));
        assert!(first.contains(&format!(
            "apikit_operation_duration_seconds_bucket{{{labels},le=\"+Inf\"}} 2\n"
        )));
        assert!(first.contains(&format!(
            "apikit_operation_duration_seconds_count{{{labels}}} 2\n"
        )));
        assert!(first.contains(&format!("apikit_operation_error_ratio{{{labels}}} 0.5\n")));
        assert!(first.contains("# TYPE apikit_operation_duration_seconds histogram\n"));
        assert!(first
            .contains("apikit_pool_connections{kind=\"sql\",name=\"primary\",state=\"idle\"} 1\n"));
        assert!(!first.contains("state=\"waiting\""));
        assert!(!first.contains("request_id"));
        assert!(!first.contains("trace_id"));
        assert!(!first.contains("NaN"));
        // HELP/TYPE and every sample of a family are contiguous, including all
        // operation series of the histogram family (Prometheus text contract).
        let mut family = "";
        for line in first.lines() {
            if let Some(metadata) = line.strip_prefix("# TYPE ") {
                family = metadata.split_whitespace().next().unwrap();
            } else if !line.starts_with('#') {
                let name = line.split(['{', ' ']).next().unwrap();
                assert!(
                    name == family
                        || (family == "apikit_operation_duration_seconds"
                            && name.starts_with("apikit_operation_duration_seconds_"))
                );
            }
        }
        assert_eq!(
            PrometheusExporter::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8"
        );
    }

    #[cfg(feature = "live")]
    #[test]
    fn live_streams_of_one_name_are_one_series() {
        use apikit_rs::live::{Live, LiveLimits};
        let live = Live::new(LiveLimits::default());
        // As many rooms as there are, the label stays "room".
        let rooms: Vec<_> = (0..3)
            .map(|_| live.feed::<u64>("room").open().unwrap())
            .collect();
        rooms[0].publish(&1).unwrap();
        rooms[1].publish(&2).unwrap();
        let metrics = Metrics::new(1).unwrap();
        live.record(&metrics).unwrap();
        live.record(&metrics).unwrap();
        let text = PrometheusExporter::new(metrics).render();
        let labels = "kind=\"live\",name=\"room\"";
        for expected in [
            format!("apikit_live_feeds{{{labels}}} 3\n"),
            format!("apikit_live_receivers{{{labels}}} 0\n"),
            format!("apikit_live_kept{{{labels},unit=\"events\"}} 2\n"),
            format!("apikit_live_events_total{{{labels},event=\"published\"}} 2\n"),
            format!("apikit_live_ended_total{{{labels},reason=\"behind\"}} 0\n"),
        ] {
            assert!(text.contains(&expected), "{expected}{text}");
        }
    }
}

#[cfg(feature = "opentelemetry")]
mod otel {
    use apikit_rs::telemetry::*;
    use opentelemetry::{
        metrics::{
            Counter, Gauge, Histogram, HistogramBuilder, InstrumentBuilder, InstrumentProvider,
            Meter, SyncInstrument, UpDownCounter,
        },
        trace::TraceContextExt,
        KeyValue,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug)]
    struct Measurement {
        name: String,
        value: f64,
        attributes: Vec<KeyValue>,
    }
    struct RecordingInstrument {
        name: String,
        values: Arc<Mutex<Vec<Measurement>>>,
    }
    macro_rules! recorder {
        ($number:ty) => {
            impl SyncInstrument<$number> for RecordingInstrument {
                fn measure(&self, value: $number, attributes: &[KeyValue]) {
                    self.values.lock().unwrap().push(Measurement {
                        name: self.name.clone(),
                        value: value as f64,
                        attributes: attributes.to_vec(),
                    });
                }
            }
        };
    }
    recorder!(u64);
    recorder!(i64);
    recorder!(f64);
    #[derive(Clone, Default)]
    struct RecordingProvider {
        values: Arc<Mutex<Vec<Measurement>>>,
    }
    impl RecordingProvider {
        fn instrument(&self, name: &str) -> Arc<RecordingInstrument> {
            Arc::new(RecordingInstrument {
                name: name.to_owned(),
                values: self.values.clone(),
            })
        }
    }
    impl InstrumentProvider for RecordingProvider {
        fn u64_counter(&self, builder: InstrumentBuilder<'_, Counter<u64>>) -> Counter<u64> {
            Counter::new(self.instrument(&builder.name))
        }
        fn i64_up_down_counter(
            &self,
            builder: InstrumentBuilder<'_, UpDownCounter<i64>>,
        ) -> UpDownCounter<i64> {
            UpDownCounter::new(self.instrument(&builder.name))
        }
        fn u64_gauge(&self, builder: InstrumentBuilder<'_, Gauge<u64>>) -> Gauge<u64> {
            Gauge::new(self.instrument(&builder.name))
        }
        fn f64_histogram(&self, builder: HistogramBuilder<'_, Histogram<f64>>) -> Histogram<f64> {
            assert_eq!(
                builder.boundaries.as_deref(),
                Some(LATENCY_BUCKETS_SECONDS.as_slice())
            );
            assert_eq!(builder.unit.as_deref(), Some("s"));
            Histogram::new(self.instrument(&builder.name))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn native_instruments_receive_each_event_once_without_snapshot_replay() {
        let provider = RecordingProvider::default();
        let sink = OpenTelemetryMetrics::new(Meter::new(Arc::new(provider.clone())));
        let metrics = Metrics::with_sink(2, Arc::new(sink)).unwrap();
        let operation = metrics
            .operation(OperationKind::Outbound, "billing")
            .unwrap();
        let guard = operation.start();
        tokio::time::advance(std::time::Duration::from_millis(25)).await;
        guard.finish(OperationOutcome::ServerError);
        let sql = metrics.operation(OperationKind::Sql, "primary").unwrap();
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: None,
        })
        .unwrap();
        let before = provider.values.lock().unwrap().len();
        let _ = metrics.snapshot();
        let _ = metrics.snapshot();
        let values = provider.values.lock().unwrap();
        assert_eq!(values.len(), before);
        let durations: Vec<_> = values
            .iter()
            .filter(|value| value.name == "apikit.operation.duration")
            .collect();
        assert_eq!(durations.len(), 1);
        assert_eq!(durations[0].value, 0.025);
        assert_eq!(
            durations[0].attributes,
            vec![
                KeyValue::new("apikit.kind", "outbound"),
                KeyValue::new("apikit.name", "billing")
            ]
        );
        assert_eq!(
            values
                .iter()
                .filter(|value| value.name == "apikit.operation.active")
                .map(|value| value.value)
                .sum::<f64>(),
            0.0
        );
        assert_eq!(
            values
                .iter()
                .filter(|value| value.name == "apikit.operation.errors")
                .map(|value| value.value)
                .sum::<f64>(),
            1.0
        );
        assert!(values
            .iter()
            .any(|value| value.name == "apikit.operation.completed"
                && value
                    .attributes
                    .contains(&KeyValue::new("apikit.outcome", "server_error"))));
        assert!(values
            .iter()
            .any(|value| value.name == "apikit.pool.connections"
                && value.value == 1.0
                && value
                    .attributes
                    .contains(&KeyValue::new("apikit.pool.state", "idle"))));
        assert!(!values.iter().any(|value| value
            .attributes
            .contains(&KeyValue::new("apikit.pool.state", "waiting"))));
        assert!(values
            .iter()
            .any(|value| value.name == "apikit.pool.waiting.known" && value.value == 0.0));
    }

    #[test]
    fn unknown_waiter_sample_invalidates_prior_gauge_without_inventing_zero() {
        let provider = RecordingProvider::default();
        let sink = OpenTelemetryMetrics::new(Meter::new(Arc::new(provider.clone())));
        let metrics = Metrics::with_sink(1, Arc::new(sink)).unwrap();
        let sql = metrics.operation(OperationKind::Sql, "primary").unwrap();
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: Some(3),
        })
        .unwrap();
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: None,
        })
        .unwrap();
        assert_eq!(sql.snapshot().pool.unwrap().waiting, None);
        let values = provider.values.lock().unwrap();
        let waiting: Vec<_> = values
            .iter()
            .filter(|value| {
                value.name == "apikit.pool.connections"
                    && value
                        .attributes
                        .contains(&KeyValue::new("apikit.pool.state", "waiting"))
            })
            .collect();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].value, 3.0);
        let known: Vec<_> = values
            .iter()
            .filter(|value| value.name == "apikit.pool.waiting.known")
            .map(|value| value.value)
            .collect();
        assert_eq!(known, vec![1.0, 0.0]);
        drop(values);
        #[cfg(feature = "prometheus")]
        {
            let exposition = PrometheusExporter::new(metrics).render();
            assert!(!exposition.contains("state=\"waiting\""));
            assert!(
                exposition.contains("apikit_pool_waiting_known{kind=\"sql\",name=\"primary\"} 0\n")
            );
        }
    }

    #[cfg(feature = "live")]
    #[test]
    fn live_counters_receive_only_what_is_new() {
        use apikit_rs::live::{Live, LiveLimits};
        let provider = RecordingProvider::default();
        let sink = OpenTelemetryMetrics::new(Meter::new(Arc::new(provider.clone())));
        let metrics = Metrics::with_sink(1, Arc::new(sink)).unwrap();
        let live = Live::new(LiveLimits::default());
        let feed = live.feed::<u64>("room").open().unwrap();
        for round in 0..3 {
            for _ in 0..round {
                feed.publish(&round).unwrap();
            }
            live.record(&metrics).unwrap();
        }
        let values = provider.values.lock().unwrap();
        let of = |name: &str, label: &str| -> Vec<f64> {
            values
                .iter()
                .filter(|value| {
                    value.name == name
                        && value
                            .attributes
                            .iter()
                            .any(|attribute| attribute.value.as_str() == label)
                })
                .map(|value| value.value)
                .collect()
        };
        assert_eq!(of("apikit.live.events", "published"), [0.0, 1.0, 2.0]);
        assert_eq!(of("apikit.live.state", "kept_events"), [0.0, 1.0, 3.0]);
    }

    #[derive(Default)]
    struct DeferredSink(Mutex<Vec<(OperationKind, String, MetricEvent)>>);
    impl MetricsSink for DeferredSink {
        fn record(
            &self,
            kind: OperationKind,
            name: &str,
            event: MetricEvent,
        ) -> Result<(), MetricSinkError> {
            self.0.lock().unwrap().push((kind, name.to_owned(), event));
            Ok(())
        }
    }

    #[test]
    fn reversed_sample_callbacks_keep_latest_gauges_and_all_resource_transitions() {
        let provider = RecordingProvider::default();
        let exporter = OpenTelemetryMetrics::new(Meter::new(Arc::new(provider.clone())));
        let deferred = Arc::new(DeferredSink::default());
        let metrics = Metrics::with_sink(3, deferred.clone()).unwrap();
        let sql = metrics.operation(OperationKind::Sql, "primary").unwrap();
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: Some(3),
        })
        .unwrap();
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 7,
            idle: 6,
            waiting: None,
        })
        .unwrap();
        let resilience = metrics
            .operation(OperationKind::Resilience, "billing")
            .unwrap();
        resilience
            .record_resilience_state(ResilienceSample {
                capacity: 4,
                available: 3,
                circuit: CircuitMetricState::Closed,
                closed: false,
            })
            .unwrap();
        resilience
            .record_resilience_state(ResilienceSample {
                capacity: 4,
                available: 1,
                circuit: CircuitMetricState::Open,
                closed: true,
            })
            .unwrap();
        let resource = metrics
            .operation(OperationKind::Resource, "primary")
            .unwrap();
        resource
            .record_resource_state(ResourceMetricState::Ready)
            .unwrap();
        resource
            .record_resource_state(ResourceMetricState::Recovering)
            .unwrap();
        resource
            .record_resource_state(ResourceMetricState::StopFailed)
            .unwrap();
        // Simulate callbacks delayed after core state updates, delivered B->A.
        let events = std::mem::take(&mut *deferred.0.lock().unwrap());
        for (kind, name, event) in events.into_iter().rev() {
            exporter.record(kind, &name, event).unwrap();
        }
        let values = provider.values.lock().unwrap();
        let pool: Vec<_> = values
            .iter()
            .filter(|value| {
                value.name == "apikit.pool.connections"
                    && value
                        .attributes
                        .contains(&KeyValue::new("apikit.pool.state", "connections"))
            })
            .map(|value| value.value)
            .collect();
        assert_eq!(pool, vec![7.0]);
        assert_eq!(sql.snapshot().pool.unwrap().connections, 7);
        assert!(!values.iter().any(|value| value
            .attributes
            .contains(&KeyValue::new("apikit.pool.state", "waiting"))));
        assert_eq!(
            values
                .iter()
                .filter(|value| value.name == "apikit.resilience.available")
                .map(|value| value.value)
                .collect::<Vec<_>>(),
            vec![1.0]
        );
        assert_eq!(
            values
                .iter()
                .filter(|value| value.name == "apikit.resource.state")
                .map(|value| value.value)
                .collect::<Vec<_>>(),
            vec![ResourceMetricState::StopFailed as u8 as f64]
        );
        assert_eq!(
            values
                .iter()
                .filter(|value| value.name == "apikit.resource.transitions")
                .map(|value| value.value)
                .sum::<f64>(),
            2.0
        );
        assert_eq!(resource.snapshot().resource_transitions, 2);
        assert!(values
            .iter()
            .flat_map(|value| &value.attributes)
            .all(|attribute| !attribute.key.as_str().contains("revision")));
    }

    struct ReentrantGauge {
        recorder: Arc<RecordingInstrument>,
        target: Arc<Mutex<Option<OperationMetrics>>>,
        fired: Arc<std::sync::atomic::AtomicBool>,
        continuous: bool,
    }
    impl SyncInstrument<u64> for ReentrantGauge {
        fn measure(&self, value: u64, attributes: &[KeyValue]) {
            if self.continuous || !self.fired.swap(true, std::sync::atomic::Ordering::SeqCst) {
                let target = self.target.lock().unwrap().clone();
                target
                    .unwrap()
                    .record_pool(PoolSample {
                        capacity: 8,
                        connections: 7,
                        idle: 6,
                        waiting: None,
                    })
                    .unwrap();
            }
            self.recorder.measure(value, attributes);
        }
    }
    #[derive(Clone, Default)]
    struct ReentrantProvider {
        recording: RecordingProvider,
        target: Arc<Mutex<Option<OperationMetrics>>>,
        fired: Arc<std::sync::atomic::AtomicBool>,
        continuous: bool,
    }
    impl InstrumentProvider for ReentrantProvider {
        fn u64_counter(&self, builder: InstrumentBuilder<'_, Counter<u64>>) -> Counter<u64> {
            self.recording.u64_counter(builder)
        }
        fn i64_up_down_counter(
            &self,
            builder: InstrumentBuilder<'_, UpDownCounter<i64>>,
        ) -> UpDownCounter<i64> {
            self.recording.i64_up_down_counter(builder)
        }
        fn f64_histogram(&self, builder: HistogramBuilder<'_, Histogram<f64>>) -> Histogram<f64> {
            self.recording.f64_histogram(builder)
        }
        fn u64_gauge(&self, builder: InstrumentBuilder<'_, Gauge<u64>>) -> Gauge<u64> {
            Gauge::new(Arc::new(ReentrantGauge {
                recorder: self.recording.instrument(&builder.name),
                target: self.target.clone(),
                fired: self.fired.clone(),
                continuous: self.continuous,
            }))
        }
    }

    #[test]
    fn reentrant_sdk_sample_is_coalesced_and_published_after_current_sample() {
        let provider = ReentrantProvider::default();
        let sink = OpenTelemetryMetrics::new(Meter::new(Arc::new(provider.clone())));
        let metrics = Metrics::with_sink(1, Arc::new(sink)).unwrap();
        let sql = metrics.operation(OperationKind::Sql, "primary").unwrap();
        *provider.target.lock().unwrap() = Some(sql.clone());
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: Some(2),
        })
        .unwrap();
        // Break the deliberate test callback cycle after publication.
        provider.target.lock().unwrap().take();
        assert_eq!(sql.snapshot().pool.unwrap().connections, 7);
        assert_eq!(metrics.snapshot().sink_failures, 0);
        let values = provider.recording.values.lock().unwrap();
        let pool: Vec<_> = values
            .iter()
            .filter(|value| {
                value.name == "apikit.pool.connections"
                    && value
                        .attributes
                        .contains(&KeyValue::new("apikit.pool.state", "connections"))
            })
            .map(|value| value.value)
            .collect();
        assert_eq!(pool, vec![3.0, 7.0]);
        assert_eq!(
            values
                .iter()
                .filter(|value| value.name == "apikit.pool.waiting.known")
                .map(|value| value.value)
                .collect::<Vec<_>>(),
            vec![1.0, 0.0]
        );
    }

    #[test]
    fn continuous_reentry_has_bounded_work_and_a_visible_sink_failure() {
        let provider = ReentrantProvider {
            continuous: true,
            ..Default::default()
        };
        let sink = OpenTelemetryMetrics::new(Meter::new(Arc::new(provider.clone())));
        let metrics = Metrics::with_sink(1, Arc::new(sink)).unwrap();
        let sql = metrics.operation(OperationKind::Sql, "primary").unwrap();
        *provider.target.lock().unwrap() = Some(sql.clone());
        sql.record_pool(PoolSample {
            capacity: 8,
            connections: 3,
            idle: 1,
            waiting: None,
        })
        .unwrap();
        provider.target.lock().unwrap().take();
        // Four native gauge measurements per pass; eight passes is the cap.
        assert_eq!(provider.recording.values.lock().unwrap().len(), 32);
        assert_eq!(metrics.snapshot().sink_failures, 1);
    }

    #[test]
    fn w3c_bridge_preserves_ids_sampling_and_remote_intent_without_baggage() {
        let trace = apikit_rs::core::trace_context::TraceContext::parse(
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            Some("vendor=value"),
        )
        .unwrap();
        let context = opentelemetry_context(&trace, true);
        let span = context.span();
        assert_eq!(
            span.span_context().trace_id().to_string(),
            trace.trace_id().to_string()
        );
        assert_eq!(
            span.span_context().span_id().to_string(),
            trace.span_id().to_string()
        );
        assert!(span.span_context().is_sampled());
        assert!(span.span_context().is_remote());
        assert_eq!(span.span_context().trace_state().header(), "vendor=value");
        assert!(!opentelemetry_context(&trace, false)
            .span()
            .span_context()
            .is_remote());
    }
}
