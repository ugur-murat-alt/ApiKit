//! Operations over a real WebSocket: order, limits, cancellation and shutdown.
#![cfg(all(feature = "operations", feature = "websocket"))]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, AuthenticationRefusal, IssuerId, Permission,
        PrincipalContext, PrincipalId, SubjectId, VerifiedAuthentication,
    },
    axum::{
        body::{to_bytes, Body},
        http::{HeaderMap, Request, StatusCode},
    },
    core::{metrics::OperationOutcome, CancellationToken, OperationContext},
    operations::{
        Call, EndedBy, Envelope, Frame, FrameError, Incoming, JsonEnvelope, Operation,
        OperationInfo, OperationSocket, Operations, RawJson, Reply, SignIn,
    },
    prelude::*,
    realtime::{
        CloseReason, CloseRule, ConnectionError, ConnectionPolicy, OriginRule, RealtimeCapacity,
    },
    AppError, LifecycleConfig,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    time::{sleep, timeout, Instant},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, protocol::frame::coding::CloseCode, Message},
    WebSocketStream,
};
use tower::ServiceExt;

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded test")
}

fn public(name: &str) -> Operation {
    Operation::new(name, Access::Public)
}

fn endpoint(access: Access) -> Endpoint {
    Endpoint::new(HttpMethod::Get, "/socket", access, 101)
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
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            address,
            stop,
            serving,
        }
    }

    async fn public(operations: Operations, socket: OperationSocket) -> Self {
        Self::start(
            Api::new("socket")
                .operations(operations)
                .operation_socket(endpoint(Access::Public), socket),
        )
        .await
    }

    async fn connect(&self) -> Client {
        self.connect_as(None).await.unwrap()
    }

    async fn connect_as(&self, user: Option<&str>) -> Result<Client, u16> {
        let user = user.map(|user| ("x-user", user));
        self.connect_with(user.as_slice()).await
    }

    async fn connect_with(&self, headers: &[(&'static str, &str)]) -> Result<Client, u16> {
        let mut request = format!("ws://{}/socket", self.address)
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(self.address).await.unwrap();
        match within(client_async(request, stream)).await {
            Ok((socket, _)) => Ok(Client {
                socket,
                parts: HashMap::new(),
                order: Vec::new(),
            }),
            Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
                Err(response.status().as_u16())
            }
            Err(error) => panic!("{error}"),
        }
    }

    /// A place is free only once the last connection has ended completely.
    async fn connect_when_free(&self) -> Client {
        within(async {
            loop {
                match self.connect_as(None).await {
                    Ok(client) => return client,
                    Err(status) => assert_eq!(status, 503),
                }
                sleep(ms(5)).await;
            }
        })
        .await
    }

    async fn stop(self) -> Result<(), AppError> {
        self.stop.cancel();
        within(self.serving).await.unwrap()
    }
}

struct Client {
    socket: WebSocketStream<TcpStream>,
    parts: HashMap<String, String>,
    /// Every message as it arrived: the id and whether it was a piece.
    order: Vec<(Value, bool)>,
}

impl Client {
    async fn send(&mut self, message: Value) {
        self.send_text(message.to_string()).await;
    }

    async fn send_text(&mut self, text: String) {
        within(self.socket.send(Message::Text(text.into())))
            .await
            .unwrap();
    }

    async fn call(&mut self, id: impl Serialize, op: &str, input: Value) {
        self.send(json!({"id": id, "op": op, "input": input})).await;
    }

    /// The next complete message; pieces of long replies are joined.
    async fn next(&mut self) -> Value {
        loop {
            let message = within(self.socket.next()).await.unwrap().unwrap();
            let Message::Text(text) = message else {
                assert!(
                    matches!(message, Message::Ping(_) | Message::Pong(_)),
                    "{message:?}"
                );
                continue;
            };
            let Some((header, piece)) = text.split_once('\n') else {
                let value: Value = serde_json::from_str(&text).unwrap();
                self.order.push((value["id"].clone(), false));
                return value;
            };
            let header: Value = serde_json::from_str(header).unwrap();
            self.order.push((header["id"].clone(), true));
            let id = header["id"].to_string();
            let whole = self.parts.entry(id.clone()).or_default();
            whole.push_str(piece);
            if header["part"] == "last" {
                return serde_json::from_str(&self.parts.remove(&id).unwrap()).unwrap();
            }
        }
    }

    async fn ask(&mut self, op: &str, input: Value) -> Value {
        self.call("ask", op, input).await;
        let reply = self.next().await;
        assert_eq!(reply["id"], "ask", "{reply}");
        reply
    }

    async fn close_code(&mut self) -> Option<CloseCode> {
        self.close_reason().await.map(|(code, _)| code)
    }

    async fn close_reason(&mut self) -> Option<(CloseCode, String)> {
        // Bounded as a whole: pings may arrive for ever.
        within(async {
            loop {
                match self.socket.next().await {
                    Some(Ok(Message::Close(frame))) => {
                        return frame.map(|frame| (frame.code, frame.reason.to_string()))
                    }
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return None,
                }
            }
        })
        .await
    }
}

/// Says when a function's future was dropped.
struct OnDrop(Arc<AtomicUsize>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

async fn reaches(counter: &AtomicUsize, expected: usize) {
    within(async {
        while counter.load(Ordering::SeqCst) < expected {
            sleep(ms(2)).await;
        }
    })
    .await;
}

fn echo(_: Call, input: Value) -> std::future::Ready<ApiResult<Value>> {
    std::future::ready(Ok(input))
}

async fn wait(_: Call, input: Value) -> ApiResult<Value> {
    sleep(ms(input.as_u64().unwrap())).await;
    Ok(input)
}

fn pending(dropped: &Arc<AtomicUsize>) -> impl Fn(Call, ()) -> Pending + Clone {
    let dropped = dropped.clone();
    move |_, ()| {
        let guard = OnDrop(dropped.clone());
        Box::pin(async move {
            let _guard = guard;
            std::future::pending().await
        })
    }
}

type Pending = std::pin::Pin<Box<dyn std::future::Future<Output = ApiResult<()>> + Send>>;

fn text(_: Call, length: Value) -> std::future::Ready<ApiResult<String>> {
    // Two-byte characters: pieces must not cut one in half.
    std::future::ready(Ok("ü".repeat(length.as_u64().unwrap() as usize)))
}

fn socket() -> OperationSocket {
    OperationSocket::new(ConnectionPolicy::default())
}

#[tokio::test]
async fn calls_run_together_and_answer_when_they_finish() {
    let server = Server::public(
        Operations::new()
            .add(public("wait"), wait)
            .add(public("echo"), echo),
        socket(),
    )
    .await;
    let mut client = server.connect().await;
    client.call(1, "wait", json!(150)).await;
    client.call("b", "wait", json!(40)).await;
    client.call(-3, "echo", json!({"n": [1, null]})).await;
    assert_eq!(
        client.next().await,
        json!({"id": -3, "result": {"n": [1, null]}})
    );
    assert_eq!(client.next().await, json!({"id": "b", "result": 40}));
    assert_eq!(client.next().await, json!({"id": 1, "result": 150}));
    // An answered id is free again.
    assert_eq!(client.ask("echo", json!(1)).await["result"], 1);
    assert_eq!(client.ask("echo", json!(2)).await["result"], 2);
    drop(client);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn cancelling_and_leaving_drop_the_function() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let server = Server::public(
        Operations::new()
            .add(public("pending"), pending(&dropped))
            .add(public("echo"), echo),
        socket(),
    )
    .await;
    let mut client = server.connect().await;
    client.send(json!({"id": 9, "cancel": true})).await;
    client.call(1, "pending", json!(null)).await;
    client.call(2, "pending", json!(null)).await;
    // Answered after both have started: a call cancelled earlier never runs.
    client.ask("echo", json!(0)).await;
    client.send(json!({"id": 1, "cancel": true})).await;
    let reply = client.next().await;
    assert_eq!(
        (&reply["id"], &reply["error"]["code"]),
        (&json!(1), &json!("request_cancelled"))
    );
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
    assert_eq!(client.ask("echo", json!(1)).await["result"], 1);
    drop(client);
    reaches(&dropped, 2).await;
    server.stop().await.unwrap();
}

struct Unwritable(bool);

impl Serialize for Unwritable {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0 {
            panic!("secret panic");
        }
        let _ = serializer;
        Err(serde::ser::Error::custom("secret reason"))
    }
}

impl JsonSchema for Unwritable {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Unwritable".into()
    }
    fn json_schema(_: &mut apikit_rs::schemars::SchemaGenerator) -> apikit_rs::schemars::Schema {
        true.into()
    }
}

#[derive(Deserialize, JsonSchema, ApiModel)]
struct Named {
    #[allow(dead_code)]
    name: String,
}

#[tokio::test]
async fn no_request_error_ends_the_connection() {
    let seen: Arc<Mutex<Vec<(String, OperationOutcome)>>> = Arc::default();
    let observer = seen.clone();
    let server = Server::public(
        Operations::new()
            .add(public("echo"), echo)
            .add(public("named"), |_, _: Named| async { Ok(()) })
            .add(public("late").timeout(ms(20)), |_, ()| {
                std::future::pending::<ApiResult<()>>()
            })
            .add(public("own"), |_, ()| async {
                Err::<(), _>(
                    ApiError::new(StatusCode::CONFLICT, "taken", "Taken.")
                        .with_data(json!({"by": 4})),
                )
            })
            .add(public("panic"), |_, ()| async {
                if true {
                    panic!("secret panic");
                }
                Ok(())
            })
            // The future is not even created.
            .add(public("panic.early"), |_, ()| {
                if true {
                    panic!("secret panic");
                }
                std::future::ready(Ok(()))
            })
            .add(public("unwritable"), |_, panics: Value| async move {
                Ok(Unwritable(panics.as_bool().unwrap()))
            })
            .add(public("huge"), text)
            .observe(move |event| {
                observer
                    .lock()
                    .unwrap()
                    .push((event.name().into(), event.outcome()));
            }),
        OperationSocket::new(ConnectionPolicy {
            queue_capacity: 4,
            max_message_bytes: 1024,
            max_buffered_bytes: 16 * 1024,
            ..ConnectionPolicy::default()
        }),
    )
    .await;
    let mut client = server.connect().await;
    for (op, input, status, code) in [
        ("nothing", json!(null), 404, "operation_not_found"),
        ("named", json!({"name": 5}), 422, "invalid_input"),
        ("late", json!(null), 503, "endpoint_deadline_exceeded"),
        ("own", json!(null), 409, "taken"),
        ("panic", json!(null), 500, "internal_error"),
        ("panic.early", json!(null), 500, "internal_error"),
        ("unwritable", json!(true), 500, "internal_error"),
        ("unwritable", json!(false), 500, "internal_error"),
        ("huge", json!(60_000), 500, "reply_too_large"),
        ("echo", json!("x".repeat(1100)), 413, "message_too_large"),
        ("", json!(null), 400, "invalid_message"),
    ] {
        let reply = client.ask(op, input).await;
        assert_eq!(
            (&reply["error"]["status"], &reply["error"]["code"]),
            (&json!(status), &json!(code)),
            "{op}: {reply}"
        );
        assert!(!reply.to_string().contains("secret"), "{reply}");
        if op == "own" {
            assert_eq!(reply["error"]["data"], json!({"by": 4}));
        }
    }
    let long_id = "i".repeat(200);
    for text in [
        "{".to_owned(),
        "[1]".into(),
        r#"{"op":"echo"}"#.into(),
        json!({"id": long_id, "op": "echo"}).to_string(),
    ] {
        client.send_text(text).await;
        let notice = client.next().await;
        assert_eq!(notice["error"]["code"], "invalid_message");
        assert!(notice.get("id").is_none());
    }
    assert_eq!(client.ask("echo", json!(7)).await["result"], 7);
    drop(client);
    server.stop().await.unwrap();
    let seen = seen.lock().unwrap();
    let outcome = |name: &str| seen.iter().find(|seen| seen.0 == name).unwrap().1;
    assert_eq!(outcome("nothing"), OperationOutcome::ClientError);
    assert_eq!(outcome("late"), OperationOutcome::Deadline);
    assert_eq!(outcome("panic.early"), OperationOutcome::ServerError);
    assert_eq!(seen.iter().filter(|seen| seen.0 == "unwritable").count(), 2);
}

#[tokio::test]
async fn a_repeated_id_is_not_answered_as_the_running_call() {
    let server = Server::public(Operations::new().add(public("wait"), wait), socket()).await;
    let mut client = server.connect().await;
    client.call(1, "wait", json!(100)).await;
    client.call(1, "wait", json!(0)).await;
    let notice = client.next().await;
    assert_eq!(notice["error"]["code"], "duplicate_id");
    assert!(notice.get("id").is_none());
    assert_eq!(client.next().await, json!({"id": 1, "result": 100}));
    drop(client);
    server.stop().await.unwrap();
}

/// Logs when it starts and ends, and sleeps for `input` milliseconds between.
fn logged(log: &Arc<Mutex<Vec<String>>>) -> impl Fn(Call, Value) -> Logged + Clone {
    let log = log.clone();
    move |call, input| {
        let log = log.clone();
        Box::pin(async move {
            let name = call.name().to_owned();
            log.lock().unwrap().push(format!("{name} {input} starts"));
            sleep(ms(input.as_u64().unwrap())).await;
            log.lock().unwrap().push(format!("{name} {input} ends"));
            Ok(input)
        })
    }
}

type Logged = std::pin::Pin<Box<dyn std::future::Future<Output = ApiResult<Value>> + Send>>;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operations_that_ask_for_it_run_in_the_order_their_calls_arrived() {
    let log = Arc::default();
    let server = Server::public(
        Operations::new()
            .add(public("save").in_order("draft"), logged(&log))
            .add(public("send").in_order("draft"), logged(&log))
            .add(public("vote").in_order("votes"), logged(&log))
            .add(public("free"), logged(&log)),
        socket(),
    )
    .await;
    let mut client = server.connect().await;
    let mut other = server.connect().await;
    // The slowest comes first, so anything unordered would overtake it.
    client.call(1, "save", json!(150)).await;
    client.call(2, "send", json!(30)).await;
    client.call(3, "save", json!(1)).await;
    client.call(4, "vote", json!(2)).await;
    client.call(5, "free", json!(3)).await;
    other.call(6, "save", json!(4)).await;
    assert_eq!(other.next().await["id"], 6);
    let replies = [client.next().await, client.next().await];
    let mut free: Vec<_> = replies.iter().map(|reply| reply["id"].clone()).collect();
    free.sort_by_key(Value::to_string);
    assert_eq!(free, [4, 5], "other lanes and other operations do not wait");
    for id in 1..=3 {
        assert_eq!(client.next().await["id"], id);
    }
    let lane: Vec<_> = log
        .lock()
        .unwrap()
        .iter()
        .filter(|line| !line.contains(" 2 ") && !line.contains(" 3 ") && !line.contains(" 4 "))
        .cloned()
        .collect();
    assert_eq!(
        lane,
        [
            "save 150 starts",
            "save 150 ends",
            "send 30 starts",
            "send 30 ends",
            "save 1 starts",
            "save 1 ends"
        ]
    );
    // Many at once, on several threads.
    log.lock().unwrap().clear();
    for id in 0..30 {
        client.call(id, "save", json!(id % 3)).await;
    }
    for _ in 0..30 {
        client.next().await;
    }
    let expected: Vec<_> = (0..30)
        .flat_map(|id| ["starts", "ends"].map(|event| format!("save {} {event}", id % 3)))
        .collect();
    assert_eq!(*log.lock().unwrap(), expected);
    drop((client, other));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_waiting_call_keeps_its_deadline_and_can_leave_the_queue() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let ran = Arc::new(AtomicUsize::new(0));
    let counted = ran.clone();
    let released = Arc::new(AtomicBool::new(false));
    let release = released.clone();
    let server = Server::public(
        Operations::new()
            .add(public("pending").in_order("lane"), pending(&dropped))
            .add(public("panics").in_order("lane"), |_, _: Value| async {
                panic!("a failing call must not stop the queue");
                #[allow(unreachable_code)]
                Ok(())
            })
            .add_blocking(
                public("blocking").in_order("lane").timeout(ms(60)),
                move |_, (): ()| {
                    while !release.load(Ordering::SeqCst) {
                        std::thread::sleep(ms(1));
                    }
                    Ok(())
                },
            )
            .add(
                public("next").in_order("lane").timeout(ms(150)),
                move |_, input: Value| {
                    counted.fetch_add(1, Ordering::SeqCst);
                    std::future::ready(Ok(input))
                },
            ),
        socket(),
    )
    .await;
    let mut client = server.connect().await;
    client.call(1, "pending", json!(null)).await;
    client.call(2, "next", json!(2)).await;
    client.call(3, "next", json!(3)).await;
    client.send(json!({"id": 2, "cancel": true})).await;
    let left = client.next().await;
    assert_eq!(
        (&left["id"], &left["error"]["code"]),
        (&json!(2), &json!("request_cancelled"))
    );
    // It leaves; the one behind it still waits for the first, up to its own
    // deadline.
    let late = client.next().await;
    assert_eq!(
        (&late["id"], &late["error"]["code"]),
        (&json!(3), &json!("endpoint_deadline_exceeded"))
    );
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    client.call(4, "panics", json!(null)).await;
    client.call(5, "next", json!(5)).await;
    client.send(json!({"id": 1, "cancel": true})).await;
    assert_eq!(client.next().await["id"], 1);
    assert_eq!(client.next().await["error"]["code"], "internal_error");
    assert_eq!(client.next().await, json!({"id": 5, "result": 5}));
    // A blocking function cannot be stopped: the next call waits for its end,
    // not for the reply that gave up on it.
    client.call(6, "blocking", json!(null)).await;
    assert_eq!(client.next().await["id"], 6);
    client.call(7, "next", json!(7)).await;
    sleep(ms(30)).await;
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    released.store(true, Ordering::SeqCst);
    assert_eq!(client.next().await, json!({"id": 7, "result": 7}));
    // Leaving with a full queue starts nothing more.
    client.call(8, "pending", json!(null)).await;
    client.call(9, "next", json!(9)).await;
    reaches(&dropped, 1).await;
    sleep(ms(30)).await;
    drop(client);
    reaches(&dropped, 2).await;
    server.stop().await.unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 2);
}

/// ADR 0039: browsers offer compression with every handshake.
#[tokio::test]
async fn an_offer_to_compress_is_declined_and_calls_work() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::protocol::Role;
    let server = Server::public(Operations::new().add(public("echo"), echo), socket()).await;
    let mut clients = Vec::new();
    for _ in 0..2 {
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        let request = format!(
            "GET /socket HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n\r\n",
            server.address
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            head.push(within(stream.read_u8()).await.unwrap().into());
        }
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");
        let head = head.to_ascii_lowercase();
        assert!(!head.contains("sec-websocket-extensions"), "{head}");
        clients.push(Client {
            socket: WebSocketStream::from_raw_socket(stream, Role::Client, None).await,
            parts: HashMap::new(),
            order: Vec::new(),
        });
    }
    let mut compressing = clients.pop().unwrap();
    let mut client = clients.pop().unwrap();
    // A client that compresses nevertheless breaks the protocol.
    let mut stream = compressing.socket.get_mut();
    let first_byte_with_rsv1 = [0xc1, 0x82, 0, 0, 0, 0, b'{', b'}'];
    AsyncWriteExt::write_all(&mut stream, &first_byte_with_rsv1)
        .await
        .unwrap();
    assert_eq!(compressing.close_code().await, Some(CloseCode::Policy));
    assert_eq!(client.ask("echo", json!(1)).await["result"], 1);
    drop((client, compressing));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_full_connection_refuses_one_call_and_lives_on() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let server = Server::public(
        Operations::new().add(public("pending"), pending(&dropped)),
        OperationSocket::new(ConnectionPolicy {
            queue_capacity: 2,
            ..ConnectionPolicy::default()
        }),
    )
    .await;
    let mut client = server.connect().await;
    let mut other = server.connect().await;
    for id in 1..=3 {
        client.call(id, "pending", json!(null)).await;
    }
    let reply = client.next().await;
    assert_eq!(
        (&reply["id"], &reply["error"]["code"]),
        (&json!(3), &json!("connection_capacity_exceeded"))
    );
    // The limit belongs to one connection.
    other.call(1, "pending", json!(null)).await;
    client.send(json!({"id": 2, "cancel": true})).await;
    assert_eq!(client.next().await["id"], 2);
    client.call(3, "pending", json!(null)).await;
    client.send(json!({"id": 3, "cancel": true})).await;
    assert_eq!(client.next().await["error"]["code"], "request_cancelled");
    drop((client, other));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn short_replies_pass_a_long_one() {
    const LENGTH: usize = 6 * 1024 * 1024;
    let server = Server::public(
        Operations::new()
            .add(public("text"), text)
            .add(public("echo"), echo),
        OperationSocket::new(ConnectionPolicy {
            max_buffered_bytes: 32 * 1024 * 1024,
            ..ConnectionPolicy::default()
        }),
    )
    .await;
    let mut client = server.connect().await;
    client.call("long", "text", json!(LENGTH)).await;
    // Wait until it is leaving; the unread rest exceeds the socket buffers.
    sleep(ms(300)).await;
    client.call("short", "echo", json!(1)).await;
    assert_eq!(client.next().await["id"], "short");
    let long = client.next().await;
    assert_eq!(long["result"].as_str().unwrap().chars().count(), LENGTH);
    let short = client
        .order
        .iter()
        .position(|(id, _)| id == "short")
        .unwrap();
    assert!(client.order[short + 1..].iter().all(|(_, piece)| *piece));
    // Stopping a long reply on its way frees its slot.
    client.call("long", "text", json!(LENGTH)).await;
    sleep(ms(200)).await;
    client.send(json!({"id": "long", "cancel": true})).await;
    client.call("next", "text", json!(200_000)).await;
    let replies = [client.next().await, client.next().await];
    assert_eq!(replies[0]["error"]["code"], "request_cancelled");
    assert_eq!(
        replies[1]["result"]
            .as_str()
            .map(|text| text.chars().count()),
        Some(200_000)
    );
    drop(client);
    server.stop().await.unwrap();
}

/// What the kernel has taken is sent before anything new. It must not take more
/// than a slow link needs, or a short reply waits for megabytes.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[tokio::test]
async fn a_short_reply_does_not_wait_behind_a_full_kernel_buffer() {
    let server = Server::public(
        Operations::new()
            .add(public("text"), text)
            .add(public("echo"), echo),
        OperationSocket::new(ConnectionPolicy {
            max_buffered_bytes: 32 * 1024 * 1024,
            ..ConnectionPolicy::default()
        }),
    )
    .await;
    let mut client = server.connect().await;
    client.call("long", "text", json!(6 * 1024 * 1024)).await;
    sleep(ms(300)).await;
    client.call("short", "echo", json!(1)).await;
    assert_eq!(client.next().await["id"], "short");
    // The client's own receive buffer is part of this.
    let pieces = client.order.len() - 1;
    assert!(pieces <= 24, "{pieces} pieces of 16 KiB came first");
    drop(client);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn full_input_and_reply_budgets_cannot_block_each_other() {
    let server = Server::public(
        Operations::new()
            .add(public("grow"), |_, input: String2| async move {
                Ok(input.text.repeat(20))
            })
            .add(public("echo"), echo),
        OperationSocket::new(ConnectionPolicy {
            queue_capacity: 8,
            max_message_bytes: 64 * 1024,
            max_buffered_bytes: 3 * 1024 * 1024,
            ..ConnectionPolicy::default()
        })
        .long_replies(2, 1_250_000),
    )
    .await;
    let mut client = server.connect().await;
    let input = "x".repeat(60_000);
    for id in 0..8 {
        client.call(id, "grow", json!({"text": input})).await;
    }
    // Nobody has read anything yet: every slot is in use.
    sleep(ms(200)).await;
    client.send(json!({"id": 7, "cancel": true})).await;
    let mut finished = 0;
    let mut cancelled = 0;
    for _ in 0..8 {
        let reply = client.next().await;
        match reply["result"].as_str() {
            Some(text) => {
                assert_eq!(text.len(), 1_200_000);
                finished += 1;
            }
            None => {
                assert_eq!(reply["id"], 7);
                cancelled += 1;
            }
        }
    }
    assert_eq!(finished + cancelled, 8);
    assert!(finished >= 7);
    assert_eq!(client.ask("echo", json!(1)).await["result"], 1);
    drop(client);
    server.stop().await.unwrap();
}

#[derive(Deserialize, JsonSchema, ApiModel)]
struct String2 {
    text: String,
}

#[tokio::test]
async fn a_client_that_never_reads_is_closed_instead_of_collected() {
    let server = Server::public(
        Operations::new().add(public("echo"), echo),
        OperationSocket::new(ConnectionPolicy {
            send_timeout: ms(200),
            ..ConnectionPolicy::default()
        }),
    )
    .await;
    let mut client = server.connect().await;
    let ended = within(async {
        loop {
            // Each is answered with a notice nobody reads.
            let text = format!("[{}]", "1,".repeat(200) + "1");
            if client
                .socket
                .send(Message::Text(text.into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    ended.await;
    let mut healthy = server.connect().await;
    assert_eq!(healthy.ask("echo", json!(1)).await["result"], 1);
    drop((client, healthy));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn control_frames_and_idle_time_do_not_disturb_calls() {
    let server = Server::public(
        Operations::new()
            .add(public("wait"), wait)
            .add(public("echo"), echo),
        OperationSocket::new(ConnectionPolicy {
            idle_timeout: ms(150),
            heartbeat_interval: ms(40),
            heartbeat_timeout: ms(500),
            ..ConnectionPolicy::default()
        }),
    )
    .await;
    let mut client = server.connect().await;
    for _ in 0..100 {
        client
            .socket
            .feed(Message::Ping(vec![1].into()))
            .await
            .unwrap();
    }
    client.call(1, "echo", json!(1)).await;
    assert_eq!(client.next().await["result"], 1);
    // A running call keeps an otherwise silent connection open.
    client.call(2, "wait", json!(400)).await;
    assert_eq!(client.next().await["result"], 400);
    let started = Instant::now();
    assert_eq!(client.close_code().await, Some(CloseCode::Policy));
    assert!(started.elapsed() >= ms(100));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn shutdown_lets_running_calls_answer_and_refuses_new_ones() {
    let server = Server::public(
        Operations::new()
            .add(public("wait"), wait)
            .add(public("echo"), echo),
        socket(),
    )
    .await;
    let mut client = server.connect().await;
    let mut idle = server.connect().await;
    client.call(1, "wait", json!(200)).await;
    client.ask("echo", json!(0)).await;
    let started = Instant::now();
    server.stop.cancel();
    sleep(ms(50)).await;
    client.call(2, "echo", json!(1)).await;
    let refused = client.next().await;
    assert_eq!(
        (&refused["id"], &refused["error"]["code"]),
        (&json!(2), &json!("capacity_exceeded"))
    );
    assert_eq!(client.next().await, json!({"id": 1, "result": 200}));
    assert_eq!(client.close_code().await, Some(CloseCode::Away));
    assert_eq!(idle.close_code().await, Some(CloseCode::Away));
    within(server.serving).await.unwrap().unwrap();
    // The last permit was a call's: its return ended the drain at once.
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn an_exhausted_drain_drops_what_still_runs() {
    let dropped = Arc::new(AtomicUsize::new(0));
    let server = Server::start(
        Api::new("socket")
            .lifecycle(LifecycleConfig {
                drain_timeout: ms(100),
                ..LifecycleConfig::default()
            })
            .operations(Operations::new().add(public("pending"), pending(&dropped)))
            .operation_socket(endpoint(Access::Public), socket()),
    )
    .await;
    let mut client = server.connect().await;
    client.call(1, "pending", json!(null)).await;
    sleep(ms(50)).await;
    let started = Instant::now();
    let _ = server.stop().await;
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(dropped.load(Ordering::SeqCst), 1);
}

#[derive(Default)]
struct Session {
    greeted: AtomicBool,
    viewer: AtomicBool,
    _ended: Option<OnDrop>,
}

#[tokio::test]
async fn the_application_decides_what_a_connection_may_call_now() {
    let ended = Arc::new(AtomicUsize::new(0));
    let operations = || {
        Operations::new()
            .add(public("hello"), |call: Call, viewer: Value| async move {
                let session = call.session::<Session>().ok_or_else(ApiError::internal)?;
                session
                    .viewer
                    .store(viewer == json!("viewer"), Ordering::SeqCst);
                session.greeted.store(true, Ordering::SeqCst);
                Ok(call.connection().is_some())
            })
            .add(public("read").read_only(), echo)
            .add(public("write"), echo)
            .fallback(public("old"), echo)
    };
    let rule = |session: &Session, name: &str, operation: &OperationInfo| {
        if name != "hello" && !session.greeted.load(Ordering::SeqCst) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "not_greeted",
                "Say hello.",
            ));
        }
        // A name nobody registered is judged by itself, not by its fallback.
        let reads = operation.read_only() || name.ends_with(".list");
        if session.viewer.load(Ordering::SeqCst) && !reads {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "viewer", "Read only."));
        }
        Ok(())
    };
    let counter = ended.clone();
    let server = Server::public(
        operations(),
        socket().session(
            move |_| Session {
                _ended: Some(OnDrop(counter.clone())),
                ..Session::default()
            },
            rule,
        ),
    )
    .await;
    let mut editor = server.connect().await;
    let mut viewer = server.connect().await;
    assert_eq!(
        editor.ask("read", json!(1)).await["error"]["code"],
        "not_greeted"
    );
    assert_eq!(editor.ask("hello", json!("editor")).await["result"], true);
    assert_eq!(viewer.ask("hello", json!("viewer")).await["result"], true);
    assert_eq!(editor.ask("write", json!(1)).await["result"], 1);
    assert_eq!(viewer.ask("read", json!(1)).await["result"], 1);
    assert_eq!(
        viewer.ask("write", json!(1)).await["error"]["code"],
        "viewer"
    );
    assert_eq!(viewer.ask("rooms.list", json!(1)).await["result"], 1);
    assert_eq!(
        viewer.ask("rooms.close", json!(1)).await["error"]["code"],
        "viewer"
    );
    drop(viewer);
    reaches(&ended, 1).await;
    drop(editor);
    reaches(&ended, 2).await;
    server.stop().await.unwrap();

    // The same function without a connection, for a test of its own.
    let running = Api::new("session")
        .operations(operations())
        .build()
        .await
        .unwrap();
    let handle = running.operations().unwrap();
    assert!(handle.call::<bool>("hello", None, json!(1)).await.is_err());
    let connected: bool = handle
        .with_session(Session::default())
        .call("hello", None, json!(1))
        .await
        .unwrap();
    assert!(!connected);
}

/// An older protocol with its own names, kept for its existing clients.
struct Legacy {
    fails: bool,
}

#[derive(Deserialize)]
struct LegacyMessage<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    seq: Option<u32>,
}

impl Envelope for Legacy {
    fn read<'a>(&self, message: &'a str) -> ApiResult<Incoming<'a>> {
        let parsed: LegacyMessage =
            serde_json::from_str(message).map_err(|_| ApiError::invalid("unreadable"))?;
        Ok(match parsed.seq {
            // This format has no separate input: the message is the input.
            Some(seq) => Incoming::Call {
                id: seq.to_string().into(),
                name: parsed.kind.to_owned().into(),
                input: message.into(),
                after: None,
            },
            None => Incoming::Ignore,
        })
    }

    fn reply(&self, reply: &Reply<'_>, frame: &mut Frame) -> Result<(), FrameError> {
        assert!(!self.fails, "a broken envelope");
        frame.text("{\"type\":")?;
        frame.json(&format!("{}.reply", reply.name))?;
        frame.text(",\"seq\":")?;
        frame.text(reply.id)?;
        match reply.result {
            Ok(output) => {
                frame.text(",\"ok\":")?;
                frame.output(output)?;
            }
            Err(error) => {
                frame.text(",\"failed\":")?;
                frame.json(error.code())?;
            }
        }
        frame.text("}")
    }

    fn notice(&self, error: &ApiError, frame: &mut Frame) -> Result<(), FrameError> {
        frame.json(&json!({"type": "problem", "code": error.code()}))
    }
}

#[tokio::test]
async fn an_existing_message_format_can_be_kept() {
    let operations = || {
        Operations::new()
            .add(public("size"), |_, input: Value| async move {
                Ok("y".repeat(input["size"].as_u64().unwrap() as usize))
            })
            .fallback(public("old"), |call: Call, input: RawJson| async move {
                Ok(json!([call.name(), input.get().len()]))
            })
    };
    let server = Server::public(operations(), socket().envelope(Legacy { fails: false })).await;
    let mut client = server.connect().await;
    client.send(json!({"type": "keepalive"})).await;
    client.send_text("nonsense".into()).await;
    assert_eq!(
        client.next().await,
        json!({"type": "problem", "code": "validation_failed"})
    );
    // Too long for one ordinary message and sent whole: no pieces here.
    client
        .send(json!({"type": "size", "seq": 4, "size": 500_000}))
        .await;
    let reply = client.next().await;
    assert_eq!(
        (&reply["type"], &reply["seq"]),
        (&json!("size.reply"), &json!(4))
    );
    assert_eq!(reply["ok"].as_str().unwrap().len(), 500_000);
    client
        .send(json!({"type": "size", "seq": 5, "size": 9_000_000}))
        .await;
    assert_eq!(client.next().await["failed"], "reply_too_large");
    let old = json!({"type": "not.moved", "seq": 6});
    client.send(old.clone()).await;
    assert_eq!(
        client.next().await["ok"],
        json!(["not.moved", old.to_string().len()])
    );
    drop(client);
    server.stop().await.unwrap();

    // Without any way to answer, the client must not be left waiting.
    let server = Server::public(operations(), socket().envelope(Legacy { fails: true })).await;
    let mut client = server.connect().await;
    client
        .send(json!({"type": "size", "seq": 1, "size": 1}))
        .await;
    assert_eq!(client.close_code().await, Some(CloseCode::Error));
    server.stop().await.unwrap();
}

struct Header;

#[async_trait::async_trait]
impl Authenticator for Header {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::ApiKeyHeader {
            name: "x-user".into(),
        }
    }
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let name = headers
            .get("x-user")
            .and_then(|value| value.to_str().ok())
            .ok_or(AuthenticationError::MissingCredentials)?;
        PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("tests").unwrap(),
                SubjectId::new(name).unwrap(),
            ),
            None,
            name.contains("admin")
                .then(|| apikit_rs::auth::Role::new("admin").unwrap()),
            name.contains("writer")
                .then(|| Permission::new("write").unwrap()),
            AuthenticationMethod::ApiKey,
            None,
        )
        .map_err(|_| AuthenticationError::InvalidCredentials)
    }
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
struct Open {
    user: String,
    /// How long the operation itself takes.
    #[serde(default)]
    takes: u64,
    #[serde(default)]
    fails: bool,
    /// What it fails with.
    #[serde(default)]
    status: u16,
}

/// Counts verifications and takes its time.
struct Slow {
    asked: Arc<AtomicUsize>,
    takes: Duration,
    /// Whether a handshake may carry the credential.
    handshake: bool,
}

#[async_trait::async_trait]
impl Authenticator for Slow {
    fn security_scheme(&self) -> SecurityScheme {
        Header.security_scheme()
    }
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if !(self.handshake && headers.contains_key("upgrade")) {
            assert_eq!(headers.len(), 1, "nothing of the handshake is mixed in");
            assert!(headers["x-user"].is_sensitive());
        }
        sleep(self.takes).await;
        match headers["x-user"].to_str() {
            Ok("stranger") => Err(AuthenticationError::InvalidCredentials),
            Ok("broken") => panic!("a failing verifier"),
            Ok("outage") => Err(AuthenticationError::Unavailable),
            _ => Header.authenticate(headers, context).await,
        }
    }
}

struct SignedIn {
    server: Server,
    /// Every call that ran.
    ran: Arc<AtomicUsize>,
    asked: Arc<AtomicUsize>,
}

async fn signed_in(takes: Duration, sign_in: impl FnOnce(SignIn) -> SignIn) -> SignedIn {
    signed_in_by(takes, false, sign_in).await
}

async fn signed_in_by(
    takes: Duration,
    handshake: bool,
    sign_in: impl FnOnce(SignIn) -> SignIn,
) -> SignedIn {
    let (ran, asked) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let (opened, called) = (ran.clone(), ran.clone());
    let api = Api::new("sign-in")
        .authenticator(Slow {
            asked: asked.clone(),
            takes,
            handshake,
        })
        .operations(
            Operations::new()
                .add(
                    Operation::new("open", Access::Authenticated),
                    move |call: Call, open: Open| {
                        let opened = opened.clone();
                        async move {
                            sleep(ms(open.takes)).await;
                            if open.fails {
                                return Err(ApiError::invalid("an old client"));
                            }
                            opened.fetch_add(1, Ordering::SeqCst);
                            Ok(call.principal().unwrap().subject().as_str().to_owned())
                        }
                    },
                )
                .add(public("free"), move |call: Call, input: Value| {
                    called.fetch_add(1, Ordering::SeqCst);
                    let known = call.principal().is_some();
                    std::future::ready(Ok(json!([input, known])))
                }),
        )
        .operation_socket(
            endpoint(Access::Public),
            socket().sign_in(sign_in(SignIn::new("open", |open: Open| open.user))),
        );
    SignedIn {
        server: Server::start(api).await,
        ran,
        asked,
    }
}

#[tokio::test]
async fn nothing_runs_before_the_first_message_proves_who_is_calling() {
    let SignedIn { server, ran, asked } = signed_in(ms(50), |sign_in| sign_in).await;
    // The handshake's own header proves nothing here.
    let mut client = server.connect_as(Some("ada")).await.unwrap();
    client.call(1, "free", json!(1)).await;
    let refused = client.next().await;
    assert_eq!(
        (&refused["id"], &refused["error"]["code"]),
        (&json!(1), &json!("authentication_required"))
    );
    assert_eq!(client.close_code().await, Some(CloseCode::Policy));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    for message in ["not json", r#"{"id":1,"op":"open","input":7}"#] {
        let mut client = server.connect().await;
        client.send_text(message.into()).await;
        assert!(client.next().await["error"]["code"].is_string());
        assert_eq!(client.close_code().await, Some(CloseCode::Policy));
    }
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    for (user, status, close) in [
        ("stranger", 401, CloseCode::Policy),
        ("broken", 500, CloseCode::Error),
        ("outage", 503, CloseCode::Again),
        ("", 401, CloseCode::Policy),
        ("a\nb", 401, CloseCode::Policy),
    ] {
        let mut client = server.connect().await;
        client.call(1, "open", json!({"user": user})).await;
        client.call(2, "free", json!(2)).await;
        let refused = client.next().await;
        assert_eq!(
            (&refused["id"], &refused["error"]["status"]),
            (&json!(1), &json!(status))
        );
        assert_eq!(client.close_code().await, Some(close));
    }
    // A caller the operation itself turns away gets no further either.
    let mut client = server.connect().await;
    let input = json!({"user": "ada", "takes": 30, "fails": true});
    client.call(1, "open", input).await;
    client.call(2, "free", json!(2)).await;
    assert_eq!(client.next().await["error"]["detail"], "an old client");
    assert_eq!(client.close_code().await, Some(CloseCode::Policy));
    assert_eq!(ran.load(Ordering::SeqCst), 0);

    // The calls sent right behind it wait, and then run as that user. A large
    // one waits too.
    let mut client = server.connect().await;
    let large = "x".repeat(40_000);
    let input = json!({"user": "ada", "takes": 60});
    client.call(1, "open", input).await;
    client.call(2, "free", json!(large)).await;
    client.call(3, "free", json!(3)).await;
    assert_eq!(client.next().await, json!({"id": 1, "result": "ada"}));
    let mut replies = HashMap::new();
    for _ in 0..2 {
        let reply = client.next().await;
        replies.insert(reply["id"].as_u64().unwrap(), reply["result"].clone());
    }
    assert_eq!(replies[&2], json!([large, true]));
    assert_eq!(replies[&3], json!([3, true]));
    // Who it is never changes on an open connection.
    assert_eq!(
        client.ask("open", json!({"user": "eve"})).await["error"]["code"],
        "already_signed_in"
    );
    assert_eq!(
        client.ask("free", json!(4)).await["result"],
        json!([4, true])
    );
    drop(client);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn waiting_for_an_identity_is_bounded_in_time_size_and_number() {
    let limits = |sign_in: SignIn| sign_in.within(ms(200)).waiting(2);
    let SignedIn { server, ran, asked } = signed_in(ms(0), limits).await;
    // One says nothing, one too much.
    let started = Instant::now();
    let mut silent = server.connect().await;
    let mut large = server.connect().await;
    assert_eq!(server.connect_as(None).await.err(), Some(503));
    large
        .call(1, "open", json!({"user": "x".repeat(40_000)}))
        .await;
    assert_eq!(large.close_code().await, Some(CloseCode::Size));
    assert!(started.elapsed() < ms(200), "it need not wait for the end");
    assert_eq!(silent.close_code().await, Some(CloseCode::Policy));
    assert!(started.elapsed() < ms(2000));
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    // Their places are free again, and whoever signed in needs none.
    let mut known = Vec::new();
    for _ in 0..4 {
        let mut client = server.connect_when_free().await;
        assert_eq!(
            client.ask("open", json!({"user": "ada"})).await["result"],
            "ada"
        );
        known.push(client);
    }
    let pinging = server.connect_when_free().await;
    let mut pinging = pinging.socket;
    let ended = within(async {
        loop {
            if pinging.send(Message::Ping(vec![1].into())).await.is_err() {
                return;
            }
            sleep(ms(5)).await;
        }
    });
    ended.await;
    // The time signing in may take says nothing about the connection.
    sleep(ms(250)).await;
    for client in &mut known {
        assert_eq!(
            client.ask("free", json!(1)).await["result"],
            json!([1, true])
        );
    }
    drop(known);
    server.stop().await.unwrap();
    assert_eq!(ran.load(Ordering::SeqCst), 8);

    // A slow verifier ends with the same deadline, and a shutdown waits for
    // neither.
    let SignedIn { server, asked, .. } = signed_in(ms(60_000), limits).await;
    let mut client = server.connect().await;
    client.call(1, "open", json!({"user": "ada"})).await;
    assert_eq!(
        client.next().await["error"]["code"],
        "authentication_deadline_exceeded"
    );
    assert_eq!(client.close_code().await, Some(CloseCode::Again));
    let _waiting = server.connect_when_free().await;
    let mut verified = server.connect_when_free().await;
    verified.call(1, "open", json!({"user": "ada"})).await;
    reaches(&asked, 2).await;
    let started = Instant::now();
    server.stop().await.unwrap();
    assert!(started.elapsed() < ms(2000));
}

#[tokio::test]
async fn one_path_takes_the_credential_in_the_handshake_or_the_first_message() {
    let SignedIn { server, asked, .. } =
        signed_in_by(ms(0), true, |sign_in| sign_in.or_headers().waiting(1)).await;
    // Known at once, without the call that signs in.
    let mut known = Vec::new();
    for _ in 0..3 {
        let mut client = server.connect_as(Some("ada")).await.unwrap();
        assert_eq!(
            client.ask("free", json!(1)).await["result"],
            json!([1, true])
        );
        known.push(client);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 3);
    // A client that sends both stays the one of the handshake.
    assert_eq!(
        known[0].ask("open", json!({"user": "eve"})).await["result"],
        "ada"
    );
    // They take no place of those who still have to sign in.
    let mut browser = server.connect().await;
    assert_eq!(server.connect_as(None).await.err(), Some(503));
    assert_eq!(
        browser.ask("open", json!({"user": "bob"})).await["result"],
        "bob"
    );
    let mut stranger = server.connect_when_free().await;
    assert_eq!(
        stranger.ask("free", json!(1)).await["error"]["code"],
        "authentication_required"
    );
    // A wrong credential is an answer, not a missing one.
    assert_eq!(server.connect_as(Some("stranger")).await.err(), Some(401));
    assert_eq!(server.connect_as(Some("outage")).await.err(), Some(503));
    drop((known, browser, stranger));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn the_application_decides_which_origins_connect_and_how_it_closes() {
    let policy = ConnectionPolicy {
        allowed_origins: vec!["app://localhost".into()],
        origin_rule: Some(OriginRule::new(|origin, headers| {
            assert!(origin != "https://broken.example", "a broken rule");
            headers.get("x-tenant").is_some_and(|tenant| {
                tenant
                    .to_str()
                    .is_ok_and(|it| origin == format!("https://{it}.example"))
            })
        })),
        close_rule: Some(CloseRule::new(|error| match error {
            ConnectionError::SignInTimeout => CloseReason::new(4408, "who are you?"),
            ConnectionError::Unauthorized => CloseReason::new(4401, "sign in again"),
            ConnectionError::Revoked { code, .. } => CloseReason::new(4403, code),
            ConnectionError::MessageTooLarge => panic!("a broken rule"),
            _ => None,
        })),
        // Nothing but the application ends it.
        max_lifetime: None,
        ..ConnectionPolicy::default()
    };
    let sign_in = SignIn::new("open", |open: Open| open.user).within(ms(300));
    let api = Api::new("rules")
        .authenticator(Header)
        .operations(
            Operations::new()
                .add(
                    Operation::new("open", Access::Authenticated),
                    |_, _: Open| async { Ok(()) },
                )
                .add(
                    Operation::new("leave", Access::Authenticated),
                    |call: Call, (): ()| async move {
                        let connections = call.state().connections();
                        Ok(connections.end_where("left", "", |_| true))
                    },
                ),
        )
        .operation_socket(
            endpoint(Access::Public),
            OperationSocket::new(policy).sign_in(sign_in),
        );
    let server = Server::start(api).await;
    for (headers, accepted) in [
        (&[("origin", "app://localhost")][..], true),
        (&[("origin", "app://elsewhere")], false),
        (&[("origin", "null")], false),
        (&[("origin", "https://broken.example")], false),
        (&[("origin", "https://acme.example")], false),
        (
            &[("origin", "https://acme.example"), ("x-tenant", "acme")],
            true,
        ),
    ] {
        let refused = server.connect_with(headers).await.err();
        assert_eq!(refused, (!accepted).then_some(403), "{headers:?}");
    }
    let own = |code, text: &str| Some((CloseCode::from(code), text.to_owned()));
    let mut silent = server.connect().await;
    assert_eq!(silent.close_reason().await, own(4408, "who are you?"));
    let mut stranger = server.connect().await;
    stranger.call(1, "open", json!({"user": ""})).await;
    assert_eq!(stranger.close_reason().await, own(4401, "sign in again"));
    let mut large = server.connect().await;
    large
        .call(1, "open", json!({"user": "x".repeat(40_000)}))
        .await;
    assert_eq!(large.close_code().await, Some(CloseCode::Size));
    let mut client = server.connect().await;
    client.ask("open", json!({"user": "ada"})).await;
    client.call(2, "leave", json!(null)).await;
    assert_eq!(client.close_reason().await, own(4403, "left"));
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_connection_knows_where_it_was_opened_and_how_long_it_lasted() {
    type Ends = Arc<Mutex<Vec<(Option<String>, bool, Duration)>>>;
    let ends = Ends::default();
    let heard = ends.clone();
    let policy = ConnectionPolicy {
        allowed_origins: vec!["app://localhost".into()],
        origin_rule: Some(OriginRule::new(|origin, _| origin.starts_with("https://a"))),
        ..ConnectionPolicy::default()
    };
    let socket = OperationSocket::new(policy)
        .sign_in(SignIn::new("open", |open: Open| open.user).within(ms(400)))
        .on_end(move |end| {
            let connection = end.connection();
            let origin = connection.origin().map(str::to_owned);
            let known = connection.principal().is_some();
            heard
                .lock()
                .unwrap()
                .push((origin, known, connection.age()));
        });
    let running = Api::new("origins")
        .authenticator(Header)
        .operations(Operations::new().add(
            Operation::new("open", Access::Authenticated),
            |call: Call, _: Open| async move {
                Ok(call.connection().unwrap().origin().map(str::to_owned))
            },
        ))
        .operation_socket(endpoint(Access::Public), socket)
        .build()
        .await
        .unwrap();
    let connections = running.connections().clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    let server = Server {
        address,
        stop,
        serving,
    };
    let end = |index: usize| {
        let ends = ends.clone();
        within(async move {
            loop {
                if let Some(end) = ends.lock().unwrap().get(index) {
                    return end.clone();
                }
                sleep(ms(5)).await;
            }
        })
    };

    // Nobody signs in, and this client does not answer the Close either. That the
    // server waits for it is no part of how long the connection lasted.
    let began = Instant::now();
    let silent = server
        .connect_with(&[("origin", "app://localhost")])
        .await
        .unwrap();
    let (origin, known, age) = end(0).await;
    assert_eq!((origin.as_deref(), known), (Some("app://localhost"), false));
    assert!(age >= ms(400), "{age:?}");
    let whole = began.elapsed();
    assert!(whole >= age + ms(500), "{age:?} of {whole:?}");
    drop(silent);

    // It counts from the handshake, not from the first message.
    let long = format!("https://a{}", "b".repeat(2000));
    let cut = &long[..512];
    for (index, sent, expected) in [(1, Some(&*long), Some(cut)), (2, None, None)] {
        let headers = sent.map(|origin| ("origin", origin));
        let mut client = server.connect_with(headers.as_slice()).await.unwrap();
        sleep(ms(150)).await;
        let reply = client.ask("open", json!({"user": "ada"})).await;
        assert_eq!(reply["result"], json!(expected));
        let open = connections.list();
        assert_eq!((open.len(), open[0].origin()), (1, expected));
        let first = open[0].age();
        assert!(first >= ms(150), "{first:?}");
        sleep(ms(20)).await;
        assert!(open[0].age() >= first + ms(20));
        drop(client);
        let (origin, known, age) = end(index).await;
        assert_eq!((origin.as_deref(), known), (expected, true));
        assert!(age >= first + ms(20));
        // Who kept the description hears the same later.
        sleep(ms(20)).await;
        assert_eq!(open[0].age(), age);
    }
    server.stop().await.unwrap();
}

/// Knows reasons other than a wrong credential, in either way to implement it.
struct Guarded {
    combined: bool,
}

fn guard(headers: &HeaderMap) -> Result<(), AuthenticationError> {
    match headers.get("x-user").and_then(|user| user.to_str().ok()) {
        Some("hasty") => Err(AuthenticationError::too_many_attempts(ms(1500))),
        Some("locked") => {
            Err(AuthenticationRefusal::new("account_locked", "Ask your administrator.").into())
        }
        Some("stranger") => Err(AuthenticationError::InvalidCredentials),
        _ => Ok(()),
    }
}

#[async_trait::async_trait]
impl Authenticator for Guarded {
    fn security_scheme(&self) -> SecurityScheme {
        Header.security_scheme()
    }
    fn provides_request_context(&self) -> bool {
        self.combined
    }
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        guard(headers)?;
        Header.authenticate(headers, context).await
    }
    async fn authenticate_request(
        &self,
        headers: &HeaderMap,
        _: Option<&str>,
        context: &OperationContext,
    ) -> ApiResult<VerifiedAuthentication> {
        guard(headers)?;
        let principal = Header.authenticate(headers, context).await?;
        Ok(VerifiedAuthentication::new(principal))
    }
}

/// The same through the trait's own `authenticate`.
struct Combined;

#[async_trait::async_trait]
impl Authenticator for Combined {
    fn security_scheme(&self) -> SecurityScheme {
        Header.security_scheme()
    }
    fn provides_request_context(&self) -> bool {
        true
    }
    async fn authenticate_request(
        &self,
        headers: &HeaderMap,
        csrf: Option<&str>,
        context: &OperationContext,
    ) -> ApiResult<VerifiedAuthentication> {
        Guarded { combined: true }
            .authenticate_request(headers, csrf, context)
            .await
    }
}

fn guarded(api: Api, combined: bool) -> Api {
    if combined {
        api.authenticator(Combined)
    } else {
        api.authenticator(Guarded { combined })
    }
}

#[tokio::test]
async fn a_caller_learns_why_and_for_how_long_it_is_turned_away() {
    const MANY: &str = "Too many attempts to sign in. Try again later.";
    let cases = [
        ("hasty", 429, "too_many_attempts", MANY, Some(2)),
        (
            "locked",
            403,
            "account_locked",
            "Ask your administrator.",
            None,
        ),
        (
            "stranger",
            401,
            "authentication_required",
            "Valid authentication credentials are required.",
            None,
        ),
    ];
    for combined in [false, true] {
        for own_codes in [false, true] {
            let seen = Arc::<Mutex<Vec<ConnectionError>>>::default();
            let log = seen.clone();
            let policy = ConnectionPolicy {
                close_rule: Some(CloseRule::new(move |error| {
                    log.lock().unwrap().push(error);
                    match error {
                        ConnectionError::Refused {
                            retry_after: Some(_),
                            ..
                        } if own_codes => CloseReason::new(4429, "slow down"),
                        _ => None,
                    }
                })),
                ..ConnectionPolicy::default()
            };
            let api = Api::new("refusals")
                .operations(Operations::new().add(
                    Operation::new("open", Access::Authenticated),
                    |_: Call, _: Open| async { Ok("in") },
                ))
                .operation_socket(
                    endpoint(Access::Public),
                    OperationSocket::new(policy)
                        .sign_in(SignIn::new("open", |open: Open| open.user).or_headers()),
                );
            let server = Server::start(guarded(api, combined)).await;
            for (user, status, code, detail, wait) in cases {
                // With the first message.
                let mut client = server.connect().await;
                client.call(1, "open", json!({"user": user})).await;
                let mut error = json!({"status": status, "code": code, "detail": detail});
                if let Some(seconds) = wait {
                    error["retry_after"] = json!(seconds);
                }
                assert_eq!(client.next().await, json!({"id": 1, "error": error}));
                let expected = match user {
                    "hasty" if own_codes => (CloseCode::from(4429), "slow down"),
                    "hasty" => (CloseCode::Again, "too_many_attempts"),
                    "locked" => (CloseCode::Policy, "account_locked"),
                    _ => (CloseCode::Policy, "realtime_unauthorized"),
                };
                let expected = Some((expected.0, expected.1.to_owned()));
                assert_eq!(client.close_reason().await, expected, "{user}");
                // With the handshake.
                assert_eq!(server.connect_as(Some(user)).await.err(), Some(status));
            }
            assert_eq!(
                *seen.lock().unwrap(),
                [
                    ConnectionError::Refused {
                        code: "too_many_attempts",
                        retry_after: Some(ms(1500)),
                    },
                    ConnectionError::Refused {
                        code: "account_locked",
                        retry_after: None,
                    },
                    ConnectionError::Unauthorized,
                ]
            );
            server.stop().await.unwrap();
        }
        // An ordinary request.
        let api = Api::new("refusals").route(
            Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
            || async { "in" },
        );
        let running = guarded(api, combined).build().await.unwrap();
        for (user, status, code, detail, wait) in cases {
            let request = Request::get("/private")
                .header("x-user", user)
                .body(Body::empty())
                .unwrap();
            let response = running.router().oneshot(request).await.unwrap();
            assert_eq!(response.status().as_u16(), status);
            let header = |name| {
                let value = response.headers().get(name)?;
                Some(value.to_str().unwrap().to_owned())
            };
            assert_eq!(
                header("retry-after"),
                wait.map(|seconds| seconds.to_string())
            );
            assert_eq!(header("cache-control"), wait.map(|_| "no-store".into()));
            assert_eq!(header("www-authenticate").is_some(), status == 401);
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(
                (&body["code"], &body["detail"]),
                (&json!(code), &json!(detail))
            );
        }
        running.shutdown().await.unwrap();
    }
}

/// Lets nobody in who comes at a bad time.
struct Busy;

#[async_trait::async_trait]
impl Authenticator for Busy {
    fn security_scheme(&self) -> SecurityScheme {
        Header.security_scheme()
    }
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        match headers["x-user"].to_str() {
            Ok("outage") => Err(AuthenticationError::Unavailable),
            _ => guard(headers),
        }?;
        Header.authenticate(headers, context).await
    }
}

#[tokio::test]
async fn a_busy_server_can_close_without_a_word() {
    let later = Some((CloseCode::Again, "realtime_capacity"));
    let hasty = ConnectionError::Refused {
        code: "too_many_attempts",
        retry_after: Some(ms(1500)),
    };
    for quiet in [false, true] {
        let (ends, log) = (Arc::<Mutex<Vec<EndedBy>>>::default(), Arc::default());
        let (heard, seen) = (ends.clone(), Arc::<Mutex<Vec<bool>>>::clone(&log));
        let mut sign_in = SignIn::new("open", |open: Open| open.user);
        if quiet {
            sign_in = sign_in.silent_when(|error| {
                assert!(error != ConnectionError::Application, "a broken rule");
                matches!(
                    error,
                    ConnectionError::Capacity
                        | ConnectionError::Refused {
                            retry_after: Some(_),
                            ..
                        }
                )
            });
        }
        let api = Api::new("busy")
            .authenticator(Busy)
            .operations(
                Operations::new()
                    .add(
                        Operation::new("open", Access::Authenticated).concurrency(1),
                        |_: Call, open: Open| async move {
                            sleep(ms(open.takes)).await;
                            match StatusCode::from_u16(open.status) {
                                Ok(status) => Err(ApiError::new(status, "own", "Own reason.")),
                                Err(_) => Ok("in"),
                            }
                        },
                    )
                    .observe(move |event| seen.lock().unwrap().push(event.error().is_some())),
            )
            .operation_socket(
                endpoint(Access::Public),
                socket()
                    .sign_in(sign_in)
                    .on_end(move |end| heard.lock().unwrap().push(end.by().clone())),
            );
        let server = Server::start(api).await;
        let cases = [
            ("outage", 0, 503, later, ConnectionError::Capacity),
            (
                "hasty",
                0,
                429,
                Some((CloseCode::Again, "too_many_attempts")),
                hasty,
            ),
            // What the operation itself says counts as well.
            ("ada", 503, 503, later, ConnectionError::Capacity),
            ("ada", 429, 429, later, ConnectionError::Capacity),
            (
                "ada",
                500,
                500,
                Some((CloseCode::Error, "realtime_application")),
                ConnectionError::Application,
            ),
            (
                "ada",
                403,
                403,
                Some((CloseCode::Policy, "realtime_unauthorized")),
                ConnectionError::Unauthorized,
            ),
            (
                "stranger",
                0,
                401,
                Some((CloseCode::Policy, "realtime_unauthorized")),
                ConnectionError::Unauthorized,
            ),
        ];
        for (index, (user, answers, status, close, reason)) in cases.into_iter().enumerate() {
            let mut client = server.connect().await;
            client
                .call(1, "open", json!({"user": user, "status": answers}))
                .await;
            // Nothing sent behind it is answered either.
            client.call(2, "open", json!({"user": user})).await;
            let told = !quiet || !matches!(status, 429 | 503);
            if told {
                assert_eq!(client.next().await["error"]["status"], status, "{user}");
            }
            let close = close.map(|(code, text)| (code, text.to_owned()));
            match within(client.socket.next()).await.unwrap().unwrap() {
                Message::Close(frame) => {
                    let frame = frame.map(|it| (it.code, it.reason.to_string()));
                    assert_eq!(frame, close, "{user} {answers}");
                }
                other => panic!("{user} {answers}: {other:?}"),
            }
            within(async {
                while ends.lock().unwrap().len() <= index {
                    sleep(ms(2)).await;
                }
            })
            .await;
            assert_eq!(
                ends.lock().unwrap().last(),
                Some(&EndedBy::Server(reason)),
                "{user} {answers}"
            );
        }
        assert_eq!(*log.lock().unwrap(), [true; 7], "every attempt is seen");

        // Refused before it ran: another one takes the only place.
        let mut first = server.connect().await;
        first
            .call(1, "open", json!({"user": "ada", "takes": 300}))
            .await;
        sleep(ms(100)).await;
        let mut second = server.connect().await;
        second.call(1, "open", json!({"user": "bob"})).await;
        if !quiet {
            assert_eq!(second.next().await["error"]["status"], 503);
        }
        let end = within(second.socket.next()).await.unwrap().unwrap();
        assert!(
            matches!(&end, Message::Close(Some(it)) if it.code == CloseCode::Again),
            "{end:?}"
        );
        assert_eq!(first.next().await["result"], "in");
        drop(first);
        server.stop().await.unwrap();
    }
}

#[tokio::test]
async fn an_existing_format_may_have_longer_ids() {
    let id = |bytes: usize| "ş".repeat(bytes / 2 - 1);
    let operations = || {
        Operations::new()
            .add(public("echo"), echo)
            .add(public("text"), text)
    };
    // With its quotes, as the format writes it.
    for (limit, longest) in [(None, 128), (Some(512), 512), (Some(1024), 1024)] {
        let mut socket = socket();
        if let Some(bytes) = limit {
            socket = socket.max_id_bytes(bytes);
        }
        let server = Server::public(operations(), socket).await;
        let mut client = server.connect().await;
        client.call(id(longest), "echo", json!(1)).await;
        assert_eq!(
            client.next().await,
            json!({"id": id(longest), "result": 1}),
            "{limit:?}"
        );
        // Every part of a long reply names it.
        client.call(id(longest), "text", json!(50_000)).await;
        let reply = client.next().await;
        assert_eq!(reply["result"].as_str().unwrap().len(), 100_000);
        client.call(id(longest + 2), "echo", json!(1)).await;
        let refused = client.next().await;
        assert_eq!(refused["error"]["code"], "invalid_message");
        assert!(refused.get("id").is_none(), "{refused}");
        assert_eq!(client.ask("echo", json!(2)).await["result"], 2);
        drop(client);
        server.stop().await.unwrap();
    }
    for bytes in [127, 1025] {
        let api = Api::new("ids").operations(operations()).operation_socket(
            endpoint(Access::Public),
            OperationSocket::new(ConnectionPolicy::default()).max_id_bytes(bytes),
        );
        let error = api.check().unwrap_err().to_string();
        assert!(error.contains("max_id_bytes"), "{error}");
    }
    // Every call that may run pays for the difference before it is made.
    let api = |bytes| {
        Api::new("ids")
            .operations(operations())
            .realtime_capacity(RealtimeCapacity {
                max_connections: 1,
                max_connections_per_tenant: 1,
                // The buffers, 1000 calls and 64 streams with usual ids.
                max_buffered_bytes: (144 + 2000 + 2048) * 1024,
                max_buffered_bytes_per_tenant: (144 + 2000 + 2048) * 1024,
                ..RealtimeCapacity::default()
            })
            .operation_socket(
                endpoint(Access::Public),
                OperationSocket::new(ConnectionPolicy {
                    queue_capacity: 1000,
                    max_buffered_bytes: 2048 * 1024,
                    ..ConnectionPolicy::default()
                })
                .max_id_bytes(bytes),
            )
    };
    api(128).check().unwrap();
    let error = api(129).check().unwrap_err().to_string();
    assert!(error.contains("realtime capacity"), "{error}");
}

#[tokio::test]
async fn any_error_may_name_a_time_to_wait() {
    let operations = Operations::new().add(public("busy"), |_: Call, wait: Value| async move {
        let error = ApiError::new(StatusCode::CONFLICT, "busy", "In use.");
        Err::<(), _>(error.with_retry_after(ms(wait.as_u64().unwrap())))
    });
    let server = Server::public(operations, socket()).await;
    let mut client = server.connect().await;
    for (wait, seconds) in [(0, 1), (1000, 1), (1001, 2)] {
        let reply = client.ask("busy", json!(wait)).await;
        assert_eq!(reply["error"]["retry_after"], seconds, "{reply}");
    }
    drop(client);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_credential_that_is_not_taken_is_not_repeated_to_anyone() {
    const SECRET: &str = "secret-3f9a";
    let seen = Arc::<Mutex<Vec<String>>>::default();
    let log = seen.clone();
    let operations = Operations::new()
        .add(
            Operation::new("open", Access::Authenticated),
            |_, _: Open| async { Ok(()) },
        )
        .observe(move |event| {
            let source = event
                .error()
                .map(|error| format!("{error:?} {:?}", error.source()));
            log.lock()
                .unwrap()
                .push(format!("{} {source:?}", event.name()));
        });
    let api = Api::new("sign-in")
        .authenticator(Header)
        .operations(operations)
        .operation_socket(
            endpoint(Access::Public),
            socket().sign_in(SignIn::new("open", |open: Open| open.user)),
        );
    let server = Server::start(api).await;
    for input in [
        json!(SECRET),
        json!({"user": [SECRET]}),
        json!({"user": "ada", "takes": SECRET}),
        json!({"user": format!("{SECRET}\n")}),
    ] {
        let mut client = server.connect().await;
        client.call(1, "open", input).await;
        let reply = client.next().await;
        assert!(reply["error"]["code"].is_string(), "{reply}");
        assert!(!reply.to_string().contains(SECRET), "{reply}");
        assert_eq!(client.close_code().await, Some(CloseCode::Policy));
    }
    server.stop().await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 4, "a failed attempt is seen");
    assert!(!seen.concat().contains(SECRET), "{seen:?}");
}

#[tokio::test]
async fn a_sign_in_that_cannot_work_is_found_before_serving() {
    let operations = || Operations::new().add(public("open"), echo);
    let sign_in = || socket().sign_in(SignIn::new("open", |open: Open| open.user));
    let api = |access, socket| {
        Api::new("sign-in")
            .authenticator(Header)
            .operations(operations())
            .operation_socket(endpoint(access), socket)
    };
    api(Access::Public, sign_in()).check().unwrap();
    for (api, reason) in [
        (api(Access::Authenticated, sign_in()), "Access::Public"),
        (
            api(
                Access::Public,
                socket().sign_in(SignIn::new("other", |open: Open| open.user)),
            ),
            "other",
        ),
        (
            api(
                Access::Public,
                socket().sign_in(SignIn::new("open", |open: Open| open.user).within(ms(0))),
            ),
            "sign_in",
        ),
        (
            Api::new("sign-in")
                .operations(operations())
                .operation_socket(endpoint(Access::Public), sign_in()),
            "authenticator",
        ),
        (
            Api::new("sign-in")
                .authenticator(Header)
                .operations(Operations::new().add(
                    public("open").http(HttpMethod::Post, "/open", 200),
                    |_, open: Open| async move { Ok(open.takes) },
                ))
                .operation_socket(endpoint(Access::Public), sign_in()),
            "HTTP route",
        ),
    ] {
        let error = api.check().unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
}

#[tokio::test]
async fn http_and_socket_decide_alike() {
    use apikit_rs::auth::{AuthorizationPolicy, Role};
    let admin = || AuthorizationPolicy::authenticated().require_role(Role::new("admin").unwrap());
    let whoami = |call: Call, ()| async move {
        Ok(call
            .principal()
            .map(|principal| principal.subject().as_str().to_owned()))
    };
    let names = ["open", "signed", "write", "admin", "both"];
    let api = || {
        Api::new("policy")
            .authenticator(Header)
            .operations(
                Operations::new()
                    .add(public("open").http(HttpMethod::Post, "/open", 200), whoami)
                    .add(
                        Operation::new("signed", Access::Authenticated).http(
                            HttpMethod::Post,
                            "/signed",
                            200,
                        ),
                        whoami,
                    )
                    .add(
                        Operation::new("write", Access::Permission("write".into())).http(
                            HttpMethod::Post,
                            "/write",
                            200,
                        ),
                        whoami,
                    )
                    .add(
                        Operation::new("admin", Access::Authenticated)
                            .authorization(admin())
                            .http(HttpMethod::Post, "/admin", 200),
                        whoami,
                    )
                    .add(
                        Operation::new("both", Access::Permission("write".into()))
                            .authorization(admin())
                            .http(HttpMethod::Post, "/both", 200),
                        whoami,
                    ),
            )
            .operation_socket(endpoint(Access::Authenticated), socket())
    };
    let running = api().build().await.unwrap();
    let server = Server::start(api()).await;
    assert_eq!(server.connect_as(None).await.err(), Some(401));
    for user in ["reader", "writer", "admin", "writer-admin"] {
        let mut client = server.connect_as(Some(user)).await.unwrap();
        for name in names {
            let request = Request::post(format!("/{name}"))
                .header("x-user", user)
                .body(Body::empty())
                .unwrap();
            let response = running.router().oneshot(request).await.unwrap();
            let status = response.status().as_u16();
            let body = to_bytes(response.into_body(), 65536).await.unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            let reply = client.ask(name, json!(null)).await;
            if status == 200 {
                assert!(reply.get("error").is_none(), "{user} {name}: {reply}");
                // A public HTTP route does not authenticate; a connection has.
                if name != "open" {
                    assert_eq!(reply["result"], body, "{user} {name}");
                }
            } else {
                assert_eq!(reply["error"]["status"], status, "{user} {name}");
                assert_eq!(reply["error"]["code"], body["code"], "{user} {name}");
            }
        }
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn begun_work_survives_a_lost_connection() {
    let steps = Arc::new(AtomicUsize::new(0));
    let counter = steps.clone();
    let server = Server::public(
        Operations::new().add(public("transfer"), move |call: Call, ()| {
            let steps = counter.clone();
            async move {
                call.finish(Duration::from_secs(5), async move {
                    steps.fetch_add(1, Ordering::SeqCst);
                    sleep(ms(150)).await;
                    steps.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
                .await
            }
        }),
        socket(),
    )
    .await;
    let mut client = server.connect().await;
    client.call(1, "transfer", json!(null)).await;
    reaches(&steps, 1).await;
    drop(client);
    // Shutdown waits for the second step.
    server.stop().await.unwrap();
    assert_eq!(steps.load(Ordering::SeqCst), 2);
}

struct ByHeader;

#[async_trait::async_trait]
impl apikit_rs::Authorizer for ByHeader {
    async fn authorize(&self, _: &HeaderMap, _: &Access) -> Result<(), ApiError> {
        Ok(())
    }
}

#[test]
fn a_socket_is_checked_before_anything_starts() {
    let refused = |api: Api, reason: &str| {
        let error = api.check().unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    };
    let route = |api: Api, socket| api.operation_socket(endpoint(Access::Public), socket);
    refused(route(Api::new("a"), socket()), "needs Api::operations");
    let api = || Api::new("a").operations(Operations::new().add(public("echo"), echo));
    for (count, bytes) in [(0, 200_000), (1, 1024), (4, 2 * 1024 * 1024)] {
        refused(
            route(api(), socket().long_replies(count, bytes)),
            "operation socket",
        );
    }
    let protected = Operations::new().add(Operation::new("echo", Access::Authenticated), echo);
    refused(
        route(
            Api::new("a")
                .authenticator(Header)
                .authorizer(ByHeader)
                .operations(protected),
            socket(),
        ),
        "Authorizer",
    );
    let _ = JsonEnvelope;
}
