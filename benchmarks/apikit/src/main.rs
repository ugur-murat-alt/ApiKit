#![forbid(unsafe_code)]
#[path = "../../common.rs"]
mod common;
#[cfg(all(
    feature = "auth-api-key",
    feature = "cache-memory",
    feature = "sqlite",
    feature = "schema-validation"
))]
mod active;

use apikit::core::{Registry, Resource, ResourceError, ResourceSpec};
use apikit::{Access, Api, AppState, Config, Endpoint, HttpMethod};
use async_trait::async_trait;
use std::sync::Arc;

struct FixtureResource;
#[async_trait]
impl Resource for FixtureResource {
    type Handle = u64;
    async fn start(&self, _: &Registry) -> Result<u64, ResourceError> {
        Ok(42)
    }
    async fn stop(&self, _: Arc<u64>) -> Result<(), ResourceError> {
        Ok(())
    }
}

async fn resources(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> axum::Json<serde_json::Value> {
    let value = state
        .resources()
        .get::<u64>("fixture-000")
        .map(|value| *value)
        .unwrap_or(0);
    axum::Json(serde_json::json!({"value": value}))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = common::Options::parse()?;
    let startup = std::time::Instant::now();
    common::runtime(options)?.block_on(async move {
        let timeout = options.timeout;
        let mut api = Api::new("benchmark")
            .config(Config {
                request_timeout: timeout,
                max_concurrent_requests: options.capacity,
                max_body_bytes: common::BODY_LIMIT,
            })
            .route(
                Endpoint::new(HttpMethod::Get, "/plaintext", Access::Public, 200),
                common::plaintext,
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/json", Access::Public, 200),
                common::json,
            )
            .route(
                Endpoint::new(HttpMethod::Post, "/echo", Access::Public, 200),
                common::echo,
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/resources", Access::Public, 200),
                resources,
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/slow", Access::Public, 200),
                move || async move {
                    println!("SLOW_ENTERED");
                    tokio::time::sleep(timeout + std::time::Duration::from_millis(50)).await;
                    "late"
                },
            );
        for index in 0..options.resources {
            api = api.resource(ResourceSpec::new(
                format!("fixture-{index:03}"),
                FixtureResource,
            ));
        }
        if options.metrics {
            api = api.metrics(apikit::metrics::Metrics::new(32)?);
        }
        #[cfg(all(
            feature = "auth-api-key",
            feature = "cache-memory",
            feature = "sqlite",
            feature = "schema-validation"
        ))]
        if options.active {
            api = active::configure(api)?;
        }
        let running = api.build().await?;
        let listener = tokio::net::TcpListener::bind(options.addr).await?;
        eprintln!("STARTUP_ELAPSED_NS={}", startup.elapsed().as_nanos());
        println!("LISTEN {}", listener.local_addr()?);
        // Both benchmark binaries use exactly Axum's transport. Product-owned
        // serve/drain regressions are separate. Active resources are disposable
        // and remain owned by RunningApi through server shutdown.
        let server =
            axum::serve(listener, running.router()).with_graceful_shutdown(common::stop_signal());
        server.await?;
        running.shutdown().await?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })
}
