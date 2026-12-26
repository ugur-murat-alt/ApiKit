//! What members of a chat may expect, over real WebSockets.
use apikit::core::CancellationToken;
use apikit_chat::{application, MEMBERS};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::SocketAddr, time::Duration};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, Message},
    WebSocketStream,
};

fn key(name: &str) -> String {
    format!("the-key-of-{name}-for-these-tests-0123456789")
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), work)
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
        // Every test sets the same values.
        for (name, variable) in MEMBERS {
            std::env::set_var(variable, key(name));
        }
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

    async fn connect(&self, headers: &[(&'static str, String)]) -> Member {
        let url = format!("ws://{}/chat", self.address);
        let mut request = url.into_client_request().unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(self.address).await.unwrap();
        Member(within(client_async(request, stream)).await.unwrap().0)
    }

    async fn member(&self, name: &str) -> Member {
        self.connect(&[("x-api-key", key(name))]).await
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }
}

struct Member(WebSocketStream<TcpStream>);

impl Member {
    async fn call(&mut self, id: usize, op: &str, input: Value) {
        let message = json!({"id": id, "op": op, "input": input}).to_string();
        within(self.0.send(Message::Text(message.into())))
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

    async fn ask(&mut self, op: &str, input: Value) -> Value {
        self.call(0, op, input).await;
        let reply = self.next().await;
        assert_eq!(reply["id"], 0, "{reply}");
        reply["result"].clone()
    }

    async fn closed(&mut self) -> (u16, String) {
        within(async {
            loop {
                if let Message::Close(frame) = self.0.next().await.unwrap().unwrap() {
                    let frame = frame.unwrap();
                    return (frame.code.into(), frame.reason.to_string());
                }
            }
        })
        .await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn everybody_hears_one_order_and_the_speaker_before_the_answer() {
    let server = Server::start().await;
    let mut ada = server.member("ada").await;
    // A page of the web application signs in with its first message.
    let page = [("origin", "https://chat.example".to_owned())];
    let mut bob = server.connect(&page).await;
    assert_eq!(
        bob.ask("session.open", json!({"key": key("bob")})).await,
        "bob"
    );
    for member in [&mut ada, &mut bob] {
        assert_eq!(member.ask("garden/join", json!(null)).await, 0);
    }
    assert_eq!(ada.ask("rooms.list", json!(null)).await, json!(["garden"]));
    // Both talk at once and nobody waits for an answer.
    for id in 1..=30 {
        ada.call(id, "garden/say", json!({"text": format!("a{id}")}))
            .await;
        bob.call(id, "garden/say", json!({"text": format!("b{id}")}))
            .await;
    }
    let mut heard = Vec::new();
    for (name, member) in [("ada", &mut ada), ("bob", &mut bob)] {
        let (mut all, mut mine, mut answers) = (Vec::new(), Vec::new(), 0);
        while all.len() < 60 || answers < 30 {
            let message = member.next().await;
            if message["said"].is_string() {
                if message["from"] == name {
                    mine.push(message["number"].clone());
                }
                all.push(message);
            } else {
                // The answer to words the speaker has just heard.
                answers += 1;
                assert_eq!(message["id"], answers);
                assert_eq!(message["result"]["number"], mine[answers - 1]);
            }
        }
        heard.push(all);
    }
    assert_eq!(heard[0], heard[1]);
    drop((ada, bob));
    server.stop().await;
}

#[tokio::test]
async fn a_room_is_closed_although_the_member_left() {
    let server = Server::start().await;
    let mut ada = server.member("ada").await;
    ada.ask("attic/join", json!(null)).await;
    ada.call(1, "attic/close", json!(null)).await;
    // Heard by the server for sure before the connection goes.
    assert_eq!(ada.ask("rooms.list", json!(null)).await, json!(["attic"]));
    drop(ada);
    let mut bob = server.member("bob").await;
    within(async {
        while bob.ask("rooms.list", json!(null)).await != json!([]) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    bob.call(1, "attic/say", json!({"text": "anybody?"})).await;
    assert_eq!(bob.next().await["error"]["code"], "unknown_room");
    drop(bob);
    server.stop().await;
}

#[tokio::test]
async fn a_member_who_does_not_listen_misses_typing_and_then_has_to_come_again() {
    let server = Server::start().await;
    let mut ada = server.member("ada").await;
    let mut bob = server.member("bob").await;
    for member in [&mut ada, &mut bob] {
        member.ask("hall/join", json!(null)).await;
    }
    // Bob stops reading. More than the window is on its way to him soon.
    let long = "x".repeat(2_000);
    for id in 1..=40 {
        ada.call(id, "hall/say", json!({"text": long})).await;
        ada.next().await;
        ada.next().await;
    }
    for id in 1..=300 {
        ada.call(id, "hall/typing", json!(null)).await;
        ada.next().await;
        ada.next().await;
    }
    // Every word, and typing once: the rest was replaced while it waited.
    let (mut said, mut typing) = (0, 0);
    while said < 40 || typing == 0 {
        let message = bob.next().await;
        said += usize::from(message["said"].is_string());
        typing += usize::from(message["typing"].is_string());
    }
    assert_eq!((said, typing), (40, 1));
    // Too many words are not collected for him.
    for id in 1..=300 {
        ada.call(id, "hall/say", json!({"text": long})).await;
        ada.next().await;
        ada.next().await;
    }
    assert_eq!(bob.closed().await, (4008, "too far behind".into()));
    let mut stranger = server.connect(&[]).await;
    stranger
        .call(1, "hall/say", json!({"text": "let me in"}))
        .await;
    assert_eq!(stranger.closed().await, (4001, "sign in again".into()));
    drop(ada);
    server.stop().await;
}
