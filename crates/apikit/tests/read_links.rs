//! Addresses that a browser can open without a credential, over real
//! connections: for one file, a short time and as long as the access lasts.
#![cfg(feature = "files")]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::http::HeaderMap,
    core::{CancellationToken, OperationContext},
    files::{FileReply, ReadLink, ReadLinkLimits, ReadLinks},
    prelude::*,
    AppError,
};
use std::{
    collections::HashSet,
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
    task::JoinHandle,
};

const LARGE: usize = 12 * 1024 * 1024;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), work)
        .await
        .expect("bounded test")
}

/// `Bearer NAME`, or `Bearer NAME brief` for a credential that soon ends.
struct Names;

#[async_trait::async_trait]
impl Authenticator for Names {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        let text = headers.get("authorization").and_then(|it| it.to_str().ok());
        let text = text.and_then(|it| it.strip_prefix("Bearer "));
        let text = text.ok_or(AuthenticationError::MissingCredentials)?;
        let (name, brief) = text
            .split_once(' ')
            .map_or((text, false), |it| (it.0, true));
        PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("tests").unwrap(),
                SubjectId::new(name).unwrap(),
            ),
            None,
            [],
            [],
            AuthenticationMethod::ApiKey,
            brief.then(|| SystemTime::now() + ms(1000)),
        )
        .map_err(|_| AuthenticationError::InvalidCredentials)
    }
}

struct Server {
    folder: PathBuf,
    address: SocketAddr,
    links: ReadLinks,
    /// Whose access was taken away.
    barred: Arc<Mutex<HashSet<String>>>,
    serving: JoinHandle<Result<(), AppError>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.serving.abort();
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        let mut lines = self.head.lines().filter_map(|line| line.split_once(": "));
        lines.find(|line| line.0 == name).map(|line| line.1)
    }
}

impl Server {
    async fn start(limits: ReadLinkLimits) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("apikit-links-{}-{next}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("clip.mp4"), vec![7; LARGE]).unwrap();
        std::fs::write(folder.join("cat.svg"), "<svg/>").unwrap();
        let links = ReadLinks::new(limits);
        let barred = Arc::new(Mutex::new(HashSet::new()));
        let (gives, root, bars) = (links.clone(), folder.clone(), barred.clone());
        let running = Api::new("links")
            .authenticator(Names)
            .route(
                Endpoint::new(
                    HttpMethod::Post,
                    "/links/{name}",
                    Access::Authenticated,
                    200,
                ),
                move |caller: AuthenticatedRequest, Path(name): Path<String>| {
                    let link = gives.create(&caller.principal, name, Duration::from_secs(3));
                    async move { link.map(|link| link.expose().to_owned()) }
                },
            )
            .read_links("/shown", links.clone(), move |_, link: ReadLink| {
                let path = root.join(link.target());
                let barred = bars
                    .lock()
                    .unwrap()
                    .contains(link.owner().subject().as_str());
                async move {
                    if barred {
                        return Err(ApiError::new(StatusCode::FORBIDDEN, "barred", "not you"));
                    }
                    FileReply::open(path).await
                }
            })
            .build()
            .await
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let serving = running.serve_listener_with_shutdown(listener, CancellationToken::new());
        Self {
            folder,
            address,
            links,
            barred,
            serving: tokio::spawn(serving),
        }
    }

    async fn send(&self, line: &str, headers: &str) -> TcpStream {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(16 * 1024).unwrap();
        let mut stream = socket.connect(self.address).await.unwrap();
        let request = format!("{line} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n{headers}\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        stream
    }

    async fn ask(&self, line: &str, headers: &str) -> Answer {
        let mut stream = self.send(line, headers).await;
        let mut head = Vec::new();
        let _ = within(stream.read_to_end(&mut head)).await;
        let end = head.windows(4).position(|it| it == b"\r\n\r\n").unwrap();
        let body = head.split_off(end + 4);
        let head = String::from_utf8(head).unwrap();
        Answer {
            status: head[9..12].parse().unwrap(),
            head,
            body,
        }
    }

    async fn link(&self, caller: &str, name: &str) -> Answer {
        let headers = format!("authorization: Bearer {caller}\r\ncontent-length: 0\r\n");
        self.ask(&format!("POST /links/{name}"), &headers).await
    }

    async fn address(&self, caller: &str, name: &str) -> String {
        let link = self.link(caller, name).await;
        assert_eq!(link.status, 200);
        format!("/shown/{}", String::from_utf8(link.body).unwrap())
    }

    async fn get(&self, path: &str, headers: &str) -> Answer {
        self.ask(&format!("GET {path}"), headers).await
    }
}

/// Reads slowly until the connection ends. Returns how much came.
async fn slowly(mut stream: TcpStream) -> usize {
    let (mut length, mut buffer) = (0, [0; 8 * 1024]);
    while let Ok(read @ 1..) = within(stream.read(&mut buffer)).await {
        length += read;
        tokio::time::sleep(ms(20)).await;
    }
    length
}

#[tokio::test]
async fn an_address_shows_one_file_for_a_short_time() {
    let server = Server::start(ReadLinkLimits::default()).await;
    let nobody = server.ask("POST /links/clip.mp4", "content-length: 0\r\n");
    assert_eq!(nobody.await.status, 401);
    let began = Instant::now();
    let clip = server.address("ada", "clip.mp4").await;
    // What a player asks for, without any credential.
    let part = server.get(&clip, "range: bytes=1000-1999\r\n").await;
    assert_eq!((part.status, part.body.len()), (206, 1000));
    assert_eq!(part.header("content-type"), Some("video/mp4"));
    assert_eq!(part.header("cache-control"), Some("private, no-store"));
    assert_eq!(part.header("referrer-policy"), Some("no-referrer"));
    let beyond = server.get(&clip, "range: bytes=99999999-\r\n").await;
    assert_eq!(beyond.status, 416);
    assert_eq!(beyond.header("cache-control"), Some("private, no-store"));
    let head = server.ask(&format!("HEAD {clip}"), "").await;
    assert_eq!(head.header("content-length"), Some(&*LARGE.to_string()));
    // Opened as a page of its own it may run nothing.
    let picture = server.address("ada", "cat.svg").await;
    let picture = server.get(&picture, "").await;
    assert_eq!(picture.body, b"<svg/>");
    let policy = picture.header("content-security-policy").unwrap();
    assert!(
        policy.starts_with("sandbox; default-src 'none'"),
        "{policy}"
    );

    // One that was not given out, and one that is over, tell nothing.
    let unknown = server.get(&format!("/shown/{}", "0".repeat(32)), "").await;
    assert_eq!(unknown.status, 404);
    // A transfer that began in time goes on.
    let last = server.send(&format!("GET {clip}"), "").await;
    tokio::time::sleep(Duration::from_millis(3100).saturating_sub(began.elapsed())).await;
    let over = server.get(&clip, "").await;
    assert_eq!(over.status, 404);
    assert_eq!(over.header("cache-control"), Some("private, no-store"));
    let mut rest = Vec::new();
    let mut last = last;
    within(last.read_to_end(&mut rest)).await.unwrap();
    assert!(rest.len() > LARGE);
}

#[tokio::test]
async fn it_ends_with_the_access_of_its_owner() {
    let server = Server::start(ReadLinkLimits::default()).await;
    let of_bob = server.address("bob", "cat.svg").await;
    // The application decides anew each time.
    let clip = server.address("ada", "clip.mp4").await;
    server.barred.lock().unwrap().insert("ada".into());
    assert_eq!(server.get(&clip, "").await.status, 403);
    server.barred.lock().unwrap().clear();

    // Taken away while it is sent.
    let sending = server.send(&format!("GET {clip}"), "").await;
    let sending = tokio::spawn(slowly(sending));
    tokio::time::sleep(ms(300)).await;
    let of_ada = |link: &ReadLink| link.owner().subject().as_str() == "ada";
    assert_eq!(server.links.revoke_where(of_ada), 1);
    assert_eq!(server.links.revoke_where(of_ada), 0);
    // Before its own time is over.
    assert_eq!(server.get(&of_bob, "").await.status, 200);
    let began = Instant::now();
    assert!(sending.await.unwrap() < LARGE);
    assert!(began.elapsed() < Duration::from_secs(8));
    assert_eq!(server.get(&clip, "").await.status, 404);

    // Its credential ends: for new requests, and for one under way.
    let brief = server.address("ada brief", "clip.mp4").await;
    let sending = server.send(&format!("GET {brief}"), "").await;
    assert!(slowly(sending).await < LARGE);
    assert_eq!(server.get(&brief, "").await.status, 404);
}

#[tokio::test]
async fn nobody_fills_the_memory_or_takes_the_room_of_others() {
    let mut limits = ReadLinkLimits::default();
    limits.max_links_per_owner = 2;
    limits.max_links = 3;
    let server = Server::start(limits).await;
    let first = server.address("ada", "cat.svg").await;
    server.address("ada", "cat.svg").await;
    let refused = server.link("ada", "cat.svg").await;
    assert_eq!(refused.status, 429);
    // None that is in use was given up for it.
    assert_eq!(server.get(&first, "").await.status, 200);
    server.address("bob", "cat.svg").await;
    assert_eq!(server.link("eve", "cat.svg").await.status, 429);
    tokio::time::sleep(ms(3100)).await;
    server.address("ada", "cat.svg").await;
}

/// The list is tidied up while the file of an address that is over is still sent.
#[tokio::test]
async fn one_that_is_over_can_still_be_taken_away() {
    let mut limits = ReadLinkLimits::default();
    limits.max_links_per_owner = 1;
    limits.max_links = 1;
    let server = Server::start(limits).await;
    let clip = server.address("ada", "clip.mp4").await;
    let sending = tokio::spawn(slowly(server.send(&format!("GET {clip}"), "").await));
    tokio::time::sleep(ms(3100)).await;
    // It takes no room any more.
    server.address("ada", "cat.svg").await;
    assert_eq!(server.links.revoke_where(|it| it.target() == "clip.mp4"), 1);
    let began = Instant::now();
    assert!(sending.await.unwrap() < LARGE);
    assert!(began.elapsed() < Duration::from_secs(8));
}

#[tokio::test]
async fn a_lifetime_may_be_as_long_as_the_limit_allows() {
    let mut limits = ReadLinkLimits::default();
    limits.max_lifetime = Duration::MAX;
    let owner = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("tests").unwrap(),
            SubjectId::new("ada").unwrap(),
        ),
        None,
        [],
        [],
        AuthenticationMethod::ApiKey,
        None,
    );
    let links = ReadLinks::new(limits);
    links.create(&owner.unwrap(), "x", Duration::MAX).unwrap();
}

/// Everything that is logged, at every level.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn an_address_is_in_no_log_and_no_error() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
        .with_writer(move || writer.clone())
        .finish();
    // Of all tests here: one for this thread alone misses what others met first.
    tracing::subscriber::set_global_default(subscriber).unwrap();
    let server = Server::start(ReadLinkLimits::default()).await;
    let link = server.address("ada", "gone.mp4").await;
    let secret = link.strip_prefix("/shown/").unwrap();
    let missing = server.get(&link, "").await;
    assert_eq!(missing.status, 404);
    server.links.revoke_where(|link| {
        assert!(!format!("{:?}", link.target()).contains(secret));
        true
    });
    let over = server.get(&link, "").await;
    for answer in [missing, over] {
        assert!(!answer.head.contains(secret));
        assert!(!String::from_utf8(answer.body).unwrap().contains(secret));
    }
    assert!(!format!("{:?}", server.links).contains(secret));
    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("/shown/{link}"), "nothing was logged: {log}");
    let lines: Vec<_> = log.lines().filter(|line| line.contains(secret)).collect();
    assert!(lines.is_empty(), "{lines:#?}");
}
