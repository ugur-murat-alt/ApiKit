//! Prepare one real, redacted AuditRecord for insertion in the business transaction.
//! Preparation has no durability receipt: the domain's INSERT and commit persist it.
use apikit::{audit::*, core::OperationContext, prelude::*, TraceContext};
use serde_json::Value;

pub fn prepare(
    principal: &PrincipalContext,
    action: &'static str,
    kind: &'static str,
    trace: &TraceContext,
    operation: &OperationContext,
) -> ApiResult<Value> {
    let actor = AuditActor::from_principal(AuditActorKind::Service, principal)
        .map_err(|_| ApiError::internal())?;
    let event = AuditEvent::new(
        actor,
        AuditCode::new(action).map_err(|_| ApiError::internal())?,
        AuditResourceRef::new(AuditCode::new(kind).map_err(|_| ApiError::internal())?),
        AuditOutcome::Succeeded,
    )
    .with_correlation(trace);
    let record = event.prepare(operation).map_err(|_| ApiError::internal())?;
    serde_json::to_value(record).map_err(|_| ApiError::internal())
}
