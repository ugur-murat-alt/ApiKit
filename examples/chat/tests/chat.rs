//! What members of a chat may expect, over real WebSockets.
use apikit::{core::CancellationToken, TrustedProxies};
use apikit_chat::{application, MAX_STORING, MAX_WRONG_KEYS, MEMBERS};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::{
    client_async,
    tungstenite::{client::IntoClientRequest, Error, Message},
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
        // The tests stand where the proxy would be.
        let proxies = TrustedProxies::new(["127.0.0.1"]).unwrap();
        let running = application(proxies).build().await.unwrap();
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
        self.handshake(headers).await.unwrap()
    }

    async fn handshake(&self, headers: &[(&'static str, String)]) -> Result<Member, u16> {
        let url = format!("ws://{}/chat", self.address);
        let mut request = url.into_client_request().unwrap();
        for (name, value) in headers {
            request.headers_mut().insert(*name, value.parse().unwrap());
        }
        let stream = TcpStream::connect(self.address).await.unwrap();
        match within(client_async(request, stream)).await {
            Ok((socket, _)) => Ok(Member(socket)),
            Err(Error::Http(response)) => Err(response.status().as_u16()),
            Err(error) => panic!("{error}"),
        }
    }

    /// What a program gets that speaks with one request.
    async fn hook(&self, line: &str, key: &str, body: &str) -> (u16, String, Value) {
        let request = format!(
            "{line} HTTP/1.1\r\nhost: x\r\nconnection: close\r\nx-api-key: {key}\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        let mut answer = String::new();
        within(async {
            stream.write_all(request.as_bytes()).await.unwrap();
            stream.read_to_string(&mut answer).await.unwrap();
        })
        .await;
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let body = serde_json::from_str(body).unwrap();
        (head[9..12].parse().unwrap(), head.to_owned(), body)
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
        assert_eq!(member.ask("garden/join", json!(null)).await["number"], 0);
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
async fn whoever_guesses_keys_has_to_wait_and_nobody_else() {
    let server = Server::start().await;
    // The guesser invents other addresses; the proxy appends the real one.
    let from = |invented: u32, address: &str| {
        let chain = format!("198.51.100.{invented}, {address}");
        ("x-forwarded-for", chain)
    };
    for attempt in 0..MAX_WRONG_KEYS {
        let mut guesser = server.connect(&[from(attempt, "203.0.113.9")]).await;
        guesser
            .call(1, "session.open", json!({"key": key("nobody")}))
            .await;
        let refused = guesser.next().await;
        assert_eq!(refused["error"]["code"], "authentication_required");
        assert_eq!(guesser.closed().await, (4001, "sign in again".into()));
    }
    // Now not even the right key is looked at, whichever way it comes.
    let mut guesser = server.connect(&[from(99, "203.0.113.9")]).await;
    guesser
        .call(1, "session.open", json!({"key": key("ada")}))
        .await;
    let refused = guesser.next().await;
    assert_eq!(refused["error"]["code"], "too_many_attempts");
    let wait = refused["error"]["retry_after"].as_u64().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert_eq!(guesser.closed().await, (4029, "too many attempts".into()));
    let with_key = [from(98, "203.0.113.9"), ("x-api-key", key("ada"))];
    assert_eq!(server.handshake(&with_key).await.err(), Some(429));
    // Ada is somewhere else, and signs in as often as she likes.
    let ada = [from(1, "203.0.113.10"), ("x-api-key", key("ada"))];
    for _ in 0..2 * MAX_WRONG_KEYS {
        assert!(server.handshake(&ada).await.is_ok());
    }
    server.stop().await;
}

#[tokio::test]
async fn a_member_sees_their_own_devices() {
    let server = Server::start().await;
    let device = |name: &str, address: &str, program: &str| {
        [
            ("x-api-key", key(name)),
            ("x-forwarded-for", address.to_owned()),
            ("user-agent", program.to_owned()),
        ]
    };
    let mut phone = server
        .connect(&device("ada", "203.0.113.9", "phone/2"))
        .await;
    let _bob = server
        .connect(&device("bob", "203.0.113.9", "phone/2"))
        .await;
    // Two more than a second later, and one of them from the web page.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let page = [
        &device("ada", "2001:db8::7", "desk/1")[..],
        &[("origin", "https://chat.example".to_owned())],
    ];
    let _desk = server.connect(&page.concat()).await;
    let mut devices = phone.ask("devices.list", json!(null)).await;
    let devices = devices.as_array_mut().unwrap();
    devices.sort_by_key(|it| it["program"].to_string());
    let shown: Vec<_> = devices
        .iter()
        .map(|it| json!([it["program"], it["address"], it["site"], it["this"]]))
        .collect();
    assert_eq!(
        shown,
        [
            json!(["desk/1", "2001:db8::7", "https://chat.example", false]),
            json!(["phone/2", "203.0.113.9", null, true])
        ]
    );
    let seconds = |index: usize| devices[index]["seconds"].as_u64().unwrap();
    assert!(seconds(1) > seconds(0), "{shown:?}");
    server.stop().await;
}

#[tokio::test]
async fn a_member_disconnects_a_device_and_then_this_one() {
    let server = Server::start().await;
    let mut phone = server.member("ada").await;
    let mut desk = server.member("ada").await;
    let mut bob = server.member("bob").await;
    let mut this = Vec::new();
    for member in [&mut phone, &mut desk, &mut bob] {
        let devices = member.ask("devices.list", json!(null)).await;
        let mut devices = devices.as_array().unwrap().iter();
        this.push(devices.find(|it| it["this"] == true).unwrap()["id"].clone());
    }
    // Those of others are none of ours.
    phone
        .call(1, "devices.disconnect", json!({"id": this[2]}))
        .await;
    assert_eq!(phone.next().await["error"]["code"], "unknown_device");
    phone
        .call(2, "devices.disconnect", json!({"id": this[1]}))
        .await;
    assert_eq!(phone.next().await, json!({"id": 2, "result": null}));
    assert_eq!(desk.closed().await, (4003, "disconnected".into()));
    // The answer comes before the end.
    phone
        .call(3, "devices.disconnect", json!({"id": this[0]}))
        .await;
    assert_eq!(phone.next().await, json!({"id": 3, "result": null}));
    assert_eq!(phone.closed().await, (4003, "disconnected".into()));
    assert!(bob.ask("devices.list", json!(null)).await.is_array());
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

/// The programs know one form of answer, also for what the package refuses.
#[tokio::test]
async fn a_program_understands_every_answer() {
    let server = Server::start().await;
    let mut ada = server.member("ada").await;
    ada.ask("garden/join", json!(null)).await;
    let (key, words) = (key("bob"), r#"{"text":"build 7 is done"}"#);
    let hook = |line: &'static str, key: &str, body: &'static str| {
        let (server, key) = (&server, key.to_owned());
        async move { server.hook(line, &key, body).await }
    };

    let (status, _, body) = hook("POST /hooks/garden", &key, words).await;
    assert_eq!((status, body), (200, json!({"ok": true})));
    let said = json!({"room": "garden", "from": "bob", "said": "build 7 is done", "number": 1});
    assert_eq!(ada.next().await, said);

    let (status, head, body) = hook("POST /hooks/attic", &key, words).await;
    assert_eq!(status, 404);
    assert_eq!(
        body,
        json!({"ok": false, "error": "unknown_room", "rooms": ["garden"]})
    );
    assert!(head.contains("content-type: application/json\r\n"));
    assert!(head.contains("x-request-id: "));

    for (line, key, body, status, error) in [
        ("POST /hooks/garden", key.as_str(), "{", 400, "bad_request"),
        (
            "POST /hooks/garden",
            "wrong",
            words,
            401,
            "authentication_required",
        ),
    ] {
        let (got, _, answer) = hook(line, key, body).await;
        assert_eq!(got, status, "{answer}");
        assert_eq!(answer, json!({"ok": false, "error": error}));
    }
    server.stop().await;
}

/// Reads frames by itself, to see how the words came.
struct Browser(TcpStream);

impl Browser {
    async fn call(&mut self, id: usize, op: &str, input: Value) {
        let text = json!({"id": id, "op": op, "input": input}).to_string();
        let length = u8::try_from(text.len()).unwrap();
        assert!(length < 126);
        let mut frame = vec![0x81, 0x80 | length, 0, 0, 0, 0];
        frame.extend(text.as_bytes());
        within(self.0.write_all(&frame)).await.unwrap();
    }

    /// The next message, and how many bytes it had if it was compressed.
    async fn next(&mut self) -> (Value, Option<usize>) {
        let first = within(self.0.read_u8()).await.unwrap();
        let length = match within(self.0.read_u8()).await.unwrap() {
            126 => within(self.0.read_u16()).await.unwrap().into(),
            short => usize::from(short),
        };
        let mut bytes = vec![0; length];
        within(self.0.read_exact(&mut bytes)).await.unwrap();
        let compressed = first == 0xc1;
        if compressed {
            bytes.extend([0, 0, 0xff, 0xff]);
            let mut text = Vec::with_capacity(100_000);
            flate2::Decompress::new(false)
                .decompress_vec(&bytes, &mut text, flate2::FlushDecompress::Sync)
                .unwrap();
            bytes = text;
        } else {
            assert_eq!(first, 0x81);
        }
        let value = serde_json::from_slice(&bytes).unwrap();
        (value, compressed.then_some(length))
    }
}

#[tokio::test]
async fn long_words_are_compressed_for_the_members_who_can_read_them() {
    let server = Server::start().await;
    let mut stream = TcpStream::connect(server.address).await.unwrap();
    let request = format!(
        "GET /chat HTTP/1.1\r\nHost: {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nx-api-key: {}\r\n\
         Sec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n\r\n",
        server.address,
        key("ada")
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        head.push(within(stream.read_u8()).await.unwrap().into());
    }
    assert!(head.contains("permessage-deflate"), "{head}");
    let mut ada = Browser(stream);
    let mut bob = server.member("bob").await;
    ada.call(1, "garden/join", json!(null)).await;
    let (joined, compressed) = ada.next().await;
    assert_eq!((&joined["result"]["number"], compressed), (&json!(0), None));
    bob.ask("garden/join", json!(null)).await;
    let long = "It was a bright cold day in April. ".repeat(100);
    for (number, text, compressed) in [(1, "hello", false), (2, &long, true)] {
        bob.call(number, "garden/say", json!({"text": text})).await;
        let expected = json!({"room": "garden", "from": "bob", "said": text, "number": number});
        assert_eq!(bob.next().await, expected);
        assert_eq!(bob.next().await["result"]["number"], number);
        let (heard, bytes) = ada.next().await;
        assert_eq!(heard, expected);
        assert_eq!(bytes.is_some(), compressed);
        assert!(bytes.is_none_or(|bytes| bytes * 10 < long.len()));
    }
    drop((ada, bob));
    server.stop().await;
}

#[tokio::test]
async fn a_member_who_sends_documents_too_fast_has_to_wait() {
    let server = Server::start().await;
    let (mut ada, mut bob) = (server.member("ada").await, server.member("bob").await);
    for member in [&mut ada, &mut bob] {
        member.ask("garden/join", json!(null)).await;
    }
    let text = "x".repeat(40_000);
    let started = std::time::Instant::now();
    for id in 1..=8 {
        ada.call(id, "garden/store", json!({"text": text})).await;
    }
    // Others are not held up by it.
    assert_eq!(bob.ask("rooms.list", json!(null)).await, json!(["garden"]));
    let mut numbers = Vec::new();
    for _ in 1..=8 {
        numbers.push(ada.next().await["result"].as_u64().unwrap());
    }
    numbers.sort_unstable();
    assert_eq!(numbers, (1..=8).collect::<Vec<_>>());
    // At most so many at once, 50 ms each.
    let rounds = (8 / MAX_STORING) as u32;
    assert!(started.elapsed() >= Duration::from_millis(50) * rounds);
    // The page may name its calls as it likes, within reason.
    let id = "garden/".repeat(30);
    let call = json!({"id": id, "op": "garden/join", "input": null}).to_string();
    within(ada.0.send(Message::Text(call.into())))
        .await
        .unwrap();
    assert_eq!(ada.next().await["id"], id);
    drop((ada, bob));
    server.stop().await;
}

impl Member {
    /// The answer to a call, and the words heard before it. Who left does not
    /// matter here.
    async fn answer(&mut self, op: &str, input: Value) -> (Vec<Value>, Value) {
        self.call(9, op, input).await;
        let mut words = Vec::new();
        loop {
            let message = self.next().await;
            if message["id"] == 9 {
                return (words, message["result"].clone());
            }
            words.extend(message["said"].is_string().then_some(message));
        }
    }

    async fn say(&mut self, text: &str) -> Value {
        let (_, said) = self.answer("garden/say", json!({"text": text})).await;
        said["number"].clone()
    }

    /// Join after what was heard, page by page: the words of each, and the last
    /// answer.
    async fn come_back(&mut self, mut heard: Value) -> (Vec<Vec<Value>>, Value) {
        let mut pages = Vec::new();
        loop {
            let (words, answer) = self.answer("garden/join", heard.clone()).await;
            pages.push(words);
            if answer["more"] != true {
                return (pages, answer);
            }
            heard["number"] = answer["number"].clone();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whoever_comes_back_hears_what_was_said_meanwhile() {
    let server = Server::start().await;
    let (mut ada, mut bob) = (server.member("ada").await, server.member("bob").await);
    ada.ask("garden/join", json!(null)).await;
    let joined = bob.ask("garden/join", json!(null)).await;
    let word = |number: usize| format!("word {number}");
    for number in 1..=3 {
        assert_eq!(ada.say(&word(number)).await, number);
        assert_eq!(bob.next().await["number"], number);
    }
    drop(bob);
    for number in 4..=250 {
        assert_eq!(ada.say(&word(number)).await, number);
    }
    // Ada goes on while he comes back.
    let talking = tokio::spawn(async move {
        for number in 251..=450 {
            assert_eq!(ada.say(&word(number)).await, number);
        }
        ada
    });
    let mut bob = server.member("bob").await;
    let stream = &joined["stream"];
    let heard = json!({"stream": stream, "number": 3});
    let (pages, answer) = bob.come_back(heard).await;
    assert_eq!(answer["anew"], Value::Null);
    assert!(pages.len() >= 3 && pages[0].len() == 100);
    let mut words = pages.concat();
    while words.len() < 447 {
        words.push(bob.next().await);
    }
    // Every word once and in order, although some were kept and others heard.
    for (number, heard) in (4..).zip(&words) {
        let expected =
            json!({"room": "garden", "from": "ada", "said": word(number), "number": number});
        assert_eq!(*heard, expected);
    }
    let mut ada = talking.await.unwrap();
    // Asked again by somebody who is in the room, it repeats nothing.
    let heard = json!({"stream": stream, "number": 3});
    let (pages, answer) = bob.come_back(heard).await;
    assert_eq!((pages.concat().len(), &answer["number"]), (0, &json!(450)));

    // Whom the room cannot help hears why, and is in it all the same.
    for _ in 0..200 {
        ada.say(&"x".repeat(2_000)).await;
    }
    for (heard, reason) in [
        (json!({"stream": stream, "number": 3}), "too_old"),
        (json!({"stream": stream, "number": 9_999}), "ahead"),
        (json!({"stream": "before", "number": 3}), "stream_changed"),
    ] {
        let mut late = server.member("bob").await;
        let (pages, answer) = late.come_back(heard).await;
        assert_eq!((pages.concat().len(), &answer["anew"]), (0, &json!(reason)));
        let next = answer["number"].as_u64().unwrap() + 1;
        assert_eq!(ada.say("hello").await, next);
        assert_eq!(late.next().await["number"], next);
    }
    // A room that was closed and opened again is another one.
    assert_eq!(ada.answer("garden/close", json!(null)).await.1, 653);
    let heard = json!({"stream": stream, "number": 0});
    let (_, answer) = ada.come_back(heard).await;
    assert_eq!(
        (&answer["anew"], &answer["number"]),
        (&json!("stream_changed"), &json!(0))
    );
    drop((ada, bob));
    server.stop().await;
}

#[tokio::test]
async fn a_room_hears_whether_a_member_left_or_was_cut_off() {
    let server = Server::start().await;
    let mut ada = server.member("ada").await;
    ada.ask("garden/join", json!(null)).await;
    for cut_off in [true, false] {
        let mut bob = server.member("bob").await;
        bob.ask("garden/join", json!(null)).await;
        if !cut_off {
            within(bob.0.close(None)).await.unwrap();
        }
        drop(bob);
        assert_eq!(
            ada.next().await,
            json!({"room": "garden", "gone": "bob", "back_soon": cut_off})
        );
    }
    // A restart has a code of its own, so that pages come back at once.
    server.stop.cancel();
    assert_eq!(ada.closed().await, (1012, "restarting".into()));
    server.stop().await;
}
