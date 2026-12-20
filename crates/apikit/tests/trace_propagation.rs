use apikit_rs::{
    axum::http::{HeaderMap, HeaderValue},
    core::trace_context::TraceContext,
    extract_trace_context, inject_trace_context,
};

const PARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

#[test]
fn duplicate_parents_are_ignored_and_multiple_state_fields_keep_order() {
    let mut headers = HeaderMap::new();
    headers.append("traceparent", HeaderValue::from_static(PARENT));
    headers.append("tracestate", HeaderValue::from_static("rojo=one"));
    headers.append("tracestate", HeaderValue::from_static("congo=two"));
    assert_eq!(
        extract_trace_context(&headers).unwrap().tracestate(),
        Some("rojo=one,congo=two")
    );
    headers.append("traceparent", HeaderValue::from_static(PARENT));
    assert!(extract_trace_context(&headers).is_none());
}

#[test]
fn orphaned_invalid_or_oversized_state_does_not_escape_validation() {
    let mut headers = HeaderMap::new();
    headers.insert("tracestate", HeaderValue::from_static("vendor=orphan"));
    assert!(extract_trace_context(&headers).is_none());
    headers.insert("traceparent", HeaderValue::from_static(PARENT));
    headers.insert(
        "tracestate",
        HeaderValue::from_str(&format!("vendor={}", "a".repeat(600))).unwrap(),
    );
    assert!(extract_trace_context(&headers)
        .unwrap()
        .tracestate()
        .is_none());
    headers.insert("tracestate", HeaderValue::from_static("vendor=a,vendor=b"));
    assert!(extract_trace_context(&headers)
        .unwrap()
        .tracestate()
        .is_none());
}

#[test]
fn injection_replaces_all_previous_trace_values_and_removes_stale_state() {
    let context = TraceContext::new_root();
    let mut headers = HeaderMap::new();
    headers.append("traceparent", HeaderValue::from_static(PARENT));
    headers.append("traceparent", HeaderValue::from_static("bad"));
    headers.insert("tracestate", HeaderValue::from_static("vendor=stale"));
    inject_trace_context(&mut headers, &context);
    assert_eq!(headers.get_all("traceparent").iter().count(), 1);
    assert!(!headers.contains_key("tracestate"));
    assert_eq!(extract_trace_context(&headers).unwrap(), context);
    assert!(!headers.contains_key("baggage"));
    assert!(!headers.contains_key("x-request-id"));
}
