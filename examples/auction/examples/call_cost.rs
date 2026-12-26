//! What the operation layer costs beside the same server written by hand.
//!
//! ```sh
//! cargo build --release -p apikit-auction --example call_cost
//! target/release/examples/call_cost compare 6 4       # rounds, seconds each
//! target/release/examples/call_cost dispatch          # calls inside the process
//! ```
//!
//! Every arm is its own server process. The driver alternates the arms, so the
//! load of the machine meets all of them alike, and counts complete replies.
//! `axum` has what a careful author writes for one connection: concurrent
//! calls, deadline, cancellation, limits, heartbeat and error replies.
use apikit::{
    axum::{
        extract::{
            ws::{Message, WebSocket, WebSocketUpgrade},
            State,
        },
        response::Response,
        routing::{any, post},
        Json, Router,
    },
    core::CancellationToken,
    operations::{Call, Operation, OperationSocket, Operations},
    prelude::*,
    realtime::{ConnectionPolicy, RealtimeCapacity},
    Config,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, value::RawValue, Value};
use std::{
    collections::HashMap,
    future::Future,
    io::{BufRead, BufReader},
    pin::Pin,
    process::{Child, Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
};

const DEADLINE: Duration = Duration::from_secs(5);
const CAPACITY: usize = 4096;
const WINDOW: usize = 32;
const TEXT: &str = "a short chat message, as people write them";

#[derive(Serialize, Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Post {
    room: u64,
    text: String,
}

#[derive(Serialize, Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Posted {
    id: u64,
    text: String,
}

fn work(post: Post) -> Posted {
    Posted {
        id: post.room + 1,
        text: post.text,
    }
}

// ---------------------------------------------------------------- the servers

fn operations(count: usize) -> Operations {
    let function = |_: Call, post: Post| async move { Ok(work(post)) };
    let http = Operation::new("post.0", Access::Public).http(HttpMethod::Post, "/operation", 200);
    (1..count).fold(
        Operations::new().add(http, function),
        |operations, index| {
            operations.add(
                Operation::new(format!("post.{index}"), Access::Public),
                function,
            )
        },
    )
}

fn application(count: usize) -> Api {
    let api = Api::new("cost")
        .config(Config {
            request_timeout: DEADLINE,
            max_concurrent_requests: CAPACITY,
            ..Config::default()
        })
        .route(
            Endpoint::new(HttpMethod::Post, "/route", Access::Public, 200),
            |Json(post): Json<Post>| async move { Json(work(post)) },
        );
    if count == 0 {
        return api;
    }
    api.operations(operations(count))
        .realtime_capacity(RealtimeCapacity {
            max_connections_per_tenant: 1024,
            max_buffered_bytes_per_tenant: 512 * 1024 * 1024,
            ..RealtimeCapacity::default()
        })
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            OperationSocket::new(ConnectionPolicy {
                queue_capacity: WINDOW,
                ..ConnectionPolicy::default()
            }),
        )
}

type Reply = Result<String, (u16, &'static str, String)>;
type Function = fn(&str) -> Pin<Box<dyn Future<Output = Reply> + Send>>;

struct ByHand {
    functions: HashMap<String, Function>,
    capacity: Arc<Semaphore>,
}

#[derive(Deserialize)]
struct Request<'a> {
    #[serde(borrow)]
    id: &'a RawValue,
    #[serde(default)]
    op: String,
    #[serde(borrow)]
    input: Option<&'a RawValue>,
    #[serde(default)]
    cancel: bool,
}

fn post_by_hand(input: &str) -> Pin<Box<dyn Future<Output = Reply> + Send>> {
    let post = serde_json::from_str::<Post>(input);
    Box::pin(async move {
        let post = post.map_err(|_| (422, "invalid_input", "the input is invalid".to_owned()))?;
        serde_json::to_string(&work(post)).map_err(|_| (500, "internal", "failed".to_owned()))
    })
}

fn failure(id: &str, (status, code, detail): (u16, &str, String)) -> String {
    let error = json!({"status": status, "code": code, "detail": detail});
    format!("{{\"id\":{id},\"error\":{error}}}")
}

fn by_hand(count: usize) -> Router {
    let server = Arc::new(ByHand {
        functions: (0..count)
            .map(|index| (format!("post.{index}"), post_by_hand as Function))
            .collect(),
        capacity: Arc::new(Semaphore::new(CAPACITY)),
    });
    Router::new()
        .route(
            "/route",
            post(|Json(post): Json<Post>| async move { Json(work(post)) }),
        )
        .route(
            "/socket",
            any(
                |upgrade: WebSocketUpgrade, State(server): State<Arc<ByHand>>| async move {
                    let response: Response =
                        upgrade.on_upgrade(move |socket| connection(socket, server));
                    response
                },
            ),
        )
        .with_state(server)
}

async fn connection(socket: WebSocket, server: Arc<ByHand>) {
    let (mut write, mut read) = socket.split();
    let mut calls: JoinSet<(String, String)> = JoinSet::new();
    let mut running: HashMap<String, CancellationToken> = HashMap::new();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    loop {
        tokio::select! {
            message = read.next() => {
                let Some(Ok(message)) = message else { break };
                let Message::Text(text) = message else { continue };
                let Ok(request) = serde_json::from_str::<Request>(&text) else { break };
                let id = request.id.get().to_owned();
                if request.cancel {
                    if let Some(token) = running.get(&id) {
                        token.cancel();
                    }
                    continue;
                }
                let refused = match server.functions.get(&request.op) {
                    None => Some((404, "unknown", "no such operation")),
                    Some(_) if calls.len() >= WINDOW => Some((429, "busy", "too many calls")),
                    Some(_) if running.contains_key(&id) => Some((409, "id", "the id is in use")),
                    Some(_) => None,
                };
                if let Some((status, code, detail)) = refused {
                    let text = failure(&id, (status, code, detail.into()));
                    if write.send(Message::Text(text.into())).await.is_err() { break }
                    continue;
                }
                let Ok(permit) = server.capacity.clone().try_acquire_owned() else { break };
                let future = server.functions[&request.op](request.input.map_or("null", RawValue::get));
                let token = CancellationToken::new();
                running.insert(id.clone(), token.clone());
                calls.spawn(async move {
                    let _permit = permit;
                    let result = tokio::select! {
                        result = tokio::time::timeout(DEADLINE, future) => result
                            .unwrap_or_else(|_| Err((504, "late", "deadline exceeded".into()))),
                        _ = token.cancelled() => Err((499, "cancelled", "cancelled".into())),
                    };
                    let text = match result {
                        Ok(result) => format!("{{\"id\":{id},\"result\":{result}}}"),
                        Err(error) => failure(&id, error),
                    };
                    (id, text)
                });
            }
            Some(finished) = calls.join_next(), if !calls.is_empty() => {
                // Replies that are ready together leave in one write.
                let mut next = Some(finished);
                while let Some(finished) = next {
                    let Ok((id, text)) = finished else { return };
                    running.remove(&id);
                    if write.feed(Message::Text(text.into())).await.is_err() { return }
                    next = calls.try_join_next();
                }
                if write.flush().await.is_err() { break }
            }
            _ = heartbeat.tick() => {
                if write.send(Message::Ping(Vec::new().into())).await.is_err() { break }
            }
        }
    }
}

async fn serve(arm: &str, count: usize) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    if arm == "axum" {
        println!("{}", address.port());
        apikit::axum::serve(listener, by_hand(count)).await.unwrap();
        return;
    }
    let started = Instant::now();
    let running = application(count).build().await.unwrap();
    eprintln!("built in {:?}", started.elapsed());
    println!("{}", address.port());
    running
        .serve_listener_with_shutdown(listener, CancellationToken::new())
        .await
        .unwrap();
}

// ----------------------------------------------------------------- the driver

struct Server {
    child: Child,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(arm: &str, count: usize) -> Self {
        // Fixed cores keep the driver from competing with what it measures.
        let mut child = Command::new("taskset")
            .args(["-c", "0-3"])
            .arg(std::env::current_exe().unwrap())
            .args(["serve", arm, &count.to_string()])
            .env("TOKIO_WORKER_THREADS", "4")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        Self {
            port: line.trim().parse().unwrap(),
            child,
        }
    }

    /// CPU time of every thread, from the scheduler's nanosecond counters.
    fn cpu(&self) -> Duration {
        let tasks = std::fs::read_dir(format!("/proc/{}/task", self.child.id())).unwrap();
        Duration::from_nanos(
            tasks
                .filter_map(|task| {
                    let text = std::fs::read_to_string(task.ok()?.path().join("schedstat")).ok()?;
                    text.split(' ').next()?.parse::<u64>().ok()
                })
                .sum(),
        )
    }

    fn resident_kib(&self) -> u64 {
        std::fs::read_to_string(format!("/proc/{}/status", self.child.id()))
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .and_then(|value| value.trim().trim_end_matches(" kB").parse().ok())
            .unwrap()
    }
}

async fn socket_load(port: u16, window: usize, name: String, until: Instant) -> Vec<Duration> {
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{port}/socket"))
        .await
        .unwrap();
    let mut sent = HashMap::new();
    let mut times = Vec::new();
    let mut next = 0u64;
    let request = |id: u64| {
        json!({"id": id, "op": name, "input": {"room": id, "text": TEXT}})
            .to_string()
            .into()
    };
    while next < window as u64 {
        sent.insert(next, Instant::now());
        socket
            .send(tokio_tungstenite::tungstenite::Message::Text(request(next)))
            .await
            .unwrap();
        next += 1;
    }
    while !sent.is_empty() {
        let message = socket.next().await.unwrap().unwrap();
        let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
            continue;
        };
        let reply: Value = serde_json::from_str(&text).unwrap();
        let id = reply["id"].as_u64().unwrap();
        assert_eq!(reply["result"]["id"], id + 1, "{text}");
        times.push(sent.remove(&id).unwrap().elapsed());
        if Instant::now() < until {
            sent.insert(next, Instant::now());
            socket
                .send(tokio_tungstenite::tungstenite::Message::Text(request(next)))
                .await
                .unwrap();
            next += 1;
        }
    }
    times
}

async fn http_load(port: u16, path: &'static str, until: Instant) -> Vec<Duration> {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.set_nodelay(true).unwrap();
    let body = json!({"room": 1, "text": TEXT}).to_string();
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: localhost\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut times = Vec::new();
    let mut buffer = vec![0; 8192];
    while Instant::now() < until {
        let started = Instant::now();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut length = 0;
        loop {
            let read = stream.read(&mut buffer[length..]).await.unwrap();
            assert!(read > 0, "the server closed the connection");
            length += read;
            let text = std::str::from_utf8(&buffer[..length]).unwrap();
            let Some((head, body)) = text.split_once("\r\n\r\n") else {
                continue;
            };
            assert!(head.starts_with("HTTP/1.1 200"), "{text}");
            let head = head.to_ascii_lowercase();
            let expected: usize = head
                .split("content-length: ")
                .nth(1)
                .and_then(|rest| rest.lines().next())
                .unwrap()
                .parse()
                .unwrap();
            if body.len() == expected {
                break;
            }
        }
        times.push(started.elapsed());
    }
    times
}

#[derive(Clone, Copy)]
struct Arm {
    label: &'static str,
    server: &'static str,
    operations: usize,
    /// `None` calls over the WebSocket.
    path: Option<&'static str>,
    connections: usize,
    window: usize,
}

struct Sample {
    calls: f64,
    cpu_us: f64,
    p50: f64,
    p99: f64,
    resident: u64,
}

async fn measure(arm: Arm, seconds: u64) -> Sample {
    let server = Server::start(arm.server, arm.operations);
    let run = |length: Duration| {
        let until = Instant::now() + length;
        let mut clients = JoinSet::new();
        for client in 0..arm.connections {
            let name = format!("post.{}", client % arm.operations.max(1));
            match arm.path {
                Some(path) => clients.spawn(http_load(server.port, path, until)),
                None => clients.spawn(socket_load(server.port, arm.window, name, until)),
            };
        }
        clients.join_all()
    };
    run(Duration::from_millis(500)).await;
    let (started, before) = (Instant::now(), server.cpu());
    let mut times: Vec<_> = run(Duration::from_secs(seconds))
        .await
        .into_iter()
        .flatten()
        .collect();
    let (elapsed, cpu) = (started.elapsed(), server.cpu() - before);
    times.sort_unstable();
    let at = |share: f64| times[(times.len() as f64 * share) as usize].as_secs_f64() * 1e6;
    Sample {
        calls: times.len() as f64 / elapsed.as_secs_f64(),
        cpu_us: cpu.as_secs_f64() * 1e6 / times.len() as f64,
        p50: at(0.5),
        p99: at(0.99),
        resident: server.resident_kib(),
    }
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len() % 2 == 1 {
        values[middle]
    } else {
        (values[middle - 1] + values[middle]) / 2.0
    }
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg").unwrap_or_default()
}

async fn compare(rounds: usize, seconds: u64) {
    let arm = |label, server, operations, path, connections, window| Arm {
        label,
        server,
        operations,
        path,
        connections,
        window,
    };
    let groups = [
        vec![
            arm("ws busy, by hand, 1", "axum", 1, None, 32, 16),
            arm("ws busy, apikit, 1", "apikit", 1, None, 32, 16),
        ],
        vec![
            arm("ws busy, by hand, 350", "axum", 350, None, 32, 16),
            arm("ws busy, apikit, 350", "apikit", 350, None, 32, 16),
        ],
        vec![
            arm("ws one at a time, by hand", "axum", 350, None, 32, 1),
            arm("ws one at a time, apikit", "apikit", 350, None, 32, 1),
        ],
        vec![
            arm("http route, none", "apikit", 0, Some("/route"), 32, 1),
            arm(
                "http route, 350 unused",
                "apikit",
                350,
                Some("/route"),
                32,
                1,
            ),
            arm("http operation", "apikit", 350, Some("/operation"), 32, 1),
        ],
    ];
    print!("before: {}", load_average());
    println!("arm | calls/s | server CPU us/call | p50 us | p99 us | RSS KiB | CPU vs first, median of pairs [min, max]");
    for group in groups {
        let mut samples: Vec<Vec<Sample>> = group.iter().map(|_| Vec::new()).collect();
        for round in 0..rounds {
            for step in 0..group.len() {
                // Every arm meets every position.
                let index = (step + round) % group.len();
                samples[index].push(measure(group[index], seconds).await);
            }
        }
        for (index, arm) in group.iter().enumerate() {
            let own = &samples[index];
            let middle = |value: fn(&Sample) -> f64| median(own.iter().map(value).collect());
            let change: Vec<_> = own
                .iter()
                .zip(&samples[0])
                .map(|(own, first)| (own.cpu_us / first.cpu_us - 1.0) * 100.0)
                .collect();
            let low = change.iter().copied().fold(f64::INFINITY, f64::min);
            let high = change.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            println!(
                "{} | {:.0} | {:.2} | {:.0} | {:.0} | {:.0} | {:+.1}% [{low:+.1}, {high:+.1}]",
                arm.label,
                middle(|sample| sample.calls),
                middle(|sample| sample.cpu_us),
                middle(|sample| sample.p50),
                middle(|sample| sample.p99),
                middle(|sample| sample.resident as f64),
                median(change),
            );
        }
    }
    print!("after: {}", load_average());
}

/// One call after another inside the process, without any transport.
async fn dispatch() {
    const CALLS: u32 = 200_000;
    print!("before: {}", load_average());
    let mut results: HashMap<usize, Vec<f64>> = HashMap::new();
    for _ in 0..7 {
        for count in [1, 350] {
            let running = application(count).build().await.unwrap();
            let handle = running.operations().unwrap().clone();
            let name = format!("post.{}", count - 1);
            let started = Instant::now();
            for room in 0..u64::from(CALLS) {
                let input = Post {
                    room,
                    text: TEXT.into(),
                };
                let posted: Posted = handle.call(&name, None, input).await.unwrap();
                assert_eq!(posted.id, room + 1);
            }
            let each = started.elapsed().as_secs_f64() * 1e9 / f64::from(CALLS);
            results.entry(count).or_default().push(each);
            drop(handle);
            running.shutdown().await.unwrap();
        }
    }
    for count in [1, 350] {
        println!(
            "{count} operations: {:.0} ns per call",
            median(results.remove(&count).unwrap())
        );
    }
    for count in [0, 1, 350] {
        let times = (0..21)
            .map(|_| {
                let started = Instant::now();
                let api = application(count);
                api.check().unwrap();
                started.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        println!(
            "{count} operations: {:.2} ms to register and check",
            median(times)
        );
    }
    print!("after: {}", load_average());
}

#[tokio::main]
async fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let number = |index: usize, default| {
        arguments
            .get(index)
            .map_or(default, |text: &String| text.parse().unwrap())
    };
    match arguments.first().map(String::as_str) {
        Some("serve") => serve(&arguments[1], number(2, 1)).await,
        Some("compare") => compare(number(1, 6), number(2, 4) as u64).await,
        Some("dispatch") => dispatch().await,
        _ => eprintln!("call_cost compare [ROUNDS] [SECONDS] | dispatch"),
    }
}
