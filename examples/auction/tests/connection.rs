//! What one connection may expect of the example, over a real WebSocket.
use apikit::core::CancellationToken;
use apikit_auction::{application, run, KEY};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, Message},
    WebSocketStream,
};

const SECRET: &str = "a-key-for-the-connection-tests-0123456789";

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .expect("bounded")
}

struct Server {
    address: SocketAddr,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), apikit::AppError>>,
}

impl Server {
    async fn start() -> Self {
        // Every test sets the same value.
        std::env::set_var(KEY, SECRET);
        let running = application().build().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(run(running, listener, stop.clone()));
        Self {
            address,
            stop,
            serving,
        }
    }

    async fn connect(&self) -> Client {
        self.connect_to("live", Some(SECRET)).await
    }

    async fn connect_to(&self, path: &str, key: Option<&str>) -> Client {
        let mut request = format!("ws://{}/{path}", self.address)
            .into_client_request()
            .unwrap();
        if let Some(key) = key {
            let key = key.parse().unwrap();
            request.headers_mut().insert("x-api-key", key);
        }
        let stream = TcpStream::connect(self.address).await.unwrap();
        Client(within(client_async(request, stream)).await.unwrap().0)
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }
}

struct Client(WebSocketStream<TcpStream>);

impl Client {
    async fn send(&mut self, message: Value) {
        within(self.0.send(Message::Text(message.to_string().into())))
            .await
            .unwrap();
    }

    async fn next(&mut self) -> Value {
        within(async {
            loop {
                if let Message::Text(text) = self.0.next().await.unwrap().unwrap() {
                    return serde_json::from_str(&text).unwrap();
                }
            }
        })
        .await
    }
}

/// The house's own page, the operations and the sockets answer to the same names.
#[tokio::test]
async fn only_the_names_of_this_server_are_answered() {
    let server = Server::start().await;
    for (path, marker) in [("/", "<h1>Auction"), ("/lots", "clock"), ("/none", "404")] {
        for (host, foreign) in [("localhost", false), ("auction.evil.example", true)] {
            let mut stream = TcpStream::connect(server.address).await.unwrap();
            let request =
                format!("GET {path} HTTP/1.1\r\nhost: {host}\r\nconnection: close\r\n\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = String::new();
            within(stream.read_to_string(&mut answer)).await.unwrap();
            assert_eq!(answer.contains(marker), !foreign, "{answer}");
            assert_eq!(answer.starts_with("HTTP/1.1 421"), foreign, "{answer}");
        }
    }
    let mut request = "ws://auction.evil.example/browser"
        .into_client_request()
        .unwrap();
    request.headers_mut().remove("origin");
    let stream = TcpStream::connect(server.address).await.unwrap();
    let refused = within(client_async(request, stream)).await.err();
    assert!(refused.unwrap().to_string().contains("421"));
    // With somebody connected the end takes no longer than it must.
    let client = server.connect().await;
    server.stop().await;
    drop(client);
}

/// The key travels in the first message, and the bids right behind it.
#[tokio::test]
async fn a_browser_says_who_it_is_in_its_first_message() {
    let server = Server::start().await;
    let bid = json!({"id": 2, "op": "lots.bid", "input": {"lot": "clock", "amount": 1100}});
    let open = |key: &str| json!({"id": 1, "op": "session.open", "input": {"key": key}});
    let wrong = "b".repeat(40);
    for first in [bid.clone(), open(&wrong)] {
        let mut stranger = server.connect_to("browser", None).await;
        stranger.send(first).await;
        stranger.send(bid.clone()).await;
        assert_eq!(stranger.next().await["error"]["status"], 401);
    }
    let mut browser = server.connect_to("browser", None).await;
    browser.send(open(SECRET)).await;
    browser.send(bid).await;
    assert_eq!(browser.next().await["result"], "example-bidder");
    let reply = browser.next().await;
    assert_eq!(reply["result"]["leader"], "example-bidder", "{reply}");
    drop(browser);
    server.stop().await;
}

/// Whoever holds the leaked key is out at once, not only at the next request.
#[tokio::test]
async fn a_revoked_key_ends_its_connections_and_opens_no_more() {
    let server = Server::start().await;
    let mut thief = server.connect().await;
    thief.send(json!({"id": 1, "op": "lots.follow"})).await;
    assert_eq!(thief.next().await["id"], 1);
    let mut owner = server.connect_to("browser", None).await;
    let open = json!({"id": 1, "op": "session.open", "input": {"key": SECRET}});
    owner.send(open.clone()).await;
    owner.next().await;
    owner.send(json!({"id": 2, "op": "key.revoke"})).await;
    for client in [&mut owner, &mut thief] {
        let reason = within(async {
            loop {
                match client.0.next().await.unwrap().unwrap() {
                    Message::Close(frame) => return frame.unwrap().reason,
                    Message::Text(text) => panic!("{text}"),
                    _ => {}
                }
            }
        });
        assert_eq!(reason.await, "key_revoked");
    }
    let mut again = server.connect_to("browser", None).await;
    again.send(open).await;
    assert_eq!(again.next().await["error"]["status"], 401);
    drop((again, owner, thief));
    server.stop().await;
}

/// Each bid is higher than the one before. If any overtook another, the lower
/// one would be refused as too low.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bids_sent_without_waiting_are_made_in_that_order() {
    let server = Server::start().await;
    let mut client = server.connect().await;
    for id in 1..=30 {
        let bid = json!({"lot": "clock", "amount": 1000 + id});
        client
            .send(json!({"id": id, "op": "lots.bid", "input": bid}))
            .await;
    }
    for _ in 1..=30 {
        let reply = client.next().await;
        let id = reply["id"].as_u64().unwrap();
        assert_eq!(reply["result"]["price"], 1000 + id, "{reply}");
    }
    drop(client);
    server.stop().await;
}
