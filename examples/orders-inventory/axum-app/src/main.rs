#![forbid(unsafe_code)]

mod auth;
mod error;
mod handlers;
mod middleware;
mod pagination;
mod state;
mod traffic;

use axum::{
    middleware::from_fn_with_state,
    routing::{get, post},
    Json, Router,
};
use std::{future::IntoFuture, net::SocketAddr, process::ExitCode, time::Duration};
use tokio_util::sync::CancellationToken;
use tower_http::limit::RequestBodyLimitLayer;

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
async fn run() -> Result<(), &'static str> {
    let args: Vec<_> = std::env::args()
        .skip(1)
        .filter(|value| value != "serve")
        .collect();
    let addr: SocketAddr = match args.as_slice() {
        [] => "127.0.0.1:8081"
            .parse()
            .map_err(|_| "invalid default bind address")?,
        [flag, address] if flag == "--addr" => {
            address.parse().map_err(|_| "invalid bind address")?
        }
        _ => return Err("usage: orders-axum [serve] [--addr 127.0.0.1:8081]"),
    };
    let state = state::State::from_env()
        .await
        .map_err(|_| "configured resources could not be started")?;
    let router = Router::new()
        .route(
            "/health/live",
            get(|| async { Json(serde_json::json!({"status":"live"})) }),
        )
        .route("/health/ready", get(handlers::ready))
        .route("/v1/products", get(handlers::products))
        .route("/v1/products/{id}", get(handlers::product))
        .route("/v1/catalog/{id}", get(handlers::catalog))
        .route(
            "/v1/orders",
            get(handlers::orders).post(handlers::create_order),
        )
        .route("/v1/orders/{id}", get(handlers::order))
        .route("/v1/inventory/{id}/adjust", post(handlers::adjust))
        .route("/v1/audit", get(handlers::audits))
        .route("/v1/metrics", get(handlers::metrics))
        .layer(RequestBodyLimitLayer::new(65536))
        .layer(from_fn_with_state(state.clone(), middleware::manage))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|_| "listener could not be bound")?;
    let stop = CancellationToken::new();
    let outcome = {
        let serving = axum::serve(listener, router)
            .with_graceful_shutdown(stop.clone().cancelled_owned())
            .into_future();
        tokio::pin!(serving);
        tokio::select! {
            result = &mut serving => result.map_err(|_| "server failed"),
            _ = shutdown_signal() => {
                stop.cancel();
                match tokio::time::timeout(Duration::from_secs(6), &mut serving).await {
                    Ok(result) => result.map_err(|_| "server failed during drain"),
                    Err(_) => Err("server drain deadline expired"),
                }
            }
        }
    };
    // Resources outlive accepted HTTP work. SQLx is the owner of native pool recovery.
    tokio::time::timeout(Duration::from_secs(3), state.pool.close())
        .await
        .map_err(|_| "database pool did not close within its deadline")?;
    state.catalog.invalidate_all();
    state.catalog.run_pending_tasks().await;
    outcome
}
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut termination) => {
                tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = termination.recv() => {} }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
