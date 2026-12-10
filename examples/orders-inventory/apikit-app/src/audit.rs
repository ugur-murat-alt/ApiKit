//! Prepare one real, redacted AuditRecord for insertion in the business transaction.
//! Buffered is not durable: the domain's INSERT and transaction commit provide persistence.
use apikit::{audit::*, core::OperationContext, prelude::*, TraceContext};
use async_trait::async_trait;
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct TransactionRecord(Mutex<Option<AuditRecord>>);

#[async_trait]
impl AuditSink for TransactionRecord {
    async fn append(
        &self,
        record: &AuditRecord,
        _: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError> {
        let mut slot = self.0.lock().map_err(|_| AuditSinkError::Unavailable)?;
        if slot.is_some() {
            return Err(AuditSinkError::Rejected);
        }
        *slot = Some(record.clone());
        Ok(AuditDurability::Buffered)
    }

    async fn flush(&self, _: &OperationContext) -> Result<(), AuditSinkError> {
        if self
            .0
            .lock()
            .map_err(|_| AuditSinkError::Unavailable)?
            .is_some()
        {
            return Err(AuditSinkError::OutcomeUnknown);
        }
        Ok(())
    }
}

pub async fn prepare(
    principal: &PrincipalContext,
    action: &'static str,
    kind: &'static str,
    trace: &TraceContext,
    operation: &OperationContext,
) -> ApiResult<Value> {
    let buffer = Arc::new(TransactionRecord::default());
    let trail = AuditTrail::new(buffer.clone(), 1).map_err(|_| ApiError::internal())?;
    let actor = AuditActor::from_principal(AuditActorKind::Service, principal)
        .map_err(|_| ApiError::internal())?;
    let event = AuditEvent::new(
        actor,
        AuditCode::new(action).map_err(|_| ApiError::internal())?,
        AuditResourceRef::new(AuditCode::new(kind).map_err(|_| ApiError::internal())?),
        AuditOutcome::Succeeded,
    )
    .with_correlation(trace);
    let receipt = trail
        .record(event, operation)
        .await
        .map_err(|_| ApiError::internal())?;
    if receipt.durability != AuditDurability::Buffered {
        return Err(ApiError::internal());
    }
    let record = buffer
        .0
        .lock()
        .map_err(|_| ApiError::internal())?
        .take()
        .ok_or_else(ApiError::internal)?;
    trail
        .shutdown(operation)
        .await
        .map_err(|_| ApiError::internal())?;
    serde_json::to_value(record).map_err(|_| ApiError::internal())
}
