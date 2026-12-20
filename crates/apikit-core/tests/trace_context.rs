use apikit_rs_core::trace_context::{TraceContext, MAX_TRACEPARENT_BYTES, MAX_TRACESTATE_BYTES};

const PARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

#[test]
fn emitted_parent_retains_fixed_width_ids_and_both_sampling_flags() {
    for parent in [
        "00-00000000000000000000000000000001-0000000000000001-00",
        "00-ffffffffffffffffffffffffffffffff-ffffffffffffffff-01",
    ] {
        let context = TraceContext::parse(parent, None).unwrap();
        let emitted = context.traceparent();
        assert_eq!(emitted.len(), 55);
        assert_eq!(emitted, parent);
        assert_eq!(context.traceparent_bytes().as_slice(), parent.as_bytes());
        assert_eq!(TraceContext::parse(&emitted, None).unwrap(), context);
    }
}

#[test]
fn byte_header_and_identifier_display_preserve_every_hex_byte() {
    for byte in 0..=u8::MAX {
        // Keep the IDs nonzero even for byte zero. Formatting here is an
        // independent reference for the fixed-width encoder used in production.
        let octet = format!("{byte:02x}");
        let trace_id = format!("01{}", octet.repeat(15));
        let span_id = format!("01{}", octet.repeat(7));
        for sampled in [false, true] {
            let expected = format!("00-{trace_id}-{span_id}-{:02x}", u8::from(sampled));
            let context = TraceContext::parse(&expected, None).unwrap();
            assert_eq!(context.traceparent_bytes().as_slice(), expected.as_bytes());
            assert_eq!(context.traceparent(), expected);
            assert_eq!(context.trace_id().to_string(), trace_id);
            assert_eq!(context.span_id().to_string(), span_id);
        }
    }
}

#[test]
fn valid_parent_and_children_preserve_trace_and_change_span() {
    let parent = TraceContext::parse(PARENT, Some("rojo=one, congo=two")).unwrap();
    assert!(parent.sampled());
    assert_eq!(parent.traceparent(), PARENT);
    assert_eq!(parent.tracestate(), Some("rojo=one,congo=two"));
    let child = parent.child();
    assert_eq!(parent.trace_id(), child.trace_id());
    assert_ne!(parent.span_id(), child.span_id());
    assert_eq!(parent.tracestate(), child.tracestate());
    assert!(!parent.child_with_sampling(false).sampled());
    assert!(!TraceContext::new_root().sampled());
    assert_eq!(parent.trace_id().as_bytes().len(), 16);
    assert_eq!(parent.span_id().as_bytes().len(), 8);
}

#[test]
fn malformed_and_zero_identifiers_are_rejected_without_echoing_input() {
    for parent in [
        "",
        "secret",
        "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01",
        "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-0x",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01-extra",
        "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01extra",
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-0é",
    ] {
        let error = TraceContext::parse(parent, Some("secret=value")).unwrap_err();
        assert_eq!(error.to_string(), "invalid traceparent");
        assert!(!format!("{error:?}").contains("secret"));
    }
    assert!(TraceContext::parse(&"x".repeat(MAX_TRACEPARENT_BYTES + 1), None).is_err());
}

#[test]
fn future_version_known_prefix_is_downgraded_and_unknown_flags_are_cleared() {
    let parent = TraceContext::parse(
        "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-09-unknown",
        None,
    )
    .unwrap();
    assert!(parent.sampled());
    assert_eq!(parent.traceparent(), PARENT);
    assert_eq!(parent.traceparent_bytes().as_slice(), PARENT.as_bytes());
}

#[test]
fn invalid_state_never_discards_valid_parent_or_exposes_vendor_state() {
    for state in [
        "vendor=a,vendor=b",
        "UPPER=value",
        "9vendor=value",
        "vendor=",
        "vendor=secret=value",
        "vendor=secret\nvalue",
        "vendor=secret\tvalue",
        "vendor=秘密",
        "tenant@system@extra=value",
    ] {
        let parent = TraceContext::parse(PARENT, Some(state)).unwrap();
        assert_eq!(parent.tracestate(), None);
        assert_eq!(parent.traceparent(), PARENT);
    }
    let state = "v=secret";
    let parent = TraceContext::parse(PARENT, Some(state)).unwrap();
    assert!(!format!("{parent:?}").contains("secret"));
    assert_eq!(parent.without_tracestate().tracestate(), None);
}

#[test]
fn state_member_byte_and_value_bounds_are_enforced() {
    let state = (0..32)
        .map(|n| format!("v{n}=ok"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(TraceContext::parse(PARENT, Some(&state))
        .unwrap()
        .tracestate()
        .is_some());
    assert!(
        TraceContext::parse(PARENT, Some(&format!("{state},v32=ok")))
            .unwrap()
            .tracestate()
            .is_none()
    );
    let state = format!("v={}", "a".repeat(257));
    assert!(TraceContext::parse(PARENT, Some(&state))
        .unwrap()
        .tracestate()
        .is_none());
    let state = "a".repeat(MAX_TRACESTATE_BYTES + 1);
    assert!(TraceContext::parse(PARENT, Some(&state))
        .unwrap()
        .tracestate()
        .is_none());
    assert_eq!(
        TraceContext::parse(PARENT, Some("  ,\t, a=x , 1tenant@system=y"))
            .unwrap()
            .tracestate(),
        Some("a=x,1tenant@system=y")
    );
}
