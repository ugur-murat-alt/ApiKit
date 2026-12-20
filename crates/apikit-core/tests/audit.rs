use apikit_rs_core::{
    audit::{
        AuditActor, AuditActorKind, AuditCode, AuditDurability, AuditError, AuditEvent,
        AuditIdentifier, AuditOutcome, AuditRecord, AuditRedaction, AuditResource,
        AuditResourceRef, AuditSink, AuditSinkError, AuditTrail, MAX_AUDIT_CONCURRENCY,
    },
    trace_context::TraceContext,
    CancellationToken, OperationContext, OperationError, Registry, Resource, TaskFailure,
    TaskSupervisor,
};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    sync::{Notify, Semaphore},
    time::Instant,
};

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}

fn event() -> AuditEvent {
    AuditEvent::new(
        AuditActor::identified(
            AuditActorKind::User,
            AuditIdentifier::new("private-user").unwrap(),
        )
        .unwrap()
        .with_tenant(AuditIdentifier::new("private-tenant").unwrap()),
        AuditCode::new("document.update").unwrap(),
        AuditResourceRef::new(AuditCode::new("document").unwrap())
            .with_identifier(AuditIdentifier::new("private-document").unwrap()),
        AuditOutcome::Succeeded,
    )
    .with_correlation(&TraceContext::new_root())
}

#[derive(Default)]
struct MemorySink {
    records: Mutex<Vec<AuditRecord>>,
    flushed: AtomicUsize,
    appended: Notify,
}

#[async_trait]
impl AuditSink for MemorySink {
    async fn append(
        &self,
        record: &AuditRecord,
        _: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError> {
        self.records.lock().unwrap().push(record.clone());
        self.appended.notify_one();
        // This fake is deliberately not durable; APIKit must not upgrade it.
        Ok(AuditDurability::Buffered)
    }

    async fn flush(&self, _: &OperationContext) -> Result<(), AuditSinkError> {
        self.flushed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn default_redaction_applies_before_sink_serialization() {
    let sink = Arc::new(MemorySink::default());
    let trail = AuditTrail::new(sink.clone(), 2).unwrap();
    let event = event();
    let event_id = event.event_id();
    assert!(!format!("{event:?}").contains("private-"));
    let receipt = trail.record(event, &context()).await.unwrap();
    assert_eq!(receipt.event_id, event_id);
    assert_eq!(receipt.durability, AuditDurability::Buffered);
    let records = sink.records.lock().unwrap();
    let serialized = serde_json::to_string(&records[0]).unwrap();
    assert!(!serialized.contains("private-"));
    assert!(serialized.contains("[REDACTED]"));
    assert!(serialized.contains("document.update"));
    assert_eq!(records[0].record_version, 1);
    assert_eq!(
        records[0].correlation.unwrap().trace_id.as_bytes().len(),
        16
    );
}

#[tokio::test]
async fn retaining_opaque_identifiers_is_explicit_and_debug_remains_redacted() {
    let sink = Arc::new(MemorySink::default());
    let trail =
        AuditTrail::with_redaction(sink.clone(), 1, AuditRedaction::PreserveOpaqueIdentifiers)
            .unwrap();
    trail.record(event(), &context()).await.unwrap();
    let records = sink.records.lock().unwrap();
    assert_eq!(records[0].actor_id.as_deref(), Some("private-user"));
    assert_eq!(records[0].tenant_id.as_deref(), Some("private-tenant"));
    assert_eq!(records[0].resource_id.as_deref(), Some("private-document"));
    assert!(!format!("{:?}", records[0]).contains("private-"));
}

#[tokio::test]
async fn prepared_record_matches_delivery_without_calling_or_reserving_a_sink() {
    let sink = Arc::new(MemorySink::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let event = event();
    let prepared = event.clone().prepare(&context()).unwrap();
    let from_trail = trail.prepare(event.clone(), &context()).unwrap();
    assert_eq!(prepared.event_id, event.event_id());
    assert_eq!(prepared.record_version, 1);
    assert_eq!(prepared.actor_id.as_deref(), Some("[REDACTED]"));
    assert_eq!(prepared.tenant_id.as_deref(), Some("[REDACTED]"));
    assert_eq!(prepared.resource_id.as_deref(), Some("[REDACTED]"));
    assert!(prepared.correlation.is_some());
    assert_eq!(
        serde_json::to_value(&prepared).unwrap(),
        serde_json::to_value(from_trail).unwrap()
    );
    assert!(sink.records.lock().unwrap().is_empty());
    assert_eq!(sink.flushed.load(Ordering::SeqCst), 0);
    // Holding the prepared record does not occupy delivery capacity. Delivery
    // still produces the adapter's actual receipt, independent of preparation.
    let receipt = trail.record(event, &context()).await.unwrap();
    assert_eq!(receipt.durability, AuditDurability::Buffered);
    assert_eq!(
        serde_json::to_value(prepared).unwrap(),
        serde_json::to_value(&sink.records.lock().unwrap()[0]).unwrap()
    );
}

#[test]
fn explicit_preparation_redaction_preserves_only_typed_identifiers() {
    let sink = Arc::new(MemorySink::default());
    let trail =
        AuditTrail::with_redaction(sink.clone(), 1, AuditRedaction::PreserveOpaqueIdentifiers)
            .unwrap();
    let event = event();
    let record = event
        .clone()
        .prepare_with_redaction(AuditRedaction::PreserveOpaqueIdentifiers, &context())
        .unwrap();
    let from_trail = trail.prepare(event, &context()).unwrap();
    assert_eq!(record.actor_id.as_deref(), Some("private-user"));
    assert_eq!(record.tenant_id.as_deref(), Some("private-tenant"));
    assert_eq!(record.resource_id.as_deref(), Some("private-document"));
    assert!(!format!("{record:?}").contains("private-"));
    assert_eq!(
        serde_json::to_value(record).unwrap(),
        serde_json::to_value(from_trail).unwrap()
    );
    assert!(sink.records.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn preparation_rejects_cancelled_expired_and_closed_operations_without_io() {
    let sink = Arc::new(MemorySink::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let cancelled = OperationContext::new(Instant::now() + Duration::from_secs(1), cancelled);
    let expired = OperationContext::new(Instant::now(), CancellationToken::new());
    for (context, expected) in [
        (cancelled, OperationError::Cancelled),
        (expired, OperationError::Deadline),
    ] {
        assert!(matches!(
            event().prepare(&context),
            Err(AuditError::Operation(actual)) if actual == expected
        ));
        assert!(matches!(
            event().prepare_with_redaction(AuditRedaction::PreserveOpaqueIdentifiers, &context),
            Err(AuditError::Operation(actual)) if actual == expected
        ));
        assert!(matches!(
            trail.prepare(event(), &context),
            Err(AuditError::Operation(actual)) if actual == expected
        ));
    }
    trail.close();
    assert!(matches!(
        trail.prepare(event(), &context()),
        Err(AuditError::Closed)
    ));
    assert!(sink.records.lock().unwrap().is_empty());
    assert_eq!(sink.flushed.load(Ordering::SeqCst), 0);
}

#[test]
fn vocabulary_identity_and_capacity_are_bounded() {
    for invalid in [
        "",
        "unsafe\ncode",
        "HTTP",
        "query?secret",
        "email@example.test",
    ] {
        assert_eq!(AuditCode::new(invalid), Err(AuditError::InvalidField));
    }
    assert!(AuditIdentifier::new("a".repeat(129)).is_err());
    assert!(AuditIdentifier::new("user\nvalue").is_err());
    assert!(AuditActor::identified(
        AuditActorKind::Anonymous,
        AuditIdentifier::new("id").unwrap()
    )
    .is_err());
    let sink = Arc::new(MemorySink::default());
    assert!(AuditTrail::new(sink.clone(), 0).is_err());
    assert!(AuditTrail::new(sink, MAX_AUDIT_CONCURRENCY + 1).is_err());
}

struct BlockingSink {
    started: Notify,
    release: Semaphore,
    flushed: AtomicUsize,
}

impl Default for BlockingSink {
    fn default() -> Self {
        Self {
            started: Notify::new(),
            release: Semaphore::new(0),
            flushed: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl AuditSink for BlockingSink {
    async fn append(
        &self,
        _: &AuditRecord,
        _: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError> {
        self.started.notify_one();
        let permit = self.release.acquire().await.unwrap();
        permit.forget();
        Ok(AuditDurability::Durable)
    }

    async fn flush(&self, _: &OperationContext) -> Result<(), AuditSinkError> {
        self.flushed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[tokio::test]
async fn capacity_rejection_has_no_queue_and_cancellation_releases_permit() {
    let sink = Arc::new(BlockingSink::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let token = CancellationToken::new();
    let operation = OperationContext::new(Instant::now() + Duration::from_secs(5), token.clone());
    let writer = trail.clone();
    let write = tokio::spawn(async move { writer.record(event(), &operation).await });
    sink.started.notified().await;
    assert_eq!(
        trail.record(event(), &context()).await,
        Err(AuditError::Capacity)
    );
    token.cancel();
    assert_eq!(
        write.await.unwrap(),
        Err(AuditError::Operation(OperationError::Cancelled))
    );
    sink.release.add_permits(1);
    assert_eq!(
        trail.record(event(), &context()).await.unwrap().durability,
        AuditDurability::Durable
    );
}

#[tokio::test(start_paused = true)]
async fn append_obeys_original_deadline_and_shutdown_can_resume() {
    let sink = Arc::new(BlockingSink::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let operation = context();
    let deadline = operation.deadline();
    assert_eq!(
        trail.record(event(), &operation).await,
        Err(AuditError::Operation(OperationError::Deadline))
    );
    assert_eq!(Instant::now(), deadline);
    assert_eq!(
        trail.shutdown(&operation).await,
        Err(AuditError::Operation(OperationError::Deadline))
    );
    assert!(trail.is_closed());
    assert_eq!(
        trail.record(event(), &context()).await,
        Err(AuditError::Closed)
    );
    // A new explicit shutdown budget can finish cleanup; it cannot turn the
    // previous timeout into evidence of a successful durable append.
    trail.shutdown(&context()).await.unwrap();
    assert_eq!(sink.flushed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn shutdown_waits_for_accepted_writes_then_flushes_and_rejects_new_ones() {
    let sink = Arc::new(BlockingSink::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let writer = trail.clone();
    let write = tokio::spawn(async move { writer.record(event(), &context()).await });
    sink.started.notified().await;
    let owner = trail.clone();
    let stop = tokio::spawn(async move { owner.shutdown(&context()).await });
    tokio::task::yield_now().await;
    assert!(trail.is_closed());
    assert_eq!(sink.flushed.load(Ordering::SeqCst), 0);
    assert_eq!(
        trail.record(event(), &context()).await,
        Err(AuditError::Closed)
    );
    sink.release.add_permits(1);
    write.await.unwrap().unwrap();
    stop.await.unwrap().unwrap();
    assert_eq!(sink.flushed.load(Ordering::SeqCst), 1);
}

struct FailedSink;

#[async_trait]
impl AuditSink for FailedSink {
    async fn append(
        &self,
        _: &AuditRecord,
        _: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError> {
        Err(AuditSinkError::OutcomeUnknown)
    }

    async fn flush(&self, _: &OperationContext) -> Result<(), AuditSinkError> {
        Err(AuditSinkError::Unavailable)
    }
}

#[tokio::test]
async fn sink_failures_and_flush_failures_are_not_silent_success() {
    let trail = AuditTrail::new(Arc::new(FailedSink), 1).unwrap();
    assert_eq!(
        trail.record(event(), &context()).await,
        Err(AuditError::Sink(AuditSinkError::OutcomeUnknown))
    );
    let resource = AuditResource::new(trail.clone(), Duration::from_secs(1)).unwrap();
    let handle = resource.start(&Registry::default()).await.unwrap();
    assert!(resource.stop(Arc::new(handle)).await.is_err());
    assert!(trail.is_closed());
}

#[tokio::test]
async fn task_supervisor_can_own_audit_work_with_the_exact_job_deadline() {
    let sink = Arc::new(MemorySink::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let mut supervisor = TaskSupervisor::with_owner("audit-delivery", 1).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let writer = trail.clone();
    supervisor
        .spawn_until("document-audit", deadline, move |token| async move {
            let operation = OperationContext::new(deadline, token);
            writer
                .record(event(), &operation)
                .await
                .map(|_| ())
                .map_err(|_| TaskFailure)
        })
        .unwrap();
    sink.appended.notified().await;
    let report = supervisor.reap();
    assert_eq!(report.completed, 1);
    assert_eq!(report.unfinished, 0);
    supervisor.shutdown_until(deadline, deadline).await;
    let stop_context = OperationContext::new(deadline, CancellationToken::new());
    trail.shutdown(&stop_context).await.unwrap();
    assert_eq!(sink.flushed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn already_cancelled_context_never_calls_sink() {
    let sink = Arc::new(MemorySink::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let token = CancellationToken::new();
    token.cancel();
    let operation = OperationContext::new(Instant::now() + Duration::from_secs(1), token);
    assert_eq!(
        trail.record(event(), &operation).await,
        Err(AuditError::Operation(OperationError::Cancelled))
    );
    assert!(sink.records.lock().unwrap().is_empty());
}

struct CommitThenCancelSink {
    token: CancellationToken,
    commits: AtomicUsize,
}

#[async_trait]
impl AuditSink for CommitThenCancelSink {
    async fn append(
        &self,
        _: &AuditRecord,
        _: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError> {
        self.commits.fetch_add(1, Ordering::SeqCst);
        self.token.cancel();
        Ok(AuditDurability::Durable)
    }

    async fn flush(&self, _: &OperationContext) -> Result<(), AuditSinkError> {
        Ok(())
    }
}

#[tokio::test]
async fn cancellation_after_persistence_is_not_reported_as_success_or_retried() {
    let token = CancellationToken::new();
    let sink = Arc::new(CommitThenCancelSink {
        token: token.clone(),
        commits: AtomicUsize::new(0),
    });
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let operation = OperationContext::new(Instant::now() + Duration::from_secs(1), token);
    assert_eq!(
        trail.record(event(), &operation).await,
        Err(AuditError::Operation(OperationError::Cancelled))
    );
    assert_eq!(sink.commits.load(Ordering::SeqCst), 1);
}
