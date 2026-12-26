//! A client that is still sending when it is refused gets the answer, not a broken
//! connection.
use apikit_rs::{
    axum::{self, body::Bytes, routing::post, Router},
    core::CancellationToken,
    prelude::*,
    AppError, Config, LifecycleConfig,
};
use std::{future::IntoFuture, net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout, Instant},
};

/// More than the systems on both ends keep for a connection.
const LARGE: usize = 16 * 1024 * 1024;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

fn api() -> Api {
    let post = |path: &str| Endpoint::new(HttpMethod::Post, path, Access::Public, 200);
    Api::new("refused")
        .config(Config {
            max_body_bytes: LARGE,
            ..Config::default()
        })
        .lifecycle(LifecycleConfig {
            max_connections: 1,
            drain_timeout: ms(1000),
            ..LifecycleConfig::default()
        })
        .route_with_limits(
            post("/limited"),
            RequestLimits {
                max_body_bytes: Some(1000),
                ..RequestLimits::default()
            },
            |body: Bytes| async move { body.len().to_string() },
        )
        .route(post("/unread"), || async {
            Err::<(), _>(ApiError::new(StatusCode::CONFLICT, "not_now", "Not now."))
        })
}

struct Server {
    address: SocketAddr,
    stop: CancellationToken,
    serving: JoinHandle<Result<(), AppError>>,
}

impl Server {
    async fn start() -> Self {
        let running = api().build().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            address,
            stop,
            serving,
        }
    }

    async fn stop(self) {
        self.stop.cancel();
        self.serving.await.unwrap().unwrap();
    }
}

async fn begin(address: SocketAddr, path: &str, length: usize) -> TcpStream {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let head = format!("POST {path} HTTP/1.1\r\nhost: x\r\ncontent-length: {length}\r\n\r\n");
    stream.write_all(head.as_bytes()).await.unwrap();
    stream
}

/// As most clients do: first everything is sent, then the answer is read.
async fn send_all(address: SocketAddr, path: &str, pause: Duration) -> String {
    let mut stream = begin(address, path, LARGE).await;
    let part = vec![b'x'; LARGE / 16];
    for _ in 0..16 {
        stream.write_all(&part).await.expect("the server takes it");
        sleep(pause).await;
    }
    let mut answer = String::new();
    let read = timeout(Duration::from_secs(10), stream.read_to_string(&mut answer));
    read.await.expect("bounded").expect("a whole answer");
    answer
}

#[tokio::test]
async fn whoever_sends_everything_first_gets_the_answer() {
    let server = Server::start().await;
    for (path, status) in [("/limited", "413"), ("/unread", "409"), ("/none", "404")] {
        for pause in [ms(0), ms(20)] {
            let answer = send_all(server.address, path, pause).await;
            assert_eq!(&answer[9..12], status, "{answer}");
            assert!(answer.ends_with('}'), "{answer}");
        }
    }
    server.stop().await;
}

#[tokio::test]
async fn a_program_with_its_own_server_has_it_too() {
    let running = api().build().await.unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = tcp.local_addr().unwrap();
    let own = Router::new().route("/own", post(|| async { StatusCode::IM_A_TEAPOT }));
    let service = running.make_service(own.merge(running.router()));
    let stop = CancellationToken::new();
    let server = axum::serve(running.listener(tcp), service)
        .with_graceful_shutdown(stop.clone().cancelled_owned());
    let serving = tokio::spawn(server.into_future());
    for (path, status) in [("/own", "418"), ("/unread", "409")] {
        let answer = send_all(address, path, ms(5)).await;
        assert_eq!(&answer[9..12], status, "{answer}");
    }
    stop.cancel();
    let (served, ended) = tokio::join!(serving, running.shutdown());
    served.unwrap().unwrap();
    ended.unwrap();
}

/// The only place is free again soon, whatever the client does.
#[tokio::test]
async fn a_client_that_neither_sends_nor_leaves_is_let_go() {
    let server = Server::start().await;
    let mut silent = begin(server.address, "/unread", LARGE).await;
    let mut answer = String::new();
    silent.read_to_string(&mut answer).await.unwrap();
    assert_eq!(&answer[9..12], "409");
    let since = Instant::now();
    let mut next = begin(server.address, "/limited", 0).await;
    let mut byte = [0];
    let read = timeout(Duration::from_secs(20), next.read_exact(&mut byte)).await;
    read.expect("a place").unwrap();
    let waited = since.elapsed();
    assert!(waited > ms(3000) && waited < ms(9000), "{waited:?}");
    drop(next);
    drop(silent);

    // Whoever leaves gives it back at once, and so does one that was read.
    let read_whole = begin(server.address, "/limited", 0).await;
    drop(read_whole);
    let since = Instant::now();
    assert!(send_all(server.address, "/unread", ms(0))
        .await
        .contains("409"));
    assert!(since.elapsed() < ms(3000), "{:?}", since.elapsed());

    // What an earlier request on the connection had does not count.
    let mut kept = begin(server.address, "/limited", 3).await;
    kept.write_all(b"abc").await.unwrap();
    let last = "GET /none HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n";
    kept.write_all(last.as_bytes()).await.unwrap();
    let mut answers = String::new();
    kept.read_to_string(&mut answers).await.unwrap();
    assert!(answers.contains(" 200 ") && answers.contains(" 404 "));
    let since = Instant::now();
    let mut next = begin(server.address, "/limited", 0).await;
    next.read_exact(&mut byte).await.unwrap();
    assert!(since.elapsed() < ms(1000), "{:?}", since.elapsed());
    drop((kept, next));
    server.stop().await;
}

/// An application that ends hardly waits for bytes it throws away, and does not call
/// that a request it had to cut off.
#[tokio::test]
async fn the_end_does_not_wait_for_it() {
    let server = Server::start().await;
    let mut silent = begin(server.address, "/unread", LARGE).await;
    let mut answer = String::new();
    silent.read_to_string(&mut answer).await.unwrap();
    let since = Instant::now();
    server.stop().await;
    assert!(since.elapsed() < ms(900), "{:?}", since.elapsed());
}
