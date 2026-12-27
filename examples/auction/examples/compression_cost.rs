//! What `permessage-deflate` costs and saves, and a server for other clients.
//!
//! ```sh
//! cargo build --release -p apikit-auction --features compression --example compression_cost
//! target/release/examples/compression_cost compare 6 3   # rounds, seconds each
//! target/release/examples/compression_cost idle 1000     # connections
//! target/release/examples/compression_cost page 8099     # open it in a browser
//! ```
//!
//! `page` also serves `scripts/verify-websocket-compression.mjs` and its
//! counterpart in Python.
//!
//! The arms: `declined` says no to the client's offer, `agreed` says yes and
//! compresses nothing, `compressed` compresses the events of the feed.
use apikit::{
    axum::{response::Html, routing::get, Router},
    live::{Feed, Live, LiveLimits},
    operations::{Call, Operation, OperationSocket, Operations},
    prelude::*,
    realtime::{Compression, ConnectionPolicy, RealtimeCapacity},
    LifecycleConfig,
};
use flate2::{Decompress, FlushDecompress};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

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
    note: String,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
}

/// The numbers change with every event.
fn prices(lots: usize) -> Prices {
    let at = now();
    let mut state = at | 1;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let price = |index: usize| Price {
        lot: format!("lot-{index}"),
        price: (random() % 1_000_000) as f64 / 100.0,
        leader: (random() % 2 == 0).then(|| format!("bidder-{}", random() % 5000)),
        note: format!("{:x}", random() >> 24),
    };
    Prices {
        at,
        lots: (0..lots).map(price).collect(),
    }
}

/// `length` letters of a text that repeats itself like prose, not like a test.
fn words(length: usize) -> String {
    const WORDS: [&str; 8] = [
        "clock", "silver", "auction", "ünlü", "lot", "bidder", "price", "room",
    ];
    let mut text = String::new();
    let mut state = 88_172_645_463_325_252_u64;
    while text.len() < length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        text.push_str(WORDS[(state >> 40) as usize % WORDS.len()]);
        text.push_str(if state.is_multiple_of(11) { ".\n" } else { " " });
    }
    text
}

const PAGE: &str = include_str!("compression_page.html");

fn application(feed: Feed<Prices>, arm: &str, port: u16) -> Api {
    let public = |name: &str| Operation::new(name, Access::Public);
    let operations = Operations::new()
        .add_live(public("follow"), move |call: Call, ()| {
            let feed = feed.clone();
            async move { Ok(call.follow(&feed)?.or_now()) }
        })
        .add(public("echo").compressed(), |_, input: Value| async move {
            Ok(input)
        })
        .add(
            public("words").compressed(),
            |_, length: Value| async move { Ok(words(length.as_u64().unwrap_or(0) as usize)) },
        )
        .add(public("plain"), |_, length: Value| async move {
            Ok(words(length.as_u64().unwrap_or(0) as usize))
        });
    let origins = ["127.0.0.1", "localhost"].map(|host| format!("http://{host}:{port}"));
    let mut socket = OperationSocket::new(ConnectionPolicy {
        max_connections: 4096,
        queue_capacity: 8,
        max_message_bytes: 4 << 20,
        max_buffered_bytes: 12 << 20,
        allowed_origins: origins.into(),
        ..ConnectionPolicy::default()
    });
    if arm != "declined" {
        socket = socket.compression(Compression::default());
    }
    Api::new("compression cost")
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
            socket,
        )
}

/// Publish `rate` events of `lots` lots per second for ever, or none.
async fn serve(arm: &str, rate: u64, lots: usize, port: u16) {
    let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let live = Live::new(LiveLimits::default());
    let mut feed = live
        .feed::<Prices>("prices")
        .max_event_bytes(1 << 20)
        .replay(64, 16 << 20);
    if arm == "compressed" {
        feed = feed.compressed();
    }
    let feed = feed.open().unwrap();
    let running = application(feed.clone(), arm, port).build().await.unwrap();
    if rate > 0 {
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(Duration::from_nanos(1_000_000_000 / rate));
            loop {
                ticks.tick().await;
                feed.publish(&prices(lots)).unwrap();
            }
        });
    }
    println!("{port}");
    let page = Router::new().route("/", get(|| async { Html(PAGE) }));
    let router = page.merge(running.router());
    let service = running.make_service(router);
    apikit::axum::serve(running.listener(listener), service)
        .await
        .unwrap();
}

/// A client that takes what a browser takes and leaves it compressed, so that
/// reading costs the driver nothing.
struct Client {
    stream: BufReader<TcpStream>,
    agreed: bool,
    payload: Vec<u8>,
}

impl Client {
    async fn connect(port: u16) -> Self {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.set_nodelay(true).unwrap();
        let request = format!(
            "GET /socket HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut stream = BufReader::with_capacity(64 * 1024, stream);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap().into());
        }
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        Self {
            stream,
            agreed: head.contains("permessage-deflate"),
            payload: Vec::new(),
        }
    }

    async fn frame(&mut self, first: u8, payload: &[u8]) {
        assert!(payload.len() < 126);
        let mut frame = vec![first, 0x80 | payload.len() as u8, 0, 0, 0, 0];
        frame.extend(payload);
        self.stream.get_mut().write_all(&frame).await.unwrap();
    }

    async fn follow(&mut self) {
        self.frame(0x81, br#"{"id":1,"op":"follow"}"#).await;
        self.next().await;
    }

    /// Reads one message. True when it was compressed.
    async fn next(&mut self) -> bool {
        self.payload.clear();
        let mut compressed = false;
        loop {
            let first = self.stream.read_u8().await.unwrap();
            let length = match self.stream.read_u8().await.unwrap() {
                126 => self.stream.read_u16().await.unwrap().into(),
                127 => self.stream.read_u64().await.unwrap() as usize,
                short => usize::from(short),
            };
            let start = self.payload.len();
            self.payload.resize(start + length, 0);
            let part = &mut self.payload[start..];
            self.stream.read_exact(part).await.unwrap();
            match first & 0xf {
                9 => {
                    let ping = self.payload.split_off(start);
                    self.frame(0x8a, &ping).await;
                    continue;
                }
                8 => panic!("closed"),
                _ => compressed |= first & 0x40 != 0,
            }
            if first & 0x80 != 0 {
                return compressed;
            }
        }
    }

    fn text(&self, compressed: bool, decoder: &mut Decompress) -> String {
        if !compressed {
            return String::from_utf8(self.payload.clone()).unwrap();
        }
        let input = [&self.payload[..], &[0, 0, 0xff, 0xff]].concat();
        let mut text = Vec::with_capacity(2 << 20);
        decoder.reset(false);
        decoder
            .decompress_vec(&input, &mut text, FlushDecompress::Sync)
            .unwrap();
        String::from_utf8(text).unwrap()
    }
}

struct Sample {
    cpu_us: f64,
    p50: f64,
    p99: f64,
    bytes: f64,
    resident: f64,
}

async fn measure(arm: &str, receivers: usize, rate: u64, lots: usize, seconds: u64) -> Sample {
    let server = Server::start(&[arm, &rate.to_string(), &lots.to_string()]);
    let start = Instant::now() + Duration::from_millis(1500);
    let end = start + Duration::from_secs(seconds);
    let mut clients = JoinSet::new();
    for index in 0..receivers {
        let mut client = Client::connect(server.port).await;
        assert_eq!(client.agreed, arm != "declined");
        client.follow().await;
        let expected = arm == "compressed";
        clients.spawn(async move {
            let (mut count, mut bytes, mut ages) = (0_u64, 0, Vec::new());
            let mut decoder = Decompress::new(false);
            loop {
                let compressed = client.next().await;
                let received = Instant::now();
                if received >= end {
                    return (count, bytes, ages);
                }
                if received < start {
                    continue;
                }
                assert_eq!(compressed, expected);
                count += 1;
                bytes += client.payload.len();
                // Some look at the time in it; it includes their inflating.
                if index % 50 == 0 {
                    let text = client.text(compressed, &mut decoder);
                    let (_, rest) = text.split_once("\"at\":").unwrap();
                    let at: u64 = rest[..rest.find(',').unwrap()].parse().unwrap();
                    ages.push(now().saturating_sub(at) as f64 / 1e3);
                }
            }
        });
    }
    assert!(Instant::now() < start, "connecting took too long");
    tokio::time::sleep_until(start.into()).await;
    let before = server.cpu();
    tokio::time::sleep_until(end.into()).await;
    let cpu = server.cpu() - before;
    let resident = server.resident_kib() as f64;
    let (mut count, mut bytes, mut ages) = (0, 0, Vec::new());
    for (own, size, times) in clients.join_all().await {
        count += own;
        bytes += size;
        ages.extend(times);
    }
    let expected = receivers as u64 * rate * seconds;
    assert!(count * 10 >= expected * 9, "{arm}: {count} of {expected}");
    ages.sort_unstable_by(f64::total_cmp);
    Sample {
        cpu_us: cpu.as_secs_f64() * 1e6 / count as f64,
        p50: ages[ages.len() / 2],
        p99: ages[ages.len() * 99 / 100],
        bytes: bytes as f64 / count as f64,
        resident,
    }
}

async fn compare(rounds: usize, seconds: u64) {
    const ARMS: [&str; 3] = ["declined", "agreed", "compressed"];
    print!("before: {}", load_average());
    println!("| Receivers | Events/s | Arm | Bytes sent | CPU us/delivery | p50 us | p99 us | RSS KiB | CPU against declined: median of pairs [min, max] |");
    println!("|-|-|-|-|-|-|-|-|-|");
    for (receivers, rate, lots) in [
        (1, 200, 24),
        (100, 100, 24),
        (1000, 20, 24),
        (1, 50, 1000),
        (100, 20, 1000),
        (1000, 4, 1000),
    ] {
        let mut samples: [Vec<Sample>; 3] = Default::default();
        for round in 0..rounds {
            for step in 0..ARMS.len() {
                // Every arm meets every position.
                let index = (step + round) % ARMS.len();
                samples[index].push(measure(ARMS[index], receivers, rate, lots, seconds).await);
            }
        }
        for (arm, own) in ARMS.iter().zip(&samples) {
            let middle = |value: fn(&Sample) -> f64| median(own.iter().map(value).collect());
            let change: Vec<_> = own
                .iter()
                .zip(&samples[0])
                .map(|(own, other)| (own.cpu_us / other.cpu_us - 1.0) * 100.0)
                .collect();
            let low = change.iter().copied().fold(f64::INFINITY, f64::min);
            let high = change.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            println!(
                "| {receivers} | {rate} | {arm} | {:.0} | {:.2} | {:.0} | {:.0} | {:.0} | {:+.1} % [{low:+.1}, {high:+.1}] |",
                middle(|it| it.bytes),
                middle(|it| it.cpu_us),
                middle(|it| it.p50),
                middle(|it| it.p99),
                middle(|it| it.resident),
                median(change),
            );
        }
    }
    print!("after: {}", load_average());
}

/// Resident memory of connections that do nothing, before and after each of
/// them has sent and received a compressed message.
async fn idle(connections: usize) {
    print!("before: {}", load_average());
    println!("| Arm | Idle KiB/connection | After one long reply each |");
    println!("|-|-|-|");
    for _ in 0..3 {
        for arm in ["declined", "compressed"] {
            let server = Server::start(&[arm, "0", "1"]);
            // The allocator and the runtime have what they need after these.
            let mut first = Vec::new();
            for _ in 0..50 {
                first.push(Client::connect(server.port).await);
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let before = server.resident_kib();
            let mut clients = Vec::new();
            for _ in 0..connections {
                clients.push(Client::connect(server.port).await);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            let each = |now: u64| (now - before) as f64 / connections as f64;
            let idle = each(server.resident_kib());
            for client in &mut clients {
                client
                    .frame(0x81, br#"{"id":1,"op":"words","input":30000}"#)
                    .await;
                assert_eq!(client.next().await, arm == "compressed");
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            println!("| {arm} | {idle:.1} | {:.1} |", each(server.resident_kib()));
        }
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
        Some("serve") => serve(&arguments[1], number(2, 0), number(3, 1) as usize, 0).await,
        Some("page") => serve("compressed", 5, 1000, number(1, 0) as u16).await,
        Some("compare") => compare(number(1, 6) as usize, number(2, 3)).await,
        Some("idle") => idle(number(1, 1000) as usize).await,
        Some("event") => {
            let event = |lots| json!(prices(lots)).to_string().len();
            println!("{} and {} bytes", event(24), event(1000));
        }
        _ => eprintln!("compression_cost compare [ROUNDS] [SECONDS] | idle [N] | page [PORT]"),
    }
}
