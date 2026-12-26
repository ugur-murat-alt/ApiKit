//! Access that is taken away while connections are open or being made.
#![cfg(all(feature = "live", feature = "websocket", feature = "sse"))]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::{
        body::Body,
        http::{HeaderMap, Request},
        Router,
    },
    core::{CancellationToken, OperationContext},
    live::{Feed, Live, LiveLimits},
    operations::{Call, Operation, OperationSocket, Operations, SignIn},
    prelude::*,
    realtime::{ConnectionError, ConnectionPolicy, Connections},
    AppError,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Notify,
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, protocol::frame::coding::CloseCode, Error, Message},
    WebSocketStream,
};
use tower::ServiceExt;

const CODE: &str = "account_closed";
const DETAIL: &str = "Your account was closed.";
type Client = WebSocketStream<TcpStream>;

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded test")
}

/// The accounts, as the authenticator and the application see them.
#[derive(Default)]
struct Accounts {
    closed: Mutex<HashSet<String>>,
    /// `slow` callers wait here after their account was looked up.
    looked_up: Notify,
    go_on: Notify,
    /// Of `wait`: started and dropped.
    waiting: AtomicUsize,
    /// Why the handlers of the plain connections ended.
    ended: Mutex<Vec<ConnectionError>>,
}

struct Verifier(Arc<Accounts>);

#[async_trait::async_trait]
impl Authenticator for Verifier {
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
        let name = headers["x-user"].to_str().unwrap();
        let closed = self.0.closed.lock().unwrap().contains(name);
        if name.starts_with("slow") {
            self.0.looked_up.notify_one();
            self.0.go_on.notified().await;
        } else {
            tokio::task::yield_now().await;
        }
        if closed {
            return Err(AuthenticationError::InvalidCredentials);
        }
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

struct Server {
    address: SocketAddr,
    accounts: Arc<Accounts>,
    feed: Feed<Value>,
    connections: Connections,
    router: Router,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), AppError>>,
}

struct Left(Arc<Accounts>);

impl Drop for Left {
    fn drop(&mut self) {
        self.0.waiting.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Server {
    async fn start() -> Self {
        let accounts = Arc::<Accounts>::default();
        let feed = Live::new(LiveLimits::default())
            .feed::<Value>("news")
            .replay(100_000, 8 << 20)
            .open()
            .unwrap();
        let get = |path: &str, access, status| Endpoint::new(HttpMethod::Get, path, access, status);
        let (followed, waits) = (feed.clone(), accounts.clone());
        let operations = Operations::new()
            .add(
                Operation::new("open", Access::Authenticated),
                |_, _: Value| async { Ok(()) },
            )
            .add(
                Operation::new("echo", Access::Authenticated),
                |_, input: Value| async move { Ok(input) },
            )
            .add(
                Operation::new("wait", Access::Authenticated),
                move |_: Call, (): ()| {
                    let waits = waits.clone();
                    async move {
                        waits.waiting.fetch_add(1, Ordering::SeqCst);
                        let _left = Left(waits);
                        std::future::pending::<ApiResult<()>>().await
                    }
                },
            )
            .add_live(
                Operation::new("news", Access::Authenticated)
                    .sse("/news", ConnectionPolicy::default()),
                move |call: Call, ()| {
                    let feed = followed.clone();
                    async move { Ok(call.follow(&feed)?.or_now()) }
                },
            );
        let socket = || OperationSocket::new(ConnectionPolicy::default());
        let (plain, events) = (accounts.clone(), accounts.clone());
        let api = Api::new("accounts")
            .authenticator(Verifier(accounts.clone()))
            .operations(operations)
            .operation_socket(get("/calls", Access::Authenticated, 101), socket())
            .operation_socket(
                get("/browser", Access::Public, 101),
                socket().sign_in(SignIn::new("open", |name: String| name)),
            )
            .websocket::<Value, Value, _, _>(
                get("/plain", Access::Authenticated, 101),
                ConnectionPolicy::default(),
                move |_, mut connection| {
                    let ended = End(plain.clone(), connection.context().clone());
                    async move {
                        let _ended = ended;
                        while let Some(message) = connection.recv().await? {
                            connection.send(message).await?;
                        }
                        Ok(())
                    }
                },
            )
            .sse::<Value, _, _>(
                get("/events", Access::Authenticated, 200),
                ConnectionPolicy::default(),
                move |_, connection| {
                    let ended = End(events.clone(), connection.context().clone());
                    async move {
                        let _ended = ended;
                        connection.send(json!("first")).await?;
                        std::future::pending().await
                    }
                },
            );
        let running = api.build().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        Self {
            address,
            accounts,
            feed,
            connections: running.connections().clone(),
            router: running.router(),
            serving: tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone())),
            stop,
        }
    }

    async fn connect(&self, path: &str, user: &str) -> Result<Client, (u16, Value)> {
        let mut request = format!("ws://{}{path}", self.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("x-user", user.parse().unwrap());
        let stream = TcpStream::connect(self.address).await.unwrap();
        match within(client_async(request, stream)).await {
            Ok((client, _)) => Ok(client),
            Err(Error::Http(response)) => {
                let body = response.body().as_deref().unwrap_or_default();
                let body = serde_json::from_slice(body).unwrap_or_default();
                Err((response.status().as_u16(), body))
            }
            Err(error) => panic!("{error}"),
        }
    }

    async fn events(&self, path: &str, user: &str) -> apikit_rs::axum::body::BodyDataStream {
        let request = Request::get(path).header("x-user", user);
        let request = request.body(Body::empty()).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        response.into_body().into_data_stream()
    }

    fn close(&self, user: &str) -> usize {
        self.accounts.closed.lock().unwrap().insert(user.into());
        self.end(user)
    }

    fn end(&self, user: &str) -> usize {
        let user = user.to_owned();
        self.connections.end_where(CODE, DETAIL, move |connection| {
            connection
                .principal()
                .is_some_and(|caller| caller.subject().as_str() == user)
        })
    }

    async fn stop(self) {
        drop(self.router);
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
        assert_eq!(self.connections.count(), 0);
    }
}

/// Says why a connection ended once its handler is gone.
struct End(Arc<Accounts>, apikit_rs::realtime::ConnectionContext);

impl Drop for End {
    fn drop(&mut self) {
        if let Err(error) = self.1.check() {
            self.0.ended.lock().unwrap().push(error);
        }
    }
}

async fn send(client: &mut Client, message: Value) {
    within(client.send(Message::Text(message.to_string().into())))
        .await
        .unwrap();
}

async fn next(client: &mut Client) -> Value {
    within(async {
        loop {
            if let Message::Text(text) = client.next().await.unwrap().unwrap() {
                return serde_json::from_str(&text).unwrap();
            }
        }
    })
    .await
}

/// Everything that still arrives, then the reason of the end.
async fn rest(client: &mut Client) -> (Vec<Value>, Option<(CloseCode, String)>) {
    let mut messages = Vec::new();
    let end = within(async {
        loop {
            match client.next().await {
                Some(Ok(Message::Text(text))) => {
                    messages.push(serde_json::from_str(&text).unwrap());
                }
                Some(Ok(Message::Close(frame))) => {
                    return frame.map(|frame| (frame.code, frame.reason.to_string()));
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => return None,
            }
        }
    })
    .await;
    (messages, end)
}

async fn text(mut events: apikit_rs::axum::body::BodyDataStream) -> String {
    within(async {
        let mut text = String::new();
        while let Some(Ok(bytes)) = events.next().await {
            text.push_str(std::str::from_utf8(&bytes).unwrap());
        }
        text
    })
    .await
}

fn closed() -> Option<(CloseCode, String)> {
    Some((CloseCode::Policy, CODE.into()))
}

#[tokio::test]
async fn every_kind_of_connection_ends_with_the_reason_and_others_stay() {
    let server = Server::start().await;
    let mut ada = Vec::new();
    let mut eve = Vec::new();
    for path in ["/calls", "/plain", "/browser"] {
        for (user, clients) in [("ada", &mut ada), ("eve", &mut eve)] {
            let mut client = server.connect(path, user).await.unwrap();
            if path == "/browser" {
                send(&mut client, json!({"id": 1, "op": "open", "input": user})).await;
                assert_eq!(next(&mut client).await["id"], 1);
            }
            clients.push(client);
        }
    }
    // Somebody nobody knows yet is not picked, whatever is asked.
    let mut unknown = server.connect("/browser", "ada").await.unwrap();
    send(&mut ada[0], json!({"id": 7, "op": "wait"})).await;
    let mut news = server.events("/news", "ada").await;
    let mut events = server.events("/events", "ada").await;
    let mut others = server.events("/news", "eve").await;
    for stream in [&mut news, &mut events, &mut others] {
        within(stream.next()).await.unwrap().unwrap();
    }
    within(async {
        while server.accounts.waiting.load(Ordering::SeqCst) == 0 {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    assert_eq!(server.connections.count(), 9);

    assert_eq!(server.close("ada"), 5);
    assert_eq!(server.end("ada"), 0, "each is ended once");
    for client in &mut ada {
        assert_eq!(rest(client).await, (vec![], closed()));
    }
    let news = text(news).await;
    assert!(news.starts_with("event: end\n"), "{news}");
    assert!(news.contains(CODE) && news.contains(DETAIL), "{news}");
    assert_eq!(text(events).await, "");
    within(async {
        while server.accounts.waiting.load(Ordering::SeqCst) > 0
            || server.accounts.ended.lock().unwrap().len() < 2
        {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    let reason = ConnectionError::Revoked {
        code: CODE,
        detail: DETAIL,
    };
    assert_eq!(*server.accounts.ended.lock().unwrap(), [reason, reason]);

    assert_eq!(server.connect("/calls", "ada").await.err().unwrap().0, 401);
    send(&mut unknown, json!({"id": 1, "op": "open", "input": "eve"})).await;
    assert_eq!(next(&mut unknown).await["id"], 1);
    send(&mut eve[0], json!({"id": 2, "op": "echo", "input": 2})).await;
    assert_eq!(next(&mut eve[0]).await["result"], 2);
    send(&mut eve[1], json!("still here")).await;
    assert_eq!(next(&mut eve[1]).await, "still here");
    server.feed.publish(&json!("news")).unwrap();
    within(others.next()).await.unwrap().unwrap();
    drop((eve, unknown, others));
    server.stop().await;
}

/// The connections are as busy as can be when they are ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_is_published_after_the_end_is_not_sent() {
    let server = Server::start().await;
    for round in 0..150 {
        let mut client = server.connect("/calls", "ada").await.unwrap();
        send(&mut client, json!({"id": 1, "op": "news"})).await;
        assert_eq!(next(&mut client).await["id"], 1);
        let mut events = server.events("/news", "ada").await;
        within(events.next()).await.unwrap().unwrap();
        let reading = tokio::spawn(async move { rest(&mut client).await });
        let streaming = tokio::spawn(text(events));
        for _ in 0..200 {
            server.feed.publish(&json!("before")).unwrap();
        }
        assert_eq!(server.end("ada"), 2);
        for _ in 0..200 {
            server.feed.publish(&json!("after")).unwrap();
        }
        let (messages, end) = reading.await.unwrap();
        assert_eq!(end, closed(), "round {round}");
        assert!(
            messages.iter().all(|event| event["data"] == "before"),
            "round {round}"
        );
        let streamed = streaming.await.unwrap();
        assert!(!streamed.contains("after"), "round {round}");
        assert!(streamed.contains(CODE), "round {round}");
    }
    server.stop().await;
}

#[tokio::test]
async fn an_end_reaches_callers_who_are_just_being_verified() {
    let server = Server::start().await;
    let hold = async |path: &'static str| {
        let connecting = async {
            let mut client = server.connect(path, "slow").await?;
            if path == "/browser" {
                send(&mut client, json!({"id": 1, "op": "open", "input": "slow"})).await;
            }
            Ok::<_, (u16, Value)>(client)
        };
        let ending = async {
            // The account was found open, and closed before that was used.
            within(server.accounts.looked_up.notified()).await;
            assert_eq!(server.end("slow"), 0, "not open yet");
            // Opened again: whoever is verified from now on is welcome.
            server.accounts.go_on.notify_one();
        };
        tokio::join!(connecting, ending).0
    };
    for path in ["/calls", "/plain"] {
        let (status, body) = hold(path).await.err().unwrap();
        assert_eq!((status, &body["code"]), (403, &json!(CODE)), "{body}");
        assert_eq!(body["detail"], DETAIL);
    }
    let mut client = hold("/browser").await.unwrap();
    let (messages, end) = rest(&mut client).await;
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["id"], 1);
    assert_eq!(messages[0]["error"]["status"], 403);
    assert_eq!(messages[0]["error"]["code"], CODE);
    assert_eq!(end, closed());

    // It does not reach those who are verified later.
    server.accounts.go_on.notify_one();
    let mut later = server.connect("/calls", "slow").await.unwrap();
    send(&mut later, json!({"id": 2, "op": "echo", "input": 2})).await;
    assert_eq!(next(&mut later).await["result"], 2);
    drop(later);
    server.stop().await;
}

/// Close an account at every possible moment of a connection being made.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn no_connection_survives_the_closing_of_its_account() {
    let server = Arc::new(Server::start().await);
    let mut met = [0; 2];
    for round in 0..60 {
        let user = format!("user-{round}");
        let connecting = (0..12).map(|index| {
            let (server, user) = (server.clone(), user.clone());
            tokio::spawn(async move {
                sleep(Duration::from_micros(index * 90)).await;
                let path = ["/calls", "/browser", "/plain"][index as usize % 3];
                let Ok(mut client) = server.connect(path, &user).await else {
                    return false;
                };
                if path == "/browser" {
                    send(&mut client, json!({"id": 1, "op": "open", "input": user})).await;
                }
                // Would wait for ever on a connection that survived.
                rest(&mut client).await;
                true
            })
        });
        let connecting: Vec<_> = connecting.collect();
        sleep(Duration::from_micros(round * 25)).await;
        server.close(&user);
        for connected in connecting {
            met[usize::from(within(connected).await.unwrap())] += 1;
        }
    }
    assert!(met[0] > 0 && met[1] > 0, "both sides were met: {met:?}");
    Arc::into_inner(server).unwrap().stop().await;
}
