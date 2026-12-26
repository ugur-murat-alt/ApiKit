//! Every way into an application tells the same about where a caller is.
#![cfg(all(feature = "operations", feature = "websocket"))]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::{self, http::HeaderMap},
    core::{CancellationToken, ClientAddress, ClientInfo, OperationContext},
    operations::{Call, Operation, OperationSocket, Operations, SignIn},
    prelude::*,
    realtime::ConnectionPolicy,
    FromScope, RunningApi, TrustedProxies,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, Message},
    WebSocketStream,
};

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded test")
}

fn told(client: Option<&ClientInfo>) -> Value {
    let Some(client) = client else {
        return json!("nothing");
    };
    let kind = match client.address() {
        ClientAddress::Direct(_) => "direct",
        ClientAddress::Forwarded(_) => "forwarded",
        ClientAddress::Unknown => "unknown",
    };
    json!([
        client.peer().ip().to_string(),
        kind,
        client.address().to_string(),
        client.user_agent()
    ])
}

/// Notes what it is told about each caller it verifies.
#[derive(Clone, Default)]
struct Door(Arc<Mutex<Vec<Value>>>);

#[async_trait::async_trait]
impl Authenticator for Door {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
    async fn authenticate(
        &self,
        _: &HeaderMap,
        context: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let client = context.client().map(|client| &**client);
        self.0.lock().unwrap().push(told(client));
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

async fn application(door: &Door, proxies: Option<TrustedProxies>) -> RunningApi {
    let tell = |call: Call| {
        let context = call.context().client().map(|client| &**client);
        let connection = call.connection().and_then(|it| it.client());
        assert_eq!(context, connection);
        told(context)
    };
    let mut api = Api::new("clients")
        .authenticator(door.clone())
        .route(
            Endpoint::new(HttpMethod::Get, "/private", Access::Authenticated, 200),
            |FromScope(context): FromScope<OperationContext>| async move {
                axum::Json(told(context.client().map(|client| &**client)))
            },
        )
        .operations(
            Operations::new()
                .add(
                    Operation::new("open", Access::Authenticated),
                    move |call: Call, _: Open| std::future::ready(Ok(tell(call))),
                )
                .add(
                    Operation::new("where", Access::Authenticated),
                    move |call: Call, (): ()| std::future::ready(Ok(tell(call))),
                )
                .add(
                    Operation::new("devices", Access::Authenticated),
                    |call: Call, (): ()| async move {
                        let open = call.state().connections().list();
                        let mut clients: Vec<_> = open.iter().map(|it| told(it.client())).collect();
                        clients.sort_by_key(Value::to_string);
                        Ok(clients)
                    },
                ),
        )
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            OperationSocket::new(ConnectionPolicy::default())
                .sign_in(SignIn::new("open", |open: Open| open.token).or_headers()),
        );
    if let Some(proxies) = proxies {
        api = api.client_info(proxies);
    }
    api.build().await.unwrap()
}

struct Client(WebSocketStream<TcpStream>);

impl Client {
    async fn connect(address: SocketAddr, headers: &[(&'static str, &str)]) -> Self {
        let mut request = format!("ws://{address}/socket")
            .into_client_request()
            .unwrap();
        for (name, value) in headers {
            request.headers_mut().append(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(address).await.unwrap();
        Self(within(client_async(request, stream)).await.unwrap().0)
    }

    async fn ask(&mut self, op: &str, input: Value) -> Value {
        let call = json!({"id": 1, "op": op, "input": input}).to_string();
        self.0.send(Message::Text(call.into())).await.unwrap();
        within(async {
            loop {
                if let Message::Text(text) = self.0.next().await.unwrap().unwrap() {
                    let reply: Value = serde_json::from_str(&text).unwrap();
                    break reply["result"].clone();
                }
            }
        })
        .await
    }
}

async fn get(address: SocketAddr, headers: &[(&'static str, &str)]) -> Value {
    let mut stream = TcpStream::connect(address).await.unwrap();
    let mut request = "GET /private HTTP/1.1\r\nhost: x\r\nconnection: close\r\n".to_owned();
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    within(stream.read_to_string(&mut response)).await.unwrap();
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

/// What HTTP, a credential in the handshake and one in the first message tell.
async fn everywhere(address: SocketAddr, door: &Door, headers: &[(&'static str, &str)]) -> Value {
    let expected = get(address, headers).await;
    let mut with_header = headers.to_vec();
    with_header.push(("authorization", "Bearer x"));
    let mut known = Client::connect(address, &with_header).await;
    assert_eq!(known.ask("where", json!(null)).await, expected);
    let mut browser = Client::connect(address, headers).await;
    assert_eq!(browser.ask("open", json!({"token": "x"})).await, expected);
    assert_eq!(browser.ask("where", json!(null)).await, expected);
    let seen = std::mem::take(&mut *door.0.lock().unwrap());
    assert_eq!(seen, vec![expected.clone(); 3], "the authenticator");
    assert_eq!(
        browser.ask("devices", json!(null)).await,
        json!([expected, expected])
    );
    expected
}

async fn served(proxies: Option<TrustedProxies>) -> (SocketAddr, Door, CancellationToken) {
    let door = Door::default();
    let running = application(&door, proxies).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let token = stop.clone();
    tokio::spawn(async move {
        let _ = running.serve_listener_with_shutdown(listener, token).await;
    });
    (address, door, stop)
}

const AGENT: (&str, &str) = ("user-agent", "chat/1.0");
const CLAIM: (&str, &str) = ("x-forwarded-for", "203.0.113.9");

#[tokio::test]
async fn every_way_in_tells_the_same() {
    // Nobody is trusted: a claim makes the caller unknown, never somebody else.
    let (address, door, stop) = served(Some(TrustedProxies::none())).await;
    assert_eq!(
        everywhere(address, &door, &[AGENT]).await,
        json!(["127.0.0.1", "direct", "127.0.0.1", "chat/1.0"])
    );
    // Its connections end first; they are not part of the next list.
    stop.cancel();
    let (address, door, stop) = served(Some(TrustedProxies::none())).await;
    assert_eq!(
        everywhere(address, &door, &[CLAIM]).await,
        json!(["127.0.0.1", "unknown", "unknown", null])
    );
    stop.cancel();
    // A proxy whose word counts, behind which the client invented an address.
    let proxies = TrustedProxies::new(["127.0.0.0/8"]).unwrap();
    let (address, door, stop) = served(Some(proxies)).await;
    assert_eq!(
        everywhere(address, &door, &[("x-forwarded-for", "127.0.0.1"), CLAIM]).await,
        json!(["127.0.0.1", "forwarded", "203.0.113.9", null])
    );
    stop.cancel();
}

#[tokio::test]
async fn nothing_is_told_unless_asked_for() {
    let (address, door, stop) = served(None).await;
    assert_eq!(
        everywhere(address, &door, &[AGENT, CLAIM]).await,
        json!("nothing")
    );
    stop.cancel();
}

#[tokio::test]
async fn a_program_that_serves_the_router_itself_can_tell_too() {
    for tells in [true, false] {
        let door = Door::default();
        let running = application(&door, Some(TrustedProxies::none())).await;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = running.router();
        let serving = tokio::spawn(async move {
            if tells {
                let service = router.into_make_service_with_connect_info::<SocketAddr>();
                axum::serve(listener, service).await
            } else {
                axum::serve(listener, router).await
            }
        });
        let expected = if tells {
            json!(["127.0.0.1", "direct", "127.0.0.1", null])
        } else {
            json!("nothing")
        };
        assert_eq!(everywhere(address, &door, &[]).await, expected);
        serving.abort();
        let _ = serving.await;
        let _ = running.shutdown().await;
    }
}
