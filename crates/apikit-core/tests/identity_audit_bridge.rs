use apikit_rs_core::{
    audit::{
        AuditActor, AuditActorKind, AuditCode, AuditDurability, AuditError, AuditEvent,
        AuditOutcome, AuditRecord, AuditRedaction, AuditResourceRef, AuditSink, AuditSinkError,
        AuditTrail,
    },
    identity::{
        AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId, SubjectId, TenantId,
    },
    CancellationToken, OperationContext,
};
use async_trait::async_trait;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::time::Instant;

fn principal(issuer: &str, subject: &str, tenant: Option<&str>) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new(issuer).unwrap(),
            SubjectId::new(subject).unwrap(),
        ),
        tenant.map(|tenant| TenantId::new(tenant).unwrap()),
        [],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap()
}

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}

#[derive(Default)]
struct Capture(Mutex<Vec<AuditRecord>>);

#[async_trait]
impl AuditSink for Capture {
    async fn append(
        &self,
        record: &AuditRecord,
        _: &OperationContext,
    ) -> Result<AuditDurability, AuditSinkError> {
        self.0.lock().unwrap().push(record.clone());
        Ok(AuditDurability::Buffered)
    }

    async fn flush(&self, _: &OperationContext) -> Result<(), AuditSinkError> {
        Ok(())
    }
}

fn event(principal: &PrincipalContext) -> AuditEvent {
    AuditEvent::new(
        AuditActor::from_principal(AuditActorKind::User, principal).unwrap(),
        AuditCode::new("record.read").unwrap(),
        AuditResourceRef::new(AuditCode::new("record").unwrap()),
        AuditOutcome::Succeeded,
    )
}

#[test]
fn canonical_principal_keys_preserve_issuer_and_component_boundaries() {
    let keys = [
        principal("issuer-a", "subject", None),
        principal("issuer-b", "subject", None),
        principal("issuer:a", "b", None),
        principal("issuer", "a:b", None),
        principal("issuer-a", "Subject", None),
    ];
    for (index, principal) in keys.iter().enumerate() {
        let key = principal.identity().opaque_key();
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(!keys[..index]
            .iter()
            .any(|previous| previous.identity().opaque_key() == key));
    }
    let maximum = principal(&"i".repeat(2048), &"s".repeat(255), Some(&"t".repeat(128)));
    assert!(AuditActor::from_principal(AuditActorKind::Service, &maximum).is_ok());
    assert_eq!(maximum.identity().opaque_key().len(), 64);
}

#[tokio::test]
async fn audit_uses_verified_identity_and_exact_tenant_with_explicit_preservation() {
    let sink = Arc::new(Capture::default());
    let trail =
        AuditTrail::with_redaction(sink.clone(), 1, AuditRedaction::PreserveOpaqueIdentifiers)
            .unwrap();
    let a = principal("https://issuer-a.example", "same-subject", Some("Tenant_A"));
    let b = principal("https://issuer-b.example", "same-subject", Some("tenant_b"));
    let unscoped = principal("https://issuer-a.example", "unscoped", None);
    for principal in [&a, &b, &unscoped] {
        trail.record(event(principal), &context()).await.unwrap();
    }
    let records = sink.0.lock().unwrap();
    assert_eq!(
        records[0].actor_id.as_deref(),
        Some(a.identity().opaque_key().as_str())
    );
    assert_ne!(records[0].actor_id, records[1].actor_id);
    assert_eq!(records[0].tenant_id.as_deref(), Some("Tenant_A"));
    assert_eq!(records[1].tenant_id.as_deref(), Some("tenant_b"));
    assert_eq!(records[2].tenant_id, None);
    for record in records.iter() {
        let serialized = serde_json::to_string(record).unwrap();
        assert!(!serialized.contains("https://"));
        assert!(!serialized.contains("same-subject"));
        assert!(!format!("{record:?}").contains("Tenant_A"));
    }
}

#[tokio::test]
async fn principal_mapping_does_not_bypass_default_audit_redaction() {
    let sink = Arc::new(Capture::default());
    let trail = AuditTrail::new(sink.clone(), 1).unwrap();
    let principal = principal("private-issuer", "private-subject", Some("private-tenant"));
    trail.record(event(&principal), &context()).await.unwrap();
    let records = sink.0.lock().unwrap();
    assert_eq!(records[0].actor_id.as_deref(), Some("[REDACTED]"));
    assert_eq!(records[0].tenant_id.as_deref(), Some("[REDACTED]"));
    let serialized = serde_json::to_string(&records[0]).unwrap();
    assert!(!serialized.contains("private-"));
    assert!(!serialized.contains(&principal.identity().opaque_key()));
}

#[test]
fn audit_rejects_expired_principals_and_anonymous_kind() {
    let principal = principal("issuer", "subject", Some("tenant"));
    assert!(matches!(
        AuditActor::from_principal(AuditActorKind::Anonymous, &principal),
        Err(AuditError::InvalidField)
    ));
    let expired = PrincipalContext::from_verified(
        principal.identity().clone(),
        principal.tenant().cloned(),
        [],
        [],
        AuthenticationMethod::Jwt,
        Some(SystemTime::now() - Duration::from_secs(1)),
    )
    .unwrap();
    assert!(matches!(
        AuditActor::from_principal(AuditActorKind::User, &expired),
        Err(AuditError::InvalidField)
    ));
}
