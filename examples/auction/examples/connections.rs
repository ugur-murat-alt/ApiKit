//! How many connections the unchanged example accepts, and what they cost.
//!
//! The server runs in a process of its own with every setting at its default.
//! Its resident memory is read while the connections are idle, and again after
//! each of them has bid with a long, invalid lot name.
use futures_util::{SinkExt, StreamExt};
use std::{
    io::{BufRead, BufReader},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, Message},
    WebSocketStream,
};

const MOST: usize = 2000;
const KEY: &str = "a-key-for-this-measurement-only-0123456789";

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn serve() {
    let running = apikit_auction::application().build().await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!("{}", listener.local_addr().unwrap());
    let stop = apikit::core::CancellationToken::new();
    running
        .serve_listener_with_shutdown(listener, stop)
        .await
        .unwrap();
}

fn resident_kib(process: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{process}/status")).unwrap();
    let line = status.lines().find(|line| line.starts_with("VmRSS:"));
    let number = line.and_then(|line| line.split_whitespace().nth(1));
    number.unwrap().parse().unwrap()
}

async fn ask(client: &mut WebSocketStream<TcpStream>, bytes: usize) {
    let lot = "x".repeat(bytes);
    let call = format!(r#"{{"id":1,"op":"lots.outbid","input":{{"lot":"{lot}","price":1}}}}"#);
    client.send(Message::Text(call.into())).await.unwrap();
    while !matches!(client.next().await.unwrap().unwrap(), Message::Text(_)) {}
}

#[tokio::main]
async fn main() {
    if std::env::args().nth(1).as_deref() == Some("serve") {
        return serve().await;
    }
    let mut server = Command::new(std::env::current_exe().unwrap())
        .arg("serve")
        .env(apikit_auction::KEY, KEY)
        .stdout(Stdio::piped())
        .spawn()
        .map(Server)
        .unwrap();
    let mut address = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut address)
        .unwrap();
    let address = address.trim();
    let before = resident_kib(server.0.id());
    let mut clients = Vec::new();
    let refusal = loop {
        let stream = TcpStream::connect(address).await.unwrap();
        let mut request = format!("ws://{address}/live")
            .into_client_request()
            .unwrap();
        request
            .headers_mut()
            .insert("x-api-key", KEY.parse().unwrap());
        match client_async(request, stream).await {
            Ok((client, _)) => clients.push(client),
            Err(error) => break error.to_string(),
        }
        if clients.len() == MOST {
            break "none".into();
        }
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let count = clients.len() as u64;
    let idle = resident_kib(server.0.id());
    println!("accepted {count}, then: {refusal}");
    println!("resident before the first: {before} KiB");
    println!(
        "idle: {idle} KiB, {} KiB per connection",
        (idle - before) / count
    );
    for client in &mut clients {
        ask(client, 15_000).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let used = resident_kib(server.0.id());
    println!(
        "after a message of 15 KB each: {used} KiB, {} KiB per connection",
        (used - before) / count
    );
}
