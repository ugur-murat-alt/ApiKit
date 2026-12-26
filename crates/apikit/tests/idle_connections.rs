//! Clients that keep a connection and ask for nothing are let go; others are not.
use apikit_rs::{
    axum::{
        self,
        body::{Body, Bytes},
        extract::ConnectInfo,
        routing::get,
        Router,
    },
    core::CancellationToken,
    prelude::*,
    AppError, LifecycleConfig,
};
use std::{
    future::IntoFuture,
    net::SocketAddr,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

const HEAD: Duration = Duration::from_millis(400);
const IDLE: Duration = Duration::from_millis(1200);
/// More than a client takes at once over HTTP/2.
const PAGE: usize = 400_000;
/// Longer than both.
const LONG: Duration = Duration::from_millis(2000);

fn api(max_connections: usize) -> Api {
    let get = |path: &str| Endpoint::new(HttpMethod::Get, path, Access::Public, 200);
    let post = Endpoint::new(HttpMethod::Post, "/body", Access::Public, 200);
    Api::new("idle")
        .lifecycle(LifecycleConfig {
            max_connections,
            head_timeout: HEAD,
            idle_timeout: IDLE,
            drain_timeout: Duration::from_millis(500),
            ..LifecycleConfig::default()
        })
        .route(get("/"), || async { "here" })
        .route(get("/slow"), || async {
            sleep(LONG).await;
            "slow"
        })
        .route(get("/large"), || async { vec![b'x'; 40_000_000] })
        .route(get("/whole"), || async { vec![b'x'; PAGE] })
        .route(get("/parts"), || async {
            let part = || Ok::<_, std::io::Error>(Bytes::from(vec![b'x'; PAGE / 4]));
            Body::from_stream(futures_util::stream::iter([part(), part(), part(), part()]))
        })
        .route(get("/stream"), || async {
            let parts = futures_util::stream::unfold(0, |part| async move {
                if part == 1 {
                    sleep(LONG).await;
                }
                (part < 2).then(|| (Ok::<_, std::io::Error>(Bytes::from("part")), part + 1))
            });
            Body::from_stream(parts)
        })
        .route(post, |body: String| async move { body })
}

struct Server {
    address: SocketAddr,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), AppError>>,
}

impl Server {
    async fn start(api: Api) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let running = api.build().await.unwrap();
        Self {
            address,
            serving: tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone())),
            stop,
        }
    }

    async fn connect(&self) -> Client {
        Client(TcpStream::connect(self.address).await.unwrap())
    }

    async fn stop(self) {
        self.stop.cancel();
        self.serving.await.unwrap().unwrap();
    }
}

struct Client(TcpStream);

impl Client {
    async fn send(&mut self, text: &str) {
        self.0.write_all(text.as_bytes()).await.unwrap();
    }

    async fn ask(&mut self, path: &str, end: &str) -> String {
        self.send(&format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n"))
            .await;
        self.until(end).await
    }

    async fn until(&mut self, end: &str) -> String {
        let mut answer = Vec::new();
        let read = async {
            while !answer.ends_with(end.as_bytes()) {
                let read = self.0.read_buf(&mut answer).await.unwrap();
                assert_ne!(read, 0, "{}", String::from_utf8_lossy(&answer));
            }
        };
        timeout(Duration::from_secs(20), read).await.unwrap();
        String::from_utf8_lossy(&answer).into_owned()
    }

    /// How long until the server closes it, without a word.
    async fn closed(&mut self) -> Duration {
        let start = Instant::now();
        let mut rest = Vec::new();
        let read = timeout(Duration::from_secs(10), self.0.read_to_end(&mut rest)).await;
        // A client that is still sending may be told with a reset.
        let _ = read.expect("the server keeps the connection");
        assert_eq!(rest, b"");
        start.elapsed()
    }
}

fn about(measured: Duration, expected: Duration) {
    let early = expected.saturating_sub(Duration::from_millis(100));
    let late = expected + Duration::from_millis(600);
    assert!((early..late).contains(&measured), "{measured:?}");
}

#[tokio::test]
async fn a_head_has_a_time_and_so_has_silence() {
    let server = Server::start(api(16)).await;
    let silent = async { about(server.connect().await.closed().await, IDLE) };
    let half = async {
        let mut client = server.connect().await;
        client.send("GET / HTTP/1.1\r\nhost: x\r\nx-a: ").await;
        about(client.closed().await, HEAD);
    };
    // Something now and then does not help.
    let drops = async {
        let (mut reads, mut writes) = server.connect().await.0.into_split();
        let start = Instant::now();
        let sends = async {
            writes.write_all(b"GET / HTTP/1.1\r\nx: ").await.unwrap();
            while writes.write_all(b"a").await.is_ok() {
                sleep(Duration::from_millis(50)).await;
            }
        };
        let mut byte = [0];
        tokio::select! {
            () = sends => {},
            read = reads.read(&mut byte) => assert!(!matches!(read, Ok(1..))),
        }
        about(start.elapsed(), HEAD);
    };
    // The start of HTTP/2 that never goes on.
    let version = async {
        let mut client = server.connect().await;
        client.send("PRI * HT").await;
        about(client.closed().await, HEAD);
    };
    // Later requests on a connection.
    let second = async {
        let mut client = server.connect().await;
        for _ in 0..3 {
            client.ask("/", "here").await;
            sleep(IDLE * 2 / 3).await;
        }
        client.ask("/", "here").await;
        client.send("GET").await;
        about(client.closed().await, HEAD);
    };
    let kept = async {
        let mut client = server.connect().await;
        client.ask("/", "here").await;
        about(client.closed().await, IDLE);
    };
    tokio::join!(silent, half, drops, version, second, kept);
    server.stop().await;
}

/// Also if it began when the time without a request was nearly over.
#[tokio::test]
async fn a_head_that_began_has_its_whole_time() {
    let server = Server::start(api(16).lifecycle(LifecycleConfig {
        head_timeout: Duration::from_secs(8),
        idle_timeout: IDLE,
        ..LifecycleConfig::default()
    }))
    .await;
    let mut client = server.connect().await;
    for _ in 0..2 {
        sleep(IDLE / 2).await;
        client.send("GET / HTTP/1.1\r\nhost: ").await;
        sleep(IDLE).await;
        client.send("x\r\n\r\n").await;
        client.until("here").await;
    }
    about(client.closed().await, IDLE);
    server.stop().await;
}

#[tokio::test]
async fn what_is_under_way_goes_on() {
    let server = Server::start(api(16)).await;
    let slow = async {
        let mut client = server.connect().await;
        client.ask("/slow", "slow").await;
        client.ask("/", "here").await;
        about(client.closed().await, IDLE);
    };
    let stream = async {
        let mut client = server.connect().await;
        client.ask("/stream", "0\r\n\r\n").await;
        client.ask("/", "here").await;
    };
    let body = async {
        let mut client = server.connect().await;
        client
            .send("POST /body HTTP/1.1\r\nhost: x\r\ncontent-type: text/plain\r\ncontent-length: 4\r\n\r\nab")
            .await;
        sleep(LONG).await;
        client.send("cd").await;
        client.until("abcd").await;
    };
    // The server is done with it long before the client is.
    let large = async {
        let mut client = server.connect().await;
        client.send("GET /large HTTP/1.1\r\nhost: x\r\n\r\n").await;
        let (start, mut left) = (Instant::now(), 40_000_000);
        let mut buffer = vec![0; 2_000_000];
        while left > 0 {
            sleep(Duration::from_millis(100)).await;
            let read = client.0.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0, "{left} missing");
            left -= read.min(left);
        }
        assert!(start.elapsed() > IDLE, "too fast to prove anything");
        client.ask("/", "here").await;
    };
    // A player that pauses: it takes nothing for a while, which `stall_timeout`
    // bounds, not the time for a connection without a request.
    let pause = async {
        let mut client = server.connect().await;
        client.send("GET /large HTTP/1.1\r\nhost: x\r\n\r\n").await;
        sleep(IDLE + LONG).await;
        let mut left = 40_000_000;
        let mut buffer = vec![0; 2_000_000];
        while left > 0 {
            let read = client.0.read(&mut buffer).await.unwrap();
            assert_ne!(read, 0, "{left} missing");
            left -= read.min(left);
        }
    };
    tokio::join!(slow, stream, body, large, pause);
    server.stop().await;
}

#[tokio::test]
async fn those_who_ask_get_the_places_of_those_who_do_not() {
    let server = Server::start(api(2)).await;
    let mut half = server.connect().await;
    half.send("GET / HTTP/1.1\r\n").await;
    let mut other = server.connect().await;
    other.send("P").await;
    sleep(Duration::from_millis(50)).await;
    let start = Instant::now();
    server.connect().await.ask("/", "here").await;
    assert!(start.elapsed() > HEAD / 2, "there was a place");
    server.stop().await;
}

/// A program with a server of its own says which service answers.
#[tokio::test]
async fn a_program_with_its_own_server_can_have_it() {
    for counted in [true, false] {
        let running = api(4).build().await.unwrap();
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = tcp.local_addr().unwrap();
        let page = |ConnectInfo(client): ConnectInfo<SocketAddr>| async move {
            format!("page for {}", client.ip())
        };
        let routes = Router::new()
            .route("/page", get(page))
            .merge(running.router());
        let stop = CancellationToken::new();
        let (listener, stopped) = (running.listener(tcp), stop.clone().cancelled_owned());
        let serving = if counted {
            let service = running.make_service(routes);
            let server = axum::serve(listener, service).with_graceful_shutdown(stopped);
            tokio::spawn(server.into_future())
        } else {
            let service = routes.into_make_service_with_connect_info::<SocketAddr>();
            let server = axum::serve(listener, service).with_graceful_shutdown(stopped);
            tokio::spawn(server.into_future())
        };
        let mut client = Client(TcpStream::connect(address).await.unwrap());
        client.ask("/page", "page for 127.0.0.1").await;
        client.ask("/", "here").await;
        let closed = timeout(LONG, client.closed()).await;
        assert_eq!(closed.is_ok(), counted);
        drop(client);
        stop.cancel();
        serving.await.unwrap().unwrap();
        running.shutdown().await.unwrap();
    }
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_quiet_websocket_stays() {
    use apikit_rs::realtime::{ConnectionPolicy, WebSocketConnection};
    let api = api(4).websocket(
        Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
        ConnectionPolicy {
            heartbeat_interval: Duration::from_secs(30),
            ..ConnectionPolicy::default()
        },
        |_, mut socket: WebSocketConnection<u32, u32>| async move {
            while let Some(number) = socket.recv().await? {
                socket.send(number + 1).await?;
            }
            Ok(())
        },
    );
    let server = Server::start(api).await;
    let mut client = server.connect().await;
    client
        .send(
            "GET /socket HTTP/1.1\r\nhost: x\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
             sec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        )
        .await;
    let answer = client.until("\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 101"), "{answer}");
    sleep(LONG).await;
    // A text frame with "7" and a mask of zeros.
    client
        .0
        .write_all(&[0x81, 0x81, 0, 0, 0, 0, b'7'])
        .await
        .unwrap();
    client.until("8").await;
    drop(client);
    server.stop().await;
}

/// Frames that are no request do not keep an HTTP/2 connection, and are no head.
#[cfg(feature = "grpc")]
#[tokio::test]
async fn an_http2_connection_without_a_request_ends() {
    let server = Server::start(api(4)).await;
    let (mut reads, mut writes) = server.connect().await.0.into_split();
    let start = Instant::now();
    let sends = async {
        let preface = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0";
        writes.write_all(preface).await.unwrap();
        while writes.write_all(PING).await.is_ok() {
            sleep(Duration::from_millis(100)).await;
        }
    };
    let answers = async {
        let mut all = Vec::new();
        let _ = reads.read_to_end(&mut all).await;
        assert!(all.windows(8).any(|it| it == b"whatever"), "no HTTP/2");
    };
    let both = async { tokio::join!(sends, answers) };
    timeout(Duration::from_secs(10), both).await.unwrap();
    about(start.elapsed(), IDLE);
    server.stop().await;
}

/// Not every upgrade is a 101: a tunnel, and a WebSocket over HTTP/2, begin with 200.
/// One connection over HTTP/2, by hand: a client library opens windows by itself.
#[cfg(feature = "grpc")]
struct Http2 {
    reads: tokio::net::tcp::OwnedReadHalf,
    writes: tokio::net::tcp::OwnedWriteHalf,
}

#[cfg(feature = "grpc")]
impl Http2 {
    /// Asks for `path`. `window` is what it takes of an answer without being asked.
    async fn ask(server: &Server, path: &str, window: u32) -> Self {
        let (reads, mut writes) = server.connect().await.0.into_split();
        let mut hello = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\x06\x04\0\0\0\0\0\0\x04".to_vec();
        hello.extend(window.to_be_bytes());
        // GET, http, the path and a host; nothing follows.
        let mut head = b"\x82\x86\x04".to_vec();
        head.push(path.len() as u8);
        head.extend(path.as_bytes());
        head.extend(b"\x01\x01x");
        hello.extend([0, 0, head.len() as u8, 1, 5, 0, 0, 0, 1]);
        hello.extend(head);
        writes.write_all(&hello).await.unwrap();
        Self { reads, writes }
    }

    /// Sends `frames` again and again until the server closes the connection.
    /// Returns how much of the answer came, whether that was all, how long it took
    /// and how long the connection stayed after that.
    async fn repeat(self, frames: &[u8], every: Duration) -> (usize, bool, Duration, Duration) {
        let Self { reads, mut writes } = self;
        let mut reads = tokio::io::BufReader::new(reads);
        let start = Instant::now();
        let sends = async {
            while writes.write_all(frames).await.is_ok() {
                sleep(every).await;
            }
            std::future::pending::<()>().await;
        };
        let (mut length, mut whole, mut last) = (0, false, start);
        let answers = async {
            let mut head = [0; 9];
            while reads.read_exact(&mut head).await.is_ok() {
                let size = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
                let mut frame = vec![0; size];
                if reads.read_exact(&mut frame).await.is_err() {
                    break;
                }
                if head[3] == 0 {
                    length += size;
                    whole |= head[4] & 1 == 1;
                    last = Instant::now();
                }
            }
        };
        let both = async {
            tokio::select! { () = sends => {}, () = answers => {} }
        };
        timeout(Duration::from_secs(20), both)
            .await
            .expect("the server keeps the connection");
        (length, whole, last - start, last.elapsed())
    }
}

#[cfg(feature = "grpc")]
const PING: &[u8] = b"\0\0\x08\x06\0\0\0\0\0whatever";

/// The server has all of the answer ready, and the client takes it slowly.
#[cfg(feature = "grpc")]
#[tokio::test]
async fn a_slow_http2_answer_is_under_way_until_its_end() {
    // Both times are over long before the answer is.
    let server = Server::start(api(4).lifecycle(LifecycleConfig {
        idle_timeout: IDLE,
        stall_timeout: Duration::from_millis(1500),
        ..LifecycleConfig::default()
    }))
    .await;
    let slowly = |path| {
        let server = &server;
        async move {
            let mut more = Vec::new();
            for stream in [0, 1] {
                more.extend([0, 0, 4, 8, 0, 0, 0, 0, stream]);
                more.extend(5_000_u32.to_be_bytes());
            }
            let client = Http2::ask(server, path, 65_535).await;
            let every = Duration::from_millis(50);
            let (length, whole, took, after) = client.repeat(&more, every).await;
            assert_eq!((length, whole), (PAGE, true), "{path} after {took:?}");
            assert!(took > IDLE * 2, "{path} came too fast: {took:?}");
            about(after, IDLE);
        }
    };
    tokio::join!(slowly("/whole"), slowly("/parts"));
    server.stop().await;
}

/// It lets the server write, but nothing of the answer.
#[cfg(feature = "grpc")]
#[tokio::test]
async fn an_http2_client_that_takes_nothing_of_an_answer_is_let_go() {
    const STALL: Duration = Duration::from_millis(2500);
    let server = Server::start(api(4).lifecycle(LifecycleConfig {
        idle_timeout: IDLE,
        stall_timeout: STALL,
        ..LifecycleConfig::default()
    }))
    .await;
    let never = |path, window| {
        let server = &server;
        async move {
            let client = Http2::ask(server, path, window).await;
            let (length, whole, _, after) = client.repeat(PING, Duration::from_millis(100)).await;
            assert_eq!((length, whole), (window as usize, false), "{path}");
            about(after, STALL);
        }
    };
    // Whoever gives up the answer has a connection without a request.
    let gives_up = async {
        let mut client = Http2::ask(&server, "/whole", 0).await;
        sleep(Duration::from_millis(300)).await;
        let reset = b"\0\0\x04\x03\0\0\0\0\x01\0\0\0\x08";
        client.writes.write_all(reset).await.unwrap();
        let start = Instant::now();
        client.repeat(PING, Duration::from_millis(100)).await;
        about(start.elapsed(), IDLE);
    };
    tokio::join!(
        never("/whole", 0),
        never("/parts", 0),
        never("/whole", 30_000),
        gives_up,
    );
    server.stop().await;
}

#[cfg(feature = "websocket")]
#[tokio::test]
async fn a_quiet_tunnel_stays() {
    let running = api(4).build().await.unwrap();
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = tcp.local_addr().unwrap();
    let tunnel = |request: axum::extract::Request| async move {
        tokio::spawn(async move {
            let upgraded = hyper::upgrade::on(request).await.unwrap();
            let mut io = hyper_util::rt::TokioIo::new(upgraded);
            let mut bytes = [0; 4];
            io.read_exact(&mut bytes).await.unwrap();
            io.write_all(&bytes).await.unwrap();
        });
        axum::http::StatusCode::OK
    };
    let routes = Router::new().fallback(tunnel);
    let server = axum::serve(running.listener(tcp), running.make_service(routes));
    let serving = tokio::spawn(server.into_future());
    let mut client = Client(TcpStream::connect(address).await.unwrap());
    client
        .send("CONNECT far:80 HTTP/1.1\r\nhost: far:80\r\n\r\n")
        .await;
    let answer = client.until("\r\n\r\n").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    sleep(LONG).await;
    client.send("ping").await;
    client.until("ping").await;
    drop(client);
    running.shutdown().await.unwrap();
    serving.abort();
}
