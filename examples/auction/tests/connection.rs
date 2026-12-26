//! What one connection may expect of the example, over a real WebSocket.
use apikit::core::CancellationToken;
use apikit_auction::{application, KEY};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::SocketAddr, time::Duration};
use tokio::net::{TcpListener, TcpStream};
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
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            address,
            stop,
            serving,
        }
    }

    async fn connect(&self) -> Client {
        let mut request = format!("ws://{}/live", self.address)
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("x-api-key", SECRET.parse().unwrap());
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
