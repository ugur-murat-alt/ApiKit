use apikit_rs_core::{
    trace_context::TraceContext, CancellationToken, OperationContext, OperationError,
};
use std::time::Duration;
use tokio::time::Instant;

#[tokio::test(start_paused = true)]
async fn operation_children_preserve_trace_without_renewing_deadline_or_cancellation() {
    let parent = TraceContext::parse(
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        Some("vendor=private"),
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let cancellation = CancellationToken::new();
    let operation =
        OperationContext::new(deadline, cancellation.clone()).with_trace_context(parent.clone());
    let child = operation.child(deadline + Duration::from_secs(30));
    assert_eq!(child.deadline(), deadline);
    assert_eq!(child.trace_context().unwrap().trace_id(), parent.trace_id());
    assert_eq!(child.trace_context().unwrap().span_id(), parent.span_id());
    assert!(!format!("{child:?}").contains("vendor=private"));
    let shorter = operation.child(deadline - Duration::from_secs(1));
    assert_eq!(shorter.deadline(), deadline - Duration::from_secs(1));
    assert_eq!(
        shorter.trace_context().unwrap().trace_id(),
        parent.trace_id()
    );
    cancellation.cancel();
    assert_eq!(
        child.run(async { true }).await,
        Err(OperationError::Cancelled)
    );
    assert_eq!(shorter.check(), Err(OperationError::Cancelled));
}
