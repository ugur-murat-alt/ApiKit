//! A call that ends the connection it arrived on: its reply first, then nothing.
#![cfg(all(feature = "operations", feature = "websocket", feature = "live"))]
use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::Request,
    },
    core::CancellationToken,
    live::{Feed, Live, LiveLimits},
    operations::{Call, Operation, OperationSocket, Operations, Outgoing, Relay, RelayedCall},
    prelude::*,
    realtime::{
        CloseReason, CloseRule, ConnectionError, ConnectionPolicy, Connections, RealtimeCapacity,
    },
    AppError,
};
use futures_util::{SinkExt, Stream, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpSocket, TcpStream},
    time::{sleep, timeout, Instant},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{
        protocol::frame::{
            coding::{CloseCode, Data, OpCode},
            Frame,
        },
        Error, Message,
    },
    WebSocketStream,
};
use tower::ServiceExt;

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(60), work)
        .await
        .expect("bounded test")
}

type Log = Arc<Mutex<Vec<String>>>;

/// Announces a call, then answers it, and asks for the end before. `stay` does not
/// ask, `slow` takes its time, `forget` loses the call, `late` and `keep` let the
/// deadline pass, and `keep` does not ask. `large` has a long event before it.
struct Announcer {
    queue: VecDeque<Outgoing>,
    kept: Vec<RelayedCall>,
}

impl Relay for Announcer {
    fn call(&mut self, call: RelayedCall, input: &str) {
        let name = call.call().name().to_owned();
        let event = |text: &str| Outgoing::message(json!({"event": text}).to_string());
        self.queue.push_back(event(&name));
        if name == "large" {
            self.queue.push_back(event(&"z".repeat(1_000_000)));
        }
        if name == "slow" {
            // Time for registered calls that run beside it to finish.
            std::thread::sleep(ms(100));
        }
        if !["stay", "keep"].contains(&&*name) {
            assert!(call.call().end_connection("left", "You left."));
        }
        match name.as_str() {
            "forget" => return,
            "late" | "keep" => return self.kept.push(call),
            _ => {}
        }
        let length = input.parse::<usize>().unwrap_or(1);
        self.queue.push_back(call.answer(Ok("y".repeat(length))));
        self.queue.push_back(event("too late"));
    }

    fn poll_next(&mut self, _: &mut Context<'_>) -> Poll<Outgoing> {
        self.queue.pop_front().map_or(Poll::Pending, Poll::Ready)
    }
}

fn announced(socket: OperationSocket) -> OperationSocket {
    socket.relay(
        Operation::new("other", Access::Public).timeout(ms(300)),
        |_| Announcer {
            queue: VecDeque::new(),
            kept: Vec::new(),
        },
    )
}

struct Server {
    address: SocketAddr,
    connections: Connections,
    feed: Feed<Value>,
    log: Log,
    ends: Arc<Mutex<Vec<ConnectionError>>>,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), AppError>>,
}

fn logs(log: &Log) -> impl Fn(Call, Value) -> std::future::Ready<ApiResult<Value>> + Clone {
    let log = log.clone();
    move |_, input| {
        log.lock().unwrap().push(input.to_string());
        std::future::ready(Ok(input))
    }
}

fn operations(log: &Log, feed: &Feed<Value>) -> Operations {
    let (news, last_news, late_news) = (feed.clone(), feed.clone(), feed.clone());
    let begun = |name: &'static str| {
        let log = log.clone();
        move || log.lock().unwrap().push(name.to_owned())
    };
    let (follows, waits, leaves) = (begun("news"), begun("wait"), begun("leave"));
    let public = |name: &str| Operation::new(name, Access::Public);
    // Fits into the memory of every server here.
    let small = ConnectionPolicy {
        max_connections: 1,
        max_message_bytes: 100_000,
        max_buffered_bytes: 500_000,
        queue_capacity: 2,
        ..ConnectionPolicy::default()
    };
    Operations::new()
        .add(public("echo"), |_: Call, input: Value| async { Ok(input) })
        .add(public("text"), |_: Call, length: Value| async move {
            Ok("x".repeat(length.as_u64().unwrap() as usize))
        })
        .add(public("wait"), move |_: Call, (): ()| {
            waits();
            std::future::pending::<ApiResult<()>>()
        })
        .add(public("leave"), move |call: Call, input: Value| {
            assert!(call.end_connection("left", "You left."));
            leaves();
            async move {
                let number = |index: usize| input[index].as_u64().unwrap();
                sleep(ms(number(0))).await;
                Ok("y".repeat(number(1) as usize))
            }
        })
        .add(
            public("leave.late"),
            |call: Call, length: Value| async move {
                sleep(ms(300)).await;
                assert!(call.end_connection("left", "You left."));
                Ok("y".repeat(length.as_u64().unwrap() as usize))
            },
        )
        .add(
            public("fail").timeout(ms(300)),
            |call: Call, how: Value| async move {
                call.end_connection("left", "You left.");
                match how.as_str().unwrap() {
                    "error" => Err(ApiError::invalid("no")),
                    "panic" => panic!("a broken function"),
                    _ => std::future::pending::<ApiResult<()>>().await,
                }
            },
        )
        .add(
            public("lane.leave").in_order("lane"),
            |call: Call, (): ()| async move {
                sleep(ms(50)).await;
                call.end_connection("left", "You left.");
                Ok(())
            },
        )
        .add(public("lane.write").in_order("lane"), logs(log))
        .add(public("later"), |call: Call, wait: Value| async move {
            tokio::spawn(async move {
                sleep(ms(wait.as_u64().unwrap())).await;
                call.end_connection("left", "You left.");
            });
            Ok(())
        })
        .add_live(public("news"), move |call: Call, (): ()| {
            follows();
            let feed = news.clone();
            async move { Ok(call.follow(&feed)?.or_now()) }
        })
        .add_live(
            public("late.news").sse("/late", small.clone()),
            move |call: Call, (): ()| {
                let feed = late_news.clone();
                async move {
                    let followed = call.follow(&feed)?.or_now();
                    tokio::spawn(async move {
                        sleep(ms(300)).await;
                        assert!(call.end_connection("left", "You left."));
                    });
                    Ok(followed)
                }
            },
        )
        .add_live(
            public("last.news").sse("/last", small),
            move |call: Call, (): ()| {
                let feed = last_news.clone();
                async move {
                    let followed = call.follow(&feed)?.or_now();
                    assert!(call.end_connection("left", "You left."));
                    Ok(followed)
                }
            },
        )
}

impl Server {
    async fn start(change: impl FnOnce(ConnectionPolicy) -> ConnectionPolicy) -> Self {
        Self::with(change, |socket| socket).await
    }

    async fn with(
        change: impl FnOnce(ConnectionPolicy) -> ConnectionPolicy,
        finish: impl FnOnce(OperationSocket) -> OperationSocket,
    ) -> Self {
        Self::sharing(change, finish, RealtimeCapacity::default()).await
    }

    async fn sharing(
        change: impl FnOnce(ConnectionPolicy) -> ConnectionPolicy,
        finish: impl FnOnce(OperationSocket) -> OperationSocket,
        capacity: RealtimeCapacity,
    ) -> Self {
        let (log, ends) = (
            Log::default(),
            Arc::<Mutex<Vec<ConnectionError>>>::default(),
        );
        let feed = Live::new(LiveLimits::default())
            .feed::<Value>("news")
            .open()
            .unwrap();
        let seen = ends.clone();
        let policy = change(ConnectionPolicy {
            send_timeout: ms(1000),
            close_rule: Some(CloseRule::new(move |error| {
                seen.lock().unwrap().push(error);
                match error {
                    ConnectionError::Revoked { code: "left", .. } => CloseReason::new(4000, "bye"),
                    _ => None,
                }
            })),
            ..ConnectionPolicy::default()
        });
        let running = Api::new("end")
            .realtime_capacity(capacity)
            .operations(operations(&log, &feed))
            .operation_socket(
                Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
                finish(OperationSocket::new(policy)),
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
            feed,
            log,
            ends,
            stop,
            serving,
        }
    }

    async fn connect(&self) -> Client {
        Client::to(self.address).await
    }

    /// Until this call runs, which being sent does not say.
    async fn runs(&self, name: &str) {
        within(async {
            while !self.log.lock().unwrap().iter().any(|it| it == name) {
                sleep(ms(2)).await;
            }
        })
        .await;
    }

    async fn gone(&self) {
        within(async {
            while self.connections.count() > 0 {
                sleep(ms(2)).await;
            }
        })
        .await;
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }
}

struct Client(WebSocketStream<TcpStream>);

impl Client {
    async fn to(address: SocketAddr) -> Self {
        let stream = TcpStream::connect(address).await.unwrap();
        let url = format!("ws://{address}/socket");
        Self(within(client_async(url, stream)).await.unwrap().0)
    }

    async fn call(&mut self, id: u64, op: &str, input: Value) {
        let call = json!({"id": id, "op": op, "input": input}).to_string();
        within(self.0.send(Message::Text(call.into())))
            .await
            .unwrap();
    }

    async fn rest(&mut self) -> (Vec<Value>, Option<(CloseCode, String)>) {
        let all = read_all(&mut self.0).await;
        // The answer to the close, which this library only prepares.
        let _ = within(self.0.flush()).await;
        all
    }
}

/// Everything until the end, long replies joined, and how it ended.
async fn read_all(
    socket: &mut (impl Stream<Item = Result<Message, Error>> + Unpin),
) -> (Vec<Value>, Option<(CloseCode, String)>) {
    let (mut all, mut parts) = (Vec::new(), String::new());
    within(async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Text(text))) => match text.split_once('\n') {
                    Some((header, part)) => {
                        parts.push_str(part);
                        if header.contains("last") {
                            all.push(serde_json::from_str(&parts).unwrap());
                            parts.clear();
                        }
                    }
                    None => all.push(serde_json::from_str(&text).unwrap()),
                },
                Some(Ok(Message::Close(frame))) => {
                    let frame = frame.unwrap();
                    return (all, Some((frame.code, frame.reason.to_string())));
                }
                Some(Ok(_)) => {}
                _ => return (all, None),
            }
        }
    })
    .await
}

fn bye() -> Option<(CloseCode, String)> {
    Some((CloseCode::from(4000), "bye".into()))
}

const LEFT: ConnectionError = ConnectionError::Revoked {
    code: "left",
    detail: "You left.",
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_reply_leaves_and_then_nothing_else() {
    let server = Server::start(|policy| policy).await;
    // Short, in parts, and while others run, follow and wait for their replies.
    for length in [1, 300_000] {
        let mut client = server.connect().await;
        server.log.lock().unwrap().clear();
        client.call(1, "news", json!(null)).await;
        server.runs("news").await;
        client.call(2, "wait", json!(null)).await;
        server.runs("wait").await;
        // Long enough for the next call to arrive meanwhile.
        client.call(3, "leave", json!([1000, length])).await;
        server.runs("leave").await;
        client.call(4, "echo", json!("refused")).await;
        // Events come before, during and after the end.
        let feed = server.feed.clone();
        let talk = tokio::spawn(async move {
            loop {
                feed.publish(&json!("news")).unwrap();
                sleep(ms(1)).await;
            }
        });
        let (mut replies, end) = client.rest().await;
        assert_eq!(end, bye());
        assert_eq!(replies.last().unwrap()["id"], 3, "nothing after it");
        let all = replies.len();
        replies.retain(|it| it.get("stream").is_none());
        assert!(all > replies.len(), "events until then");
        let heads: Vec<_> = replies
            .iter()
            .map(|it| (it["id"].as_u64().unwrap(), it["error"]["code"].as_str()))
            .collect();
        let expected = [(1, None), (4, Some("connection_ending")), (3, None)];
        assert_eq!(heads, expected, "{length}");
        assert_eq!(replies[2]["result"].as_str().unwrap().len(), length);
        // Nobody waits for a client that has confirmed the end.
        let started = Instant::now();
        server.gone().await;
        assert!(started.elapsed() < ms(3_000), "{:?}", started.elapsed());
        talk.abort();
    }
    assert_eq!(*server.ends.lock().unwrap(), [LEFT, LEFT]);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_waits_behind_the_call_never_starts() {
    let server = Server::start(|policy| policy).await;
    for _ in 0..20 {
        let mut client = server.connect().await;
        client.call(1, "lane.write", json!("before")).await;
        client.call(2, "lane.leave", json!(null)).await;
        for id in 3..10 {
            client.call(id, "lane.write", json!("after")).await;
        }
        let (replies, end) = client.rest().await;
        assert_eq!(end, bye());
        assert_eq!(replies[0], json!({"id": 1, "result": "before"}));
        assert_eq!(replies[1], json!({"id": 2, "result": null}));
        assert_eq!(replies.len(), 2);
    }
    server.gone().await;
    let log = server.log.lock().unwrap().clone();
    assert_eq!(log, vec!["\"before\"".to_owned(); 20]);
    server.stop().await;
}

#[tokio::test]
async fn it_ends_however_the_call_does() {
    let server = Server::start(|policy| policy).await;
    for (how, code) in [
        ("error", "validation_failed"),
        ("panic", "internal_error"),
        ("deadline", "endpoint_deadline_exceeded"),
    ] {
        let mut client = server.connect().await;
        client.call(1, "fail", json!(how)).await;
        let (replies, end) = client.rest().await;
        assert_eq!(replies[0]["error"]["code"], code);
        assert_eq!((replies.len(), end), (1, bye()));
    }
    // Asked by work that outlived its call.
    let mut client = server.connect().await;
    client.call(1, "later", json!(50)).await;
    let (replies, end) = client.rest().await;
    assert_eq!((replies.len(), end), (1, bye()));
    // And nothing to end in process.
    server.stop().await;
    let feed = Live::new(LiveLimits::default())
        .feed::<Value>("news")
        .open()
        .unwrap();
    let running = Api::new("end")
        .operations(Operations::new().add(
            Operation::new("leave", Access::Public),
            |call: Call, (): ()| async move { Ok(call.end_connection("left", "")) },
        ))
        .build()
        .await
        .unwrap();
    let handle = running.operations().unwrap();
    assert!(!handle.call::<bool>("leave", None, ()).await.unwrap());
    drop(feed);
    running.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_does_not_take_the_reply_is_closed_in_time() {
    for window in [None, Some(16 * 1024)] {
        let server = Server::with(
            |policy| ConnectionPolicy {
                max_message_bytes: 1024 * 1024,
                max_buffered_bytes: 32 * 1024 * 1024,
                // With a window this is what a missing confirmation costs.
                heartbeat_timeout: ms(if window.is_some() { 2_000 } else { 60_000 }),
                max_connections: 2,
                ..policy
            },
            |socket| match window {
                Some(bytes) => socket.max_in_flight(bytes),
                None => socket,
            },
        )
        .await;
        // It never reads, and more is ready than the network takes.
        let mut client = server.connect().await;
        for id in 0..8 {
            client.call(id, "text", json!(1_000_000)).await;
        }
        sleep(ms(200)).await;
        client.call(9, "leave", json!([0, 1])).await;
        let started = Instant::now();
        server.gone().await;
        let took = started.elapsed();
        assert!(took < ms(6_000), "{window:?}: {took:?}");
        assert_eq!(server.ends.lock().unwrap().last(), Some(&LEFT));
        // The network took all of this one, but nobody reads it.
        let mut quiet = server.connect().await;
        quiet.call(1, "leave", json!([0, 1])).await;
        sleep(ms(50)).await;
        let started = Instant::now();
        server.gone().await;
        assert!(started.elapsed() < ms(3_000), "{:?}", started.elapsed());
        drop((client, quiet));
        server.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_talks_but_confirms_nothing_is_closed_in_time() {
    let server = Server::with(
        |policy| ConnectionPolicy {
            send_timeout: ms(500),
            heartbeat_timeout: ms(500),
            ..policy
        },
        |socket| announced(socket.max_in_flight(16 * 1024)),
    )
    .await;
    // A registered operation, and one whose answer waits in the relay.
    for (name, input) in [("leave", json!([0, 1])), ("leave.room", json!(1))] {
        let mut client = server.connect().await;
        client.call(1, "text", json!(60_000)).await;
        sleep(ms(100)).await;
        client.call(2, name, input).await;
        let started = Instant::now();
        // What it sends is on its way before the confirmation could be.
        let cancel = json!({"id": "z".repeat(20_000), "cancel": true}).to_string();
        while server.connections.count() > 0 {
            assert!(started.elapsed() < ms(12_000), "{name} stays");
            let _ = client.0.send(Message::Text(cancel.clone().into())).await;
            sleep(ms(100)).await;
        }
    }
    assert_eq!(*server.ends.lock().unwrap(), [LEFT, LEFT]);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_last_reply_may_take_as_long_as_any_other() {
    let server = Server::with(
        |policy| ConnectionPolicy {
            send_timeout: ms(500),
            heartbeat_timeout: ms(20_000),
            ..policy
        },
        |socket| socket.max_in_flight(16 * 1024),
    )
    .await;
    let mut client = server.connect().await;
    client.call(1, "leave", json!([0, 40_000])).await;
    // A tunnel, a sleeping phone.
    sleep(ms(3_000)).await;
    let (replies, end) = client.rest().await;
    assert_eq!(replies[0]["result"].as_str().map(str::len), Some(40_000));
    assert_eq!(end, bye());
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn long_replies_of_others_stop_where_they_are() {
    let server = Server::start(|policy| ConnectionPolicy {
        max_message_bytes: 1024 * 1024,
        max_buffered_bytes: 32 * 1024 * 1024,
        send_timeout: ms(10_000),
        ..policy
    })
    .await;
    let mut client = server.connect().await;
    // More than the network takes, so all of them are on their way.
    for id in 0..16 {
        client.call(id, "text", json!(1_000_000)).await;
    }
    sleep(ms(500)).await;
    client.call(99, "leave", json!([0, 1])).await;
    server.runs("leave").await;
    sleep(ms(100)).await;
    let (mut last, mut bytes) = (String::new(), 0);
    let end = within(async {
        loop {
            match client.0.next().await.unwrap().unwrap() {
                Message::Text(text) => {
                    bytes += text.len();
                    last = text.to_string();
                }
                Message::Close(frame) => return frame.unwrap(),
                _ => {}
            }
        }
    })
    .await;
    assert_eq!(u16::from(end.code), 4000);
    assert!(bytes < 16_000_000, "nothing was on its way: {bytes}");
    assert_eq!(last, json!({"id": 99, "result": "y"}).to_string());
    drop(client);
    server.gone().await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_does_not_wait_for_a_client_that_was_to_leave() {
    let server = Server::start(|policy| ConnectionPolicy {
        send_timeout: Duration::from_secs(60),
        ..policy
    })
    .await;
    let mut quiet = server.connect().await;
    quiet.call(1, "leave", json!([0, 1])).await;
    sleep(ms(200)).await;
    assert_eq!(server.connections.count(), 1, "it has a minute");
    let started = Instant::now();
    server.stop().await;
    assert!(started.elapsed() < ms(5_000), "{:?}", started.elapsed());
    drop(quiet);
}

/// Reads `rate` bytes per second and passes them on. It holds little itself, so
/// what it has not passed on is still with the server.
async fn slow_link(server: SocketAddr, rate: usize) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let (mut up_in, mut down_out) = client.into_split();
        let up = TcpSocket::new_v4().unwrap();
        up.set_recv_buffer_size(16 * 1024).unwrap();
        let (down_in, mut up_out) = up.connect(server).await.unwrap().into_split();
        tokio::spawn(async move { tokio::io::copy(&mut up_in, &mut up_out).await });
        let mut buffer = [0; 4096];
        loop {
            down_in.readable().await.unwrap();
            let read = match down_in.try_read(&mut buffer) {
                Ok(0) => return,
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                // A reset throws away what was still on its way.
                Err(_) => return,
            };
            sleep(Duration::from_secs_f64(read as f64 / rate as f64)).await;
            if down_out.write_all(&buffer[..read]).await.is_err() {
                return;
            }
        }
    });
    address
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_client_gets_the_whole_reply() {
    let server = Server::start(|policy| ConnectionPolicy {
        send_timeout: ms(5_000),
        ..policy
    })
    .await;
    // More than a second passes between the last byte written and the last read.
    let mut client = Client::to(slow_link(server.address, 15_000).await).await;
    // Asks while the reply of the other call is on its way.
    client.call(3, "later", json!(1_000)).await;
    client.call(1, "leave", json!([0, 100_000])).await;
    // It goes on talking all the time. What reaches a socket that is closed
    // already makes the network throw away the reply on its way.
    let (mut talk, mut replies) = client.0.split();
    let talk = tokio::spawn(async move {
        let call = json!({"id": 2, "op": "echo", "input": "?"}).to_string();
        while talk.send(Message::Text(call.clone().into())).await.is_ok() {
            sleep(ms(20)).await;
        }
    });
    let (all, end) = read_all(&mut replies).await;
    let last = all.last().expect("the reply");
    assert_eq!(last["id"], 1);
    assert_eq!(last["result"].as_str().unwrap().len(), 100_000);
    assert_eq!(end, bye());
    talk.abort();
    let _ = talk.await;
    drop(replies);
    server.gone().await;
    server.stop().await;
}

/// The relay's answer waits behind something large, which a client takes slowly
/// but steadily: longer than any fixed estimate, and always fast enough.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_relayed_answer_waits_for_what_is_moving_before_it() {
    type Calls = Vec<(u64, &'static str, Value)>;
    let arrives = |rate: usize, patience: u64, window: Option<usize>, calls: Calls| async move {
        let server = Server::with(
            |policy| ConnectionPolicy {
                max_message_bytes: 1024 * 1024,
                max_buffered_bytes: 16 * 1024 * 1024,
                send_timeout: ms(patience),
                heartbeat_timeout: ms(patience),
                ..policy
            },
            |socket| match window {
                Some(bytes) => announced(socket.max_in_flight(bytes)),
                None => announced(socket),
            },
        )
        .await;
        let mut client = Client::to(slow_link(server.address, rate).await).await;
        for (id, name, input) in calls {
            client.call(id, name, input).await;
        }
        let (replies, end) = client.rest().await;
        assert_eq!(end, bye(), "{rate} {window:?}");
        let last = replies.last().expect("the reply");
        assert_eq!(last["id"], 2, "{rate} {window:?}");
        server.gone().await;
        server.stop().await;
    };
    let long_answer = || vec![(1, "stay", json!(900_000)), (2, "leave.room", json!(1))];
    tokio::join!(
        arrives(60_000, 1_000, None, long_answer()),
        arrives(60_000, 1_000, Some(16 * 1024), long_answer()),
        arrives(25_000, 3_000, None, vec![(2, "large", json!(1))]),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_that_waits_for_memory_does_not_cut_the_reply() {
    let server = Server::sharing(
        |policy| ConnectionPolicy {
            max_connections: 3,
            // Shorter than handing over the first reply takes.
            send_timeout: ms(2_000),
            max_message_bytes: 100_000,
            max_buffered_bytes: 500_000,
            queue_capacity: 2,
            ..policy
        },
        |socket| socket,
        RealtimeCapacity {
            max_connections: 3,
            max_connections_per_tenant: 3,
            max_buffered_bytes: 1_350_000,
            max_buffered_bytes_per_tenant: 1_350_000,
            ..RealtimeCapacity::default()
        },
    )
    .await;
    // The message comes while the reply is leaving, before the reply asks for
    // memory itself, and before the end was asked for.
    for (name, input, after, rate) in [
        ("leave", json!([0, 90_000]), 200, 15_000),
        ("leave", json!([300, 90_000]), 0, 90_000),
        ("leave.late", json!(90_000), 0, 90_000),
    ] {
        // Others hold the memory with messages they do not finish.
        let mut others = Vec::new();
        for _ in 0..2 {
            let mut other = server.connect().await;
            let part = Frame::message(vec![b'z'; 95_000], OpCode::Data(Data::Text), false);
            other.0.send(Message::Frame(part)).await.unwrap();
            others.push(other);
        }
        sleep(ms(200)).await;
        let mut client = Client::to(slow_link(server.address, rate).await).await;
        client.call(1, name, input).await;
        sleep(ms(after)).await;
        client.call(2, "echo", json!("z".repeat(95_000))).await;
        let (replies, end) = client.rest().await;
        assert_eq!(replies.last().expect("the reply")["id"], 1, "{name}");
        assert_eq!(end, bye());
        drop((client, others));
        server.gone().await;
    }
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_that_is_thrown_away_still_proves_the_client_alive() {
    let server = Server::sharing(
        |policy| ConnectionPolicy {
            max_connections: 3,
            send_timeout: ms(2_000),
            max_message_bytes: 100_000,
            max_buffered_bytes: 500_000,
            queue_capacity: 2,
            heartbeat_interval: ms(700),
            heartbeat_timeout: ms(700),
            ..policy
        },
        |socket| socket,
        RealtimeCapacity {
            max_connections: 3,
            max_connections_per_tenant: 3,
            max_buffered_bytes: 1_350_000,
            max_buffered_bytes_per_tenant: 1_350_000,
            ..RealtimeCapacity::default()
        },
    )
    .await;
    let mut others = Vec::new();
    for _ in 0..2 {
        let mut other = server.connect().await;
        let part = Frame::message(vec![b'z'; 95_000], OpCode::Data(Data::Text), false);
        other.0.send(Message::Frame(part)).await.unwrap();
        // Its pongs go out only while it is read from.
        others.push(tokio::spawn(async move {
            while other.0.next().await.is_some() {}
        }));
    }
    sleep(ms(200)).await;
    let mut client = server.connect().await;
    client.call(1, "leave", json!([2_500, 1])).await;
    server.runs("leave").await;
    // Slowly, so that no pong can come before the call has finished.
    let text = json!({"id": 2, "op": "echo", "input": "z".repeat(95_000)}).to_string();
    let mut frame = vec![0x81, 0x80 | 127];
    frame.extend((text.len() as u64).to_be_bytes());
    frame.extend([0; 4]);
    frame.extend(text.as_bytes());
    for piece in frame.chunks(2_500) {
        if client.0.get_mut().write_all(piece).await.is_err() {
            break;
        }
        sleep(ms(100)).await;
    }
    let (replies, end) = client.rest().await;
    assert_eq!(replies.last().expect("the reply")["id"], 1);
    assert_eq!(end, bye());
    others.iter().for_each(|other| other.abort());
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_follows_the_last_reply_of_either_kind() {
    let server = Server::with(|policy| policy, announced).await;
    // The relay's answer is the last although others are ready.
    for _ in 0..5 {
        let mut client = server.connect().await;
        // Replies have had more than their share, so the relay is next.
        client.call(1, "text", json!(5_000)).await;
        client.0.next().await.unwrap().unwrap();
        // Together, so that all are read in one turn.
        for (id, op) in [(2, "text"), (4, "text"), (3, "slow")] {
            let call = json!({"id": id, "op": op, "input": 1}).to_string();
            client.0.feed(Message::Text(call.into())).await.unwrap();
        }
        client.0.flush().await.unwrap();
        let (replies, end) = client.rest().await;
        assert_eq!(end, bye());
        assert_eq!(replies.last().unwrap()["id"], 3, "{replies:?}");
    }
    // The deadline of a relayed call passes while the last reply is leaving.
    let mut client = Client::to(slow_link(server.address, 100_000).await).await;
    client.call(1, "keep", json!(null)).await;
    client.call(2, "leave", json!([0, 150_000])).await;
    let (replies, end) = client.rest().await;
    assert_eq!(end, bye());
    let ids: Vec<_> = replies.iter().filter_map(|it| it["id"].as_u64()).collect();
    assert_eq!(ids, [2]);
    drop(client);
    server.gone().await;
    server.stop().await;
}

#[tokio::test]
async fn a_relay_sends_what_comes_before_the_answer_and_nothing_after() {
    let server = Server::with(|policy| policy, announced).await;
    for (name, length, error) in [
        ("leave.room", 1, None),
        ("leave.room", 200_000, None),
        ("forget", 0, Some("internal_error")),
        ("late", 0, Some("endpoint_deadline_exceeded")),
    ] {
        let mut client = server.connect().await;
        client.call(1, "stay", json!(3)).await;
        client.call(2, name, json!(length)).await;
        let (mut replies, end) = client.rest().await;
        assert_eq!(end, bye(), "{name}");
        // The second announcement of `stay` is before the call that leaves.
        let last = replies.pop().unwrap();
        assert_eq!(last["id"], 2, "{last}");
        match error {
            Some(code) => assert_eq!(last["error"]["code"], code),
            None => assert_eq!(last["result"].as_str().unwrap().len(), length),
        }
        let before = [
            json!({"event": "stay"}),
            json!({"id": 1, "result": "yyy"}),
            json!({"event": "too late"}),
            json!({"event": name}),
        ];
        // An error is not part of the relay's order.
        if error.is_none() || replies.len() == before.len() {
            assert_eq!(replies, before);
        }
    }
    // A registered operation ends it as well.
    let mut client = server.connect().await;
    client.call(1, "leave", json!([0, 1])).await;
    assert_eq!(client.rest().await.1, bye());
    server.gone().await;
    server.stop().await;
}

#[tokio::test]
async fn events_over_http_end_after_the_reply() {
    let log = Log::default();
    let feed = Live::new(LiveLimits::default())
        .feed::<Value>("news")
        .open()
        .unwrap();
    let running = Api::new("end")
        .operations(operations(&log, &feed))
        .build()
        .await
        .unwrap();
    // Asked for by the call, and by its work while nothing happens on the stream.
    for path in ["/last", "/late"] {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = running.router().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        if path == "/last" {
            feed.publish(&json!("missed")).unwrap();
        }
        let started = Instant::now();
        let body = within(to_bytes(response.into_body(), 1 << 20))
            .await
            .unwrap();
        // Long before the next sign of life would wake it.
        assert!(started.elapsed() < ms(3_000), "{:?}", started.elapsed());
        let text = String::from_utf8(body.to_vec()).unwrap();
        let kinds: Vec<_> = text
            .lines()
            .filter_map(|it| it.strip_prefix("event: "))
            .collect();
        assert_eq!(kinds, ["followed", "end"], "{text}");
        assert!(text.contains(r#""code":"left""#), "{text}");
    }
    running.shutdown().await.unwrap();
}
