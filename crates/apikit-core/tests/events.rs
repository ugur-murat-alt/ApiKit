#![cfg(feature = "events")]

use apikit_rs_core::{
    events::{Event, EventDescriptor, EventEnvelope, EventError, EventMessage},
    identity::{
        AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId, SubjectId, TenantId,
    },
    trace_context::TraceContext,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct Created {
    value: String,
}
impl Event for Created {
    const NAME: &'static str = "order.created";
    const VERSION: u32 = 1;
}

#[derive(Debug, Serialize, Deserialize)]
struct CreatedV2 {
    value: String,
}
impl Event for CreatedV2 {
    const NAME: &'static str = "order.created";
    const VERSION: u32 = 2;
}

#[test]
fn version_and_envelope_contracts_are_exact_and_bounded() {
    let envelope = EventEnvelope::new(
        "orders",
        Created {
            value: "one".into(),
        },
    )
    .unwrap();
    let bytes = envelope.to_json(2048).unwrap();
    let restored = EventEnvelope::<Created>::from_json(&bytes, 2048).unwrap();
    assert_eq!(restored.id(), envelope.id());
    assert_eq!(restored.source(), "orders");
    assert_eq!(restored.payload(), envelope.payload());
    assert_eq!(
        EventEnvelope::<CreatedV2>::from_json(&bytes, 2048).unwrap_err(),
        EventError::ContractMismatch
    );
    assert_eq!(envelope.to_json(32), Err(EventError::TooLarge));
    assert_eq!(
        EventEnvelope::<Created>::from_json(&bytes, 32).unwrap_err(),
        EventError::TooLarge
    );
    assert!(EventDescriptor::new("invalid name", 1).is_err());
    assert!(EventDescriptor::new("order.created", 0).is_err());
    assert!(EventEnvelope::new(
        "private/path",
        Created {
            value: "one".into()
        }
    )
    .is_err());
}

#[test]
fn malformed_wire_metadata_is_rejected_before_typed_delivery() {
    let event = EventEnvelope::new(
        "orders",
        Created {
            value: "one".into(),
        },
    )
    .unwrap();
    let value = serde_json::to_value(&event).unwrap();
    for (field, replacement) in [
        ("envelope_version", serde_json::json!(2)),
        (
            "id",
            serde_json::json!("00000000-0000-0000-0000-000000000000"),
        ),
        ("version", serde_json::json!(0)),
        ("event_type", serde_json::json!("bad name")),
        ("traceparent", serde_json::json!("untrusted")),
        ("tenant", serde_json::json!("tenant/other")),
        ("actor", serde_json::json!("raw-sensitive-subject")),
        ("occurred_at_ms", serde_json::json!(0)),
    ] {
        let mut changed = value.clone();
        changed[field] = replacement;
        let bytes = serde_json::to_vec(&changed).unwrap();
        assert!(EventMessage::from_json(&bytes, 2048).is_err(), "{field}");
        assert!(
            EventEnvelope::<Created>::from_json(&bytes, 2048).is_err(),
            "{field}"
        );
    }
}

#[test]
fn serialized_attribution_does_not_restore_verified_identity() {
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("trusted-issuer").unwrap(),
            SubjectId::new("private-subject").unwrap(),
        ),
        Some(TenantId::new("tenant-a").unwrap()),
        [],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap();
    let envelope = EventEnvelope::new(
        "orders",
        Created {
            value: "sensitive-payload".into(),
        },
    )
    .unwrap()
    .with_principal(&principal)
    .unwrap();
    assert!(envelope.principal().is_some());
    assert_eq!(envelope.tenant(), Some("tenant-a"));
    let bytes = envelope.to_json(2048).unwrap();
    let text = std::str::from_utf8(&bytes).unwrap();
    assert!(!text.contains("private-subject"));
    assert!(!text.contains("trusted-issuer"));
    let decoded = EventEnvelope::<Created>::from_json(&bytes, 2048).unwrap();
    assert!(decoded.principal().is_none());
    assert_eq!(decoded.tenant(), Some("tenant-a"));
    assert_eq!(decoded.actor().unwrap().len(), 64);
    assert!(!format!("{decoded:?}").contains("sensitive-payload"));
    let transported = EventMessage::from_json(&bytes, 2048)
        .unwrap()
        .decode::<Created>()
        .unwrap();
    assert!(transported.principal().is_none());
    let local = envelope
        .into_message(2048)
        .unwrap()
        .decode::<Created>()
        .unwrap();
    assert!(local.principal().is_some());
}

#[test]
fn validated_trace_correlation_survives_the_wire_without_vendor_state() {
    let trace = TraceContext::parse(
        "00-12345678901234567890123456789012-1234567890123456-01",
        Some("vendor=private"),
    )
    .unwrap();
    let envelope = EventEnvelope::new(
        "orders",
        Created {
            value: "one".into(),
        },
    )
    .unwrap()
    .with_trace_context(&trace);
    assert_eq!(envelope.trace_context().trace_id(), trace.trace_id());
    assert_ne!(envelope.trace_context().span_id(), trace.span_id());
    let bytes = envelope.to_json(2048).unwrap();
    assert!(!std::str::from_utf8(&bytes).unwrap().contains("private"));
    let decoded = EventEnvelope::<Created>::from_json(&bytes, 2048).unwrap();
    assert_eq!(decoded.trace_context().trace_id(), trace.trace_id());
    assert!(decoded.trace_context().tracestate().is_none());
}
