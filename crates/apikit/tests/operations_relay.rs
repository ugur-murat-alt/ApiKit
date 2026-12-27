//! Calls an application answers from one ordered source of its own.
#![cfg(all(feature = "operations", feature = "websocket"))]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::http::HeaderMap,
    core::{metrics::OperationOutcome, CancellationToken, OperationContext},
    operations::{
        Call, CallKey, EncodedText, EndedBy, Operation, OperationSocket, Operations, Outgoing,
        Relay, RelayStart, RelayedCall, SignIn, Stopped,
    },
    prelude::*,
    realtime::{
        CloseReason, CloseRule, ConnectionError, ConnectionPolicy, Connections, RealtimeCapacity,
    },
    AppError, LifecycleConfig,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard,
    },
    task::{Context, Poll, Waker},
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    time::{sleep, timeout, Instant},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{
        client::IntoClientRequest,
        protocol::{frame::coding::CloseCode, CloseFrame},
        Message,
    },
    WebSocketStream,
};

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded test")
}

async fn until(what: &str, mut holds: impl FnMut() -> bool) {
    timeout(Duration::from_secs(20), async {
        while !holds() {
            sleep(ms(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what}"));
}

/// The queue of one connection, which the test fills by hand.
#[derive(Default)]
struct Desk {
    queue: VecDeque<Outgoing>,
    /// Calls that wait for the test.
    calls: Vec<RelayedCall>,
    names: Vec<String>,
    stopped: Vec<(CallKey, Stopped)>,
    waker: Option<Waker>,
    asked: usize,
    draining: usize,
    /// Never without something to say.
    chatters: bool,
    /// How many more calls it takes; `None` for any number.
    room: Option<usize>,
    /// It takes calls only while nothing waits to be sent.
    empties_first: bool,
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Desk>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Desk> {
        self.0.lock().unwrap()
    }

    fn push(&self, item: Outgoing) {
        let mut desk = self.lock();
        desk.queue.push_back(item);
        if let Some(waker) = desk.waker.take() {
            waker.wake();
        }
    }

    /// How many calls the relay is ready for from now on.
    fn allow(&self, room: Option<usize>) {
        let mut desk = self.lock();
        desk.room = room;
        if let Some(waker) = desk.waker.take() {
            waker.wake();
        }
    }

    async fn call(&self) -> RelayedCall {
        until("a relayed call", || !self.lock().calls.is_empty()).await;
        self.lock().calls.remove(0)
    }
}

/// `echo` is announced and answered at once, `forget` is dropped, `panic`
/// panics; everything else waits for the test.
struct Tested {
    desk: Shared,
    ended: Arc<AtomicUsize>,
}

impl Relay for Tested {
    fn call(&mut self, call: RelayedCall, input: &str) {
        let mut desk = self.desk.lock();
        let name = call.call().name().to_owned();
        desk.names.push(name.clone());
        if let Some(room) = &mut desk.room {
            *room = room.checked_sub(1).expect("it was not ready");
        }
        match name.as_str() {
            "echo" => {
                let input: Value = serde_json::from_str(input).unwrap();
                desk.queue
                    .push_back(Outgoing::message(json!({"event": input}).to_string()));
                desk.queue.push_back(call.answer(Ok(input)));
            }
            "forget" => drop(call),
            "panic" => panic!("a broken relay"),
            _ => desk.calls.push(call),
        }
    }

    fn stopped(&mut self, call: CallKey, why: Stopped) {
        self.desk.lock().stopped.push((call, why));
    }

    fn draining(&mut self) {
        self.desk.lock().draining += 1;
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        let mut desk = self.desk.lock();
        if desk.room == Some(0) || (desk.empties_first && !desk.queue.is_empty()) {
            desk.waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(())
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Outgoing> {
        let mut desk = self.desk.lock();
        desk.asked += 1;
        if let Some(item) = desk.queue.pop_front() {
            return Poll::Ready(item);
        }
        if desk.chatters {
            return Poll::Ready(Outgoing::message("{\"event\":\"again\"}"));
        }
        desk.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for Tested {
    fn drop(&mut self) {
        self.ended.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Default)]
struct Desks {
    list: Arc<Mutex<Vec<Shared>>>,
    ended: Arc<AtomicUsize>,
}

impl Desks {
    fn open(&self, _: &RelayStart<'_>) -> Tested {
        let desk = Shared::default();
        self.list.lock().unwrap().push(desk.clone());
        Tested {
            desk,
            ended: self.ended.clone(),
        }
    }

    async fn get(&self, index: usize) -> Shared {
        until("a relay", || self.list.lock().unwrap().len() > index).await;
        self.list.lock().unwrap()[index].clone()
    }

    fn ended(&self) -> usize {
        self.ended.load(Ordering::SeqCst)
    }
}

type Seen = Arc<Mutex<Vec<(String, OperationOutcome, bool)>>>;

struct Server {
    address: SocketAddr,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), AppError>>,
    connections: Connections,
    desks: Desks,
    seen: Seen,
}

fn other() -> Operation {
    Operation::new("other", Access::Public)
}

fn operations() -> Operations {
    Operations::new()
        .add(
            Operation::new("own", Access::Public),
            |_: Call, input: Value| async move { Ok(input) },
        )
        .add(
            Operation::new("text", Access::Public),
            |_: Call, length: Value| async move { Ok("x".repeat(length.as_u64().unwrap() as usize)) },
        )
        .add(
            Operation::new("leave", Access::Public),
            |call: Call, (): ()| async move {
                assert!(call.end_connection("left", "You left."));
                Ok(())
            },
        )
        .fallback(
            Operation::new("fallback", Access::Public),
            |_: Call, _: Value| async move { Ok("never on this socket") },
        )
}

impl Server {
    async fn new(policy: ConnectionPolicy, operation: Operation) -> Self {
        Self::with(policy, operation, |api, socket| {
            api.operation_socket(
                Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
                socket,
            )
        })
        .await
    }

    async fn with(
        policy: ConnectionPolicy,
        operation: Operation,
        finish: impl FnOnce(Api, OperationSocket) -> Api,
    ) -> Self {
        let (desks, seen) = (Desks::default(), Seen::default());
        let (opens, log) = (desks.clone(), seen.clone());
        let socket = OperationSocket::new(policy).relay(operation, move |start| opens.open(start));
        let api = Api::new("relay")
            .lifecycle(LifecycleConfig {
                drain_timeout: ms(3000),
                ..LifecycleConfig::default()
            })
            .operations(
                operations()
                    .add(
                        Operation::new("open", Access::Authenticated),
                        |_: Call, _: Open| async move {
                            sleep(ms(30)).await;
                            Ok("x".repeat(40_000))
                        },
                    )
                    .observe(move |event| {
                        let entry = (event.name().to_owned(), event.outcome(), event.abandoned());
                        log.lock().unwrap().push(entry);
                    }),
            )
            .authenticator(Anyone);
        let running = finish(api, socket).build().await.unwrap();
        let connections = running.connections().clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            address,
            stop,
            serving,
            connections,
            desks,
            seen,
        }
    }

    async fn connect(&self) -> Client {
        let stream = TcpStream::connect(self.address).await.unwrap();
        let url = format!("ws://{}/socket", self.address);
        Client(within(client_async(url, stream)).await.unwrap().0)
    }

    async fn connect_with_token(&self) -> Client {
        let stream = TcpStream::connect(self.address).await.unwrap();
        let url = format!("ws://{}/socket", self.address);
        let mut request = url.into_client_request().unwrap();
        let token = "Bearer t".parse().unwrap();
        request.headers_mut().insert("authorization", token);
        Client(within(client_async(request, stream)).await.unwrap().0)
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }

    fn seen(&self) -> Vec<(String, OperationOutcome, bool)> {
        self.seen.lock().unwrap().clone()
    }
}

struct Client(WebSocketStream<TcpStream>);

impl Client {
    async fn call(&mut self, id: u64, op: &str, input: Value) {
        self.send(json!({"id": id, "op": op, "input": input})).await;
    }

    async fn send(&mut self, message: Value) {
        within(self.0.send(Message::Text(message.to_string().into())))
            .await
            .unwrap();
    }

    async fn text(&mut self) -> String {
        within(async {
            loop {
                match self.0.next().await.unwrap().unwrap() {
                    Message::Text(text) => return text.to_string(),
                    Message::Ping(_) | Message::Pong(_) => {}
                    other => panic!("{other:?}"),
                }
            }
        })
        .await
    }

    async fn next(&mut self) -> Value {
        serde_json::from_str(&self.text().await).unwrap()
    }

    async fn error(&mut self, id: u64) -> String {
        let reply = self.next().await;
        assert_eq!(reply["id"], id, "{reply}");
        reply["error"]["code"].as_str().unwrap().to_owned()
    }

    async fn closed(&mut self) -> Option<(CloseCode, String)> {
        within(async {
            loop {
                match self.0.next().await {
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

/// The next message of a client; pieces of long answers are joined.
async fn whole(
    client: &mut (impl StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin),
) -> Value {
    let mut whole = String::new();
    within(async {
        loop {
            let Message::Text(text) = client.next().await.unwrap().unwrap() else {
                continue;
            };
            match text.split_once('\n') {
                None => return serde_json::from_str(&text).unwrap(),
                Some((header, piece)) => {
                    whole.push_str(piece);
                    if header.contains("last") {
                        return serde_json::from_str(&whole).unwrap();
                    }
                }
            }
        }
    })
    .await
}

struct Anyone;

#[async_trait::async_trait]
impl Authenticator for Anyone {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
    async fn authenticate(
        &self,
        _: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("tests").unwrap(),
                SubjectId::new("ada").unwrap(),
            ),
            None,
            [],
            [],
            AuthenticationMethod::ApiKey,
            None,
        )
        .map_err(|_| AuthenticationError::InvalidCredentials)
    }
}

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
struct Open {
    token: String,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn calls_arrive_in_order_and_an_event_stays_before_its_reply() {
    let policy = ConnectionPolicy {
        queue_capacity: 1024,
        max_connections: 4,
        ..ConnectionPolicy::default()
    };
    let server = Server::new(policy, other()).await;
    let mut client = server.connect().await;
    for id in 0..500 {
        client.call(id, "echo", json!(id)).await;
    }
    for id in 0..500 {
        assert_eq!(client.next().await, json!({"event": id}));
        assert_eq!(client.next().await, json!({"id": id, "result": id}));
    }
    // A registered name is not the relay's, any other is, with its own name.
    client.call(1, "own", json!("mine")).await;
    assert_eq!(client.next().await, json!({"id": 1, "result": "mine"}));
    let desk = server.desks.get(0).await;
    client.call(1, "rooms.join", json!({"room": 7})).await;
    let call = desk.call().await;
    assert_eq!((call.id(), call.call().name()), ("1", "rooms.join"));
    // What the server already encoded, the same bytes for whoever gets them.
    let shared = EncodedText::from("{\"id\":1,\"result\":\"from elsewhere\"}".to_owned());
    desk.push(call.message(json!({"id": 1, "progress": 50}).to_string()));
    desk.push(call.answer_encoded(shared.clone(), Ok(())));
    assert_eq!(client.next().await["progress"], 50);
    assert_eq!(client.text().await, shared.as_str());
    let seen = server.seen();
    assert_eq!(seen.len(), 502);
    assert!(seen
        .iter()
        .all(|(_, outcome, _)| *outcome == OperationOutcome::Success));
    drop(client);
    until("the relay ends", || server.desks.ended() == 1).await;
    server.stop().await;
}

#[tokio::test]
async fn work_goes_on_without_its_connection_and_keeps_its_admission() {
    let server = Server::new(ConnectionPolicy::default(), other().concurrency(1)).await;
    let mut client = server.connect().await;
    client.call(1, "save", json!(null)).await;
    let desk = server.desks.get(0).await;
    let call = desk.call().await;
    assert!(call.call().check().is_ok());
    drop(client);
    until("the relay ends", || server.desks.ended() == 1).await;
    // The connection is gone completely, the call is not.
    until("the connection ends", || server.connections.count() == 0).await;
    assert!(call.call().check().is_err());
    assert_eq!(
        server.seen(),
        [("save".to_owned(), OperationOutcome::Cancelled, false)]
    );
    let mut next = server.connect().await;
    next.call(1, "save", json!(null)).await;
    assert_eq!(next.error(1).await, "endpoint_capacity_exceeded");
    // A shutdown waits for it, and its failure still reaches somebody.
    server.stop.cancel();
    sleep(ms(200)).await;
    assert!(!server.serving.is_finished());
    drop(call.answer::<()>(Err(ApiError::unexpected("the disk is full"))));
    let seen = server.seen.clone();
    server.stop().await;
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        last,
        ("save".to_owned(), OperationOutcome::ServerError, true)
    );
}

#[tokio::test]
async fn a_slow_client_leaves_the_queue_to_the_application() {
    let policy = ConnectionPolicy {
        send_timeout: ms(600),
        max_message_bytes: 256 * 1024,
        ..ConnectionPolicy::default()
    };
    let server = Server::new(policy, other()).await;
    let slow = server.connect().await;
    let mut quick = server.connect().await;
    let desk = server.desks.get(0).await;
    let event = EncodedText::from(format!("{{\"event\":\"{}\"}}", "x".repeat(200_000)));
    for _ in 0..200 {
        desk.push(Outgoing::message(event.clone()));
    }
    sleep(ms(200)).await;
    let (left, asked) = {
        let desk = desk.lock();
        (desk.queue.len(), desk.asked)
    };
    assert!(
        left > 100,
        "the rest stays where it can still be joined: {left}"
    );
    sleep(ms(100)).await;
    assert!(
        desk.lock().asked <= asked + 2,
        "nobody asks while nothing can leave"
    );
    quick.call(1, "echo", json!(1)).await;
    assert_eq!(quick.next().await, json!({"event": 1}));
    // The one who does not read is let go, and the queue with it.
    until("the slow one ends", || server.desks.ended() == 1).await;
    drop((slow, quick));
    server.stop().await;
}

#[tokio::test]
async fn no_client_waits_for_an_answer_that_was_lost() {
    let server = Server::new(ConnectionPolicy::default(), other()).await;
    let mut client = server.connect().await;
    client.call(1, "forget", json!(null)).await;
    assert_eq!(client.error(1).await, "internal_error");
    // Made, but dropped with the queue it was in.
    client.call(2, "wait", json!(null)).await;
    let desk = server.desks.get(0).await;
    let answer = desk.call().await.answer(Ok(2));
    tokio::task::spawn_blocking(move || drop(answer))
        .await
        .unwrap();
    assert_eq!(client.error(2).await, "internal_error");
    // The ids are free again and nothing was answered twice.
    for id in [1, 2] {
        client.call(id, "echo", json!(id)).await;
        assert_eq!(client.next().await, json!({"event": id}));
        assert_eq!(client.next().await, json!({"id": id, "result": id}));
    }
    client.call(3, "panic", json!(null)).await;
    assert_eq!(
        client.closed().await.map(|(code, _)| code),
        Some(CloseCode::Error)
    );
    until("the relay ends", || server.desks.ended() == 1).await;
    server.stop().await;
}

#[tokio::test]
async fn what_belongs_to_a_late_call_never_reaches_the_next_one() {
    let policy = ConnectionPolicy {
        queue_capacity: 2,
        ..ConnectionPolicy::default()
    };
    let server = Server::new(policy, other().timeout(ms(150))).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    client.call(1, "slow", json!(null)).await;
    let late = desk.call().await;
    let key = late.key();
    assert_eq!(client.error(1).await, "endpoint_deadline_exceeded");
    assert!(late.call().context().check().is_err());
    assert_eq!(desk.lock().stopped, [(key, Stopped::Deadline)]);
    // The same id again, while the first call still goes on. That one counts.
    client.call(1, "slow", json!(null)).await;
    let second = desk.call().await;
    client.call(2, "echo", json!(2)).await;
    assert_eq!(client.error(2).await, "connection_capacity_exceeded");
    desk.push(late.message("{\"id\":1,\"progress\":\"late\"}"));
    desk.push(late.answer(Ok("late")));
    client.send(json!({"id": 1, "cancel": true})).await;
    let second_key = second.key();
    until("the cancellation", || desk.lock().stopped.len() == 2).await;
    assert_eq!(desk.lock().stopped[1], (second_key, Stopped::Cancelled));
    assert!(second.call().context().check().is_err());
    desk.push(second.answer(Ok("second")));
    assert_eq!(client.next().await, json!({"id": 1, "result": "second"}));
    // One that was answered in time is not late because it waits to be sent.
    client.call(3, "echo", json!(3)).await;
    assert_eq!(client.next().await, json!({"event": 3}));
    assert_eq!(client.next().await, json!({"id": 3, "result": 3}));
    let outcomes: Vec<_> = server.seen().into_iter().map(|(_, it, _)| it).collect();
    assert_eq!(
        outcomes,
        [
            OperationOutcome::Deadline,
            OperationOutcome::Rejected,
            OperationOutcome::Success,
            OperationOutcome::Success
        ]
    );
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn an_answer_on_the_wrong_connection_is_never_sent() {
    let server = Server::new(ConnectionPolicy::default(), other()).await;
    let mut ada = server.connect().await;
    let desk = server.desks.get(0).await;
    let mut eve = server.connect().await;
    let wrong = server.desks.get(1).await;
    ada.call(1, "secret", json!(null)).await;
    eve.call(1, "secret", json!(null)).await;
    let hers = desk.call().await;
    drop(wrong.call().await.answer(Ok("unsent")));
    assert_eq!(eve.error(1).await, "internal_error");
    wrong.push(hers.answer(Ok("for ada only")));
    assert_eq!(
        eve.closed().await.map(|(code, _)| code),
        Some(CloseCode::Error)
    );
    assert_eq!(ada.error(1).await, "internal_error");
    drop(ada);
    server.stop().await;
}

#[tokio::test]
async fn the_relay_ends_a_connection_after_its_last_message() {
    let server = Server::new(ConnectionPolicy::default(), other()).await;
    let mut client = server.connect().await;
    client.call(1, "wait", json!(null)).await;
    let desk = server.desks.get(0).await;
    let call = desk.call().await;
    {
        let mut desk = desk.lock();
        for id in 0..50 {
            desk.queue.push_back(Outgoing::message(
                json!({"event": id, "text": "x".repeat(20_000)}).to_string(),
            ));
        }
        desk.queue.push_back(call.answer(Ok("bye")));
        let reason = CloseReason::new(4001, "moved").unwrap();
        desk.queue.push_back(Outgoing::close(reason));
        desk.queue
            .push_back(Outgoing::message("{\"event\":\"never\"}"));
        desk.waker.take().unwrap().wake();
    }
    for id in 0..50 {
        assert_eq!(client.next().await["event"], id);
    }
    assert_eq!(client.next().await, json!({"id": 1, "result": "bye"}));
    assert_eq!(
        client.closed().await,
        Some((CloseCode::from(4001), "moved".into()))
    );
    server.stop().await;
}

#[tokio::test]
async fn a_shutdown_waits_for_answers_but_not_for_talk() {
    let server = Server::new(ConnectionPolicy::default(), other()).await;
    let mut client = server.connect().await;
    client.call(1, "wait", json!(null)).await;
    let desk = server.desks.get(0).await;
    let call = desk.call().await;
    server.stop.cancel();
    until("the relay hears of it", || desk.lock().draining == 1).await;
    client.call(2, "echo", json!(2)).await;
    assert_eq!(client.error(2).await, "capacity_exceeded");
    desk.lock().chatters = true;
    desk.push(call.answer(Ok("done")));
    let started = Instant::now();
    within(async { while client.next().await != json!({"id": 1, "result": "done"}) {} }).await;
    let end = client.closed().await;
    assert_eq!(end.map(|(code, _)| code), Some(CloseCode::Away));
    assert!(started.elapsed() < ms(2000), "{:?}", started.elapsed());
    server.stop().await;
    assert_eq!(desk.lock().draining, 1, "told once");
}

#[tokio::test]
async fn nothing_precedes_the_reply_to_the_call_that_signs_in() {
    let server = Server::with(ConnectionPolicy::default(), other(), |api, socket| {
        api.operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket.sign_in(SignIn::new("open", |open: Open| open.token)),
        )
    })
    .await;
    let mut client = server.connect().await;
    client.call(1, "open", json!({"token": "t"})).await;
    client.call(2, "echo", json!(2)).await;
    // The long reply comes in pieces, all of them before the first event.
    for part in ["more", "more", "last"] {
        let text = client.text().await;
        let header: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(header, json!({"id": 1, "part": part}));
    }
    assert_eq!(client.next().await, json!({"event": 2}));
    assert_eq!(client.next().await, json!({"id": 2, "result": 2}));
    let mut stranger = server.connect().await;
    stranger.call(1, "echo", json!(1)).await;
    assert_eq!(stranger.error(1).await, "authentication_required");
    assert_eq!(server.desks.list.lock().unwrap().len(), 1);
    drop((client, stranger));
    server.stop().await;
}

#[tokio::test]
async fn others_pass_a_long_answer_but_its_successors_do_not() {
    let server = Server::new(ConnectionPolicy::default(), other()).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    let long = |desk: Shared, last: &'static str| async move {
        let call = desk.call().await;
        let answer = call.answer(Ok("x".repeat(1_900_000)));
        let mut guard = desk.lock();
        guard.queue.push_back(answer);
        guard.queue.push_back(Outgoing::message(last));
        guard.waker.take().unwrap().wake();
    };
    client.call(1, "long", json!(null)).await;
    long(desk.clone(), "{\"event\":\"after\"}").await;
    let first = client.text().await;
    assert!(first.starts_with("{\"id\":1,\"part\":\"more\"}\n"));
    client.call(2, "own", json!("short")).await;
    let (mut parts, mut passed) = (1, None);
    loop {
        let text = client.text().await;
        if text.starts_with("{\"id\":1") {
            parts += 1;
        } else if text.starts_with("{\"id\":2") {
            passed = Some(parts);
        } else {
            assert_eq!(text, "{\"event\":\"after\"}");
            break;
        }
    }
    assert!(parts > 100, "{parts}");
    assert!(passed.is_some_and(|at| at < parts), "{passed:?} of {parts}");
    // The client changes its mind halfway: the rest is not sent.
    client.call(3, "long", json!(null)).await;
    long(desk, "{\"event\":\"then\"}").await;
    client.text().await;
    client.send(json!({"id": 3, "cancel": true})).await;
    let mut parts = 1;
    loop {
        let text = client.text().await;
        if text.contains("\"part\"") {
            parts += 1;
        } else if text.contains("then") {
            break;
        } else {
            assert!(text.contains("request_cancelled"), "{text}");
        }
    }
    assert!(parts < 116, "{parts}");
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn a_silent_client_is_not_idle_while_the_relay_may_speak() {
    let policy = ConnectionPolicy {
        idle_timeout: ms(100),
        ..ConnectionPolicy::default()
    };
    let server = Server::new(policy, other()).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    sleep(ms(300)).await;
    desk.push(Outgoing::message("{\"event\":1}"));
    assert_eq!(client.next().await, json!({"event": 1}));
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn a_message_of_a_call_is_worthless_once_its_answer_has_left() {
    let server = Server::new(ConnectionPolicy::default(), other()).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    for lost in [false, true] {
        client.call(1, "first", json!(null)).await;
        let first = desk.call().await;
        let late = first.message("{\"id\":1,\"progress\":\"of the first\"}");
        let answer = first.answer(Ok("first"));
        if lost {
            drop(answer);
            assert_eq!(client.error(1).await, "internal_error");
        } else {
            desk.push(answer);
            assert_eq!(client.next().await, json!({"id": 1, "result": "first"}));
        }
        client.call(1, "second", json!(null)).await;
        let second = desk.call().await;
        desk.push(late);
        desk.push(second.answer(Ok("second")));
        assert_eq!(client.next().await, json!({"id": 1, "result": "second"}));
    }
    drop(client);
    server.stop().await;
}

/// The most common queue: a channel of Tokio.
struct Channel(
    tokio::sync::mpsc::UnboundedSender<String>,
    tokio::sync::mpsc::UnboundedReceiver<String>,
);

impl Relay for Channel {
    fn call(&mut self, _: RelayedCall, _: &str) {}

    fn draining(&mut self) {
        for id in 0..200 {
            // One frame that leaves the write buffer at once: only then can the
            // connection look finished while the channel is not empty.
            let message = json!({"event": id, "text": "x".repeat(16_900)});
            self.0.send(message.to_string()).unwrap();
        }
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Outgoing> {
        match self.1.poll_recv(cx) {
            Poll::Ready(Some(text)) => Poll::Ready(Outgoing::message(text)),
            _ => Poll::Pending,
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_sends_what_is_queued() {
    for round in 0..20 {
        let api = Api::new("channel")
            .operations(operations())
            .operation_socket(
                Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
                OperationSocket::new(ConnectionPolicy::default()).relay(other(), |_| {
                    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
                    Channel(sender, receiver)
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let running = api.build().await.unwrap();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        let stream = TcpStream::connect(address).await.unwrap();
        let url = format!("ws://{address}/socket");
        let mut client = Client(within(client_async(url, stream)).await.unwrap().0);
        client.call(1, "own", json!(1)).await;
        client.next().await;
        stop.cancel();
        for id in 0..200 {
            let text = within(client.0.next()).await;
            let Some(Ok(Message::Text(text))) = text else {
                panic!("round {round}: only {id} of 200 arrived");
            };
            assert!(text.starts_with(&format!("{{\"event\":{id},")));
        }
        assert_eq!(
            client.closed().await.map(|(code, _)| code),
            Some(CloseCode::Away)
        );
        within(serving).await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_call_has_one_end_whoever_comes_first() {
    const CALLS: u64 = 64;
    let policy = ConnectionPolicy {
        queue_capacity: CALLS as usize,
        ..ConnectionPolicy::default()
    };
    let server = Server::new(policy, other().timeout(ms(6))).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let workers: Vec<_> = (0..4_u64)
        .map(|worker| {
            let (desk, stop) = (desk.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut step = worker;
                while !stop.load(Ordering::SeqCst) {
                    let Some(call) = desk.lock().calls.pop() else {
                        std::thread::yield_now();
                        continue;
                    };
                    step = step
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(worker + 1);
                    // Around the deadline, mostly.
                    std::thread::sleep(Duration::from_micros((step >> 33) % 800));
                    match (step >> 50) % 3 {
                        0 => drop(call),
                        1 => drop(call.answer(Ok(1))),
                        _ => desk.push(call.answer(Ok(2))),
                    }
                }
            })
        })
        .collect();
    let mut ends = std::collections::BTreeMap::<String, usize>::new();
    for _ in 0..60 {
        for id in 0..CALLS {
            client.call(id, "race", json!(null)).await;
        }
        let mut open: std::collections::BTreeSet<_> = (0..CALLS).collect();
        while !open.is_empty() {
            let reply = client.next().await;
            let id = reply["id"].as_u64().unwrap();
            assert!(open.remove(&id), "answered twice: {reply}");
            let code = reply["error"]["code"].as_str().unwrap_or("answered");
            *ends.entry(code.to_owned()).or_default() += 1;
        }
    }
    for end in ["answered", "internal_error", "endpoint_deadline_exceeded"] {
        assert!(ends.contains_key(end), "{ends:?}");
    }
    until("all calls are given back", || desk.lock().calls.is_empty()).await;
    stop.store(true, Ordering::SeqCst);
    for worker in workers {
        worker.join().unwrap();
    }
    // Nothing more was sent, and every place is free again.
    client.call(1, "own", json!("next")).await;
    assert_eq!(client.next().await, json!({"id": 1, "result": "next"}));
    for id in 0..CALLS {
        client.call(id, "race", json!(null)).await;
    }
    for _ in 0..CALLS {
        let reply = client.next().await;
        assert_eq!(reply["error"]["code"], "endpoint_deadline_exceeded");
    }
    desk.lock().calls.clear();
    drop(client);
    server.stop().await;
}

/// A proxy that takes everything at once and passes `rate` bytes per second
/// on. Returns its address and how much it held at most.
async fn slow_proxy(server: SocketAddr, rate: usize) -> (SocketAddr, Arc<AtomicUsize>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let most = Arc::<AtomicUsize>::default();
    let peak = most.clone();
    tokio::spawn(async move {
        let (client, _) = listener.accept().await.unwrap();
        let (mut up_in, mut down_out) = client.into_split();
        let (mut down_in, mut up_out) = TcpStream::connect(server).await.unwrap().into_split();
        tokio::spawn(async move { tokio::io::copy(&mut up_in, &mut up_out).await });
        let (sender, mut queue) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let held = Arc::<AtomicUsize>::default();
        let holds = held.clone();
        tokio::spawn(async move {
            while let Some(bytes) = queue.recv().await {
                for piece in bytes.chunks(2048) {
                    sleep(Duration::from_secs_f64(piece.len() as f64 / rate as f64)).await;
                    if down_out.write_all(piece).await.is_err() {
                        return;
                    }
                    held.fetch_sub(piece.len(), Ordering::SeqCst);
                }
            }
        });
        let mut buffer = vec![0; 64 * 1024];
        while let Ok(read @ 1..) = down_in.read(&mut buffer).await {
            let now = holds.fetch_add(read, Ordering::SeqCst) + read;
            peak.fetch_max(now, Ordering::SeqCst);
            if sender.send(buffer[..read].to_vec()).is_err() {
                return;
            }
        }
    });
    (address, most)
}

async fn windowed(policy: ConnectionPolicy, window: Option<usize>) -> Server {
    Server::with(policy, other(), |api, socket| {
        api.operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            match window {
                Some(bytes) => socket.max_in_flight(bytes),
                None => socket,
            },
        )
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_proxy_that_collects_holds_no_more_than_the_window() {
    let mut waits = Vec::new();
    for window in [None, Some(32 * 1024)] {
        // Far less than the data needs: only progress keeps it open.
        let policy = ConnectionPolicy {
            heartbeat_interval: ms(100),
            heartbeat_timeout: if window.is_some() { ms(400) } else { ms(9000) },
            ..ConnectionPolicy::default()
        };
        let server = windowed(policy, window).await;
        let (proxy, most) = slow_proxy(server.address, 400_000).await;
        let stream = TcpStream::connect(proxy).await.unwrap();
        let url = format!("ws://{proxy}/socket");
        let mut client = Client(within(client_async(url, stream)).await.unwrap().0);
        let desk = server.desks.get(0).await;
        let event = EncodedText::from(format!("{{\"event\":\"{}\"}}", "x".repeat(4000)));
        for _ in 0..200 {
            desk.push(Outgoing::message(event.clone()));
        }
        client.text().await;
        // A registered operation beside the stream.
        let started = Instant::now();
        client.call(1, "own", json!(1)).await;
        let mut events = 1;
        while client.next().await != json!({"id": 1, "result": 1}) {
            events += 1;
        }
        waits.push(started.elapsed());
        while events < 200 {
            assert!(client.next().await["event"].is_string());
            events += 1;
        }
        let most = most.load(Ordering::SeqCst);
        match window {
            None => assert!(most > 300_000, "the proxy collects: {most}"),
            Some(window) => assert!(most <= window + 8 * 1024, "{most}"),
        }
        drop(client);
        server.stop().await;
    }
    assert!(waits[1] * 3 < waits[0], "{waits:?}");
}

#[tokio::test]
async fn an_upload_that_waits_for_memory_is_not_held_up_by_the_window() {
    use tokio_tungstenite::tungstenite::protocol::frame::{
        coding::{Data, OpCode},
        Frame,
    };
    const KIB: usize = 1024;
    let policy = ConnectionPolicy {
        max_connections: 1,
        queue_capacity: 8,
        max_message_bytes: 128 * KIB,
        max_buffered_bytes: 1024 * KIB,
        send_timeout: ms(2000),
        ..ConnectionPolicy::default()
    };
    let server = Server::with(policy, other(), |api, socket| {
        api.realtime_capacity(RealtimeCapacity {
            // One connection with its messages, and nothing to spare.
            max_buffered_bytes: 1184 * KIB,
            max_buffered_bytes_per_tenant: 1184 * KIB,
            ..RealtimeCapacity::default()
        })
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket.long_replies(1, 129 * KIB).max_in_flight(16 * KIB),
        )
    })
    .await;
    let mut client = server.connect().await;
    for id in 0..7 {
        client.call(id, "text", json!(120 * KIB)).await;
    }
    sleep(ms(200)).await;
    // The answers to the pings are behind it: this client reads afterwards.
    let input = "y".repeat(100 * KIB);
    let upload = json!({"id": 9, "op": "own", "input": input}).to_string();
    let (first, rest) = upload.split_at(60 * KIB);
    for (part, data, last) in [(first, Data::Text, false), (rest, Data::Continue, true)] {
        let frame = Frame::message(part.to_owned(), OpCode::Data(data), last);
        within(client.0.send(Message::Frame(frame))).await.unwrap();
    }
    let mut whole = std::collections::BTreeSet::new();
    let mut sizes = std::collections::BTreeMap::<u64, usize>::new();
    while whole.len() < 8 {
        let text = client.text().await;
        let (header, part) = text.split_once('\n').unwrap_or((&text, ""));
        let header: Value = serde_json::from_str(header).unwrap();
        let id = header["id"].as_u64().unwrap();
        *sizes.entry(id).or_default() += part.len();
        if header["part"] != "more" {
            assert!(whole.insert(id));
        }
    }
    assert!(sizes[&9] > 100 * KIB, "{sizes:?}");
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn a_lost_client_is_told_from_a_slow_one() {
    for (window, sends, expected) in [
        (None, false, ConnectionError::HeartbeatTimeout),
        (Some(16 * 1024), false, ConnectionError::HeartbeatTimeout),
        (Some(16 * 1024), true, ConnectionError::Backpressure),
    ] {
        let seen = Arc::<Mutex<Vec<ConnectionError>>>::default();
        let log = seen.clone();
        let policy = ConnectionPolicy {
            heartbeat_interval: ms(100),
            heartbeat_timeout: ms(200),
            close_rule: Some(CloseRule::new(move |error| {
                log.lock().unwrap().push(error);
                None
            })),
            ..ConnectionPolicy::default()
        };
        let server = windowed(policy, window).await;
        // It never reads again, so no ping is answered.
        let client = server.connect().await;
        let desk = server.desks.get(0).await;
        if sends {
            for _ in 0..5 {
                desk.push(Outgoing::message("x".repeat(4000)));
            }
        }
        until("it is let go", || server.desks.ended() == 1).await;
        until("it is closed", || !seen.lock().unwrap().is_empty()).await;
        assert_eq!(*seen.lock().unwrap(), [expected], "{window:?} {sends}");
        drop(client);
        server.stop().await;
    }
}

#[tokio::test]
async fn a_client_that_confirms_nothing_is_let_go() {
    let policy = ConnectionPolicy {
        heartbeat_timeout: ms(300),
        ..ConnectionPolicy::default()
    };
    let server = windowed(policy, Some(16 * 1024)).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    let event = EncodedText::from("x".repeat(4000));
    for _ in 0..20 {
        desk.push(Outgoing::message(event.clone()));
    }
    // Refused calls are answered all the same, more of them than may wait.
    for id in 0..40 {
        client.call(id, "", json!(null)).await;
    }
    sleep(ms(100)).await;
    // It has not read, and so not answered a single ping.
    let left = desk.lock().queue.len();
    assert!((14..=16).contains(&left), "{left}");
    until("it is let go", || server.desks.ended() == 1).await;
    drop(client);
    server.stop().await;

    let api = Api::new("window")
        .operations(operations())
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            OperationSocket::new(ConnectionPolicy::default()).max_in_flight(1000),
        );
    assert!(api
        .check()
        .unwrap_err()
        .to_string()
        .contains("max_in_flight"));
}

#[test]
fn a_relay_is_checked_like_any_operation() {
    let api = |operation: Operation| {
        Api::new("relay").operations(operations()).operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            OperationSocket::new(ConnectionPolicy::default())
                .relay(operation, |_| -> Tested { unreachable!() }),
        )
    };
    api(other()).check().unwrap();
    for (operation, reason) in [
        (Operation::new("own", Access::Public), "registered twice"),
        (other().in_order("lane"), "in_order"),
        (other().policy("unknown"), "unknown policy"),
        (
            Operation::new("other", Access::Authenticated),
            "authenticator",
        ),
    ] {
        let error = api(operation).check().unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
}

const KIB: usize = 1024;

/// How often a message of the client was looked at: the rule runs for every call
/// that was read.
type Reads = Arc<AtomicUsize>;

fn counted(socket: OperationSocket) -> (OperationSocket, Reads) {
    let reads = Reads::default();
    let count = reads.clone();
    let socket = socket.session(
        |_| (),
        move |(), _, _| {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(())
        },
    );
    (socket, reads)
}

/// A server whose relay takes nothing until the test allows it.
async fn held_up(
    policy: ConnectionPolicy,
    operation: Operation,
    finish: impl FnOnce(OperationSocket) -> OperationSocket,
) -> (Server, Reads) {
    let mut reads = None;
    let server = Server::with(policy, operation, |api, socket| {
        let (socket, count) = counted(finish(socket));
        reads = Some(count);
        api.operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket,
        )
    })
    .await;
    (server, reads.unwrap())
}

#[tokio::test]
async fn a_relay_that_is_not_ready_holds_the_client_back() {
    let policy = ConnectionPolicy {
        max_connections: 1,
        queue_capacity: 64,
        max_message_bytes: 256 * KIB,
        max_buffered_bytes: 512 * KIB,
        ..ConnectionPolicy::default()
    };
    // Two such messages and the one that is arriving, not the forty.
    let mut reads = None;
    let server = Server::with(policy, other(), |api, socket| {
        let (socket, count) = counted(socket);
        reads = Some(count);
        api.realtime_capacity(RealtimeCapacity {
            max_buffered_bytes: 2048 * KIB,
            max_buffered_bytes_per_tenant: 2048 * KIB,
            ..RealtimeCapacity::default()
        })
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket,
        )
    })
    .await;
    let reads = reads.unwrap();
    let client = server.connect().await;
    let desk = server.desks.get(0).await;
    desk.allow(Some(0));
    let (mut sender, mut client) = client.0.split();
    let sending = tokio::spawn(async move {
        for id in 0..40_u64 {
            let text = "x".repeat(200 * KIB);
            let call = json!({"id": id, "op": "echo", "input": [id, text]});
            let message = Message::Text(call.to_string().into());
            sender.send(message).await.unwrap();
        }
        sender
    });
    until("two are read", || reads.load(Ordering::SeqCst) == 2).await;
    // What the relay says leaves all the same.
    for number in 0..50 {
        desk.push(Outgoing::message(format!("{{\"event\":{number}}}")));
        assert_eq!(whole(&mut client).await, json!({"event": number}));
        sleep(ms(4)).await;
    }
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "the rest is with the client"
    );
    assert!(desk.lock().names.is_empty());
    // One place, then all of them. Every call arrives, in its order.
    desk.allow(Some(1));
    assert_eq!(whole(&mut client).await["event"][0], 0);
    assert_eq!(whole(&mut client).await["id"], 0);
    until("one more is read", || reads.load(Ordering::SeqCst) == 3).await;
    sleep(ms(50)).await;
    assert_eq!(reads.load(Ordering::SeqCst), 3);
    desk.allow(None);
    for id in 1..40 {
        assert_eq!(whole(&mut client).await["event"][0], id);
        let reply = whole(&mut client).await;
        assert_eq!(reply["id"], id);
        assert_eq!(reply["result"][1].as_str().unwrap().len(), 200 * KIB);
    }
    drop((within(sending).await.unwrap(), client));
    server.stop().await;
}

#[tokio::test]
async fn a_call_that_waits_for_the_relay_can_end_without_it() {
    let policy = ConnectionPolicy {
        queue_capacity: 4,
        heartbeat_interval: ms(50),
        heartbeat_timeout: ms(200),
        ..ConnectionPolicy::default()
    };
    let (server, _) = held_up(policy, other().timeout(ms(600)).concurrency(4), |it| it).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    desk.allow(Some(0));
    for round in 1..=2 {
        let started = Instant::now();
        for id in 1..=3 {
            client.call(id, "wait", json!(null)).await;
        }
        // Everything else goes on.
        client.call(4, "own", json!(4)).await;
        assert_eq!(client.next().await, json!({"id": 4, "result": 4}));
        client.0.send(Message::Ping("p".into())).await.unwrap();
        let pong = within(async {
            loop {
                match client.0.next().await.unwrap().unwrap() {
                    Message::Pong(payload) => return payload,
                    Message::Ping(_) => {}
                    other => panic!("{other:?}"),
                }
            }
        });
        assert_eq!(pong.await, "p".as_bytes());
        client.send(json!({"id": 2, "cancel": true})).await;
        assert_eq!(client.error(2).await, "request_cancelled");
        assert!(started.elapsed() < ms(500));
        // They hold their places, and the limits count them.
        for id in 5..=6 {
            client.call(id, "wait", json!(null)).await;
        }
        client.call(7, "wait", json!(null)).await;
        assert_eq!(client.error(7).await, "connection_capacity_exceeded");
        // Those that end at the same moment do so in any order.
        let mut late = Vec::new();
        for _ in 0..4 {
            let reply = client.next().await;
            assert_eq!(reply["error"]["code"], "endpoint_deadline_exceeded");
            late.push(reply["id"].as_u64().unwrap());
        }
        late.sort_unstable();
        assert_eq!(late, [1, 3, 5, 6]);
        let desk = desk.lock();
        assert!(desk.names.is_empty() && desk.stopped.is_empty(), "{round}");
    }
    let outcome = |of| server.seen().iter().filter(|it| it.1 == of).count();
    assert_eq!(outcome(OperationOutcome::Cancelled), 2);
    assert_eq!(outcome(OperationOutcome::Deadline), 8);
    assert_eq!(server.seen().len(), 14, "each has one end");
    desk.allow(None);
    client.call(1, "echo", json!(1)).await;
    assert_eq!(client.next().await, json!({"event": 1}));
    assert_eq!(client.next().await, json!({"id": 1, "result": 1}));
    // Gone with its connection.
    desk.allow(Some(0));
    client.call(1, "wait", json!(null)).await;
    client.call(2, "own", json!(2)).await;
    client.next().await;
    drop(client);
    until("the end", || server.desks.ended() == 1).await;
    until("it is seen", || server.seen().len() == 17).await;
    assert_eq!(outcome(OperationOutcome::Cancelled), 3);
    server.stop().await;
}

#[tokio::test]
async fn an_end_refuses_what_the_relay_has_not_got() {
    for shuts_down in [false, true] {
        let (server, _) = held_up(ConnectionPolicy::default(), other(), |it| it).await;
        let mut client = server.connect().await;
        let desk = server.desks.get(0).await;
        desk.allow(Some(0));
        for id in 1..=2 {
            client.call(id, "wait", json!(null)).await;
        }
        client.call(3, "own", json!(3)).await;
        client.next().await;
        if shuts_down {
            server.stop.cancel();
        } else {
            client.call(4, "leave", json!(null)).await;
        }
        for id in 1..=2 {
            assert_eq!(client.error(id).await, "connection_ending");
        }
        let code = if shuts_down {
            CloseCode::Away
        } else {
            assert_eq!(client.next().await, json!({"id": 4, "result": null}));
            CloseCode::Policy
        };
        assert_eq!(client.closed().await.map(|it| it.0), Some(code));
        assert!(desk.lock().names.is_empty());
        let started = Instant::now();
        server.stop().await;
        assert!(started.elapsed() < ms(2000));
    }
}

#[tokio::test]
async fn a_message_that_arrives_while_nobody_reads_has_all_its_time() {
    use tokio_tungstenite::tungstenite::protocol::frame::{
        coding::{Data, OpCode},
        Frame,
    };
    let policy = ConnectionPolicy {
        send_timeout: ms(200),
        ..ConnectionPolicy::default()
    };
    let (server, reads) = held_up(policy, other(), |it| it).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    desk.allow(Some(0));
    let call = |id: u64| json!({"id": id, "op": "echo", "input": "y".repeat(40 * KIB)}).to_string();
    for id in 1..=2 {
        client.0.feed(Message::Text(call(id).into())).await.unwrap();
    }
    let last = call(3);
    let (first, rest) = last.split_at(30 * KIB);
    let frame = |part: &str, data, last| {
        Message::Frame(Frame::message(part.to_owned(), OpCode::Data(data), last))
    };
    client
        .0
        .feed(frame(first, Data::Text, false))
        .await
        .unwrap();
    within(client.0.flush()).await.unwrap();
    until("two are read", || reads.load(Ordering::SeqCst) == 2).await;
    // Several times what a client may take that stops in the middle.
    sleep(ms(900)).await;
    desk.allow(None);
    sleep(ms(50)).await;
    client
        .0
        .send(frame(rest, Data::Continue, true))
        .await
        .unwrap();
    for id in 1..=3 {
        assert!(whole(&mut client.0).await["event"].is_string());
        assert_eq!(whole(&mut client.0).await["id"], id);
    }
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn a_full_window_and_a_relay_that_waits_for_it_do_not_block_each_other() {
    let policy = ConnectionPolicy {
        send_timeout: ms(400),
        ..ConnectionPolicy::default()
    };
    let (server, reads) = held_up(policy, other(), |it| it.max_in_flight(16 * KIB)).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    // It takes the next call once its own messages have left.
    desk.lock().empties_first = true;
    for number in 0..20 {
        desk.push(Outgoing::message(
            json!({"event": number, "text": "x".repeat(4000)}).to_string(),
        ));
    }
    until("the window is full", || {
        (14..=16).contains(&desk.lock().queue.len())
    })
    .await;
    // The confirmations are behind these: it reads only once all are sent.
    for id in 1..=5 {
        let input = "y".repeat(40 * KIB);
        client
            .0
            .feed(Message::Text(
                json!({"id": id, "op": "echo", "input": input})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
    }
    within(client.0.flush()).await.unwrap();
    until("two are read", || reads.load(Ordering::SeqCst) == 2).await;
    let started = Instant::now();
    let (mut events, mut refused, mut done) = (0, Vec::new(), Vec::new());
    while refused.len() + done.len() < 5 {
        let message = whole(&mut client.0).await;
        if message["error"].is_object() {
            assert_eq!(message["error"]["code"], "connection_capacity_exceeded");
            refused.push(message["id"].as_u64().unwrap());
        } else if message["id"].is_u64() {
            done.push(message["id"].as_u64().unwrap());
        } else if message["text"].is_string() {
            assert_eq!(message["event"], events);
            events += 1;
        }
    }
    assert_eq!((events, done), (20, vec![1, 2]));
    assert_eq!(refused, [3, 4, 5]);
    assert!(started.elapsed() > ms(300), "only when it takes too long");
    assert!(started.elapsed() < ms(5000), "{:?}", started.elapsed());
    client.call(6, "echo", json!(6)).await;
    assert_eq!(whole(&mut client.0).await, json!({"event": 6}));
    assert_eq!(whole(&mut client.0).await, json!({"id": 6, "result": 6}));
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn a_known_caller_who_signs_in_gets_that_answer_first_too() {
    let called = Reads::default();
    let seen = called.clone();
    let server = Server::with(ConnectionPolicy::default(), other(), |api, socket| {
        api.operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket
                .sign_in(SignIn::new("open", |open: Open| open.token).or_headers())
                .session(
                    |_| (),
                    move |(), name, _| {
                        if name == "open" {
                            seen.fetch_add(1, Ordering::SeqCst);
                        }
                        Ok(())
                    },
                ),
        )
    })
    .await;
    let mut client = server.connect_with_token().await;
    let desk = server.desks.get(0).await;
    // Nothing waits for a call that may never come.
    desk.push(Outgoing::message("{\"event\":0}"));
    assert_eq!(client.next().await, json!({"event": 0}));
    for round in 1..=2 {
        client.call(1, "open", json!({"token": "t"})).await;
        until("it runs", || called.load(Ordering::SeqCst) == round).await;
        desk.push(Outgoing::message("{\"event\":1}"));
        for part in ["more", "more", "last"] {
            let text = client.text().await;
            let header: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
            assert_eq!(header, json!({"id": 1, "part": part}));
        }
        assert_eq!(client.next().await, json!({"event": 1}));
    }
    // It ends with an error as well, and with a cancellation.
    for cancelled in [false, true] {
        let token = if cancelled { json!("t") } else { json!(1) };
        // In one write, or the second would wait for the first to be confirmed.
        let mut messages = vec![json!({"id": 1, "op": "open", "input": {"token": token}})];
        messages.extend(cancelled.then(|| json!({"id": 1, "cancel": true})));
        for message in messages {
            let message = Message::Text(message.to_string().into());
            client.0.feed(message).await.unwrap();
        }
        within(client.0.flush()).await.unwrap();
        let reply = whole(&mut client.0).await;
        assert!(reply["error"].is_object(), "{cancelled}: error expected");
        desk.push(Outgoing::message("{\"event\":2}"));
        assert_eq!(client.next().await, json!({"event": 2}));
    }
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn being_asked_again_means_that_the_last_message_has_left() {
    let policy = ConnectionPolicy {
        max_message_bytes: 16 * KIB * KIB,
        max_buffered_bytes: 64 * KIB * KIB,
        max_connections: 1,
        send_timeout: ms(10_000),
        heartbeat_timeout: ms(10_000),
        ..ConnectionPolicy::default()
    };
    let server = Server::new(policy, other()).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    until("it is asked", || desk.lock().waker.is_some()).await;
    let before = desk.lock().asked;
    // More than the system takes from a server whose client does not read.
    desk.push(Outgoing::message("x".repeat(15 * KIB * KIB)));
    until("it is taken", || desk.lock().queue.is_empty()).await;
    sleep(ms(300)).await;
    assert_eq!(desk.lock().asked, before + 1, "it is still on its way");
    assert_eq!(client.text().await.len(), 15 * KIB * KIB);
    until("it is asked again", || desk.lock().asked > before + 1).await;
    drop(client);
    server.stop().await;
}

fn close_of(code: u16, text: &'static str) -> CloseReason {
    CloseReason::new(code, text).unwrap()
}

#[tokio::test]
async fn the_application_hears_once_how_each_connection_ended() {
    struct Kept(Arc<AtomicUsize>);
    impl Drop for Kept {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    type Ends = Arc<Mutex<Vec<(EndedBy, bool, Option<usize>)>>>;
    let (ends, dropped) = (Ends::default(), Arc::<AtomicUsize>::default());
    let (heard, kept) = (ends.clone(), dropped.clone());
    let policy = ConnectionPolicy {
        heartbeat_interval: ms(100),
        heartbeat_timeout: ms(300),
        ..ConnectionPolicy::default()
    };
    let server = Server::with(policy, other(), |api, socket| {
        api.operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket
                .sign_in(SignIn::new("open", |open: Open| open.token).within(ms(200)))
                .session(move |_| Kept(kept.clone()), |_, _, _| Ok(()))
                .on_end(move |end| {
                    let session = end.session::<Kept>();
                    let entry = (
                        end.by().clone(),
                        end.connection().principal().is_some(),
                        session.map(|kept| kept.0.load(Ordering::SeqCst)),
                    );
                    heard.lock().unwrap().push(entry);
                    panic!("a broken listener");
                }),
        )
    })
    .await;
    let mut expected = Vec::new();
    for case in 0..9_usize {
        let mut client = server.connect().await;
        // Whoever has a session gets it, and it is still there.
        let sessions = expected
            .iter()
            .filter(|it: &&(EndedBy, bool, Option<usize>)| it.1)
            .count();
        let known = case < 6;
        if known {
            client.call(1, "open", json!({"token": "t"})).await;
            for _ in 0..3 {
                client.text().await;
            }
        }
        let desk = || async { server.desks.get(sessions).await };
        let mut client = Some(client);
        let open = client.as_mut().unwrap();
        let close = |code: u16, text: &str| {
            Some(CloseFrame {
                code: code.into(),
                reason: text.to_owned().into(),
            })
        };
        let by = match case {
            0 => {
                open.0.close(close(4321, "bye")).await.unwrap();
                EndedBy::Client(Some(close_of(4321, "bye")))
            }
            1 => {
                open.0.close(None).await.unwrap();
                EndedBy::Client(None)
            }
            2 => {
                client = None;
                EndedBy::Lost
            }
            3 => {
                desk()
                    .await
                    .push(Outgoing::close(close_of(1012, "restart")));
                assert_eq!(
                    open.closed().await,
                    Some((CloseCode::Restart, "restart".into()))
                );
                EndedBy::Relay(close_of(1012, "restart"))
            }
            4 => {
                server.connections.end_where("gone", "", |_| true);
                EndedBy::Server(ConnectionError::Revoked {
                    code: "gone",
                    detail: "",
                })
            }
            // It reads nothing, and so answers no ping.
            5 => EndedBy::Server(ConnectionError::HeartbeatTimeout),
            6 => {
                open.call(1, "echo", json!(1)).await;
                EndedBy::Server(ConnectionError::Unauthorized)
            }
            7 => EndedBy::Server(ConnectionError::SignInTimeout),
            _ => {
                open.0.close(close(1001, "")).await.unwrap();
                EndedBy::Client(Some(close_of(1001, "")))
            }
        };
        expected.push((by, known, known.then_some(sessions)));
        until("it is heard of", || ends.lock().unwrap().len() > case).await;
        assert_eq!(*ends.lock().unwrap(), expected);
        until("the session is gone", || {
            dropped.load(Ordering::SeqCst) == sessions + usize::from(known)
        })
        .await;
        drop(client);
    }
    server.stop().await;
    assert_eq!(ends.lock().unwrap().len(), 9, "once each");
}

#[tokio::test]
async fn a_relay_that_is_not_ready_does_not_excuse_a_client_that_confirms_nothing() {
    let policy = ConnectionPolicy {
        queue_capacity: 8,
        send_timeout: ms(400),
        heartbeat_timeout: ms(800),
        min_bytes_per_second: 64 * KIB as u64,
        ..ConnectionPolicy::default()
    };
    let (server, _) = held_up(policy, other().timeout(ms(200)), |it| {
        it.max_in_flight(16 * KIB)
    })
    .await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    desk.allow(Some(0));
    for _ in 0..20 {
        desk.push(Outgoing::message("x".repeat(4000)));
    }
    until("the window is full", || desk.lock().queue.len() <= 16).await;
    // It reads nothing. Its calls stop the reading again and again, and are over
    // before that takes too long.
    let started = Instant::now();
    let talking = tokio::spawn(async move {
        for id in 0.. {
            for input in [0, 20 * KIB] {
                let call = json!({"id": id + input, "op": "wait", "input": "y".repeat(input)});
                let message = Message::Text(call.to_string().into());
                if client.0.send(message).await.is_err() {
                    return;
                }
            }
            sleep(ms(700)).await;
        }
    });
    until("it is let go", || server.desks.ended() == 1).await;
    assert!(started.elapsed() < ms(8000), "{:?}", started.elapsed());
    within(talking).await.unwrap();
    server.stop().await;
}

#[tokio::test]
async fn a_client_that_confirmed_something_has_its_time_again() {
    let policy = ConnectionPolicy {
        send_timeout: ms(1500),
        ..ConnectionPolicy::default()
    };
    let (server, reads) = held_up(policy, other(), |it| it.max_in_flight(16 * KIB)).await;
    let mut client = server.connect().await;
    let desk = server.desks.get(0).await;
    desk.allow(Some(0));
    for _ in 0..40 {
        desk.push(Outgoing::message("x".repeat(4000)));
    }
    until("the window is full", || desk.lock().queue.len() <= 36).await;
    let large = || json!("y".repeat(20 * KIB));
    for id in 1..=2 {
        client.call(id, "echo", large()).await;
    }
    until("both are read", || reads.load(Ordering::SeqCst) == 2).await;
    sleep(ms(1000)).await;
    // It confirms these, and more calls that the relay is not ready for follow.
    for _ in 0..4 {
        assert_eq!(client.text().await.len(), 4000);
    }
    for id in 3..=5 {
        client.call(id, "wait", large()).await;
    }
    sleep(ms(100)).await;
    let confirmed = Instant::now();
    desk.allow(Some(2));
    let refused = within(async {
        loop {
            let text = client.text().await;
            if text.contains("\"error\"") {
                return serde_json::from_str::<Value>(&text).unwrap();
            }
        }
    })
    .await;
    assert_eq!(refused["id"], 5);
    assert_eq!(refused["error"]["code"], "connection_capacity_exceeded");
    let took = confirmed.elapsed();
    assert!(took > ms(1300), "{took:?}");
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn a_close_behind_calls_nobody_read_is_heard_all_the_same() {
    type Ends = Arc<Mutex<Vec<EndedBy>>>;
    let ends = Ends::default();
    let heard = ends.clone();
    let (server, reads) = held_up(ConnectionPolicy::default(), other(), |it| {
        it.on_end(move |end| heard.lock().unwrap().push(end.by().clone()))
    })
    .await;
    for (index, says) in [true, false].into_iter().enumerate() {
        let mut client = server.connect().await;
        let desk = server.desks.get(index).await;
        desk.allow(Some(0));
        reads.store(0, Ordering::SeqCst);
        for id in 1..=2 {
            client.call(id, "wait", json!("y".repeat(20 * KIB))).await;
        }
        until("both are read", || reads.load(Ordering::SeqCst) == 2).await;
        if says {
            // Answering this one fails, and must not hide what is behind it.
            client.0.send(Message::Ping("p".into())).await.unwrap();
            let close = CloseFrame {
                code: 1001.into(),
                reason: "".into(),
            };
            client.0.close(Some(close)).await.unwrap();
        }
        drop(client);
        // The first may still leave, and tells that nobody is there.
        within(async {
            while ends.lock().unwrap().len() == index {
                desk.push(Outgoing::message("{\"event\":1}"));
                sleep(ms(20)).await;
            }
        })
        .await;
    }
    let expected = [EndedBy::Client(Some(close_of(1001, ""))), EndedBy::Lost];
    assert_eq!(*ends.lock().unwrap(), expected);
    server.stop().await;
}

#[tokio::test]
async fn the_end_names_the_caller_when_its_session_could_not_be_opened() {
    type Ends = Arc<Mutex<Vec<(EndedBy, bool, bool)>>>;
    let ends = Ends::default();
    let heard = ends.clone();
    let server = Server::with(ConnectionPolicy::default(), other(), |api, socket| {
        api.operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket
                .sign_in(SignIn::new("open", |open: Open| open.token))
                .session(|_| -> usize { panic!("a broken opener") }, |_, _, _| Ok(()))
                .on_end(move |end| {
                    let known = end.connection().principal().is_some();
                    let session = end.session::<usize>().is_some();
                    let entry = (end.by().clone(), known, session);
                    heard.lock().unwrap().push(entry);
                }),
        )
    })
    .await;
    let mut client = server.connect().await;
    client.call(1, "open", json!({"token": "t"})).await;
    until("it is heard of", || !ends.lock().unwrap().is_empty()).await;
    let by = EndedBy::Server(ConnectionError::Application);
    assert_eq!(*ends.lock().unwrap(), [(by, true, false)]);
    drop(client);
    server.stop().await;
}
