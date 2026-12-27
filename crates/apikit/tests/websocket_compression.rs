//! `permessage-deflate` as a client sees it. The client here reads and writes
//! frames by itself, so it knows what was compressed and how it was cut.
#![cfg(all(feature = "websocket-compression", feature = "live"))]
use apikit_rs::{
    auth::{
        bearer_token, AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext,
        PrincipalId, SubjectId,
    },
    axum::http::HeaderMap,
    core::{CancellationToken, OperationContext},
    live::{Feed, Live, LiveLimits},
    operations::{
        Call, EncodedText, Operation, OperationSocket, Operations, Outgoing, Relay, RelayStart,
        RelayedCall, SignIn,
    },
    prelude::*,
    realtime::{Compression, ConnectionPolicy, Connections, RealtimeCapacity},
    AppError,
};
use flate2::{Compress, Decompress, FlushCompress, FlushDecompress};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    net::SocketAddr,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const BROWSER: &str = "permessage-deflate; client_max_window_bits";
const TOKEN: &str = "a-token-of-the-compression-tests";
const MIB: usize = 1024 * 1024;

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded test")
}

struct Server {
    address: SocketAddr,
    connections: Connections,
    stop: CancellationToken,
    serving: tokio::task::JoinHandle<Result<(), AppError>>,
}

impl Server {
    async fn start(api: Api) -> Self {
        let running = api.build().await.unwrap();
        let connections = running.connections().clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            address,
            connections,
            stop,
            serving,
        }
    }

    async fn upgrade(&self, offer: Option<&str>) -> Result<Client, String> {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        let offer = offer.map_or_else(String::new, |offer| {
            format!("Sec-WebSocket-Extensions: {offer}\r\n")
        });
        let request = format!(
            "GET /socket HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{offer}\r\n",
            self.address
        );
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            head.push(within(stream.read_u8()).await.unwrap().into());
        }
        if !head.starts_with("HTTP/1.1 101") {
            return Err(head);
        }
        let answer = head.lines().find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("sec-websocket-extensions")
                .then(|| value.to_owned())
        });
        Ok(Client { stream, answer })
    }

    async fn connect(&self, offer: Option<&str>) -> Client {
        self.upgrade(offer).await.unwrap()
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }
}

struct Seen {
    text: String,
    compressed: bool,
    /// The payload of each frame.
    frames: Vec<Vec<u8>>,
}

impl Seen {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap()
    }

    fn bytes(&self) -> usize {
        self.frames.iter().map(Vec::len).sum()
    }
}

struct Client {
    stream: TcpStream,
    /// What the server agreed to.
    answer: Option<String>,
}

fn deflated(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + 100);
    Compress::new(flate2::Compression::new(6), false)
        .compress_vec(text.as_bytes(), &mut bytes, FlushCompress::Sync)
        .unwrap();
    bytes.truncate(bytes.len() - 4);
    bytes
}

impl Client {
    async fn frame(&mut self, first: u8, payload: &[u8]) {
        let mut bytes = vec![first];
        match payload.len() {
            short @ 0..=125 => bytes.push(0x80 | short as u8),
            middle @ 126..=0xffff => {
                bytes.push(0x80 | 126);
                bytes.extend((middle as u16).to_be_bytes());
            }
            long => {
                bytes.push(0x80 | 127);
                bytes.extend((long as u64).to_be_bytes());
            }
        }
        let mask = [1, 2, 3, 4];
        bytes.extend(mask);
        bytes.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
        // The server may have closed already.
        let _ = within(self.stream.write_all(&bytes)).await;
    }

    async fn send(&mut self, message: Value) {
        self.frame(0x81, message.to_string().as_bytes()).await;
    }

    async fn send_compressed(&mut self, message: Value) {
        self.frame(0xc1, &deflated(&message.to_string())).await;
    }

    async fn call(&mut self, id: usize, op: &str, input: Value) {
        self.send(json!({"id": id, "op": op, "input": input})).await;
    }

    async fn read_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        within(async {
            let first = self.stream.read_u8().await.ok()?;
            let length = match self.stream.read_u8().await.ok()? {
                126 => self.stream.read_u16().await.ok()?.into(),
                127 => self.stream.read_u64().await.ok()?,
                short => u64::from(short),
            };
            let mut payload = vec![0; length as usize];
            self.stream.read_exact(&mut payload).await.ok()?;
            Some((first, payload))
        })
        .await
    }

    /// The next message, or the code of the close.
    async fn next(&mut self) -> Result<Seen, Option<u16>> {
        let (mut frames, mut compressed) = (Vec::new(), false);
        loop {
            let Some((first, payload)) = self.read_frame().await else {
                return Err(None);
            };
            match first & 0x7f {
                0x01 | 0x41 if frames.is_empty() => compressed = first & 0x40 != 0,
                // The mark is only on the first frame.
                0x00 if !frames.is_empty() => {}
                0x08 => {
                    let code = payload
                        .get(..2)
                        .map(|it| u16::from_be_bytes([it[0], it[1]]));
                    self.frame(0x88, &payload).await;
                    return Err(code);
                }
                0x09 => {
                    self.frame(0x8a, &payload).await;
                    continue;
                }
                other => panic!("a frame that begins with {other:#x}"),
            }
            frames.push(payload);
            if first & 0x80 != 0 {
                break;
            }
        }
        let mut bytes = frames.concat();
        if compressed {
            bytes.extend([0, 0, 0xff, 0xff]);
            let mut text = Vec::with_capacity(8 * MIB);
            Decompress::new(false)
                .decompress_vec(&bytes, &mut text, FlushDecompress::Sync)
                .unwrap();
            bytes = text;
        }
        Ok(Seen {
            text: String::from_utf8(bytes).unwrap(),
            compressed,
            frames,
        })
    }

    async fn seen(&mut self) -> Seen {
        match self.next().await {
            Ok(seen) => seen,
            Err(code) => panic!("closed with {code:?}"),
        }
    }

    async fn code(&mut self) -> Option<u16> {
        loop {
            if let Err(code) = self.next().await {
                return code;
            }
        }
    }
}

fn long(bytes: usize) -> String {
    let words = (0..).map(|number| format!("word {number} "));
    let mut text: String = words.take(bytes / 6 + 1).collect();
    text.truncate(bytes);
    text
}

/// Letters that compress to about four fifths, so that much has to be sent.
fn noise(bytes: usize) -> String {
    let mut state = 7_u64;
    std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        char::from(b'#' + (state >> 20) as u8 % 56)
    })
    .take(bytes)
    .collect()
}

fn public(name: &str) -> Operation {
    Operation::new(name, Access::Public)
}

fn number(input: &Value) -> usize {
    input.as_u64().unwrap() as usize
}

async fn text(_: Call, length: Value) -> ApiResult<String> {
    Ok(long(number(&length)))
}

async fn noisy(_: Call, length: Value) -> ApiResult<String> {
    Ok(noise(number(&length)))
}

async fn length(_: Call, text: Value) -> ApiResult<usize> {
    Ok(text.as_str().unwrap().len())
}

fn operations() -> Operations {
    Operations::new()
        .add(public("text").compressed(), text)
        .add(public("noise").compressed(), noisy)
        .add(public("plain"), text)
        .add(public("length").compressed(), length)
        .add(
            public("fail").compressed(),
            |_: Call, length: Value| async move {
                let error = ApiError::new(StatusCode::CONFLICT, "failed", "It failed.");
                Err::<(), _>(error.with_data(json!(long(number(&length)))))
            },
        )
}

fn socket(policy: ConnectionPolicy) -> OperationSocket {
    OperationSocket::new(policy).compression(Compression::default())
}

fn api(operations: Operations, socket: OperationSocket) -> Api {
    Api::new("compression")
        .operations(operations)
        .operation_socket(
            Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
            socket,
        )
}

#[tokio::test]
async fn only_what_the_application_named_is_compressed_and_only_for_who_agreed() {
    let server = Server::start(api(operations(), socket(ConnectionPolicy::default()))).await;
    let mut browser = server.connect(Some(BROWSER)).await;
    assert_eq!(
        browser.answer.as_deref(),
        Some("permessage-deflate; server_no_context_takeover; client_no_context_takeover")
    );
    for offer in [
        None,
        Some("x-unknown"),
        Some("permessage-deflate; server_max_window_bits=9"),
    ] {
        let mut other = server.connect(offer).await;
        assert_eq!(other.answer, None);
        other.call(1, "text", json!(5000)).await;
        let reply = other.seen().await;
        assert!(!reply.compressed);
        assert_eq!(reply.json()["result"], long(5000));
        // Without the agreement a compressed message breaks the protocol.
        other.send_compressed(json!({"id": 1, "op": "text"})).await;
        assert_eq!(other.code().await, Some(1008));
    }
    for (op, length, compressed) in [
        ("text", 5000, true),
        ("text", 100, false),
        ("plain", 5000, false),
    ] {
        browser.call(1, op, json!(length)).await;
        let reply = browser.seen().await;
        assert_eq!(reply.compressed, compressed, "{op} {length}");
        assert_eq!(reply.bytes() < reply.text.len(), compressed);
        assert_eq!(reply.json(), json!({"id": 1, "result": long(length)}));
    }
    browser.call(1, "fail", json!(5000)).await;
    let reply = browser.seen().await;
    assert!(!reply.compressed);
    assert_eq!(reply.json()["error"]["code"], "failed");
    // What the client compresses is its own choice, message by message.
    for id in 0..3 {
        let call = json!({"id": id, "op": "length", "input": long(id * 20_000)});
        match id {
            0 => browser.send(call).await,
            _ => browser.send_compressed(call).await,
        }
        assert_eq!(browser.seen().await.json()["result"], id * 20_000);
    }
    server.stop().await;
}

/// Every piece of a long reply is a message of its own, and other replies go
/// between them.
#[tokio::test]
async fn a_long_reply_is_compressed_piece_by_piece() {
    let policy = ConnectionPolicy {
        max_message_bytes: 2 * MIB,
        max_buffered_bytes: 8 * MIB,
        ..ConnectionPolicy::default()
    };
    let server = Server::start(api(operations(), socket(policy))).await;
    let mut client = server.connect(Some(BROWSER)).await;
    for (op, share) in [("text", 2), ("noise", 1)] {
        client.call(1, op, json!(MIB)).await;
        client.call(2, op, json!(10)).await;
        let (mut whole, mut wire, mut between) = (String::new(), 0, false);
        loop {
            let seen = client.seen().await;
            let Some((header, piece)) = seen.text.split_once('\n') else {
                assert_eq!(seen.json()["id"], 2);
                between = true;
                continue;
            };
            assert!(seen.compressed || piece.len() < 1024);
            whole.push_str(piece);
            wire += seen.bytes();
            let header: Value = serde_json::from_str(header).unwrap();
            if header["part"] == "last" {
                break;
            }
        }
        assert!(between, "the short reply waited for the long one");
        let expected = if op == "text" { long(MIB) } else { noise(MIB) };
        let reply: Value = serde_json::from_str(&whole).unwrap();
        assert!(reply["result"] == expected);
        assert!(wire * share < whole.len(), "{op}: {wire} bytes");
    }
    server.stop().await;
}

fn feed(max_event_bytes: usize) -> Feed<String> {
    Live::new(LiveLimits::default())
        .feed::<String>("news")
        .max_event_bytes(max_event_bytes)
        .replay(16, 32 * MIB)
        .compressed()
        .open()
        .unwrap()
}

fn following(feed: &Feed<String>) -> Operations {
    let feed = feed.clone();
    Operations::new().add_live(public("follow"), move |call: Call, (): ()| {
        let feed = feed.clone();
        async move {
            call.follow(&feed)?
                .or_snapshot(|_| async { Ok((feed.position(), ())) })
                .await
        }
    })
}

#[tokio::test]
async fn followers_get_the_same_event_in_the_form_they_agreed_to() {
    let policy = ConnectionPolicy {
        max_message_bytes: 2 * MIB,
        ..ConnectionPolicy::default()
    };
    let feed = feed(MIB + 1000);
    let server = Server::start(api(following(&feed), socket(policy))).await;
    let mut clients = Vec::new();
    for offer in [Some(BROWSER), None, Some("permessage-deflate"), None] {
        let mut client = server.connect(offer).await;
        client.call(7, "follow", json!(null)).await;
        let reply = client.seen().await.json();
        assert!(reply.get("error").is_none(), "{reply}");
        clients.push(client);
    }
    for length in [10, 3000, 32 * 1024, 200_000, MIB] {
        feed.publish(&long(length)).unwrap();
        let mut seen = Vec::new();
        for client in &mut clients {
            seen.push(client.seen().await);
        }
        let expected = length > 1024;
        for (index, seen) in seen.iter().enumerate() {
            assert_eq!(seen.compressed, expected && index % 2 == 0, "{length}");
            assert!(seen.text.contains(&long(length)));
        }
        let ids = |seen: &Seen| (seen.json()["id"].clone(), seen.text.len());
        assert_eq!(ids(&seen[0]), ids(&seen[1]));
        // Nothing depends on the connection, or on who came first.
        assert_eq!(seen[0].frames.concat(), seen[2].frames.concat());
    }
    drop(clients);
    server.stop().await;
}

/// Tells everybody who calls what it was given at the start.
struct Board {
    texts: Vec<EncodedText>,
    queue: VecDeque<Outgoing>,
}

impl Relay for Board {
    fn call(&mut self, call: RelayedCall, input: &str) {
        self.queue
            .extend(self.texts.iter().cloned().map(Outgoing::message));
        let failed = || ApiError::new(StatusCode::CONFLICT, "failed", long(3000));
        self.queue.push_back(match input {
            "\"plain\"" => call.answer(Ok(long(3000))),
            "\"fail\"" => call.compressed().answer::<()>(Err(failed())),
            "\"encoded\"" => {
                let id = call.id().parse::<u64>().unwrap();
                let text = json!({"id": id, "error": long(3000)}).to_string();
                call.answer_encoded(EncodedText::from(text).compressed(), Err(failed()))
            }
            _ => call.compressed().answer(Ok(long(3000))),
        });
    }

    fn poll_next(&mut self, _: &mut Context<'_>) -> Poll<Outgoing> {
        self.queue.pop_front().map_or(Poll::Pending, Poll::Ready)
    }
}

#[tokio::test]
async fn a_relay_decides_for_each_message() {
    let words = |marker: &str, length| {
        let text = json!({"event": marker, "words": long(length)});
        EncodedText::from(text.to_string())
    };
    let texts = vec![
        words("compressed", 100_000).compressed(),
        words("plain", 5000),
        words("short", 100).compressed(),
    ];
    assert_eq!(texts[0], words("compressed", 100_000));
    let socket = socket(ConnectionPolicy::default());
    let relay = move |_: &RelayStart<'_>| Board {
        texts: texts.clone(),
        queue: VecDeque::new(),
    };
    let server = Server::start(api(operations(), socket.relay(public("board"), relay))).await;
    let mut wire = Vec::new();
    for offer in [Some(BROWSER), Some("permessage-deflate"), None] {
        let mut client = server.connect(offer).await;
        for (id, input, compressed) in [
            (1, "all", true),
            (2, "plain", false),
            (3, "fail", false),
            (4, "encoded", false),
        ] {
            client.call(id, "any.name", json!(input)).await;
            let shared = client.seen().await;
            assert_eq!(shared.compressed, offer.is_some());
            assert_eq!(shared.json()["words"], long(100_000));
            if offer.is_some() {
                wire.push(shared.frames.concat());
            }
            for event in ["plain", "short"] {
                let seen = client.seen().await;
                assert_eq!(seen.json()["event"], event);
                assert!(!seen.compressed);
            }
            let answer = client.seen().await;
            assert_eq!(answer.json()["id"], id);
            assert_eq!(answer.compressed, compressed && offer.is_some());
        }
    }
    assert!(wire.iter().all(|bytes| *bytes == wire[0]));
    server.stop().await;
}

/// A client that asks whether the server is alive learns it before a large event
/// is complete.
#[tokio::test]
async fn pongs_go_between_the_frames_of_a_large_compressed_event() {
    let policy = ConnectionPolicy {
        max_message_bytes: 8 * MIB,
        max_buffered_bytes: 16 * MIB,
        ..ConnectionPolicy::default()
    };
    let feed = feed(7 * MIB);
    let server = Server::start(api(following(&feed), socket(policy))).await;
    let mut client = server.connect(Some(BROWSER)).await;
    client.call(1, "follow", json!(null)).await;
    let reply = client.seen().await.json();
    assert!(reply.get("error").is_none(), "{reply}");
    // More than the kernel buffers, so most of it is still in the server.
    let event = noise(6 * MIB);
    feed.publish(&event).unwrap();
    let (first, _) = client.read_frame().await.unwrap();
    assert_eq!(first, 0x41);
    client.frame(0x89, b"there?").await;
    let mut before = 1;
    loop {
        match client.read_frame().await.unwrap() {
            (0x00, _) => before += 1,
            (0x8a, payload) => {
                assert_eq!(payload, b"there?");
                break;
            }
            (first, _) => panic!("{first:#x} instead of a pong"),
        }
    }
    let mut after = 0;
    while client.read_frame().await.unwrap().0 == 0 {
        after += 1;
    }
    assert!(before > 1 && after > 1, "{before} {after}");
    feed.publish(&event).unwrap();
    assert!(client.seen().await.text.contains(&event));
    drop(client);
    server.stop().await;
}

#[tokio::test]
async fn whoever_loses_access_gets_no_more_of_a_large_message_and_the_others_all_of_it() {
    let policy = ConnectionPolicy {
        max_message_bytes: 8 * MIB,
        max_buffered_bytes: 16 * MIB,
        ..ConnectionPolicy::default()
    };
    let feed = feed(7 * MIB);
    let server = Server::start(api(following(&feed), socket(policy))).await;
    let mut leaves = server.connect(Some(BROWSER)).await;
    let id = server.connections.list()[0].request_id().to_owned();
    let mut stays = server.connect(Some(BROWSER)).await;
    for client in [&mut leaves, &mut stays] {
        client.call(1, "follow", json!(null)).await;
        client.seen().await;
    }
    let event = noise(6 * MIB);
    feed.publish(&event).unwrap();
    // It has compressed the first pieces, which the other one sends as well.
    assert_eq!(leaves.read_frame().await.unwrap().0, 0x41);
    let ended = server
        .connections
        .end_where("access_revoked", "", move |it| it.request_id() == id);
    assert_eq!(ended, 1);
    // Not one frame ends the message.
    let mut pieces = 1;
    let code = loop {
        match leaves.read_frame().await.unwrap() {
            (0x00, _) => pieces += 1,
            (0x88, payload) => break u16::from_be_bytes([payload[0], payload[1]]),
            (first, _) => panic!("{first:#x} after {pieces}"),
        }
    };
    assert_eq!(code, 1008);
    let seen = stays.seen().await;
    assert!(seen.compressed && seen.text.contains(&event));
    assert!(pieces < seen.frames.len(), "{pieces}");
    feed.publish(&long(5000)).unwrap();
    assert!(stays.seen().await.text.contains(&long(5000)));
    drop((leaves, stays));
    server.stop().await;
}

/// The first byte and the payload of each.
type Frames<'a> = &'a [(u8, &'a [u8])];

fn bomb(megabytes: usize) -> Vec<u8> {
    let text = format!(
        "{{\"id\":1,\"op\":\"length\",\"input\":\"{}\"}}",
        " ".repeat(megabytes * MIB)
    );
    deflated(&text)
}

/// The capacity has room for the largest message of one connection and little
/// more. After everything here the next connection still finds all of it.
#[tokio::test]
async fn hostile_messages_end_their_connection_and_give_everything_back() {
    let policy = ConnectionPolicy {
        max_message_bytes: 200_000,
        max_buffered_bytes: 250_000,
        max_connections: 4,
        send_timeout: Duration::from_secs(2),
        ..ConnectionPolicy::default()
    };
    let limit = 3 * MIB;
    let api = api(operations(), socket(policy)).realtime_capacity(RealtimeCapacity {
        max_buffered_bytes: limit,
        max_buffered_bytes_per_tenant: limit,
        ..RealtimeCapacity::default()
    });
    let server = Server::start(api).await;
    let whole = deflated(&json!({"id": 1, "op": "length", "input": long(150_000)}).to_string());
    let (half, rest) = whole.split_at(whole.len() / 2);
    let bomb = bomb(100);
    let cases: [(&str, Frames<'_>, u16); 8] = [
        ("a bomb", &[(0xc1, &bomb)], 1009),
        ("no DEFLATE", &[(0xc1, b"\xff\xff\xff\xff")], 1008),
        ("cut off", &[(0xc1, half)], 1008),
        ("nothing", &[(0xc1, b"")], 1008),
        ("marked twice", &[(0x41, half), (0xc0, rest)], 1008),
        ("one in another", &[(0x41, half), (0xc1, &whole)], 1008),
        ("a marked ping", &[(0xc9, b"ping")], 1008),
        ("compressed bytes", &[(0xc2, &whole)], 1007),
    ];
    for round in 0..3 {
        for (name, frames, expected) in cases {
            let mut client = server.connect(Some(BROWSER)).await;
            for (first, payload) in frames {
                client.frame(*first, payload).await;
            }
            assert_eq!(client.code().await, Some(expected), "{round}: {name}");
        }
        // Gone in the middle of a message.
        let mut client = server.connect(Some(BROWSER)).await;
        client.frame(0x41, half).await;
        drop(client);
    }
    // Several at once, none of which can have its memory at the same time.
    let mut clients = Vec::new();
    for _ in 0..4 {
        clients.push(server.connect(Some(BROWSER)).await);
    }
    for _ in 0..5 {
        for client in &mut clients {
            client.frame(0xc1, &whole).await;
        }
        for client in &mut clients {
            assert_eq!(client.seen().await.json()["result"], 150_000);
        }
    }
    drop(clients);
    server.stop().await;
}

struct Tokens;

#[async_trait::async_trait]
impl Authenticator for Tokens {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }

    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        if bearer_token(headers)? != TOKEN {
            return Err(AuthenticationError::InvalidCredentials);
        }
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

fn opening(open: Operation) -> Api {
    let sign_in = SignIn::new("open", |token: Value| token.as_str().unwrap().to_owned());
    let operations = operations().add(open, |_: Call, _: Value| async { Ok(long(5000)) });
    api(
        operations,
        socket(ConnectionPolicy::default()).sign_in(sign_in),
    )
    .authenticator(Tokens)
}

#[tokio::test]
async fn signing_in_works_compressed_and_its_answer_never_is() {
    let open = || Operation::new("open", Access::Authenticated);
    let refused = opening(open().compressed()).build().await.err().unwrap();
    assert!(refused.to_string().contains("must not be compressed"));
    let server = Server::start(opening(open())).await;
    let mut client = server.connect(Some(BROWSER)).await;
    // Browsers compress what they like, also this one.
    let hello = json!({"id": 1, "op": "open", "input": TOKEN});
    client.send_compressed(hello).await;
    let answer = client.seen().await;
    assert_eq!(answer.json()["result"], long(5000));
    assert!(!answer.compressed);
    client.call(2, "text", json!(5000)).await;
    assert!(client.seen().await.compressed);
    // Before that a message may become no longer than a plain one.
    for (bytes, expected) in [
        // The second is itself no longer than a small message.
        (bomb(50), 1009),
        (bomb(10), 1009),
        (deflated(&long(17_000)), 1009),
    ] {
        let mut stranger = server.connect(Some(BROWSER)).await;
        stranger.frame(0xc1, &bytes).await;
        assert_eq!(stranger.code().await, Some(expected));
    }
    server.stop().await;
}

#[tokio::test]
async fn a_shutdown_finishes_the_reply_that_is_being_compressed() {
    let policy = ConnectionPolicy {
        max_message_bytes: 4 * MIB,
        max_buffered_bytes: 16 * MIB,
        ..ConnectionPolicy::default()
    };
    let server = Server::start(api(operations(), socket(policy))).await;
    let mut client = server.connect(Some(BROWSER)).await;
    client.call(1, "noise", json!(3 * MIB)).await;
    let first = client.seen().await;
    server.stop.cancel();
    let mut whole = first.text.split_once('\n').unwrap().1.to_owned();
    while let Ok(seen) = client.next().await {
        whole.push_str(seen.text.split_once('\n').unwrap().1);
    }
    let reply: Value = serde_json::from_str(&whole).unwrap();
    assert!(reply["result"] == noise(3 * MIB));
    within(server.serving).await.unwrap().unwrap();
}

#[tokio::test]
async fn the_contract_says_that_a_connection_may_be_compressed() {
    let policy = ConnectionPolicy::default;
    for (socket, expected) in [
        (socket(policy()), true),
        (OperationSocket::new(policy()), false),
    ] {
        let contracts = api(operations(), socket).connection_contracts();
        assert_eq!(contracts[0].compression, expected);
    }
    let relay = |_: &RelayStart<'_>| Board {
        texts: Vec::new(),
        queue: VecDeque::new(),
    };
    let socket = socket(policy()).relay(public("board").compressed(), relay);
    let refused = api(operations(), socket).build().await.err().unwrap();
    assert!(refused.to_string().contains("of each text and answer"));
}
