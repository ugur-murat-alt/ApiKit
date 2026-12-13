//! Opt-in in-process request diagnostics. Never automatically exposed to clients.
use crate::core::trace_context::{TraceContext, MAX_TRACESTATE_BYTES};
use axum::http::{HeaderMap, HeaderValue};
use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Clone, Debug, Serialize)]
pub struct TraceEvent {
    pub stage: &'static str,
    pub outcome: &'static str,
    pub elapsed_ms: f64,
}

#[derive(Clone, Debug)]
pub struct TraceCapture {
    start: Instant,
    events: Arc<Mutex<Vec<TraceEvent>>>,
}
impl Default for TraceCapture {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            events: Arc::new(Mutex::new(Vec::new())),
        }
    }
}
impl TraceCapture {
    /// Static labels only; never attach request payloads, credentials or raw SQL errors.
    pub fn record(&self, stage: &'static str, outcome: &'static str) {
        if let Ok(mut events) = self.events.lock() {
            if events.len() < 64 {
                events.push(TraceEvent {
                    stage,
                    outcome,
                    elapsed_ms: self.start.elapsed().as_secs_f64() * 1000.0,
                });
            }
        }
    }
    pub fn events(&self) -> Vec<TraceEvent> {
        self.events.lock().map(|v| v.clone()).unwrap_or_default()
    }
}

/// Read one valid parent. Duplicate parents are ambiguous and ignored. Multiple
/// vendor-state header fields are combined in wire order under a fixed bound.
/// Invalid state does not invalidate its otherwise valid parent. This never
/// reads baggage, credentials, user IDs, or untrusted correlation headers.
pub fn extract_trace_context(headers: &HeaderMap) -> Option<TraceContext> {
    let mut parents = headers.get_all("traceparent").iter();
    let parent = parents.next()?.to_str().ok()?;
    if parents.next().is_some() {
        return None;
    }
    // Validate the parent before inspecting any vendor data.
    let context = TraceContext::parse(parent, None).ok()?;
    let mut state = String::new();
    for (index, value) in headers.get_all("tracestate").iter().enumerate() {
        if index >= crate::core::trace_context::MAX_TRACESTATE_MEMBERS {
            return Some(context);
        }
        let Ok(value) = value.to_str() else {
            return Some(context);
        };
        let separator = usize::from(index != 0);
        if state.len() + separator > MAX_TRACESTATE_BYTES
            || value.len() > MAX_TRACESTATE_BYTES - state.len() - separator
        {
            return Some(context);
        }
        if separator != 0 {
            state.push(',');
        }
        state.push_str(value);
    }
    TraceContext::parse(parent, Some(&state)).ok()
}

/// Replace existing trace headers with a validated local context. The caller
/// chooses its outbound peer/trust policy and creates a child span first.
/// This does not attach arbitrary baggage or authorize a destination.
pub fn inject_trace_context(headers: &mut HeaderMap, context: &TraceContext) {
    headers.insert(
        "traceparent",
        HeaderValue::from_bytes(&context.traceparent_bytes()).expect("validated traceparent"),
    );
    headers.remove("tracestate");
    if let Some(state) = context.tracestate() {
        headers.insert(
            "tracestate",
            HeaderValue::from_str(state).expect("validated tracestate"),
        );
    }
}
