//! Memory is counted as it is used: many connections and many calls beside
//! rare large messages, with a total that is never exceeded.
#![cfg(all(
    feature = "operations",
    feature = "websocket",
    feature = "sse",
    feature = "byte-streams"
))]
use apikit_rs::{
    auth::{
        bearer_token, AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext,
        PrincipalId, SubjectId,
    },
    axum::http::HeaderMap,
    core::{metrics::Metrics, CancellationToken, OperationContext},
    operations::{Call, Operation, OperationSocket, Operations, SignIn},
    prelude::*,
    realtime::{ConnectionPolicy, RealtimeCapacity},
    AppError, TenantId,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{protocol::frame::coding::CloseCode, Error, Message},
    WebSocketStream,
};

const MIB: usize = 1024 * 1024;
type Client = WebSocketStream<TcpStream>;

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded")
}

struct Server {
    address: SocketAddr,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), AppError>>,
    metrics: Metrics,
}

impl Server {
    async fn start(api: Api) -> Self {
        let metrics = Metrics::new(256).unwrap();
        let running = api.metrics(metrics.clone()).build().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            address,
            stop,
            serving,
            metrics,
        }
    }

    async fn connect(&self) -> Result<Client, u16> {
        let stream = TcpStream::connect(self.address).await.unwrap();
        let url = format!("ws://{}/socket", self.address);
        match within(client_async(url, stream)).await {
            Ok((client, _)) => Ok(client),
            Err(Error::Http(response)) => Err(response.status().as_u16()),
            Err(error) => panic!("{error}"),
        }
    }

    fn reached(&self, limit: &str) -> u64 {
        let name = format!("rt.limit {limit}");
        let snapshot = self.metrics.snapshot();
        let limit = snapshot.operations.iter().find(|item| item.name == name);
        limit.unwrap().completed
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }
}

fn endpoint(path: &str, success: u16) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, success)
}

fn calls(socket: OperationSocket) -> Api {
    let operations = Operations::new()
        .add(Operation::new("length", Access::Public), length)
        .add(Operation::new("text", Access::Public), text)
        .add(Operation::new("wait", Access::Public), wait);
    Api::new("memory")
        .operations(operations)
        .operation_socket(endpoint("/socket", 101), socket)
}

async fn length(_: Call, input: Value) -> ApiResult<usize> {
    Ok(input.as_str().unwrap().len())
}

async fn text(_: Call, length: Value) -> ApiResult<String> {
    Ok("t".repeat(length.as_u64().unwrap() as usize))
}

async fn wait(_: Call, milliseconds: Value) -> ApiResult<Value> {
    sleep(Duration::from_millis(milliseconds.as_u64().unwrap())).await;
    Ok(milliseconds)
}

async fn call(client: &mut Client, id: usize, op: &str, input: Value) {
    let text = json!({"id": id, "op": op, "input": input}).to_string();
    within(client.send(Message::Text(text.into())))
        .await
        .unwrap();
}

/// The next message; the pieces of a long reply only by their length.
async fn next(client: &mut Client) -> Value {
    let mut pieces = 0;
    within(async {
        loop {
            let Message::Text(text) = client.next().await.unwrap().unwrap() else {
                continue;
            };
            let Some((header, piece)) = text.split_once('\n') else {
                return serde_json::from_str(&text).unwrap();
            };
            pieces += piece.len();
            let mut header: Value = serde_json::from_str(header).unwrap();
            if header["part"] == "last" {
                header["length"] = json!(pieces);
                return header;
            }
        }
    })
    .await
}

#[tokio::test]
async fn a_default_server_takes_every_connection_its_defaults_name() {
    let server = Server::start(calls(OperationSocket::new(ConnectionPolicy::default()))).await;
    let mut clients = Vec::new();
    for index in 0..ConnectionPolicy::default().max_connections {
        match server.connect().await {
            Ok(client) => clients.push(client),
            Err(status) => panic!("connection {} was refused with {status}", index + 1),
        }
    }
    assert_eq!(server.connect().await.err(), Some(503));
    // The operator learns which limit it was.
    assert_eq!(server.reached("route_connections"), 1);
    assert_eq!(server.reached("memory"), 0);
    for client in &mut clients {
        call(client, 1, "length", json!("abc")).await;
        assert_eq!(next(client).await["result"], 3);
    }
    clients.pop();
    within(async {
        while server.connect().await.is_err() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    drop(clients);
    server.stop().await;
}

#[tokio::test]
async fn a_default_server_takes_as_many_event_streams() {
    let api = Api::new("events").sse::<Value, _, _>(
        endpoint("/events", 200),
        ConnectionPolicy::default(),
        |_, connection| async move {
            connection.send(json!("first")).await?;
            connection.context().cancelled().await;
            Ok(())
        },
    );
    let server = Server::start(api).await;
    let mut streams = Vec::new();
    for index in 0..ConnectionPolicy::default().max_connections {
        let mut stream = TcpStream::connect(server.address).await.unwrap();
        stream
            .write_all(b"GET /events HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0; 12];
        within(stream.read_exact(&mut head)).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 200", "stream {}", index + 1);
        streams.push(stream);
    }
    drop(streams);
    server.stop().await;
}

#[tokio::test]
async fn many_calls_and_rare_large_messages_fit_one_connection() {
    let socket = OperationSocket::new(ConnectionPolicy {
        queue_capacity: 64,
        max_message_bytes: 16 * MIB,
        max_buffered_bytes: 64 * MIB,
        ..ConnectionPolicy::default()
    });
    let server = Server::start(calls(socket)).await;
    let mut client = server.connect().await.unwrap();
    for id in 0..64 {
        call(&mut client, id, "wait", json!(300)).await;
    }
    call(&mut client, 64, "wait", json!(0)).await;
    assert_eq!(
        next(&mut client).await["error"]["code"],
        "connection_capacity_exceeded"
    );
    for _ in 0..64 {
        assert_eq!(next(&mut client).await["result"], 300);
    }
    let large = "x".repeat(15 * MIB);
    call(&mut client, 1, "length", json!(large)).await;
    assert_eq!(next(&mut client).await["result"], 15 * MIB);
    call(&mut client, 2, "text", json!(15 * MIB)).await;
    assert!(next(&mut client).await["length"].as_u64().unwrap() > 15 * MIB as u64);
    drop(client);
    server.stop().await;
}

/// Room for one large message at a time: everybody gets a turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn large_messages_beyond_the_total_wait_for_each_other() {
    let policy = ConnectionPolicy {
        max_message_bytes: 2 * MIB,
        max_buffered_bytes: 5 * MIB,
        ..ConnectionPolicy::default()
    };
    let api = calls(OperationSocket::new(policy)).realtime_capacity(RealtimeCapacity {
        max_buffered_bytes: 32 * MIB,
        max_buffered_bytes_per_tenant: 32 * MIB,
        ..RealtimeCapacity::default()
    });
    let server = Arc::new(Server::start(api).await);
    // First: one that comes while the memory is full is refused.
    let mut connected = Vec::new();
    for _ in 0..24 {
        connected.push(server.connect().await.unwrap());
    }
    let clients: Vec<_> = connected
        .into_iter()
        .map(|mut client| {
            tokio::spawn(async move {
                let large = "x".repeat(2 * MIB - 100);
                for id in 0..4 {
                    call(&mut client, id, "length", json!(large)).await;
                    assert_eq!(next(&mut client).await["result"], large.len());
                    call(&mut client, id, "text", json!(2 * MIB)).await;
                    assert!(next(&mut client).await["length"].as_u64().unwrap() > 0);
                }
            })
        })
        .collect();
    for client in clients {
        within(client).await.unwrap();
    }
    assert!(server.reached("tenant_memory") > 0, "nobody had to wait");
    Arc::into_inner(server).unwrap().stop().await;
}

#[tokio::test]
async fn memory_that_stays_in_use_ends_the_waiting_connection_with_try_again() {
    let policy = ConnectionPolicy {
        max_message_bytes: MIB,
        max_buffered_bytes: 5 * MIB,
        send_timeout: Duration::from_secs(1),
        ..ConnectionPolicy::default()
    };
    let api = calls(OperationSocket::new(ConnectionPolicy {
        send_timeout: Duration::from_millis(300),
        ..policy.clone()
    }))
    .websocket_binary(
        endpoint("/keep", 101),
        ConnectionPolicy {
            max_buffered_bytes: 27 * MIB,
            ..policy
        },
        |_, mut connection| async move {
            let mut kept = Vec::new();
            while let Some(bytes) = connection.recv().await? {
                kept.push(bytes);
                connection.send(vec![1_u8].into()).await?;
            }
            Ok(())
        },
    )
    .realtime_capacity(RealtimeCapacity {
        max_buffered_bytes: 28 * MIB,
        max_buffered_bytes_per_tenant: 28 * MIB,
        ..RealtimeCapacity::default()
    });
    let server = Server::start(api).await;
    let stream = TcpStream::connect(server.address).await.unwrap();
    let url = format!("ws://{}/keep", server.address);
    let (mut keeper, _) = client_async(url, stream).await.unwrap();
    // Less than one message more is left free.
    for length in [MIB; 26].into_iter().chain([MIB / 4; 3]) {
        let bytes = Message::Binary(vec![7; length].into());
        within(keeper.send(bytes)).await.unwrap();
        while !matches!(
            within(keeper.next()).await.unwrap().unwrap(),
            Message::Binary(_)
        ) {}
    }
    let mut client = server.connect().await.unwrap();
    // Small calls need nothing from the shared memory.
    call(&mut client, 1, "length", json!("abc")).await;
    assert_eq!(next(&mut client).await["result"], 3);
    let text = json!({"id": 2, "op": "length", "input": "x".repeat(MIB - 100)}).to_string();
    let _ = client.send(Message::Text(text.into())).await;
    let code = within(async {
        loop {
            match client.next().await {
                Some(Ok(Message::Close(frame))) => return frame.map(|frame| frame.code),
                Some(Ok(_)) => {}
                _ => return None,
            }
        }
    })
    .await;
    // The rest of the message may have been answered with a reset instead.
    assert!(matches!(code, None | Some(CloseCode::Again)), "{code:?}");
    assert!(server.reached("tenant_memory") > 0);
    drop(keeper);
    // Everything the keeper held is free again.
    let mut client = within(async {
        loop {
            let mut client = server.connect().await.unwrap();
            let text = json!({"id": 3, "op": "length", "input": "x".repeat(MIB - 100)});
            let _ = client.send(Message::Text(text.to_string().into())).await;
            if let Some(Ok(Message::Text(_))) = client.next().await {
                return client;
            }
        }
    })
    .await;
    client.close(None).await.unwrap();
    server.stop().await;
}

/// A token is a tenant and padding.
struct Tenants;

#[async_trait::async_trait]
impl Authenticator for Tenants {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let (tenant, _) = bearer_token(headers)?.split_once('.').unwrap();
        PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("tests").unwrap(),
                SubjectId::new("someone").unwrap(),
            ),
            Some(TenantId::new(tenant).unwrap()),
            [],
            [],
            AuthenticationMethod::Custom,
            None,
        )
        .map_err(|_| AuthenticationError::InvalidCredentials)
    }
}

#[tokio::test]
async fn a_caller_who_signs_in_counts_for_their_own_tenant() {
    let operations = Operations::new()
        .add(Operation::new("open", Access::Authenticated), length)
        .add(Operation::new("length", Access::Public), length);
    let policy = ConnectionPolicy {
        max_message_bytes: MIB,
        ..ConnectionPolicy::default()
    };
    let api = Api::new("tenants")
        .authenticator(Tenants)
        .operations(operations)
        .operation_socket(
            endpoint("/socket", 101),
            OperationSocket::new(policy).sign_in(SignIn::new("open", |token: String| token)),
        )
        .realtime_capacity(RealtimeCapacity {
            max_connections_per_tenant: 2,
            max_active_tenants: 2,
            ..RealtimeCapacity::default()
        });
    let server = Server::start(api).await;
    // The token is long enough to be charged, and more is right behind it.
    let sign_in = |tenant: &str| json!(format!("{tenant}.{}", "p".repeat(4000)));
    let (first, second) = (sign_in("a"), sign_in("b"));
    let open = async |token: &Value| {
        let mut client = within(async {
            loop {
                match server.connect().await {
                    Ok(client) => return client,
                    Err(status) => assert_eq!(status, 503),
                }
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
        call(&mut client, 1, "open", token.clone()).await;
        call(&mut client, 2, "length", json!("x".repeat(MIB / 2))).await;
        let reply = next(&mut client).await;
        if reply.get("error").is_none() {
            assert_eq!(next(&mut client).await["result"], MIB / 2);
        }
        (client, reply)
    };
    for _ in 0..3 {
        let (one, reply) = open(&first).await;
        assert_eq!(reply["result"], 4002, "{reply}");
        // More strangers in turn than may be connected at once: whoever signed
        // in is no longer counted as one.
        let (two, reply) = open(&first).await;
        assert_eq!(reply["result"], 4002, "{reply}");
        let (_, reply) = open(&first).await;
        assert_eq!(reply["error"]["code"], "realtime_capacity");
        let (other, reply) = open(&second).await;
        assert_eq!(reply["result"], 4002, "the place of the strangers is free");
        drop((one, two, other));
        // Everything is given back, to whom it was taken from.
        within(async {
            loop {
                let (_client, reply) = open(&first).await;
                if reply.get("error").is_none() {
                    return;
                }
            }
        })
        .await;
    }
    assert!(server.reached("tenant_connections") > 0);
    assert_eq!(server.reached("memory"), 0);
    server.stop().await;
}

#[test]
fn limits_that_contradict_each_other_are_named_before_the_start() {
    let refused = |policy: ConnectionPolicy, capacity: RealtimeCapacity| {
        let api = calls(OperationSocket::new(policy)).realtime_capacity(capacity);
        api.check().unwrap_err().to_string()
    };
    let error = refused(
        ConnectionPolicy {
            max_connections: 20_000,
            ..ConnectionPolicy::default()
        },
        RealtimeCapacity {
            max_connections: 20_000,
            ..RealtimeCapacity::default()
        },
    );
    assert!(error.contains("20000 connections need"), "{error}");
    let error = refused(
        ConnectionPolicy::default(),
        RealtimeCapacity {
            max_buffered_bytes_per_tenant: MIB,
            ..RealtimeCapacity::default()
        },
    );
    assert!(error.contains("max_buffered_bytes_per_tenant"), "{error}");
}
