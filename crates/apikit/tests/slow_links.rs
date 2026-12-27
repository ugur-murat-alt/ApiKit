//! Slow is not dead: connections over links that take their time.
#![cfg(all(feature = "operations", feature = "websocket"))]
use apikit_rs::{
    core::CancellationToken,
    operations::{Call, Operation, OperationSocket, Operations},
    prelude::*,
    realtime::{CloseRule, ConnectionError, ConnectionPolicy, Connections, WebSocketConnection},
    AppError,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    time::{sleep, timeout, Instant},
};
use tokio_tungstenite::{client_async, tungstenite::Message, WebSocketStream};

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(30), work)
        .await
        .expect("bounded test")
}

/// Far shorter than the data in these tests needs.
fn policy() -> ConnectionPolicy {
    ConnectionPolicy {
        heartbeat_interval: ms(100),
        heartbeat_timeout: ms(400),
        send_timeout: ms(2000),
        queue_capacity: 1024,
        max_connections: 4,
        ..ConnectionPolicy::default()
    }
}

/// `rate` bytes per second, and what does not fit waits with its sender. Once
/// `cut` nothing gets through any more, and neither end is told.
async fn pipe(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    rate: usize,
    cut: CancellationToken,
) {
    let mut buffer = [0; 1024];
    while let Ok(read @ 1..) = from.read(&mut buffer).await {
        sleep(Duration::from_secs_f64(read as f64 / rate as f64)).await;
        if cut.is_cancelled() {
            std::future::pending::<()>().await;
        }
        if to.write_all(&buffer[..read]).await.is_err() {
            return;
        }
    }
}

struct Server {
    address: SocketAddr,
    connections: Connections,
    /// Why connections ended.
    ends: Arc<Mutex<Vec<ConnectionError>>>,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), AppError>>,
}

impl Server {
    /// `/calls` serves operations, `/plain` sends every message back.
    async fn start(mut policy: ConnectionPolicy, window: Option<usize>) -> Self {
        let ends = Arc::<Mutex<Vec<ConnectionError>>>::default();
        let log = ends.clone();
        policy.close_rule = Some(CloseRule::new(move |error| {
            log.lock().unwrap().push(error);
            None
        }));
        let mut socket = OperationSocket::new(policy.clone());
        if let Some(bytes) = window {
            socket = socket.max_in_flight(bytes);
        }
        let endpoint = |path| Endpoint::new(HttpMethod::Get, path, Access::Public, 101);
        let running = Api::new("slow links")
            .operations(
                Operations::new()
                    .add(
                        Operation::new("echo", Access::Public),
                        |_: Call, input: Value| async move { Ok(input) },
                    )
                    .add(
                        Operation::new("text", Access::Public),
                        |_: Call, length: Value| async move {
                            Ok("x".repeat(length.as_u64().unwrap() as usize))
                        },
                    ),
            )
            .operation_socket(endpoint("/calls"), socket)
            .websocket(
                endpoint("/plain"),
                policy,
                |_: AppState, mut connection: WebSocketConnection<Value, Value>| async move {
                    while let Some(message) = connection.recv().await? {
                        // A number asks for so many bytes.
                        let answer = match message["input"].as_u64() {
                            Some(length) => json!("x".repeat(length as usize)),
                            None => message,
                        };
                        connection.send(answer).await?;
                    }
                    Ok(())
                },
            )
            .build()
            .await
            .unwrap();
        let connections = running.connections().clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            address,
            connections,
            ends,
            stop,
            serving,
        }
    }

    /// Over a link with these rates; cancelling the token cuts it.
    async fn connect(&self, path: &str, up: usize, down: usize) -> (Client, CancellationToken) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let link = listener.local_addr().unwrap();
        let (server, cut) = (self.address, CancellationToken::new());
        let token = cut.clone();
        tokio::spawn(async move {
            let (client, _) = listener.accept().await.unwrap();
            let (up_in, down_out) = client.into_split();
            let (down_in, up_out) = TcpStream::connect(server).await.unwrap().into_split();
            tokio::spawn(pipe(up_in, up_out, up, token.clone()));
            tokio::spawn(pipe(down_in, down_out, down, token));
        });
        let stream = TcpStream::connect(link).await.unwrap();
        let url = format!("ws://{link}{path}");
        let client = within(client_async(url, stream)).await.unwrap().0;
        (client, cut)
    }

    async fn ended(&self) -> ConnectionError {
        within(async {
            while self.connections.count() > 0 {
                sleep(ms(2)).await;
            }
        })
        .await;
        *self.ends.lock().unwrap().last().unwrap()
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }
}

type Client = WebSocketStream<TcpStream>;

fn call(id: usize, op: &str, input: Value) -> Message {
    Message::Text(
        json!({"id": id, "op": op, "input": input})
            .to_string()
            .into(),
    )
}

const FAST: usize = 50_000_000;
const SLOW: usize = 64 * 1024;

const PATHS: [(&str, Option<usize>); 3] = [
    ("/calls", None),
    ("/calls", Some(16 * 1024)),
    ("/plain", None),
];

/// Read `count` replies; the answers to pings leave meanwhile.
async fn replies(client: &mut Client, count: usize) -> Result<(), String> {
    let mut seen = 0;
    within(async {
        while seen < count {
            match client.next().await {
                Some(Ok(Message::Text(_))) => seen += 1,
                Some(Ok(Message::Close(frame))) => {
                    return Err(format!("{seen} of {count}: {frame:?}"))
                }
                Some(Ok(_)) => {}
                other => return Err(format!("{seen} of {count}: {other:?}")),
            }
        }
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn many_small_messages_before_the_pong_do_not_end_a_connection() {
    for (path, window) in PATHS {
        let server = Server::start(policy(), window).await;
        let (mut client, _cut) = server.connect(path, SLOW, FAST).await;
        // More than a second for the link, and every pong is behind it.
        let text = "x".repeat(200);
        let started = Instant::now();
        for id in 0..400 {
            within(client.feed(call(id, "echo", json!(text))))
                .await
                .unwrap();
        }
        within(client.flush()).await.unwrap();
        replies(&mut client, 400)
            .await
            .unwrap_or_else(|error| panic!("{path} {window:?}: {error}"));
        assert!(started.elapsed() > ms(1000), "{:?}", started.elapsed());
        drop(client);
        server.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ping_behind_much_data_does_not_end_a_connection() {
    for (path, window) in PATHS {
        let server = Server::start(policy(), window).await;
        let (mut client, _cut) = server.connect(path, FAST, 4 * SLOW).await;
        for id in 0..200 {
            within(client.send(call(id, "text", json!(4000))))
                .await
                .unwrap();
        }
        let started = Instant::now();
        replies(&mut client, 200)
            .await
            .unwrap_or_else(|error| panic!("{path} {window:?}: {error}"));
        assert!(started.elapsed() > ms(1000), "{:?}", started.elapsed());
        drop(client);
        server.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_link_that_breaks_is_noticed_in_time_whatever_was_on_its_way() {
    for (path, window) in PATHS {
        for (up, down) in [(SLOW, FAST), (FAST, 4 * SLOW)] {
            let server = Server::start(policy(), window).await;
            let (mut client, cut) = server.connect(path, up, down).await;
            for id in 0..200 {
                within(client.feed(call(id, "text", json!(4000))))
                    .await
                    .unwrap();
            }
            within(client.flush()).await.unwrap();
            let reading = tokio::spawn(async move { while client.next().await.is_some() {} });
            sleep(ms(150)).await;
            cut.cancel();
            let started = Instant::now();
            let error = server.ended().await;
            // The longest of the limits, and what the close handshake takes.
            let took = started.elapsed();
            assert!(took < ms(4000), "{path} {window:?}: {took:?}");
            assert!(
                matches!(
                    error,
                    ConnectionError::HeartbeatTimeout | ConnectionError::Backpressure
                ),
                "{path} {window:?}: {error}"
            );
            reading.abort();
            server.stop().await;
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_answer_that_waits_for_a_busy_handler_counts() {
    // The handler shares the task of its connection and keeps it longer than a
    // pong may take.
    let running = Api::new("busy")
        .websocket(
            Endpoint::new(HttpMethod::Get, "/busy", Access::Public, 101),
            policy(),
            |_: AppState, mut connection: WebSocketConnection<Value, Value>| async move {
                for turn in 0..8 {
                    sleep(ms(120)).await;
                    std::thread::sleep(ms(500));
                    connection.send(json!(turn)).await?;
                }
                while connection.recv().await?.is_some() {}
                Ok(())
            },
        )
        .build()
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    // A busy handler holds up this runtime, so the client has one of its own. It
    // takes a while to answer: its pong arrives while the handler is busy and can
    // be read only after its time.
    let client = async move {
        let stream = TcpStream::connect(address).await.unwrap();
        let url = format!("ws://{address}/busy");
        let mut client = client_async(url, stream).await.unwrap().0;
        let mut seen = 0;
        while seen < 8 {
            match client.next().await {
                Some(Ok(Message::Text(_))) => seen += 1,
                // The pong leaves with the next look at the socket.
                Some(Ok(Message::Ping(_))) => sleep(ms(150)).await,
                other => panic!("{seen} of 8: {other:?}"),
            }
        }
    };
    let client = tokio::task::spawn_blocking(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(within(client));
    });
    client.await.unwrap();
    stop.cancel();
    within(serving).await.unwrap().unwrap();
}

#[tokio::test]
async fn a_client_that_talks_but_confirms_nothing_is_let_go() {
    let server = Server::start(policy(), Some(16 * 1024)).await;
    let (mut client, _cut) = server.connect("/calls", FAST, FAST).await;
    for id in 0..10 {
        client.send(call(id, "text", json!(4000))).await.unwrap();
    }
    // It never reads, so no ping is answered, but it always has a word to say.
    let talking = tokio::spawn(async move {
        for id in 10.. {
            if client.send(call(id, "echo", json!(id))).await.is_err() {
                break;
            }
            sleep(ms(20)).await;
        }
    });
    let started = Instant::now();
    assert_eq!(server.ended().await, ConnectionError::Backpressure);
    assert!(started.elapsed() < ms(4000), "{:?}", started.elapsed());
    talking.await.unwrap();
    server.stop().await;
}

/// What a phone gets at the edge of a network, half of what is asked for unless
/// the application asks for less.
const EDGE: usize = 8 * 1024;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_application_says_how_slow_a_client_may_be() {
    let case = |path, window, up: bool, pace: Option<u64>, cut: bool| async move {
        let mut policy = policy();
        if let Some(bytes) = pace {
            policy.min_bytes_per_second = bytes;
        }
        let server = Server::start(policy, window).await;
        let (rates, bytes) = ((EDGE, FAST), 64 * 1024 - 100);
        let (upwards, downwards) = if up { rates } else { (rates.1, rates.0) };
        let (mut client, link) = server.connect(path, upwards, downwards).await;
        let message = if up {
            call(1, "echo", json!("x".repeat(bytes)))
        } else {
            call(1, "text", json!(bytes))
        };
        within(client.send(message)).await.unwrap();
        let what = format!("{path} {window:?} up {up} pace {pace:?} cut {cut}");
        let started = Instant::now();
        let parts = if up || path == "/plain" { 1 } else { 4 };
        if cut {
            let reading = tokio::spawn(async move { while client.next().await.is_some() {} });
            sleep(ms(1500)).await;
            link.cancel();
            let lost = Instant::now();
            server.ended().await;
            // Its patience, and 64 KiB at the slowest pace.
            assert!(lost.elapsed() < ms(18_000), "{what}: {:?}", lost.elapsed());
            reading.abort();
        } else if pace.is_some() {
            replies(&mut client, parts)
                .await
                .unwrap_or_else(|error| panic!("{what}: {error}"));
            assert!(started.elapsed() > ms(7000), "{:?}", started.elapsed());
            drop(client);
        } else {
            // What the system has taken already may still reach the client, so
            // the server is asked.
            let reading = tokio::spawn(async move { while client.next().await.is_some() {} });
            let error = server.ended().await;
            assert!(
                matches!(
                    error,
                    ConnectionError::HeartbeatTimeout
                        | ConnectionError::Backpressure
                        | ConnectionError::IdleTimeout
                ),
                "{what}: {error}"
            );
            assert!(
                started.elapsed() < ms(7000),
                "{what}: {:?}",
                started.elapsed()
            );
            reading.abort();
        }
        server.stop().await;
    };
    let mut cases = tokio::task::JoinSet::new();
    for (path, window) in PATHS {
        for up in [true, false] {
            for (pace, cut) in [(None, false), (Some(4096), false), (Some(4096), true)] {
                cases.spawn(case(path, window, up, pace, cut));
            }
        }
    }
    while let Some(result) = cases.join_next().await {
        result.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_answers_twenty_seconds_late_may_stay() {
    let case = |patience, stays: bool| async move {
        let policy = ConnectionPolicy {
            heartbeat_timeout: patience,
            ..policy()
        };
        let server = Server::start(policy, Some(16 * 1024)).await;
        let (mut client, _link) = server.connect("/calls", FAST, FAST).await;
        client.send(call(1, "text", json!(10_000))).await.unwrap();
        // It answers pings only when it reads.
        sleep(ms(20_000)).await;
        assert_eq!(server.connections.count() == 1, stays);
        if stays {
            replies(&mut client, 1).await.unwrap();
            client.send(call(2, "echo", json!(2))).await.unwrap();
            replies(&mut client, 1).await.unwrap();
        }
        drop(client);
        server.stop().await;
    };
    let secs = Duration::from_secs;
    tokio::join!(case(secs(25), true), case(secs(10), false));
}

#[test]
fn a_pace_has_a_lower_limit() {
    for (pace, valid) in [(0, false), (1023, false), (1024, true), (u64::MAX, true)] {
        let policy = ConnectionPolicy {
            min_bytes_per_second: pace,
            ..ConnectionPolicy::default()
        };
        assert_eq!(policy.check().is_ok(), valid, "{pace}");
    }
}

/// All that one write holds takes many times the send timeout here, and nothing on
/// the way takes more than a little of it in advance.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_low_pace_is_enough_for_every_write() {
    // `short` replies fill the buffer before the pieces of a long one.
    let case = |path, short: usize, stops: bool| async move {
        let policy = ConnectionPolicy {
            send_timeout: ms(500),
            min_bytes_per_second: 4096,
            heartbeat_timeout: ms(20_000),
            max_message_bytes: 1024 * 1024,
            max_buffered_bytes: 2 * 1024 * 1024,
            ..policy()
        };
        let server = Server::start(policy, None).await;
        let (link, stop) = (TcpSocket::new_v4().unwrap(), CancellationToken::new());
        link.set_recv_buffer_size(4096).unwrap();
        let link = link.connect(server.address).await.unwrap();
        let (near, far) = tokio::io::duplex(1024);
        let (mut far, mut link) = (tokio::io::split(far), link.into_split());
        let cut = stop.clone();
        tokio::spawn(async move { tokio::io::copy(&mut far.0, &mut link.1).await });
        tokio::spawn(async move { pipe(&mut link.0, &mut far.1, 5 * 1024, cut).await });
        let url = format!("ws://{}{path}", server.address);
        let mut client = within(client_async(url, near)).await.unwrap().0;
        for id in 0..short {
            let call = call(id + 2, "text", json!(4000));
            client.send(call).await.unwrap();
        }
        // Far more than the buffers of the system take.
        let bytes = 1024 * 1000;
        client.send(call(1, "text", json!(bytes))).await.unwrap();
        let reading = tokio::spawn(async move { while let Some(Ok(_)) = client.next().await {} });
        let what = format!("{path} {short}");
        sleep(ms(20_000)).await;
        assert_eq!(server.connections.count(), 1, "{what}: {:?}", server.ends);
        if stops {
            stop.cancel();
            let since = Instant::now();
            assert_eq!(server.ended().await, ConnectionError::Backpressure);
            let took = since.elapsed();
            assert!(took < ms(11_000), "{what}: {took:?}");
        }
        reading.abort();
        server.stop().await;
    };
    tokio::join!(
        case("/calls", 0, false),
        case("/calls", 200, false),
        case("/plain", 0, false),
        case("/calls", 200, true),
        case("/plain", 0, true),
    );
}
