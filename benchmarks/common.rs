//! Identical workload handlers, argument validation and runtime for both servers.
use axum::{response::IntoResponse, Json};
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, time::Duration};

pub const BODY_LIMIT: usize = 64 * 1024;
pub const TEXT: &str = "Hello, APIKit!";

#[derive(Clone, Copy)]
pub struct Options {
    pub addr: SocketAddr,
    pub workers: usize,
    pub capacity: usize,
    pub timeout: Duration,
    pub metrics: bool,
    pub resources: usize,
    pub active: bool,
}

impl Options {
    pub fn parse() -> Result<Self, Box<dyn std::error::Error>> {
        let mut options = Self {
            addr: "127.0.0.1:0".parse()?,
            workers: 2,
            capacity: 128,
            timeout: Duration::from_secs(2),
            metrics: false,
            resources: 0,
            active: false,
        };
        let mut args = std::env::args().skip(1);
        while let Some(key) = args.next() {
            if key == "--metrics" {
                options.metrics = true;
                continue;
            }
            if key == "--active" {
                options.active = true;
                continue;
            }
            let value = args.next().ok_or("missing argument value")?;
            match key.as_str() {
                "--addr" => options.addr = value.parse()?,
                "--workers" => options.workers = value.parse()?,
                "--capacity" => options.capacity = value.parse()?,
                "--resources" => options.resources = value.parse()?,
                "--timeout-ms" => options.timeout = Duration::from_millis(value.parse()?),
                _ => return Err("unknown benchmark option".into()),
            }
        }
        if !options.addr.ip().is_loopback()
            || options.resources > 128
            || !(1..=8).contains(&options.workers)
            || !(1..=1024).contains(&options.capacity)
            || !(Duration::from_millis(10)..=Duration::from_secs(10)).contains(&options.timeout)
        {
            return Err("benchmark requires loopback and bounded settings".into());
        }
        if options.active
            && !cfg!(all(
                feature = "auth-api-key",
                feature = "cache-memory",
                feature = "sqlite",
                feature = "schema-validation"
            ))
        {
            return Err(
                "--active requires auth-api-key,cache-memory,sqlite,schema-validation".into(),
            );
        }
        Ok(options)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Payload {
    pub id: u64,
    pub message: String,
    pub values: Vec<u32>,
}

#[cfg(all(
    feature = "auth-api-key",
    feature = "cache-memory",
    feature = "sqlite",
    feature = "schema-validation"
))]
pub const API_KEY: &str = "benchmark-only-key-000000000000000000000000";

#[cfg(all(
    feature = "auth-api-key",
    feature = "cache-memory",
    feature = "sqlite",
    feature = "schema-validation"
))]
pub const PAYLOAD_BYTES: &[u8] = br#"{"id":42,"message":"APIKit benchmark","values":[1,2,3,5,8]}"#;

#[cfg(all(
    feature = "auth-api-key",
    feature = "cache-memory",
    feature = "sqlite",
    feature = "schema-validation"
))]
pub fn payload_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object", "required": ["id", "message", "values"],
        "additionalProperties": false,
        "properties": {
            "id": {"type": "integer", "minimum": 0, "maximum": u64::MAX},
            "message": {"type": "string"},
            "values": {"type": "array", "items": {
                "type": "integer", "minimum": 0, "maximum": u32::MAX
            }}
        }
    })
}

pub async fn plaintext() -> &'static str {
    TEXT
}

pub async fn json() -> Json<Payload> {
    Json(Payload {
        id: 42,
        message: "APIKit benchmark".into(),
        values: vec![1, 2, 3, 5, 8],
    })
}

pub async fn echo(Json(value): Json<Payload>) -> impl IntoResponse {
    Json(value)
}

pub fn runtime(options: Options) -> Result<tokio::runtime::Runtime, std::io::Error> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(options.workers)
        .enable_all()
        .build()
}

pub async fn stop_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install benchmark termination signal");
        tokio::select! {
            _ = terminate.recv() => {},
            _ = tokio::signal::ctrl_c() => {},
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
