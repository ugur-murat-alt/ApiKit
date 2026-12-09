//! Opt-in in-process request diagnostics. Never automatically exposed to clients.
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
