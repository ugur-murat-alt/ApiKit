//! What a live stream costs beside two servers written by hand, and what a
//! slow link does to it.
//!
//! ```sh
//! cargo build --release -p apikit-auction --example live_cost
//! target/release/examples/live_cost compare 6 3   # rounds, seconds each
//! target/release/examples/live_cost publish       # cost of publish alone
//! target/release/examples/live_cost slow          # 300 KB/s, 160 ms round trip
//! ```
//!
//! `queues` is the usual server: one queue per connection, and each connection
//! encodes its own messages. `shared` encodes once and hands the bytes to a
//! `tokio::sync::broadcast`. Neither numbers its events, resumes, bounds
//! memory in bytes or checks access.
use apikit::{
    axum::{
        extract::ws::{Message, Utf8Bytes, WebSocket, WebSocketUpgrade},
        response::Response,
        routing::any,
        Router,
    },
    core::CancellationToken,
    live::{Feed, Live, LiveLimits},
    operations::{Call, Operation, OperationSocket, Operations},
    prelude::*,
    realtime::{ConnectionPolicy, RealtimeCapacity},
    LifecycleConfig,
};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::{broadcast, mpsc},
    task::JoinSet,
};
use tokio_tungstenite::tungstenite;

mod driver;
use driver::{load_average, median, Server};

#[derive(Clone, Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Prices {
    /// Nanoseconds since 1970: driver and server share the machine's clock.
    at: u64,
    lots: Vec<Price>,
}

#[derive(Clone, Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Price {
    lot: String,
    price: f64,
    leader: Option<String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

fn prices(lots: usize) -> Prices {
    Prices {
        at: now(),
        lots: (0..lots)
            .map(|index| Price {
                lot: format!("lot-{index}"),
                price: 1000.25 + index as f64,
                leader: (index % 2 == 0).then(|| "example-bidder".into()),
            })
            .collect(),
    }
}

// ---------------------------------------------------------------- the servers

fn application(feed: Feed<Prices>) -> Api {
    let public = |name: &str| Operation::new(name, Access::Public);
    let operations = Operations::new()
        .add_live(public("follow"), move |call: Call, ()| {
            let feed = feed.clone();
            async move { Ok(call.follow(&feed)?.or_now()) }
        })
        .add(public("text"), |_, length: Value| async move {
            Ok("x".repeat(length.as_u64().unwrap_or(0) as usize))
        });
    Api::new("live cost")
        .lifecycle(LifecycleConfig {
            max_connections: 4096,
            max_background_tasks: 4096,
            ..LifecycleConfig::default()
        })
        .realtime_capacity(RealtimeCapacity {
            max_connections: 4096,
            max_connections_per_tenant: 4096,
            max_buffered_bytes: 4 << 30,
            max_buffered_bytes_per_tenant: 4 << 30,
            ..RealtimeCapacity::default()
        })
        .operations(operations)
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            OperationSocket::new(ConnectionPolicy {
                max_connections: 4096,
                queue_capacity: 8,
                max_buffered_bytes: 3 << 20,
                send_timeout: Duration::from_secs(60),
                heartbeat_timeout: Duration::from_secs(60),
                heartbeat_interval: Duration::from_secs(60),
                ..ConnectionPolicy::default()
            }),
        )
}

type Queues = Arc<Mutex<Vec<mpsc::Sender<Arc<Prices>>>>>;

async fn queued(mut socket: WebSocket, mut events: mpsc::Receiver<Arc<Prices>>) {
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { return };
                let text = serde_json::to_string(&*event).unwrap();
                if socket.send(Message::Text(text.into())).await.is_err() { return }
            }
            message = socket.recv() => if !matches!(message, Some(Ok(_))) { return },
        }
    }
}

async fn shared(mut socket: WebSocket, mut events: broadcast::Receiver<Utf8Bytes>) {
    loop {
        tokio::select! {
            event = events.recv() => {
                let Ok(event) = event else { return };
                if socket.send(Message::Text(event)).await.is_err() { return }
            }
            message = socket.recv() => if !matches!(message, Some(Ok(_))) { return },
        }
    }
}

/// Publish `rate` events of `lots` lots per second for ever.
async fn publisher(rate: u64, lots: usize, mut publish: impl FnMut(Prices)) {
    let mut ticks = tokio::time::interval(Duration::from_nanos(1_000_000_000 / rate));
    loop {
        ticks.tick().await;
        publish(prices(lots));
    }
}

async fn serve(arm: &str, rate: u64, lots: usize) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let route = |upgrade: Box<dyn Fn(WebSocketUpgrade) -> Response + Send + Sync>| {
        let upgrade = Arc::new(upgrade);
        Router::new().route(
            "/socket",
            // Every read clears this buffer; the default is 128 KiB.
            any(move |request: WebSocketUpgrade| async move {
                upgrade(request.read_buffer_size(16 * 1024))
            }),
        )
    };
    let router = match arm {
        "live" => {
            let live = Live::new(LiveLimits::default());
            let feed = live
                .feed::<Prices>("prices")
                .replay(1024, 4 << 20)
                .open()
                .unwrap();
            // A server that has run for a while: the replay log is full.
            for _ in 0..1024 {
                feed.publish(&prices(lots)).unwrap();
            }
            let source = feed.clone();
            tokio::spawn(publisher(rate, lots, move |event| {
                source.publish(&event).unwrap();
            }));
            let running = application(feed).build().await.unwrap();
            println!("{port}");
            running
                .serve_listener_with_shutdown(listener, CancellationToken::new())
                .await
                .unwrap();
            return;
        }
        "queues" => {
            let queues = Queues::default();
            let all = queues.clone();
            tokio::spawn(publisher(rate, lots, move |event| {
                let event = Arc::new(event);
                all.lock().unwrap().retain(|queue| {
                    !matches!(
                        queue.try_send(event.clone()),
                        Err(mpsc::error::TrySendError::Closed(_))
                    )
                });
            }));
            route(Box::new(move |request| {
                let (sender, receiver) = mpsc::channel(256);
                queues.lock().unwrap().push(sender);
                request.on_upgrade(|socket| queued(socket, receiver))
            }))
        }
        "shared" => {
            let (sender, _) = broadcast::channel(1024);
            let source = sender.clone();
            tokio::spawn(publisher(rate, lots, move |event| {
                let _ = source.send(serde_json::to_string(&event).unwrap().into());
            }));
            route(Box::new(move |request| {
                let receiver = sender.subscribe();
                request.on_upgrade(|socket| shared(socket, receiver))
            }))
        }
        other => panic!("unknown arm {other}"),
    };
    println!("{port}");
    apikit::axum::serve(listener, router).await.unwrap();
}

// ------------------------------------------------------------- the comparison

type Socket = tokio_tungstenite::WebSocketStream<TcpStream>;

async fn connect(port: u16) -> Socket {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.set_nodelay(true).unwrap();
    tokio_tungstenite::client_async(format!("ws://127.0.0.1:{port}/socket"), stream)
        .await
        .unwrap()
        .0
}

async fn call(socket: &mut Socket, id: u64, op: &str, input: Value) {
    let text = json!({"id": id, "op": op, "input": input}).to_string();
    socket
        .send(tungstenite::Message::Text(text.into()))
        .await
        .unwrap();
}

async fn next(socket: &mut Socket) -> Utf8 {
    loop {
        match socket.next().await.unwrap().unwrap() {
            tungstenite::Message::Text(text) => return text,
            tungstenite::Message::Ping(_) => {}
            other => panic!("{other:?}"),
        }
    }
}
type Utf8 = tungstenite::Utf8Bytes;

/// How long ago the event in `text` was published; `None` for other messages.
fn age(text: &str) -> Option<Duration> {
    let (_, rest) = text.split_once("\"at\":")?;
    let at: u64 = rest[..rest.find(',')?].parse().ok()?;
    Some(Duration::from_nanos(now().saturating_sub(at)))
}

struct Sample {
    cpu_us: f64,
    p50: f64,
    p99: f64,
    resident: f64,
}

async fn measure(arm: &str, receivers: usize, rate: u64, lots: usize, seconds: u64) -> Sample {
    let server = Server::start(&[arm, &rate.to_string(), &lots.to_string()]);
    let mut sockets = Vec::new();
    for _ in 0..receivers {
        let mut socket = connect(server.port).await;
        if arm == "live" {
            call(&mut socket, 1, "follow", Value::Null).await;
        }
        sockets.push(socket);
    }
    let start = Instant::now() + Duration::from_millis(500);
    let end = start + Duration::from_secs(seconds);
    let mut clients = JoinSet::new();
    for mut socket in sockets {
        clients.spawn(async move {
            let mut ages = Vec::new();
            loop {
                let text = next(&mut socket).await;
                let received = Instant::now();
                if received >= end {
                    return ages;
                }
                if let Some(age) = age(&text).filter(|_| received >= start) {
                    ages.push(age);
                }
            }
        });
    }
    tokio::time::sleep_until(start.into()).await;
    let before = server.cpu();
    tokio::time::sleep_until(end.into()).await;
    let cpu = server.cpu() - before;
    let resident = server.resident_kib() as f64;
    let mut ages: Vec<_> = clients.join_all().await.into_iter().flatten().collect();
    // Every receiver got every event, give or take the edges of the window.
    let expected = receivers as u64 * rate * seconds;
    assert!(
        ages.len() as u64 * 10 >= expected * 9,
        "{arm}: {}",
        ages.len()
    );
    ages.sort_unstable();
    let at = |share: f64| ages[(ages.len() as f64 * share) as usize].as_secs_f64() * 1e6;
    Sample {
        cpu_us: cpu.as_secs_f64() * 1e6 / ages.len() as f64,
        p50: at(0.5),
        p99: at(0.99),
        resident,
    }
}

async fn compare(rounds: usize, seconds: u64) {
    const ARMS: [&str; 3] = ["queues", "shared", "live"];
    print!("before: {}", load_average());
    println!("receivers | events/s | bytes | arm | CPU us/delivery | p50 us | p99 us | RSS KiB | CPU vs queues, vs shared: median of pairs [min, max]");
    for (receivers, rate) in [(1, 1000), (100, 200), (1000, 50)] {
        for lots in [1, 32] {
            let bytes = serde_json::to_string(&prices(lots)).unwrap().len();
            let mut samples: [Vec<Sample>; 3] = Default::default();
            for round in 0..rounds {
                for step in 0..ARMS.len() {
                    // Every arm meets every position.
                    let index = (step + round) % ARMS.len();
                    let sample = measure(ARMS[index], receivers, rate, lots, seconds).await;
                    samples[index].push(sample);
                }
            }
            for (arm, own) in ARMS.iter().zip(&samples) {
                let middle = |value: fn(&Sample) -> f64| median(own.iter().map(value).collect());
                let against = |other: &[Sample]| {
                    let change: Vec<_> = own
                        .iter()
                        .zip(other)
                        .map(|(own, other)| (own.cpu_us / other.cpu_us - 1.0) * 100.0)
                        .collect();
                    let low = change.iter().copied().fold(f64::INFINITY, f64::min);
                    let high = change.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    format!("{:+.1}% [{low:+.1}, {high:+.1}]", median(change))
                };
                println!(
                    "{receivers} | {rate} | {bytes} | {arm} | {:.2} | {:.0} | {:.0} | {:.0} | {}, {}",
                    middle(|sample| sample.cpu_us),
                    middle(|sample| sample.p50),
                    middle(|sample| sample.p99),
                    middle(|sample| sample.resident),
                    against(&samples[0]),
                    against(&samples[1]),
                );
            }
        }
    }
    print!("after: {}", load_average());
}

/// The time `publish` keeps its caller, with every follower asleep.
async fn publish() {
    print!("before: {}", load_average());
    for followers in [0, 1, 100, 1_000, 10_000] {
        let live = Live::new(LiveLimits::default());
        let feed = live.feed::<Prices>("prices").open().unwrap();
        let running = application(feed.clone()).build().await.unwrap();
        let handle = running.operations().unwrap();
        let mut tasks = JoinSet::new();
        for _ in 0..followers {
            let mut followed = handle
                .follow::<Value, Value>("follow", None, Value::Null, None)
                .await
                .unwrap();
            tasks.spawn(async move { while followed.next().await.is_ok() {} });
        }
        let mut times = Vec::new();
        for _ in 0..200 {
            // Long enough for all of them to read and fall asleep again.
            tokio::time::sleep(Duration::from_millis(if followers > 1000 {
                60
            } else {
                10
            }))
            .await;
            let event = prices(1);
            let started = Instant::now();
            feed.publish(&event).unwrap();
            times.push(started.elapsed().as_secs_f64() * 1e6);
        }
        println!(
            "{followers} sleeping followers: {:.2} us per publish",
            median(times)
        );
        feed.close("done", "Done.");
        tasks.join_all().await;
        running.shutdown().await.unwrap();
    }
    print!("after: {}", load_average());
}

// --------------------------------------------------------------- the slow link

const RATE: f64 = 300_000.0;
const ONE_WAY: Duration = Duration::from_millis(80);
/// What the bottleneck holds: a little more than bandwidth times round trip.
const ROUTER_BYTES: f64 = 64_000.0;

/// A bottleneck in front of the server. All connections share its bandwidth in
/// the order their packets arrive. It is a model: no loss, and the kernel only
/// sees that the other end reads slowly.
struct Link {
    port: u16,
    free: tokio::sync::Mutex<Instant>,
}

impl Link {
    async fn start(server: u16) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let link = Arc::new(Self {
            port: server,
            free: tokio::sync::Mutex::new(Instant::now()),
        });
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(link.clone().carry(client));
            }
        });
        port
    }

    async fn carry(self: Arc<Self>, client: TcpStream) {
        let socket = TcpSocket::new_v4().unwrap();
        // The bottleneck itself decides how much is under way.
        socket.set_recv_buffer_size(16 * 1024).unwrap();
        let server = socket
            .connect(([127, 0, 0, 1], self.port).into())
            .await
            .unwrap();
        server.set_nodelay(true).unwrap();
        client.set_nodelay(true).unwrap();
        let (mut from_client, to_client) = client.into_split();
        let (mut from_server, to_server) = server.into_split();
        let up = delayed(to_server);
        tokio::spawn(async move {
            let mut buffer = vec![0; 1460];
            while let Ok(read @ 1..) = from_client.read(&mut buffer).await {
                if up
                    .send((Instant::now() + ONE_WAY, buffer[..read].to_vec()))
                    .is_err()
                {
                    return;
                }
            }
        });
        let down = delayed(to_client);
        let mut buffer = vec![0; 1460];
        while let Ok(read @ 1..) = from_server.read(&mut buffer).await {
            let leaves = {
                let mut free = self.free.lock().await;
                *free = (*free).max(Instant::now()) + Duration::from_secs_f64(read as f64 / RATE);
                *free
            };
            if down
                .send((leaves + ONE_WAY, buffer[..read].to_vec()))
                .is_err()
            {
                return;
            }
            // The router is full: nothing more is taken until there is room.
            let held = Duration::from_secs_f64(ROUTER_BYTES / RATE);
            let room = leaves.checked_sub(held).unwrap_or(leaves);
            tokio::time::sleep_until(room.into()).await;
        }
    }
}

type Packets = mpsc::UnboundedSender<(Instant, Vec<u8>)>;

fn delayed(mut socket: tokio::net::tcp::OwnedWriteHalf) -> Packets {
    let (sender, mut packets) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
    tokio::spawn(async move {
        while let Some((due, bytes)) = packets.recv().await {
            tokio::time::sleep_until(due.into()).await;
            if socket.write_all(&bytes).await.is_err() {
                return;
            }
        }
    });
    sender
}

/// Large replies without a pause, always two of them under way.
async fn transfer(mut socket: Socket, received: Arc<AtomicUsize>) {
    for id in 0..2 {
        call(&mut socket, id, "text", json!(1_000_000)).await;
    }
    loop {
        let text = next(&mut socket).await;
        if let Some((head, piece)) = text.split_once('\n') {
            received.fetch_add(piece.len(), Ordering::Relaxed);
            let head: Value = serde_json::from_str(head).unwrap();
            if head["part"] == "last" {
                call(
                    &mut socket,
                    head["id"].as_u64().unwrap(),
                    "text",
                    json!(1_000_000),
                )
                .await;
            }
        }
    }
}

async fn slow() {
    print!("before: {}", load_average());
    println!("large replies | event p50 ms | event p95 ms | longest silence ms | short reply median ms | large bytes/s");
    for arm in ["none", "same connection", "second connection"] {
        let server = Server::start(&["live", "20", "1"]);
        let port = Link::start(server.port).await;
        let mut socket = connect(port).await;
        call(&mut socket, 100, "follow", Value::Null).await;
        let elsewhere = Arc::new(AtomicUsize::new(0));
        let mut second = None;
        match arm {
            "same connection" => {
                for id in 0..2 {
                    call(&mut socket, id, "text", json!(1_000_000)).await;
                }
            }
            "second connection" => {
                second = Some(tokio::spawn(transfer(
                    connect(port).await,
                    elsewhere.clone(),
                )));
            }
            _ => {}
        }
        // Let the buffers on the way fill up first.
        let start = Instant::now() + Duration::from_secs(6);
        let (mut ages, mut short, mut asked) = (Vec::new(), Vec::new(), VecDeque::new());
        let (mut last, mut silence, mut large) = (None::<Instant>, Duration::ZERO, 0usize);
        let mut before = 0;
        while ages.len() < 480 {
            let text = next(&mut socket).await;
            let received = Instant::now();
            let measured = received >= start;
            if let Some(age) = age(&text) {
                if ages.is_empty() {
                    before = elsewhere.load(Ordering::Relaxed);
                }
                if measured {
                    ages.push(age);
                    if let Some(last) = last.replace(received) {
                        silence = silence.max(received - last);
                    }
                    // Twice a second somebody asks a short question.
                    if ages.len() % 10 == 0 {
                        asked.push_back(received);
                        call(&mut socket, 50, "text", json!(10)).await;
                    }
                }
            } else if let Some((head, piece)) = text.split_once('\n') {
                large += if measured { piece.len() } else { 0 };
                let head: Value = serde_json::from_str(head).unwrap();
                if head["part"] == "last" {
                    let id = head["id"].as_u64().unwrap();
                    call(&mut socket, id, "text", json!(1_000_000)).await;
                }
            } else {
                let reply: Value = serde_json::from_str(&text).unwrap();
                if reply["id"] == 50 && reply.get("result").is_some() {
                    short.push(asked.pop_front().unwrap().elapsed());
                } else if reply["error"]["code"] == "duplicate_id" {
                    asked.pop_back();
                }
            }
        }
        let elapsed = start.elapsed().as_secs_f64();
        if let Some(second) = second {
            large += elsewhere.load(Ordering::Relaxed) - before;
            second.abort();
        }
        ages.sort_unstable();
        let ms = |value: Duration| value.as_secs_f64() * 1e3;
        println!(
            "{arm} | {:.0} | {:.0} | {:.0} | {:.0} | {:.0}",
            ms(ages[240]),
            ms(ages[456]),
            ms(silence),
            median(short.into_iter().map(ms).collect()),
            large as f64 / elapsed,
        );
    }
    print!("after: {}", load_average());
}

#[tokio::main]
async fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let number = |index: usize, default: u64| {
        arguments
            .get(index)
            .map_or(default, |text| text.parse().unwrap())
    };
    match arguments.first().map(String::as_str) {
        Some("serve") => serve(&arguments[1], number(2, 100), number(3, 1) as usize).await,
        Some("compare") => compare(number(1, 6) as usize, number(2, 3)).await,
        Some("publish") => publish().await,
        Some("slow") => slow().await,
        _ => eprintln!("live_cost compare [ROUNDS] [SECONDS] | publish | slow"),
    }
}
