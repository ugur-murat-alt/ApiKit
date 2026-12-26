//! What a browser and a download program get, over real connections.
use apikit::{core::CancellationToken, AppState};
use apikit_recordings::{application, expect, MEMBERS};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

const SECOND: usize = 32_000;

fn key(name: &str) -> String {
    format!("the-key-of-{name}-for-these-tests-0123456789")
}

fn sound(seconds: usize) -> Vec<u8> {
    let samples = (0..seconds * SECOND / 2).map(|at| (at * at / 77) as i16);
    samples.flat_map(i16::to_le_bytes).collect()
}

struct Server {
    folder: PathBuf,
    address: SocketAddr,
    state: AppState,
    stop: CancellationToken,
    serving: JoinHandle<Result<(), apikit::AppError>>,
}

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> &str {
        let mut lines = self.head.lines().filter_map(|line| line.split_once(": "));
        lines.find(|line| line.0 == name).map_or("", |line| line.1)
    }
}

impl Server {
    async fn start() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        for (name, variable) in MEMBERS {
            std::env::set_var(variable, key(name));
        }
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let folder = format!("apikit-recordings-{}-{next}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(folder.join("ada")).unwrap();
        let running = application(folder.clone()).build().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = running.state().clone();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            folder,
            address,
            state,
            stop,
            serving,
        }
    }

    async fn get(&self, member: &str, path: &str, headers: &str) -> Answer {
        let headers = format!("x-api-key: {}\r\n{headers}", key(member));
        self.ask(&format!("GET {path}"), &headers, b"").await
    }

    async fn ask(&self, line: &str, headers: &str, body: &[u8]) -> Answer {
        let request = format!("{line} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n{headers}\r\n");
        let exchange = async {
            let mut stream = TcpStream::connect(self.address).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            stream.write_all(body).await.unwrap();
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).await.unwrap();
            answer
        };
        let answer = tokio::time::timeout(Duration::from_secs(20), exchange);
        let mut head = answer.await.expect("bounded");
        let end = head.windows(4).position(|it| it == b"\r\n\r\n").unwrap();
        let body = head.split_off(end + 4);
        let head = String::from_utf8(head).unwrap();
        Answer {
            status: head[9..12].parse().unwrap(),
            head,
            body,
        }
    }

    async fn stop(self) {
        self.stop.cancel();
        self.serving.await.unwrap().unwrap();
        std::fs::remove_dir_all(self.folder).unwrap();
    }
}

#[tokio::test]
async fn a_player_gets_the_seconds_it_asks_for() {
    let server = Server::start().await;
    let dawn = sound(60);
    std::fs::write(server.folder.join("ada/dawn.pcm"), &dawn).unwrap();
    let list = server.get("ada", "/recordings", "").await;
    assert_eq!(list.body, br#"[{"name":"dawn","seconds":60}]"#);

    let path = "/recordings/dawn/sound";
    let whole = server.get("ada", path, "").await;
    assert_eq!(whole.status, 200);
    assert_eq!(whole.header("content-type"), "audio/wav");
    assert_eq!(&whole.body[..4], b"RIFF");
    assert!(whole.body[44..] == dawn);
    // What a player asks first, and after a click on the last seconds.
    let first = server.get("ada", path, "range: bytes=0-\r\n").await;
    assert_eq!(first.status, 206);
    assert!(first.body == whole.body);
    let from = 44 + 50 * SECOND;
    let range = format!("range: bytes={from}-\r\n");
    let last = server.get("ada", path, &range).await;
    assert!(last.body == dawn[50 * SECOND..]);
    server.stop().await;
}

#[tokio::test]
async fn a_broken_download_goes_on() {
    let server = Server::start().await;
    let dawn = sound(60);
    let path = server.folder.join("ada/dawn.pcm");
    std::fs::write(&path, &dawn).unwrap();
    // A file that was just written has no version yet.
    tokio::time::sleep(Duration::from_millis(2100)).await;
    for (url, start) in [
        ("/recordings/dawn/samples", 0),
        ("/recordings/dawn/sound", 44),
    ] {
        let whole = server.get("ada", url, "").await;
        let etag = whole.header("etag").to_owned();
        assert_ne!(etag, "");
        let rest = format!("range: bytes=1000000-\r\nif-range: {etag}\r\n");
        let rest = server.get("ada", url, &rest).await;
        assert_eq!(rest.status, 206);
        assert!(rest.body == dawn[1_000_000 - start..]);
        let same = format!("if-none-match: {etag}\r\n");
        assert_eq!(server.get("ada", url, &same).await.status, 304);
    }
    // Another recording under the name is not the rest of the first.
    let whole = server.get("ada", "/recordings/dawn/sound", "").await;
    let etag = whole.header("etag");
    std::fs::write(&path, sound(61)).unwrap();
    let rest = format!("range: bytes=1000000-\r\nif-range: {etag}\r\n");
    let rest = server.get("ada", "/recordings/dawn/sound", &rest).await;
    assert_eq!((rest.status, rest.body.len()), (200, 44 + 61 * SECOND));
    server.stop().await;
}

#[tokio::test]
async fn others_get_nothing() {
    let server = Server::start().await;
    std::fs::write(server.folder.join("ada/dawn.pcm"), sound(1)).unwrap();
    assert_eq!(server.get("bob", "/recordings", "").await.body, b"[]");
    for name in ["dawn", "..%2Fada%2Fdawn", "Dawn", "%00"] {
        for form in ["samples", "sound"] {
            let path = format!("/recordings/{name}/{form}");
            let status = server.get("bob", &path, "").await.status;
            assert!(matches!(status, 400 | 404), "{path}: {status}");
        }
    }
    server.stop().await;
}

#[tokio::test]
async fn a_recording_comes_from_the_field_and_is_heard() {
    let server = Server::start().await;
    let dawn = sound(10);
    let ada = format!("x-api-key: {}\r\ntus-resumable: 1.0.0\r\n", key("ada"));
    let begin = |name: &str| {
        // `dawn` or `Dawn` in Base64.
        let headers = format!(
            "upload-length: {}\r\nupload-metadata: filename {name}\r\n",
            dawn.len()
        );
        format!("{ada}{headers}content-length: 0\r\n")
    };
    let wrong = server.ask("POST /uploads", &begin("RGF3bg=="), b"").await;
    assert_eq!(wrong.status, 422);
    let begun = server.ask("POST /uploads", &begin("ZGF3bg=="), b"").await;
    let twin = server.ask("POST /uploads", &begin("ZGF3bg=="), b"").await;
    assert_eq!((begun.status, twin.status), (201, 201));
    let piece = |offset: usize, bytes: &[u8]| {
        format!(
            "{ada}content-type: application/offset+octet-stream\r\nupload-offset: {offset}\r\ncontent-length: {}\r\n",
            bytes.len()
        )
    };
    let line = format!("PATCH /{}", begun.header("location"));
    let (first, rest) = dawn.split_at(100_001);
    let half = server.ask(&line, &piece(0, first), first).await;
    assert_eq!((half.status, half.header("upload-offset")), (204, "100001"));
    assert_eq!(server.get("ada", "/recordings", "").await.body, b"[]");
    assert_eq!(
        server.ask(&line, &piece(100_001, rest), rest).await.status,
        204
    );
    let list = server.get("ada", "/recordings", "").await;
    assert_eq!(list.body, br#"[{"name":"dawn","seconds":10}]"#);
    // The name is gone, for one that began in time and for a new one.
    let line = format!("PATCH /{}", twin.header("location"));
    assert_eq!(server.ask(&line, &piece(0, &dawn), &dawn).await.status, 409);
    assert_eq!(
        server
            .ask("POST /uploads", &begin("ZGF3bg=="), b"")
            .await
            .status,
        409
    );

    let empty = |member: &str| format!("x-api-key: {}\r\ncontent-length: 0\r\n", key(member));
    let line = "POST /recordings/dawn/listen";
    assert_eq!(server.ask(line, &empty("bob"), b"").await.status, 404);
    let address = server.ask(line, &empty("ada"), b"").await.body;
    let address = String::from_utf8(address).unwrap();
    let address = address
        .strip_prefix("{\"url\":\"")
        .unwrap()
        .strip_suffix("\"}")
        .unwrap();
    let heard = server
        .ask(&format!("GET /{address}"), "range: bytes=44-\r\n", b"")
        .await;
    assert_eq!(
        (heard.status, heard.header("content-type")),
        (206, "audio/wav")
    );
    assert!(heard.body == dawn);

    let page = server.ask("GET /", "", b"").await;
    assert_eq!(page.header("content-type"), "text/html; charset=utf-8");
    assert!(page
        .header("content-security-policy")
        .starts_with("default-src 'self'"));
    assert_eq!(server.ask("GET /src/lib.rs", "", b"").await.status, 404);
    server.stop().await;
}

#[tokio::test]
async fn room_is_made_before_anybody_is_in_the_field() {
    let server = Server::start().await;
    let dawn = sound(10);
    let size = dawn.len() as u64;
    let make = |member: &'static str, name: &'static str| {
        let state = &server.state;
        async move { expect(state, member, name, size).await }
    };
    let address = make("ada", "dawn").await.unwrap();
    assert_eq!(
        make("eve", "dawn").await.unwrap_err().code(),
        "validation_failed"
    );
    assert_eq!(
        make("ada", "../bob").await.unwrap_err().code(),
        "validation_failed"
    );

    let listed = |received: usize| {
        let arriving =
            format!(r#"[{{"name":"dawn","url":"{address}","received":{received},"size":{size}}}]"#);
        arriving.into_bytes()
    };
    assert_eq!(server.get("ada", "/arriving", "").await.body, listed(0));
    assert_eq!(server.get("bob", "/arriving", "").await.body, b"[]");
    let piece = |offset: usize, bytes: &[u8]| {
        format!(
            "x-api-key: {}\r\ntus-resumable: 1.0.0\r\ncontent-type: application/offset+octet-stream\r\nupload-offset: {offset}\r\ncontent-length: {}\r\n",
            key("ada"),
            bytes.len()
        )
    };
    let line = format!("PATCH /{address}");
    let (first, rest) = dawn.split_at(100_000);
    assert_eq!(server.ask(&line, &piece(0, first), first).await.status, 204);
    assert_eq!(
        server.get("ada", "/arriving", "").await.body,
        listed(100_000)
    );
    let last = server.ask(&line, &piece(100_000, rest), rest).await;
    assert_eq!(last.status, 204);
    assert_eq!(server.get("ada", "/arriving", "").await.body, b"[]");
    let list = server.get("ada", "/recordings", "").await;
    assert_eq!(list.body, br#"[{"name":"dawn","seconds":10}]"#);
    server.stop().await;
}
