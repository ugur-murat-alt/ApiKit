//! A program with a listener and routes of its own keeps what `serve` gives.
#![cfg(feature = "sse")]
use apikit_rs::{
    axum::{self, extract::ConnectInfo, routing::get, serve::Listener, Router},
    core::{CancellationToken, OperationContext, ResourceError},
    prelude::*,
    realtime::{ConnectionError, ConnectionPolicy},
    ApiListener, AppError, LifecycleConfig, RunningApi, TrustedProxies,
};
use std::{
    future::IntoFuture,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Notify,
};

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded test")
}

/// Tells when it is stopped, which must be after the last connection.
#[derive(Clone, Default)]
struct Database(Arc<Mutex<Vec<&'static str>>>);

#[async_trait::async_trait]
impl Resource for Database {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        Ok(())
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        self.0.lock().unwrap().push("database stopped");
        Ok(())
    }
}

async fn application(database: &Database, max_connections: usize) -> RunningApi {
    Api::new("inside")
        .client_info(TrustedProxies::none())
        .lifecycle(LifecycleConfig {
            max_connections,
            drain_timeout: Duration::from_millis(600),
            abort_timeout: Duration::from_millis(600),
            ..LifecycleConfig::default()
        })
        .resource(ResourceSpec::new("database", database.clone()))
        .route(
            Endpoint::new(HttpMethod::Get, "/who", Access::Public, 200),
            |FromScope(context): FromScope<OperationContext>| async move {
                context.client().unwrap().address().to_string()
            },
        )
        .build()
        .await
        .unwrap()
}

async fn listener(running: &RunningApi) -> (ApiListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (running.listener(listener), address)
}

/// The rest of the program's site, which knows nothing of the package.
fn site() -> Router {
    Router::new().route(
        "/",
        get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move {
            format!("home of {}", peer.ip())
        }),
    )
}

async fn ask(stream: &mut TcpStream, path: &str) -> String {
    send(stream, path).await;
    answer(stream).await
}

async fn send(stream: &mut TcpStream, path: &str) {
    let request = format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
}

async fn answer(stream: &mut TcpStream) -> String {
    let mut answer = Vec::new();
    let mut buffer = [0; 1024];
    within(async {
        loop {
            let read = stream.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0, "{}", String::from_utf8_lossy(&answer));
            answer.extend_from_slice(&buffer[..read]);
            let text = String::from_utf8_lossy(&answer);
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map(|length| length.parse::<usize>().unwrap());
            if length == Some(body.len()) {
                break body.to_owned();
            }
        }
    })
    .await
}

#[tokio::test]
async fn the_programs_routes_and_these_share_a_listener() {
    let database = Database::default();
    let running = application(&database, 1).await;
    let (listener, address) = listener(&running).await;
    let service = site()
        .merge(running.router())
        .into_make_service_with_connect_info::<SocketAddr>();
    let stop = CancellationToken::new();
    let serving = tokio::spawn(
        axum::serve(listener, service)
            .with_graceful_shutdown(stop.clone().cancelled_owned())
            .into_future(),
    );
    let mut first = TcpStream::connect(address).await.unwrap();
    assert_eq!(ask(&mut first, "/").await, "home of 127.0.0.1");
    assert_eq!(ask(&mut first, "/who").await, "127.0.0.1");

    // The only place is taken: the next connection waits for it.
    let mut second = TcpStream::connect(address).await.unwrap();
    send(&mut second, "/who").await;
    let early = tokio::time::timeout(Duration::from_millis(100), second.readable()).await;
    assert!(early.is_err(), "more than max_connections");
    drop(first);
    assert_eq!(answer(&mut second).await, "127.0.0.1");

    // An idle connection does not hold up the end.
    let began = Instant::now();
    stop.cancel();
    within(running.shutdown()).await.unwrap();
    assert!(began.elapsed() < Duration::from_millis(500));
    within(serving).await.unwrap().unwrap();
    assert_eq!(*database.0.lock().unwrap(), ["database stopped"]);
}

#[tokio::test]
async fn shutdown_ends_a_connection_that_would_never_end() {
    let database = Database::default();
    let running = application(&database, 8).await;
    let (listener, address) = listener(&running).await;
    let router = running.router();
    let serving = tokio::spawn(axum::serve(listener, router).into_future());
    // Half a request, and nothing more.
    let mut client = TcpStream::connect(address).await.unwrap();
    client.write_all(b"GET /who HTT").await.unwrap();
    let mut other = TcpStream::connect(address).await.unwrap();
    ask(&mut other, "/health/live").await;

    // The program did not even tell its server to stop.
    let ended = within(running.shutdown()).await;
    assert!(
        matches!(
            ended,
            Err(AppError::DrainTimeout {
                active_requests: 0,
                active_connections: 2,
            })
        ),
        "{ended:?}"
    );
    assert_eq!(within(client.read(&mut [0; 16])).await.unwrap_or(0), 0);
    assert_eq!(*database.0.lock().unwrap(), ["database stopped"]);
    // Nobody waits afterwards for an answer that will not come.
    assert!(TcpStream::connect(address).await.is_err());
    serving.abort();
}

/// A request that never ends is cut off, and that is not a clean end.
#[tokio::test]
async fn shutdown_tells_that_it_cut_off_a_request() {
    let entered = Arc::new(Notify::new());
    let database = Database::default();
    let route = entered.clone();
    let running = Api::new("inside")
        .lifecycle(LifecycleConfig {
            drain_timeout: Duration::from_millis(300),
            ..LifecycleConfig::default()
        })
        .resource(ResourceSpec::new("database", database.clone()))
        .route(
            Endpoint::new(HttpMethod::Get, "/never", Access::Public, 200),
            move || {
                route.notify_one();
                std::future::pending::<&str>()
            },
        )
        .build()
        .await
        .unwrap();
    let (listener, address) = listener(&running).await;
    let serving = tokio::spawn(axum::serve(listener, running.router()).into_future());
    let mut hung = TcpStream::connect(address).await.unwrap();
    send(&mut hung, "/never").await;
    within(entered.notified()).await;
    let mut half = TcpStream::connect(address).await.unwrap();
    half.write_all(b"GET /never HTT").await.unwrap();
    let mut idle = TcpStream::connect(address).await.unwrap();
    ask(&mut idle, "/health/live").await;

    let ended = within(running.shutdown()).await;
    assert!(
        matches!(
            ended,
            Err(AppError::DrainTimeout {
                active_requests: 1,
                active_connections: 3,
            })
        ),
        "{ended:?}"
    );
    assert_eq!(*database.0.lock().unwrap(), ["database stopped"]);
    serving.abort();
}

#[tokio::test]
async fn an_answer_on_its_way_is_not_cut_off() {
    let entered = Arc::new(Notify::new());
    let database = Database::default();
    let running = {
        let entered = entered.clone();
        Api::new("inside")
            .resource(ResourceSpec::new("database", database.clone()))
            .route(
                Endpoint::new(HttpMethod::Get, "/large", Access::Public, 200),
                move || {
                    let entered = entered.clone();
                    async move {
                        entered.notify_one();
                        vec![b'x'; 8 * 1024 * 1024]
                    }
                },
            )
            .build()
            .await
            .unwrap()
    };
    let (mut listener, address) = listener(&running).await;
    let router = running.router();
    // A loop of the program itself: one connection, no axum server around it.
    let serving = tokio::spawn(async move {
        let (stream, _) = listener.accept().await;
        axum::serve(Once(Some(stream)), router).await
    });
    let mut client = TcpStream::connect(address).await.unwrap();
    client
        .write_all(b"GET /large HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    within(entered.notified()).await;
    let ending = tokio::spawn(running.shutdown());
    // The body is with the server; most of it is not with the client yet.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(database.0.lock().unwrap().is_empty(), "stopped too early");
    let mut answer = Vec::new();
    within(client.read_to_end(&mut answer)).await.unwrap();
    assert!(answer.len() > 8 * 1024 * 1024, "{}", answer.len());
    within(ending).await.unwrap().unwrap();
    serving.abort();
}

/// Hands out one connection that was accepted elsewhere.
struct Once(Option<apikit_rs::ApiConnection>);

impl Listener for Once {
    type Io = apikit_rs::ApiConnection;
    type Addr = ();
    async fn accept(&mut self) -> (Self::Io, ()) {
        match self.0.take() {
            Some(stream) => (stream, ()),
            None => std::future::pending().await,
        }
    }
    fn local_addr(&self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn an_open_event_stream_ends_with_the_application() {
    let database = Database::default();
    let running = Api::new("inside")
        .resource(ResourceSpec::new("database", database.clone()))
        .sse::<u8, _, _>(
            Endpoint::new(HttpMethod::Get, "/events", Access::Public, 200),
            ConnectionPolicy::default(),
            |_, connection| async move {
                let _connection = connection;
                std::future::pending::<Result<(), ConnectionError>>().await
            },
        )
        .build()
        .await
        .unwrap();
    let (listener, address) = listener(&running).await;
    let stop = CancellationToken::new();
    let serving = tokio::spawn(
        axum::serve(listener, running.router())
            .with_graceful_shutdown(stop.clone().cancelled_owned())
            .into_future(),
    );
    let mut client = TcpStream::connect(address).await.unwrap();
    client
        .write_all(b"GET /events HTTP/1.1\r\nhost: x\r\n\r\n")
        .await
        .unwrap();
    let mut buffer = [0; 1024];
    assert_ne!(within(client.read(&mut buffer)).await.unwrap(), 0);
    stop.cancel();
    within(running.shutdown()).await.unwrap();
    within(serving).await.unwrap().unwrap();
    assert_eq!(*database.0.lock().unwrap(), ["database stopped"]);
}
