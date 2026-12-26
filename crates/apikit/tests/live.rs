//! Live streams over real connections: order, resumption, slow receivers,
//! revocation and shutdown.
#![cfg(all(feature = "live", feature = "websocket"))]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::{
        body::{Body, BodyDataStream},
        http::{HeaderMap, Request, StatusCode},
        response::Response,
    },
    core::{metrics::LiveEnd, CancellationToken, OperationContext},
    live::{Ended, Feed, Live, LiveLimits},
    operations::{
        Call, Envelope, Frame, FrameError, Incoming, JsonEnvelope, LiveEnvelope, LiveEvent,
        LiveReply, Operation, OperationSocket, Operations, Reply, Restart,
    },
    prelude::*,
    realtime::ConnectionPolicy,
    AppError, RunningApi,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::Notify,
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

async fn until(mut done: impl FnMut() -> bool) {
    within(async {
        while !done() {
            sleep(ms(2)).await;
        }
    })
    .await;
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
            None,
            None,
            AuthenticationMethod::ApiKey,
            None,
        )
        .map_err(|_| AuthenticationError::InvalidCredentials)
    }
}

/// A sum whose changes are published. Snapshot and events must add up.
struct Tally {
    sum: Mutex<u64>,
    feed: Feed<u64>,
    removed: Mutex<HashSet<String>>,
    /// `watch.gated` waits here between following and checking access.
    entered: Notify,
    gate: Notify,
}

impl Tally {
    fn new(feed: Feed<u64>) -> Arc<Self> {
        Arc::new(Self {
            sum: Mutex::new(0),
            feed,
            removed: Mutex::default(),
            entered: Notify::new(),
            gate: Notify::new(),
        })
    }

    fn add(&self, n: u64) {
        let mut sum = self.sum.lock().unwrap();
        *sum += n;
        self.feed.publish(&n).unwrap();
    }

    fn remove(&self, user: &str) -> usize {
        self.removed.lock().unwrap().insert(user.into());
        self.feed.end_where(
            "access_removed",
            "You may no longer see this.",
            |follower| {
                follower
                    .principal()
                    .is_some_and(|principal| principal.subject().as_str() == user)
            },
        )
    }

    async fn watch(self: Arc<Self>, call: Call, gated: bool) -> ApiResult<LiveReply<u64, u64>> {
        let follow = call.follow(&self.feed)?;
        if gated {
            self.entered.notify_one();
            self.gate.notified().await;
        }
        let user = call.principal().map(|user| user.subject().as_str());
        if user.is_some_and(|user| self.removed.lock().unwrap().contains(user)) {
            return Err(ApiError::new(StatusCode::FORBIDDEN, "no_access", "No."));
        }
        follow
            .or_snapshot(|_| async {
                let sum = self.sum.lock().unwrap();
                Ok((self.feed.position(), *sum))
            })
            .await
    }

    fn operations(self: &Arc<Self>, access: Access) -> Operations {
        let (plain, gated, events) = (self.clone(), self.clone(), self.clone());
        Operations::new()
            .add_live(
                Operation::new("watch", access.clone()).sse("/watch", policy()),
                move |call, ()| plain.clone().watch(call, false),
            )
            .add_live(
                Operation::new("watch.gated", access.clone()),
                move |call, ()| gated.clone().watch(call, true),
            )
            .add_live(Operation::new("events", access.clone()), move |call, ()| {
                let feed = events.feed.clone();
                async move { Ok(call.follow(&feed)?.or_now()) }
            })
            .add(
                Operation::new("text", access),
                |_, length: Value| async move { Ok("x".repeat(length.as_u64().unwrap() as usize)) },
            )
    }
}

fn hub() -> Live {
    Live::new(LiveLimits::default())
}

fn policy() -> ConnectionPolicy {
    ConnectionPolicy::default()
}

fn api(operations: Operations, access: Access, socket: OperationSocket) -> Api {
    Api::new("live")
        .authenticator(Header)
        .operations(operations)
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", access, 101),
            socket,
        )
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

    async fn public(operations: Operations, policy: ConnectionPolicy) -> Self {
        Self::start(api(
            operations,
            Access::Public,
            OperationSocket::new(policy),
        ))
        .await
    }

    async fn connect(&self) -> Client {
        self.connect_as("someone").await
    }

    async fn connect_as(&self, user: &str) -> Client {
        self.connect_on(user, TcpStream::connect(self.address).await.unwrap())
            .await
    }

    /// A client whose kernel takes little before the server notices.
    async fn connect_narrow(&self) -> Client {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(8 * 1024).unwrap();
        self.connect_on("narrow", socket.connect(self.address).await.unwrap())
            .await
    }

    async fn connect_on(&self, user: &str, stream: TcpStream) -> Client {
        let mut request = format!("ws://{}/socket", self.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("x-user", user.parse().unwrap());
        let (socket, _) = within(client_async(request, stream)).await.unwrap();
        Client {
            socket,
            parts: HashMap::new(),
            pieces: 0,
        }
    }

    async fn stop(self) -> Result<(), AppError> {
        self.stop.cancel();
        within(self.serving).await.unwrap()
    }
}

struct Client {
    socket: WebSocketStream<TcpStream>,
    parts: HashMap<String, String>,
    /// Pieces of long replies received so far.
    pieces: usize,
}

impl Client {
    async fn send(&mut self, message: Value) {
        within(self.socket.send(Message::Text(message.to_string().into())))
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        within(async {
            loop {
                let message = self.socket.next().await.unwrap().unwrap();
                let Message::Text(text) = message else {
                    assert!(matches!(message, Message::Ping(_)), "{message:?}");
                    continue;
                };
                let Some((header, piece)) = text.split_once('\n') else {
                    return serde_json::from_str(&text).unwrap();
                };
                self.pieces += 1;
                let header: Value = serde_json::from_str(header).unwrap();
                let id = header["id"].to_string();
                let whole = self.parts.entry(id.clone()).or_default();
                whole.push_str(piece);
                if header["part"] == "last" {
                    return serde_json::from_str(&self.parts.remove(&id).unwrap()).unwrap();
                }
            }
        })
        .await
    }

    async fn follow(&mut self, op: &str, after: Option<&str>) -> Value {
        self.send(json!({"id": "f", "op": op, "after": after}))
            .await;
        let reply = self.next().await;
        assert_eq!(reply["id"], "f", "the reply comes first: {reply}");
        reply["result"].clone()
    }

    async fn close_code(&mut self) -> Option<CloseCode> {
        within(async {
            loop {
                match self.socket.next().await {
                    Some(Ok(Message::Close(frame))) => return frame.map(|frame| frame.code),
                    Some(Ok(_)) => {}
                    Some(Err(_)) | None => return None,
                }
            }
        })
        .await
    }
}

fn position(message: &Value) -> String {
    format!("{}:{}", message["stream"].as_str().unwrap(), message["seq"])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snapshots_and_events_add_up_while_publishing() {
    const FOLLOWERS: usize = 40;
    const EVENTS: u64 = 4_000;
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").replay(10_000, 8 << 20).open().unwrap());
    let server = Server::public(
        tally.operations(Access::Public),
        ConnectionPolicy {
            queue_capacity: 4,
            max_buffered_bytes: 512 * 1024,
            ..policy()
        },
    )
    .await;
    let publisher = {
        let tally = tally.clone();
        tokio::spawn(async move {
            for n in 1..=EVENTS {
                tally.add(n);
                if n % 20 == 0 {
                    sleep(ms(1)).await;
                }
            }
        })
    };
    let expected = EVENTS * (EVENTS + 1) / 2;
    let followers = (0..FOLLOWERS).map(|_| async {
        let mut client = server.connect().await;
        let reply = client.follow("watch", None).await;
        assert_eq!(reply["resumed"], false);
        let mut seq = reply["seq"].as_u64().unwrap();
        let mut sum = reply["snapshot"].as_u64().unwrap();
        // The state at `seq` is exactly what the first `seq` changes did.
        assert_eq!(sum, seq * (seq + 1) / 2);
        while seq < EVENTS {
            let event = client.next().await;
            assert_eq!(event["seq"], seq + 1);
            assert_eq!(event["stream"], reply["stream"]);
            seq += 1;
            sum += event["data"].as_u64().unwrap();
        }
        assert_eq!(sum, expected);
    });
    futures_util::future::join_all(followers).await;
    publisher.await.unwrap();
    // Leaving is all it takes to unsubscribe.
    until(|| tally.feed.followers() == 0).await;
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_lost_connection_resumes_or_is_told_why_not() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").replay(4, 1 << 20).open().unwrap());
    let server = Server::public(tally.operations(Access::Public), policy()).await;
    let mut client = server.connect().await;
    client.follow("watch", None).await;
    tally.add(1);
    let last = position(&client.next().await);
    drop(client);
    for n in 2..=5 {
        tally.add(n);
    }

    let mut client = server.connect().await;
    let reply = client.follow("watch", Some(&last)).await;
    assert_eq!(reply["resumed"], true, "{reply}");
    assert_eq!(reply["seq"], 1);
    assert!(reply.get("snapshot").is_none() && reply.get("reason").is_none());
    for n in 2..=5 {
        let event = client.next().await;
        assert_eq!((&event["seq"], &event["data"]), (&json!(n), &json!(n)));
    }
    tally.add(6);
    assert_eq!(client.next().await["seq"], 6);

    let stream = tally.feed.position().stream().to_owned();
    for (after, reason) in [
        (last, "too_old"),
        (format!("{stream}:7"), "ahead"),
        ("before-the-restart:3".into(), "stream_changed"),
        ("nonsense".into(), "stream_changed"),
    ] {
        let mut client = server.connect().await;
        let reply = client.follow("watch", Some(&after)).await;
        assert_eq!(reply["reason"], reason);
        assert_eq!(reply["snapshot"], 21, "{reason}");
        let reply = server.connect().await.follow("events", Some(&after)).await;
        assert_eq!(
            (&reply["reason"], &reply["seq"]),
            (&json!(reason), &json!(6))
        );
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_receiver_that_does_not_read_harms_only_itself() {
    let hub = hub();
    let open = |name| hub.feed::<String>(name).replay(64, 1 << 20);
    let log = open("log").open().unwrap();
    let latest = open("latest").latest().open().unwrap();
    let closing = open("closing").close_connections_behind().open().unwrap();
    let feeds: HashMap<&str, _> = [("log", &log), ("latest", &latest), ("closing", &closing)]
        .map(|(name, feed)| (name, feed.clone()))
        .into();
    let server = Server::public(
        Operations::new().add_live(
            Operation::new("follow", Access::Public),
            move |call: Call, name: Value| {
                let feed = feeds[name.as_str().unwrap()].clone();
                async move { Ok(call.follow(&feed)?.or_now()) }
            },
        ),
        ConnectionPolicy {
            send_timeout: Duration::from_secs(15),
            ..policy()
        },
    )
    .await;
    let follow = |name: &'static str, narrow: bool| {
        let server = &server;
        async move {
            let mut client = match narrow {
                true => server.connect_narrow().await,
                false => server.connect().await,
            };
            client
                .send(json!({"id": 1, "op": "follow", "input": name}))
                .await;
            assert_eq!(client.next().await["id"], 1);
            client
        }
    };
    for (name, feed) in [("log", &log), ("latest", &latest), ("closing", &closing)] {
        let mut slow = follow(name, true).await;
        let mut quick = follow(name, false).await;
        // More than the sockets of the slow one and the feed can hold.
        const EVENTS: u64 = 1_500;
        let text = "x".repeat(8 * 1024);
        let mut slowest = Duration::ZERO;
        for n in 1..=EVENTS {
            let started = Instant::now();
            feed.publish(&text).unwrap();
            slowest = slowest.max(started.elapsed());
            assert_eq!(quick.next().await["seq"], n, "{name}");
        }
        assert!(slowest < ms(500), "publishing waited {slowest:?}");
        if name == "closing" {
            assert_eq!(slow.close_code().await, Some(CloseCode::Again));
            continue;
        }
        let mut last = 0;
        loop {
            let message = slow.next().await;
            if let Some(end) = message.get("end") {
                assert_eq!((name, &end["code"]), ("log", &json!("too_far_behind")));
                break;
            }
            // Nothing is skipped without saying so.
            let seq = message["seq"].as_u64().unwrap();
            match message.get("after") {
                Some(after) => assert!(*after == last && seq > last + 1, "{after} {seq}"),
                None => assert_eq!(seq, last + 1),
            }
            last = seq;
            if last == EVENTS {
                assert_eq!(name, "latest");
                break;
            }
        }
        // Its connection is as good as before.
        if name == "log" {
            slow.send(json!({"id": 2, "op": "follow", "input": name}))
                .await;
            assert_eq!(slow.next().await["result"]["seq"], EVENTS);
        }
    }
    let ended: HashMap<_, _> = hub
        .snapshot()
        .into_iter()
        .map(|(name, sample)| {
            (
                name,
                (sample.ended[LiveEnd::Behind as usize], sample.skipped),
            )
        })
        .collect();
    assert_eq!((ended["log"], ended["closing"]), ((1, 0), (1, 0)));
    assert!(ended["latest"].0 == 0 && ended["latest"].1 > 0);
    server.stop().await.unwrap();
}

#[tokio::test]
async fn removed_access_ends_open_and_beginning_subscriptions() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").open().unwrap());
    let server = Server::start(api(
        tally.operations(Access::Authenticated),
        Access::Authenticated,
        OperationSocket::new(policy()),
    ))
    .await;
    let mut ann = server.connect_as("ann").await;
    let mut ben = server.connect_as("ben").await;
    ann.follow("watch", None).await;
    ben.follow("watch", None).await;
    assert_eq!(tally.remove("ann"), 1);
    tally.add(1);
    let end = ann.next().await;
    assert_eq!(end["end"]["code"], "access_removed", "{end}");
    assert_eq!(ben.next().await["data"], 1);
    ann.send(json!({"id": 2, "op": "watch"})).await;
    assert_eq!(ann.next().await["error"]["code"], "no_access");

    // Removed after following and before the check: the check refuses.
    let mut cem = server.connect_as("cem").await;
    cem.send(json!({"id": 1, "op": "watch.gated"})).await;
    within(tally.entered.notified()).await;
    assert_eq!(tally.remove("cem"), 1);
    tally.gate.notify_one();
    assert_eq!(cem.next().await["error"]["code"], "no_access");

    // Removed after the check, before the reply has left: nothing follows it.
    tally.removed.lock().unwrap().clear();
    let mut dan = server.connect_as("dan").await;
    dan.send(json!({"id": 1, "op": "watch.gated"})).await;
    within(tally.entered.notified()).await;
    let ended = tally.feed.end_where("late", "Too late.", |follower| {
        follower.principal().unwrap().subject().as_str() == "dan"
    });
    assert_eq!(ended, 1);
    tally.add(1);
    tally.gate.notify_one();
    assert_eq!(dan.next().await["result"]["seq"], 2);
    assert_eq!(dan.next().await["end"]["code"], "late");
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_client_ends_and_repeats_what_it_follows() {
    let hub = hub();
    let one = Tally::new(hub.feed("one").open().unwrap());
    let feeds: Vec<Feed<u64>> = (0..3).map(|_| hub.feed("many").open().unwrap()).collect();
    let pick = feeds.clone();
    let server = Server::start(api(
        one.operations(Access::Public).add_live(
            Operation::new("pick", Access::Public),
            move |call: Call, n: Value| {
                let feed = pick[n.as_u64().unwrap() as usize].clone();
                async move { Ok(call.follow(&feed)?.or_now()) }
            },
        ),
        Access::Public,
        OperationSocket::new(policy()).subscriptions(2),
    ))
    .await;
    let mut client = server.connect().await;
    client.follow("watch", None).await;
    // The call lives as long as its events.
    client
        .send(json!({"id": "f", "op": "text", "input": 1}))
        .await;
    assert_eq!(client.next().await["error"]["code"], "duplicate_id");
    client.send(json!({"id": 2, "op": "watch"})).await;
    assert_eq!(client.next().await["error"]["code"], "already_following");
    client
        .send(json!({"id": 3, "op": "pick", "input": 0}))
        .await;
    assert_eq!(client.next().await["id"], 3);
    client
        .send(json!({"id": 4, "op": "pick", "input": 1}))
        .await;
    assert_eq!(
        client.next().await["error"]["code"],
        "too_many_subscriptions"
    );

    client.send(json!({"id": "f", "cancel": true})).await;
    let end = client.next().await;
    assert_eq!(end["end"]["code"], "cancelled", "{end}");
    until(|| one.feed.followers() == 0).await;
    one.add(5);
    client
        .send(json!({"id": 4, "op": "pick", "input": 1}))
        .await;
    assert_eq!(client.next().await["id"], 4);
    client.send(json!({"id": 4, "cancel": true})).await;
    assert_eq!(client.next().await["end"]["code"], "cancelled");
    assert_eq!(client.follow("watch", None).await["snapshot"], 5);
    // Cancelled before the reply: there is no subscription at all.
    let mut other = server.connect().await;
    other.send(json!({"id": 1, "op": "watch.gated"})).await;
    within(one.entered.notified()).await;
    other.send(json!({"id": 1, "cancel": true})).await;
    assert_eq!(other.next().await["error"]["code"], "request_cancelled");
    until(|| one.feed.followers() == 1).await;

    // A stream the application closes ends for everybody, now and later.
    one.add(6);
    one.feed.close("auction_over", "The auction is over.");
    assert_eq!(client.next().await["data"], 6);
    assert_eq!(client.next().await["end"]["code"], "auction_over");
    client.send(json!({"id": 9, "op": "watch"})).await;
    let refused = client.next().await;
    assert_eq!(refused["error"]["code"], "auction_over", "{refused}");
    server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_replies_and_events_share_the_connection() {
    const LENGTH: usize = 6 * 1024 * 1024;
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").replay(5_000, 4 << 20).open().unwrap());
    let server = Server::public(
        tally.operations(Access::Public),
        ConnectionPolicy {
            max_buffered_bytes: 32 * 1024 * 1024,
            ..policy()
        },
    )
    .await;
    let mut client = server.connect().await;
    client.follow("watch", None).await;
    client
        .send(json!({"id": "long", "op": "text", "input": LENGTH}))
        .await;
    // It is leaving and its unread rest exceeds the socket buffers.
    sleep(ms(300)).await;
    for n in 1..=1_000 {
        tally.add(n);
    }
    client
        .send(json!({"id": "short", "op": "text", "input": 1}))
        .await;
    let mut events = 0;
    let mut short_after = None;
    let long = loop {
        let message = client.next().await;
        match message["id"].as_str() {
            Some("long") => break message,
            Some("short") => short_after = Some(events),
            _ => events += 1,
        }
    };
    // Every event and the short reply overtook the rest of the long one.
    assert_eq!(events, 1_000);
    assert!(short_after.is_some());
    assert_eq!(long["result"].as_str().unwrap().len(), LENGTH);

    // Events that never pause do not keep replies of any length waiting.
    let stop = CancellationToken::new();
    let flood = {
        let (tally, stop) = (tally.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.is_cancelled() {
                tally.add(0);
                std::thread::sleep(Duration::from_micros(200));
            }
        })
    };
    client
        .send(json!({"id": "long", "op": "text", "input": 1_000_000}))
        .await;
    for n in 0..50 {
        client
            .send(json!({"id": n, "op": "text", "input": 1}))
            .await;
    }
    let mut replies = 0;
    within(async {
        while replies < 51 {
            replies += usize::from(client.next().await.get("id").is_some());
        }
    })
    .await;
    stop.cancel();
    flood.join().unwrap();
    server.stop().await.unwrap();
}

#[tokio::test]
async fn a_quiet_stream_is_not_an_idle_connection() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").open().unwrap());
    let server = Server::public(
        tally.operations(Access::Public),
        ConnectionPolicy {
            idle_timeout: ms(200),
            heartbeat_interval: ms(50),
            ..policy()
        },
    )
    .await;
    let mut client = server.connect().await;
    client.follow("watch", None).await;
    let reader = tokio::spawn(async move {
        let event = client.next().await;
        (client, event)
    });
    sleep(ms(700)).await;
    tally.add(1);
    let (mut client, event) = reader.await.unwrap();
    assert_eq!(event["data"], 1);
    client.send(json!({"id": "f", "cancel": true})).await;
    assert_eq!(client.next().await["end"]["code"], "cancelled");
    let started = Instant::now();
    client.close_code().await;
    assert!(started.elapsed() < Duration::from_secs(3));
    server.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_ends_streams_that_never_pause() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").open().unwrap());
    let server = Server::public(tally.operations(Access::Public), policy()).await;
    let mut client = server.connect().await;
    client.follow("watch", None).await;
    let mut events = TcpStream::connect(server.address).await.unwrap();
    events
        .write_all(b"GET /watch HTTP/1.1\r\nhost: tests\r\nx-user: ann\r\n\r\n")
        .await
        .unwrap();
    until(|| tally.feed.followers() == 2).await;
    let stop = CancellationToken::new();
    let flood = {
        let (tally, stop) = (tally.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.is_cancelled() {
                tally.add(1);
                std::thread::sleep(Duration::from_micros(100));
            }
        })
    };
    let read = tokio::spawn(async move {
        let mut text = Vec::new();
        within(events.read_to_end(&mut text)).await.unwrap();
        String::from_utf8(text).unwrap()
    });
    let follow = tokio::spawn(async move {
        loop {
            let message = client.next().await;
            if let Some(end) = message.get("end") {
                break (end["code"].clone(), client.close_code().await);
            }
        }
    });
    sleep(ms(100)).await;
    let started = Instant::now();
    server.stop().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    let (code, close) = follow.await.unwrap();
    assert_eq!(code, "shutting_down");
    assert_eq!(close, Some(CloseCode::Away));
    let text = read.await.unwrap();
    assert!(text.contains("event: end\n") && text.contains("\"shutting_down\""));
    stop.cancel();
    flood.join().unwrap();
    assert_eq!(tally.feed.followers(), 0);
}

#[tokio::test]
async fn a_snapshot_the_stream_outruns_is_refused_not_repeated_for_ever() {
    let hub = hub();
    let feed = hub.feed::<u64>("fast").replay(2, 1 << 20).open().unwrap();
    let reads = Arc::new(Mutex::new(0));
    let (source, count) = (feed.clone(), reads.clone());
    let running = Api::new("outrun")
        .operations(Operations::new().add_live(
            Operation::new("watch", Access::Public),
            move |call: Call, faster: Value| {
                let faster = faster == true;
                let (feed, count) = (source.clone(), count.clone());
                async move {
                    call.follow(&feed)?
                        .or_snapshot(|before| {
                            let first = {
                                let mut count = count.lock().unwrap();
                                *count += 1;
                                *count == 1
                            };
                            let feed = &feed;
                            async move {
                                if faster || first {
                                    (0..3).for_each(|n| drop(feed.publish(&n).unwrap()));
                                }
                                Ok((before, "state"))
                            }
                        })
                        .await
                }
            },
        ))
        .build()
        .await
        .unwrap();
    let operations = running.operations().unwrap();
    let follow = |faster: bool| operations.follow::<String, u64>("watch", None, faster, None);
    let followed = follow(false).await.unwrap();
    assert_eq!((followed.reply.seq, *reads.lock().unwrap()), (3, 2));
    let refused = follow(true).await.err().unwrap();
    assert_eq!(refused.code(), "snapshot_outrun");
    assert_eq!(*reads.lock().unwrap(), 4);
    drop(followed);
    assert_eq!(feed.followers(), 0);
}

struct Events {
    stream: BodyDataStream,
    text: String,
}

impl Events {
    fn new(response: Response) -> Self {
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["cache-control"], "no-store");
        Self {
            stream: response.into_body().into_data_stream(),
            text: String::new(),
        }
    }

    /// `(event, id, data)` of the next event; `None` at the end of the stream.
    async fn next(&mut self) -> Option<(String, String, Value)> {
        within(async {
            loop {
                if let Some((event, rest)) = self.text.split_once("\n\n") {
                    let mut fields = HashMap::new();
                    for line in event.lines().filter(|line| !line.starts_with(':')) {
                        let (name, value) = line.split_once(": ").unwrap();
                        assert!(fields.insert(name, value.to_owned()).is_none());
                    }
                    let mut take = |name| fields.remove(name).unwrap_or_default();
                    let event = (take("event"), take("id"), take("data"));
                    self.text = rest.to_owned();
                    if event.2.is_empty() {
                        continue;
                    }
                    return Some((event.0, event.1, serde_json::from_str(&event.2).unwrap()));
                }
                let bytes = self.stream.next().await?.unwrap();
                self.text.push_str(std::str::from_utf8(&bytes).unwrap());
            }
        })
        .await
    }
}

async fn get(running: &RunningApi, user: &str, after: Option<&str>) -> Response {
    let mut request = Request::get("/watch").header("x-user", user);
    if let Some(after) = after {
        request = request.header("last-event-id", after);
    }
    let request = request.body(Body::empty()).unwrap();
    within(running.router().oneshot(request)).await.unwrap()
}

#[tokio::test]
async fn a_browser_reconnects_with_the_id_it_saw_last() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").replay(4, 1 << 20).open().unwrap());
    let running = Api::new("sse")
        .authenticator(Header)
        .operations(tally.operations(Access::Authenticated))
        .build()
        .await
        .unwrap();
    tally.add(1);
    let mut events = Events::new(get(&running, "ann", None).await);
    let (name, id, reply) = events.next().await.unwrap();
    assert_eq!((name.as_str(), &id), ("followed", &position(&reply)));
    assert_eq!((&reply["snapshot"], &reply["seq"]), (&json!(1), &json!(1)));
    tally.add(2);
    let (name, last, event) = events.next().await.unwrap();
    assert_eq!((name.as_str(), &last), ("", &position(&event)));
    assert_eq!(event["data"], 2);
    drop(events);
    until(|| tally.feed.followers() == 0).await;

    for n in 3..=5 {
        tally.add(n);
    }
    let mut events = Events::new(get(&running, "ann", Some(&last)).await);
    let (_, id, reply) = events.next().await.unwrap();
    assert_eq!((&reply["resumed"], &id), (&json!(true), &last));
    for n in 3..=5 {
        assert_eq!(events.next().await.unwrap().2["data"], n);
    }
    tally.add(6);
    tally.add(7);
    // An outdated id is not an error: the browser could not recover from one.
    let mut late = Events::new(get(&running, "ben", Some(&last)).await);
    let (_, _, reply) = late.next().await.unwrap();
    assert_eq!(
        (&reply["reason"], &reply["snapshot"]),
        (&json!("too_old"), &json!(28))
    );

    // Removed access ends the stream, and reconnecting is refused for good.
    assert_eq!(tally.remove("ann"), 1);
    let (name, _, end) = events.next().await.unwrap();
    assert_eq!(
        (name.as_str(), &end["end"]["code"]),
        ("end", &json!("access_removed"))
    );
    assert!(events.next().await.is_none());
    let refused = get(&running, "ann", Some(&last)).await;
    assert_eq!(refused.status(), 403);
    assert_eq!(
        refused.headers()["content-type"],
        "application/problem+json"
    );
    drop(events);
    until(|| tally.feed.followers() == 1).await;
}

#[tokio::test(start_paused = true)]
async fn a_quiet_event_stream_shows_life_until_its_lifetime_ends() {
    let hub = hub();
    let feed = hub.feed::<u64>("quiet").open().unwrap();
    let running = Api::new("sse")
        .operations(Operations::new().add_live(
            Operation::new("watch", Access::Public).sse(
                "/watch",
                ConnectionPolicy {
                    heartbeat_interval: Duration::from_secs(10),
                    idle_timeout: Duration::from_secs(25),
                    max_lifetime: Some(Duration::from_secs(65)),
                    ..policy()
                },
            ),
            move |call: Call, ()| {
                let feed = feed.clone();
                async move { Ok(call.follow(&feed)?.or_now()) }
            },
        ))
        .build()
        .await
        .unwrap();
    let response = get(&running, "x", None).await;
    let started = Instant::now();
    let mut stream = response.into_body().into_data_stream();
    let mut text = String::new();
    while let Some(bytes) = stream.next().await {
        text.push_str(std::str::from_utf8(&bytes.unwrap()).unwrap());
    }
    assert_eq!(text.matches(": keep-alive\n\n").count(), 6, "{text}");
    assert!(text.ends_with("\n\n") && text.contains("connection_expired"));
    assert_eq!(started.elapsed().as_secs(), 65);
}

#[tokio::test]
async fn a_live_operation_runs_without_a_transport() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").open().unwrap());
    let running = Api::new("direct")
        .operations(tally.operations(Access::Public))
        .build()
        .await
        .unwrap();
    let operations = running.operations().unwrap();
    tally.add(1);
    let mut followed = operations
        .follow::<u64, u64>("watch", None, (), None)
        .await
        .unwrap();
    assert_eq!(followed.reply.snapshot, Some(1));
    let nothing = timeout(ms(20), followed.next()).await;
    assert!(nothing.is_err());
    tally.add(2);
    let event = within(followed.next()).await.unwrap();
    assert_eq!((event.after, event.seq, event.data), (1, 2, 2));
    let last = followed.position();
    drop(followed);
    tally.add(3);
    let mut followed = operations
        .follow::<u64, u64>("watch", None, (), Some(&last))
        .await
        .unwrap();
    assert!(followed.reply.resumed && followed.reply.snapshot.is_none());
    assert_eq!(within(followed.next()).await.unwrap().data, 3);
    tally.feed.close("over", "Over.");
    let ended: Ended = within(followed.next()).await.unwrap_err();
    assert_eq!(ended.code(), "over");
    assert_eq!(within(followed.next()).await.unwrap_err(), ended);

    let stale = operations
        .follow::<u64, u64>("text", None, 1, None)
        .await
        .err()
        .unwrap();
    assert_eq!(stale.code(), "no_events");
    let error = operations
        .call::<Value>("watch", None, ())
        .await
        .unwrap_err();
    assert_eq!(error.code(), "events_unsupported");
    let _ = Restart::TooOld;
}

/// Another message format, with or without events.
struct Tagged {
    events: bool,
}

impl Envelope for Tagged {
    fn read<'a>(&self, message: &'a str) -> ApiResult<Incoming<'a>> {
        JsonEnvelope.read(message)
    }
    fn reply(&self, reply: &Reply<'_>, frame: &mut Frame) -> Result<(), FrameError> {
        JsonEnvelope.reply(reply, frame)
    }
    fn notice(&self, error: &ApiError, frame: &mut Frame) -> Result<(), FrameError> {
        JsonEnvelope.notice(error, frame)
    }
    fn live(&self) -> Option<&dyn LiveEnvelope> {
        self.events.then_some(self)
    }
}

impl LiveEnvelope for Tagged {
    fn event(&self, event: &LiveEvent<'_>, frame: &mut Frame) -> Result<(), FrameError> {
        frame.text("[\"event\",")?;
        frame.json(&event.after)?;
        frame.text(",")?;
        frame.json(&event.seq)?;
        frame.text(",")?;
        frame.text(event.data)?;
        frame.text("]")
    }
    fn ended(&self, _: &str, ended: &Ended, frame: &mut Frame) -> Result<(), FrameError> {
        frame.json(&json!(["end", ended.code()]))
    }
}

#[tokio::test]
async fn another_message_format_carries_events_or_is_refused() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").open().unwrap());
    let build = |events| {
        api(
            tally.operations(Access::Public),
            Access::Public,
            OperationSocket::new(policy()).envelope(Tagged { events }),
        )
    };
    let error = build(false).check().unwrap_err().to_string();
    assert!(
        error.contains("operation watch.gated") && error.contains("envelope"),
        "{error}"
    );

    let server = Server::start(build(true)).await;
    let mut clients = [server.connect().await, server.connect().await];
    for client in &mut clients {
        client.follow("watch", None).await;
    }
    tally.add(7);
    for client in &mut clients {
        assert_eq!(client.next().await, json!(["event", 0, 1, 7]));
    }
    tally.feed.close("over", "Over.");
    for client in &mut clients {
        assert_eq!(client.next().await, json!(["end", "over"]));
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn contracts_describe_events() {
    let hub = hub();
    let tally = Tally::new(hub.feed("tally").open().unwrap());
    let api = api(
        tally.operations(Access::Public),
        Access::Public,
        OperationSocket::new(policy()),
    );
    let contracts = api.operation_contracts();
    let watch = contracts
        .iter()
        .find(|entry| entry.name == "watch")
        .unwrap();
    assert_eq!(watch.events.as_ref().unwrap()["type"], "integer");
    assert_eq!(
        json!(watch.transports),
        json!([
            {"kind": "sse", "path": "/watch"},
            {"kind": "websocket", "path": "/socket", "format": "json"},
        ])
    );
    let document = api.openapi().unwrap();
    let operations = &document["x-apikit-operations"];
    assert_eq!(operations["watch"]["events"]["type"], "integer");
    assert!(operations["text"].get("events").is_none());
    assert!(document["paths"]["/watch"]["get"].is_object());
}
