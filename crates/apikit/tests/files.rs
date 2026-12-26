//! Files over real connections: what is asked is what is sent, or the client
//! can tell that it was not.
#![cfg(feature = "files")]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::{
        body::Bytes,
        extract::Path,
        http::{header::CACHE_CONTROL, HeaderMap, HeaderValue},
    },
    core::{CancellationToken, OperationContext},
    files::{FileReply, FileSource},
    prelude::*,
    AppError, Config, LifecycleConfig,
};
use std::{
    io::{self, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::Semaphore,
    task::JoinHandle,
};

const LARGE: usize = 12 * 1024 * 1024;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .expect("bounded test")
}

/// No two parts of it are the same.
fn content(length: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut bytes = Vec::with_capacity(length + 8);
    while bytes.len() < length {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate(length);
    bytes
}

/// Gone with the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "apikit-files-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        std::fs::write(self.0.join(name), bytes).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Gives what it is let to, a little at a time.
struct Slowly {
    bytes: Vec<u8>,
    reads: Arc<Semaphore>,
    /// Where it ends although it said it is longer.
    ends: usize,
}

#[async_trait::async_trait]
impl FileSource for Slowly {
    async fn read_at(&self, offset: u64, length: usize) -> io::Result<Bytes> {
        self.reads.acquire().await.unwrap().forget();
        let end = (offset as usize + length.min(30_000)).min(self.ends);
        Ok(Bytes::copy_from_slice(&self.bytes[offset as usize..end]))
    }
}

struct Door;

#[async_trait::async_trait]
impl Authenticator for Door {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
    async fn authenticate(
        &self,
        _: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("tests").unwrap(),
                SubjectId::new("ada").unwrap(),
            ),
            None,
            [],
            [],
            AuthenticationMethod::ApiKey,
            Some(SystemTime::now() + ms(1500)),
        )
        .map_err(|_| AuthenticationError::InvalidCredentials)
    }
}

struct Server {
    folder: Folder,
    reads: Arc<Semaphore>,
    address: SocketAddr,
    stop: CancellationToken,
    serving: JoinHandle<Result<(), AppError>>,
}

fn limits() -> LifecycleConfig {
    LifecycleConfig {
        stall_timeout: ms(1000),
        ..LifecycleConfig::default()
    }
}

impl Server {
    async fn start(limits: LifecycleConfig) -> Self {
        let folder = Folder::new();
        let reads = Arc::new(Semaphore::new(0));
        let file = |path: &str, access| {
            Endpoint::new(HttpMethod::Get, path, access, 200)
                .contract(Contract::default().response_file())
        };
        let open = |root: PathBuf| {
            move |Path(name): Path<String>| {
                let path = root.join(name);
                async move {
                    let reply = FileReply::open(path).await?;
                    let private = HeaderValue::from_static("private");
                    Ok::<_, ApiError>(([(CACHE_CONTROL, private)], reply))
                }
            }
        };
        let gate = reads.clone();
        let source = move |ends: usize| {
            let source = Slowly {
                bytes: content(200_000),
                reads: gate.clone(),
                ends,
            };
            async move { FileReply::from_source(source, 200_000).etag("v1") }
        };
        let short = source.clone();
        let running = Api::new("files")
            // Far less than a slow client needs, and room for one request.
            .config(Config {
                request_timeout: ms(500),
                max_concurrent_requests: 1,
                ..Config::default()
            })
            .lifecycle(limits)
            .authenticator(Door)
            .route(
                file("/files/{name}", Access::Public),
                open(folder.0.clone()),
            )
            .route(
                file("/mine/{name}", Access::Authenticated),
                open(folder.0.clone()),
            )
            .route(file("/source", Access::Public), move || source(200_000))
            .route(file("/short", Access::Public), move || short(150_000))
            .route(
                Endpoint::new(HttpMethod::Get, "/undeclared/{name}", Access::Public, 200),
                open(folder.0.clone()),
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/other", Access::Public, 200),
                || async { "other" },
            )
            .build()
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
        Self {
            folder,
            reads,
            address,
            stop,
            serving,
        }
    }

    /// A client whose own system holds little for it.
    async fn send(&self, line: &str, headers: &str) -> Client {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(16 * 1024).unwrap();
        let mut stream = socket.connect(self.address).await.unwrap();
        let request = format!("{line} HTTP/1.1\r\nhost: x\r\n{headers}\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        within(async {
            while !head.ends_with(b"\r\n\r\n") {
                head.push(stream.read_u8().await.unwrap());
            }
        })
        .await;
        Client {
            stream,
            head: String::from_utf8(head).unwrap(),
        }
    }

    async fn get(&self, path: &str, headers: &str) -> (Client, Vec<u8>) {
        let headers = format!("connection: close\r\n{headers}");
        let mut client = self.send(&format!("GET {path}"), &headers).await;
        let body = client.rest().await;
        (client, body)
    }

    async fn free(&self) {
        within(async {
            while self
                .get("/files/large", "range: bytes=0-99999\r\n")
                .await
                .0
                .status()
                != 206
            {
                tokio::time::sleep(ms(20)).await;
            }
        })
        .await;
    }
}

struct Client {
    stream: TcpStream,
    head: String,
}

impl Client {
    fn status(&self) -> u16 {
        self.head[9..12].parse().unwrap()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (own, value) = line.split_once(": ")?;
            (own == name).then_some(value)
        })
    }

    fn length(&self) -> usize {
        self.header("content-length").unwrap().parse().unwrap()
    }

    /// Up to the end or the break of the connection.
    async fn rest(&mut self) -> Vec<u8> {
        let mut body = Vec::new();
        let _ = within(self.stream.read_to_end(&mut body)).await;
        body
    }

    async fn some(&mut self, count: usize) -> Vec<u8> {
        let mut body = vec![0; count];
        within(self.stream.read_exact(&mut body)).await.unwrap();
        body
    }
}

/// Files that were just written have no version yet.
async fn settle() {
    tokio::time::sleep(ms(2100)).await;
}

#[tokio::test]
async fn a_request_gets_what_it_asks_for() {
    let server = Server::start(limits()).await;
    let (large, small) = (content(LARGE), content(1000));
    server.folder.write("large", &large);
    server.folder.write("small.png", &small);
    server.folder.write("empty.txt", b"");
    let (young, _) = server.get("/files/small.png", "").await;
    assert_eq!(young.header("etag"), None, "it might change unseen");
    assert_eq!(young.header("last-modified"), None);
    settle().await;

    for (name, bytes, media) in [
        ("large", &large, "application/octet-stream"),
        ("small.png", &small, "image/png"),
    ] {
        let path = format!("/files/{name}");
        let (whole, body) = server.get(&path, "").await;
        assert_eq!(whole.status(), 200);
        assert_eq!(whole.length(), bytes.len());
        assert!(body == *bytes, "{name}");
        assert_eq!(whole.header("content-type"), Some(media));
        assert_eq!(whole.header("accept-ranges"), Some("bytes"));
        assert_eq!(whole.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(whole.header("cache-control"), Some("private"));
        let etag = whole.header("etag").unwrap().to_owned();
        let modified = whole.header("last-modified").unwrap().to_owned();

        let size = bytes.len();
        for (range, start, end) in [
            ("bytes=0-0".to_owned(), 0, 1),
            ("bytes=10-".to_owned(), 10, size),
            ("bytes=-500".to_owned(), size - 500, size),
            (format!("bytes=100-{}", size * 2), 100, size),
            (format!("bytes=300-{}", size - 200), 300, size - 199),
        ] {
            for version in [&etag, &modified] {
                let headers = format!("range: {range}\r\nif-range: {version}\r\n");
                let (part, body) = server.get(&path, &headers).await;
                assert_eq!(part.status(), 206, "{range}");
                assert!(body == bytes[start..end], "{range}");
                assert_eq!(part.length(), end - start);
                let expected = format!("bytes {start}-{}/{size}", end - 1);
                assert_eq!(part.header("content-range"), Some(&*expected));
                assert_eq!(part.header("etag"), Some(&*etag));
            }
        }
        let headers = "range: bytes=5-\r\nif-range: \"older\"\r\n";
        let (other, body) = server.get(&path, headers).await;
        assert_eq!((other.status(), body.len()), (200, size));

        let beyond = format!("range: bytes={size}-\r\n");
        let (none, body) = server.get(&path, &beyond).await;
        assert_eq!(none.status(), 416);
        let expected = format!("bytes */{size}");
        assert_eq!(none.header("content-range"), Some(&*expected));
        assert!(String::from_utf8(body)
            .unwrap()
            .contains("range_not_satisfiable"));

        for condition in [
            format!("if-none-match: {etag}\r\nrange: bytes=0-1\r\n"),
            format!("if-modified-since: {modified}\r\n"),
        ] {
            let (same, body) = server.get(&path, &condition).await;
            let length = same.header("content-length");
            assert!(length.is_none_or(|it| it == size.to_string()), "{length:?}");
            assert_eq!((same.status(), body.len()), (304, 0), "{}", same.head);
            assert_eq!(same.header("etag"), Some(&*etag));
            assert_eq!(same.header("cache-control"), Some("private"));
        }
        let (changed, _) = server.get(&path, "if-match: \"older\"\r\n").await;
        assert_eq!(changed.status(), 412);

        // The connection goes on after an answer without content.
        let line = format!("HEAD {path}");
        let mut head = server.send(&line, "range: bytes=0-1\r\n").await;
        assert_eq!((head.status(), head.length()), (200, size));
        let next = b"GET /other HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n";
        head.stream.write_all(next).await.unwrap();
        let rest = String::from_utf8(head.rest().await).unwrap();
        assert!(rest.starts_with("HTTP/1.1 200"), "{rest}");
    }
    let (empty, body) = server.get("/files/empty.txt", "").await;
    assert_eq!((empty.status(), empty.length(), body.len()), (200, 0, 0));
    let (empty, _) = server.get("/files/empty.txt", "range: bytes=0-\r\n").await;
    assert_eq!(empty.header("content-range"), Some("bytes */0"));

    std::fs::create_dir(server.folder.0.join("folder")).unwrap();
    for missing in ["none", "folder", "small.png%2Fx", "%00"] {
        let (missing, _) = server.get(&format!("/files/{missing}"), "").await;
        assert_eq!(missing.status(), 404);
    }
    let (undeclared, _) = server.get("/undeclared/large", "").await;
    assert_eq!(undeclared.status(), 500);
}

/// What HTTP has no date for, and headers the contract promises.
#[tokio::test]
async fn dates_and_declared_headers() {
    let folder = Folder::new();
    folder.write("old", b"old");
    let old = std::fs::File::options()
        .write(true)
        .open(folder.0.join("old"));
    let before = SystemTime::UNIX_EPOCH - Duration::from_secs(86_400);
    old.unwrap().set_modified(before).unwrap();
    settle().await;
    let (path, late) = (folder.0.join("old"), folder.0.join("old"));
    let text = || serde_json::json!({"type": "string"});
    let get = |path: &str| Endpoint::new(HttpMethod::Get, path, Access::Public, 200);
    let api = Api::new("files")
        .route(
            get("/old").contract(
                Contract::default()
                    .response_file()
                    .response_header(200, "etag", text())
                    .response_header(206, "x-part", text())
                    .response_header(416, "x-part", text()),
            ),
            move || FileReply::open(path.clone()),
        )
        .route(
            get("/late").contract(Contract::default().response_file()),
            move || {
                let file = FileReply::open(late.clone());
                async {
                    let year_12000 = SystemTime::UNIX_EPOCH + Duration::from_secs(316_500_000_000);
                    Ok::<_, ApiError>(file.await?.last_modified(year_12000))
                }
            },
        );
    let document = api.openapi().unwrap();
    let part = &document["paths"]["/old"]["get"]["responses"]["206"];
    assert!(part["headers"]["x-part"].is_object(), "{part}");
    assert!(part["content"].is_object(), "{part}");
    let running = api.build().await.unwrap();
    let router = running.router();
    let ask = |path: &str, range: &str| {
        let request = apikit_rs::axum::http::Request::get(path)
            .header("range", range)
            .body(apikit_rs::axum::body::Body::empty());
        tower::ServiceExt::oneshot(router.clone(), request.unwrap())
    };
    let old = ask("/old", "none").await.unwrap();
    assert_eq!(old.status(), 200);
    assert!(old.headers().contains_key("etag"));
    assert!(!old.headers().contains_key("last-modified"));
    assert_eq!(ask("/late", "none").await.unwrap().status(), 200);
    // Promised for a part, and not there.
    let part = ask("/old", "bytes=0-0").await.unwrap();
    assert_eq!(part.status(), 500);
    let beyond = ask("/old", "bytes=9-").await.unwrap();
    assert_eq!(beyond.status(), 500);
}

/// A part that hangs before the answer began.
#[tokio::test]
async fn an_ending_application_interrupts_the_first_read() {
    let source = Slowly {
        bytes: content(100),
        reads: Arc::new(Semaphore::new(0)),
        ends: 100,
    };
    let source = Arc::new(Mutex::new(Some(source)));
    let endpoint = Endpoint::new(HttpMethod::Get, "/hangs", Access::Public, 200);
    let running = Api::new("files")
        .lifecycle(LifecycleConfig {
            drain_timeout: ms(200),
            abort_timeout: ms(500),
            ..LifecycleConfig::default()
        })
        .route(
            endpoint.contract(Contract::default().response_file()),
            move || {
                let source = source.lock().unwrap().take().unwrap();
                async move { FileReply::from_source(source, 100) }
            },
        )
        .build()
        .await
        .unwrap();
    let request = apikit_rs::axum::http::Request::get("/hangs")
        .body(apikit_rs::axum::body::Body::empty())
        .unwrap();
    let asked = tokio::spawn(tower::ServiceExt::oneshot(running.router(), request));
    tokio::time::sleep(ms(100)).await;
    within(running.shutdown()).await.unwrap();
    assert_eq!(asked.await.unwrap().unwrap().status(), 503);
}

/// Longer than a request may take, and than a client may stand still.
#[tokio::test]
async fn a_slow_client_gets_all_of_it() {
    let server = Server::start(limits()).await;
    let bytes = content(LARGE);
    server.folder.write("large", &bytes);
    let mut client = server
        .send("GET /files/large", "connection: close\r\n")
        .await;
    let began = Instant::now();
    let mut body = Vec::new();
    while began.elapsed() < Duration::from_secs(5) {
        body.extend(client.some(8 * 1024).await);
        tokio::time::sleep(ms(60)).await;
        // The one request the application takes at a time is not this one.
        assert_eq!(server.get("/other", "").await.1, b"other");
    }
    assert!(body.len() < LARGE / 4, "not a slow client: {}", body.len());
    body.extend(client.rest().await);
    assert!(body == bytes, "{} of {LARGE}", body.len());
}

#[tokio::test]
async fn a_client_that_takes_nothing_is_let_go() {
    let server = Server::start(LifecycleConfig {
        max_file_transfers: 1,
        ..limits()
    })
    .await;
    server.folder.write("large", &content(LARGE));
    // Connections without anything to send are none of this.
    let mut idle = server.send("GET /other", "").await;
    assert_eq!(idle.some(5).await, b"other");
    let mut client = server.send("GET /files/large", "").await;
    let began = Instant::now();
    let (busy, _) = server.get("/files/large", "").await;
    assert_eq!(busy.status(), 503);
    assert_eq!(busy.header("retry-after"), Some("5"));
    // What needs no place goes on.
    let (part, body) = server.get("/files/large", "range: bytes=0-9\r\n").await;
    assert_eq!((part.status(), body.len()), (206, 10));
    assert_eq!(server.send("HEAD /files/large", "").await.status(), 200);

    server.free().await;
    let waited = began.elapsed();
    assert!(waited > ms(900) && waited < ms(4000), "{waited:?}");
    let body = client.rest().await;
    assert!(body.len() < client.length(), "{}", body.len());
    tokio::time::sleep(ms(500)).await;
    let again = b"GET /other HTTP/1.1\r\nhost: x\r\nconnection: close\r\n\r\n";
    idle.stream.write_all(again).await.unwrap();
    assert!(idle.rest().await.ends_with(b"other"));
}

#[tokio::test]
async fn a_file_that_changes_is_not_passed_off_as_whole() {
    let server = Server::start(limits()).await;
    let path = server.folder.0.join("large");
    let bytes = content(LARGE);
    type Change = fn(&PathBuf);
    let shorter: Change = |path| {
        let file = std::fs::OpenOptions::new().write(true).open(path);
        file.unwrap().set_len(LARGE as u64 - 1).unwrap();
    };
    let longer: Change = |path| {
        let file = std::fs::OpenOptions::new().append(true).open(path);
        file.unwrap().write_all(b"more").unwrap();
    };
    let other: Change = |path| {
        let file = std::fs::OpenOptions::new().write(true).open(path);
        file.unwrap().write_all(b"XXXX").unwrap();
    };
    let gone: Change = |path| std::fs::remove_file(path).unwrap();
    let replaced: Change = |path| {
        let new = path.with_extension("new");
        std::fs::write(&new, b"new").unwrap();
        std::fs::rename(new, path).unwrap();
    };
    for (change, whole) in [
        (shorter, false),
        (longer, false),
        (other, false),
        (gone, true),
        (replaced, true),
    ] {
        if cfg!(windows) && whole {
            continue;
        }
        server.folder.write("large", &bytes);
        let mut client = server
            .send("GET /files/large", "connection: close\r\n")
            .await;
        client.some(1000).await;
        change(&path);
        let body = client.rest().await;
        assert_eq!(body.len() + 1000 == LARGE, whole, "{}", body.len());
        assert!(body == bytes[1000..1000 + body.len()], "a mixture");
    }
}

#[tokio::test]
async fn other_sources_answer_the_same_way() {
    let server = Server::start(limits()).await;
    let bytes = content(200_000);
    server.reads.add_permits(1000);
    let (whole, body) = server.get("/source", "").await;
    assert_eq!(whole.header("etag"), Some("\"v1\""));
    assert!(body == bytes);
    let headers = "range: bytes=1000-60999\r\nif-range: \"v1\"\r\n";
    let (part, body) = server.get("/source", headers).await;
    assert_eq!(part.status(), 206);
    assert!(body == bytes[1000..61000], "{}", body.len());
    // It breaks off; how much of it arrives is up to the server's buffers.
    let mut short = TcpStream::connect(server.address).await.unwrap();
    let request = b"GET /short HTTP/1.1\r\nhost: x\r\n\r\n";
    short.write_all(request).await.unwrap();
    let mut answer = Vec::new();
    let _ = within(short.read_to_end(&mut answer)).await;
    assert!(answer.len() < 151_000, "{}", answer.len());
    // Little enough to be read before the answer begins.
    let (short, _) = server.get("/short", "range: bytes=140000-160000\r\n").await;
    assert_eq!(short.status(), 500);

    // A read may take as long as a request, not longer.
    server.reads.forget_permits(usize::MAX);
    server.reads.add_permits(2);
    let began = Instant::now();
    let (hung, body) = server.get("/source", "").await;
    assert_eq!((hung.length(), body.len()), (200_000, 60_000));
    assert!(began.elapsed() < ms(2000));
    let (hung, _) = server.get("/source", "range: bytes=0-9\r\n").await;
    assert!(hung.status() >= 500 && hung.length() > 0, "{}", hung.head);
}

#[tokio::test]
async fn a_credential_that_ends_ends_the_transfer() {
    let server = Server::start(limits()).await;
    server.folder.write("large", &content(LARGE));
    let mut client = server.send("GET /mine/large", "").await;
    assert_eq!(client.status(), 200);
    let began = Instant::now();
    let mut length = 0;
    let mut buffer = [0; 8 * 1024];
    while let Ok(read @ 1..) = within(client.stream.read(&mut buffer)).await {
        length += read;
        tokio::time::sleep(ms(20)).await;
        assert!(began.elapsed() < Duration::from_secs(6));
    }
    assert!(length < LARGE);
}

#[tokio::test]
async fn an_ending_application_waits_for_transfers() {
    for (patience, whole) in [(ms(20_000), true), (ms(300), false)] {
        let server = Server::start(LifecycleConfig {
            drain_timeout: patience,
            abort_timeout: ms(500),
            ..limits()
        })
        .await;
        let bytes = content(LARGE);
        server.folder.write("large", &bytes);
        let mut client = server.send("GET /files/large", "").await;
        server.stop.cancel();
        tokio::time::sleep(ms(500)).await;
        let body = client.rest().await;
        assert_eq!(body.len() == LARGE, whole, "{}", body.len());
        let ended = within(server.serving).await.unwrap();
        assert_eq!(ended.is_ok(), whole, "{ended:?}");
    }
}

#[tokio::test]
async fn a_route_with_files_answers_with_nothing_else() {
    let route = |endpoint: Endpoint, contract: Contract| {
        let endpoint = endpoint.contract(contract.response_file());
        let api = Api::new("files").route(endpoint, || async { "x" });
        api.check().map_err(|error| error.to_string())
    };
    let get = || Endpoint::new(HttpMethod::Get, "/file", Access::Public, 200);
    let plain = Contract::default;
    assert_eq!(route(get(), plain()), Ok(()));
    let json = plain().response_json(serde_json::json!({"type": "object"}));
    assert!(route(get(), json).is_err());
    let post = Endpoint::new(HttpMethod::Post, "/file", Access::Public, 200);
    assert!(route(post, plain()).is_err());
    let created = Endpoint::new(HttpMethod::Get, "/file", Access::Public, 201);
    assert!(route(created, plain()).unwrap_err().contains("file route"));
}

/// Access that ends while the first bytes are read, or later.
#[tokio::test]
async fn a_file_ends_with_any_of_its_tokens() {
    for (size, second) in [(100, false), (100, true), (200_000, false), (200_000, true)] {
        let reads = Arc::new(Semaphore::new(if size == 100 { 0 } else { 4 }));
        let tokens = [CancellationToken::new(), CancellationToken::new()];
        let (given, source) = (tokens.clone(), reads.clone());
        let endpoint = Endpoint::new(HttpMethod::Get, "/file", Access::Public, 200);
        let running = Api::new("files")
            .route(
                endpoint.contract(Contract::default().response_file()),
                move || {
                    let source = Slowly {
                        bytes: content(size),
                        reads: source.clone(),
                        ends: size,
                    };
                    let [one, two] = given.clone();
                    async move {
                        let file = FileReply::from_source(source, size as u64);
                        Ok::<_, ApiError>(file.until(one).until(two))
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let request = apikit_rs::axum::http::Request::get("/file")
            .body(apikit_rs::axum::body::Body::empty())
            .unwrap();
        let asked = tokio::spawn(async move {
            let response = tower::ServiceExt::oneshot(running.router(), request).await;
            let (head, body) = response.unwrap().into_parts();
            let body = apikit_rs::axum::body::to_bytes(body, usize::MAX).await;
            running.shutdown().await.unwrap();
            (head.status.as_u16(), body.is_ok())
        });
        tokio::time::sleep(ms(100)).await;
        tokens[usize::from(second)].cancel();
        // Whatever the source still has comes too late.
        tokio::time::sleep(ms(100)).await;
        reads.add_permits(100);
        let expected = if size == 100 {
            (404, true)
        } else {
            (200, false)
        };
        assert_eq!(within(asked).await.unwrap(), expected, "{size} {second}");
    }
}

/// The clock of a file system goes in steps: a change right after a file was opened
/// must not leave the time it had.
#[tokio::test]
async fn a_change_right_after_opening_is_noticed() {
    let folder = Folder::new();
    let path = folder.0.join("file");
    let endpoint = Endpoint::new(HttpMethod::Get, "/file", Access::Public, 200);
    let running = Api::new("files")
        .route(
            endpoint.contract(Contract::default().response_file()),
            move || {
                let path = path.clone();
                async move {
                    std::fs::write(&path, b"first").unwrap();
                    let file = FileReply::open(&path).await;
                    let mut change = std::fs::File::options().write(true).open(&path).unwrap();
                    change.write_all(b"other").unwrap();
                    file
                }
            },
        )
        .build()
        .await
        .unwrap();
    for _ in 0..100 {
        let request =
            apikit_rs::axum::http::Request::get("/file").body(apikit_rs::axum::body::Body::empty());
        let answer = tower::ServiceExt::oneshot(running.router(), request.unwrap());
        assert_eq!(answer.await.unwrap().status(), 500);
    }
}
