use crate::{
    handlers,
    http::{self, AppState},
    outbox,
    settings::Settings,
};
use axum::{
    middleware::from_fn_with_state,
    routing::{get, post},
    Json, Router,
};
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use identity_session::Services;
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Semaphore, task::JoinSet};
use tokio_util::sync::CancellationToken;
use tower_http::limit::RequestBodyLimitLayer;

pub async fn run() -> Result<(), &'static str> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let address: SocketAddr = match args.as_slice() {
        [command] if command == "serve" => "127.0.0.1:8081".parse().expect("static address"),
        [command, flag, address] if command == "serve" && flag == "--addr" => {
            address.parse().map_err(|_| "Invalid listen address")?
        }
        _ => return Err("Usage: identity-axum serve [--addr 127.0.0.1:8081]"),
    };
    let settings = Settings::load()?;
    let config = settings
        .session_config()
        .map_err(|_| "Invalid identity configuration")?;
    let client_secret = settings.provider_secret()?.to_owned();
    let session_key = settings.session_key()?.to_owned();
    let startup_deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let pool = tokio::time::timeout_at(startup_deadline, settings.native_pool())
        .await
        .map_err(|_| "Identity startup deadline expired")??;
    let started = tokio::time::timeout_at(startup_deadline, async {
        let service = Services::start(pool.clone(), config, client_secret, session_key)
            .await
            .map_err(|_| "Identity services could not start")?;
        outbox::check(&pool)
            .await
            .map_err(|_| "Outbox schema is unavailable")?;
        Ok::<_, &'static str>(Arc::new(service))
    })
    .await
    .map_err(|_| "Identity startup deadline expired")
    .and_then(|result| result);
    let service = match started {
        Ok(service) => service,
        Err(error) => {
            close_pool(&pool).await?;
            return Err(error);
        }
    };
    let state = AppState {
        service: service.clone(),
        admission: Arc::new(Semaphore::new(64)),
    };
    let protected = |routes: axum::routing::MethodRouter<AppState>| {
        routes.route_layer(from_fn_with_state(state.clone(), http::authenticate))
    };
    let router = Router::new()
        .route("/auth/login", get(handlers::login))
        .route("/auth/callback", get(handlers::callback))
        .route("/auth/refresh", protected(post(handlers::refresh)))
        .route("/auth/logout", protected(post(handlers::logout)))
        .route(
            "/me",
            protected(get(handlers::me).patch(handlers::patch_profile)),
        )
        .route(
            "/me/preferences",
            protected(get(handlers::preferences).put(handlers::put_preferences)),
        )
        .route(
            "/me/sessions",
            protected(get(handlers::sessions).delete(handlers::revoke_all)),
        )
        .route(
            "/me/sessions/{session_id}",
            protected(axum::routing::delete(handlers::revoke_session)),
        )
        .route("/users", protected(get(handlers::users)))
        .route("/users/{user_id}", protected(get(handlers::user)))
        .route("/me/permissions", protected(get(handlers::permissions)))
        .route(
            "/health/live",
            get(|| async { Json(serde_json::json!({"status":"live"})) }),
        )
        .route("/health/ready", get(handlers::ready))
        .fallback(http::not_found)
        .method_not_allowed_fallback(http::method_not_allowed)
        .layer(RequestBodyLimitLayer::new(16 * 1024))
        .layer(from_fn_with_state(state.clone(), http::manage))
        .with_state(state);
    let listener = match TcpListener::bind(address).await {
        Ok(listener) => listener,
        Err(_) => {
            close_pool(&pool).await?;
            return Err("Listener could not be bound");
        }
    };
    let stop = CancellationToken::new();
    let mut tasks = JoinSet::new();
    tasks.spawn(outbox::worker(service.clone(), stop.clone()));
    tasks.spawn(outbox::retention(service, stop.clone()));
    let result = serve(listener, router, stop.clone()).await;
    stop.cancel();
    let tasks_result = match tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(result) = tasks.join_next().await {
            result.map_err(|_| "A background task failed")??;
        }
        Ok::<_, &'static str>(())
    })
    .await
    {
        Ok(result) => result,
        Err(_) => {
            tasks.abort_all();
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                while tasks.join_next().await.is_some() {}
            })
            .await;
            Err("Background task grace deadline expired")
        }
    };
    close_pool(&pool).await?;
    result.and(tasks_result)
}

async fn close_pool(pool: &sqlx::PgPool) -> Result<(), &'static str> {
    tokio::time::timeout(Duration::from_secs(2), pool.close())
        .await
        .map_err(|_| "Database pool shutdown deadline expired")
}

async fn serve(
    listener: TcpListener,
    router: Router,
    stop: CancellationToken,
) -> Result<(), &'static str> {
    let capacity = Arc::new(Semaphore::new(128));
    let mut connections = JoinSet::new();
    let mut outcome = Ok(());
    loop {
        tokio::select! {
            biased;
            _ = shutdown_signal() => { stop.cancel(); break; },
            _ = stop.cancelled() => break,
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if !matches!(result, Ok(Ok(()))) { outcome = Err("A connection task failed"); stop.cancel(); break; }
            }
            accepted = async {
                let permit = capacity.clone().acquire_owned().await.expect("private semaphore remains open");
                listener.accept().await.map(|(socket, _)| (socket, permit))
            } => {
                let (socket, permit) = match accepted {
                    Ok(accepted) => accepted,
                    Err(_) => { outcome = Err("Listener failed"); stop.cancel(); break; }
                };
                // Match APIKit's socket policy; an unsupported option is
                // nonfatal and does not release the connection's admission.
                let _ = socket.set_nodelay(true);
                let service = TowerToHyperService::new(router.clone());
                let cancellation = stop.clone();
                connections.spawn(async move {
                    let _permit = permit;
                    let mut builder = http1::Builder::new();
                    builder.timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(8)).max_buf_size(16 * 1024);
                    let connection = builder.serve_connection(TokioIo::new(socket), service);
                    tokio::pin!(connection);
                    tokio::select! {
                        _ = &mut connection => Ok::<_, &'static str>(()),
                        _ = cancellation.cancelled() => {
                            connection.as_mut().graceful_shutdown();
                            tokio::time::timeout(Duration::from_secs(6), &mut connection).await
                                .map(|_| ()).map_err(|_| "Connection forced after drain deadline")
                        }
                    }
                });
            }
        }
    }
    drop(listener);
    stop.cancel();
    if tokio::time::timeout(Duration::from_secs(6), async {
        while let Some(result) = connections.join_next().await {
            if !matches!(result, Ok(Ok(()))) {
                outcome = Err("Connection drain was not graceful");
            }
        }
    })
    .await
    .is_err()
    {
        connections.abort_all();
        let drained = tokio::time::timeout(Duration::from_secs(1), async {
            while connections.join_next().await.is_some() {}
        })
        .await;
        outcome = if drained.is_ok() {
            Err("Connection drain deadline expired")
        } else {
            Err("Connection cancellation was not confirmed")
        };
    }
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
