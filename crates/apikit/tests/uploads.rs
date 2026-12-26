//! Uploads over real connections that break, stall, repeat themselves and come
//! twice, and a server that stops in the middle.
#![cfg(feature = "uploads")]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::http::HeaderMap,
    core::{CancellationToken, OperationContext},
    prelude::*,
    uploads::{Finished, Upload, UploadLimits, UploadOwner, UploadRules, UploadedFile, Uploads},
    AppError, Config, LifecycleConfig,
};
use std::{
    collections::BTreeMap,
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
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

const LARGE: usize = 5 * 1024 * 1024;

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

async fn within<T>(work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .expect("bounded test")
}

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
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("apikit-uploads-{}-{next}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// Until more than this of an upload is in its file. Asking for the offset would
    /// take the upload away from whoever is sending.
    async fn has_more_than(&self, path: &str, length: usize) {
        let id = path.rsplit('/').next().unwrap();
        let part = self.0.join(format!("unfinished/{id}.upload"));
        within(async {
            while std::fs::metadata(&part).unwrap().len() <= length as u64 {
                tokio::time::sleep(ms(5)).await;
            }
        })
        .await;
    }

    fn unfinished(&self) -> Vec<String> {
        let files = std::fs::read_dir(self.0.join("unfinished")).unwrap();
        let mut names: Vec<_> = files
            .map(|file| file.unwrap().file_name().into_string().unwrap())
            .filter(|name| name != "uploads.lock")
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `Bearer NAME`, or `Bearer NAME brief` for a credential that soon ends.
struct Names;

#[async_trait]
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

/// Keeps what is finished in the folder above.
#[derive(Default)]
struct Rules {
    begun: Mutex<Vec<u64>>,
    finished: Mutex<u32>,
    /// What the next ones to finish are told instead.
    refusals: Mutex<Vec<StatusCode>>,
    takes: Mutex<Duration>,
    /// Whether it fails after the file has its place.
    fails_late: Mutex<bool>,
    /// The next one to finish panics.
    panics: Mutex<bool>,
    undone: Mutex<Vec<String>>,
    /// Cancels all when one begins or is finished.
    cancels: Mutex<Option<Uploads>>,
}

#[async_trait]
impl UploadRules for Rules {
    async fn begin(
        &self,
        _: &AppState,
        _: Option<&PrincipalContext>,
        upload: &Upload,
        reserved: u64,
    ) -> ApiResult<()> {
        self.begun.lock().unwrap().push(reserved);
        if let Some(uploads) = &*self.cancels.lock().unwrap() {
            let this = uploads.list_where(|it| it.id() == upload.id());
            assert!(this.is_empty(), "it is not allowed yet");
        }
        self.cancel().await;
        if upload.metadata("filename") == Some("../no") {
            return Err(ApiError::invalid("not this name"));
        }
        Ok(())
    }

    async fn finish(
        &self,
        _: &AppState,
        upload: &Upload,
        file: &UploadedFile,
    ) -> ApiResult<Finished> {
        *self.finished.lock().unwrap() += 1;
        let takes = *self.takes.lock().unwrap();
        tokio::time::sleep(takes).await;
        assert!(!std::mem::take(&mut *self.panics.lock().unwrap()), "a bug");
        let refusal = self.refusals.lock().unwrap().pop();
        if let Some(status) = refusal {
            let error = ApiError::new(status, "refused", "not now");
            if status == StatusCode::UNPROCESSABLE_ENTITY {
                return Ok(Finished::Refused(error));
            }
            return Err(error);
        }
        self.cancel().await;
        let folder = file.path().parent().unwrap().parent().unwrap();
        if let Ok(found) = std::fs::metadata(file.path()) {
            assert_eq!(upload.size(), found.len());
        }
        file.move_to(folder.join("done")).await?;
        if std::mem::take(&mut *self.fails_late.lock().unwrap()) {
            return Err(ApiError::unexpected("the database is gone"));
        }
        Ok(Finished::Accepted)
    }

    async fn undo(&self, _: &AppState, upload: &Upload, file: &UploadedFile) {
        let folder = file.path().parent().unwrap().parent().unwrap();
        let _ = std::fs::remove_file(folder.join("done"));
        self.undone.lock().unwrap().push(upload.id().to_owned());
    }
}

impl Rules {
    async fn cancel(&self) {
        let uploads = self.cancels.lock().unwrap().take();
        if let Some(uploads) = uploads {
            assert_eq!(within(uploads.cancel_where(|_| true)).await, 1);
        }
    }
}

struct Server {
    address: SocketAddr,
    rules: Arc<Rules>,
    uploads: Uploads,
    stop: CancellationToken,
    serving: JoinHandle<Result<(), AppError>>,
}

#[derive(Debug)]
struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        let mut lines = self.head.lines().filter_map(|line| line.split_once(": "));
        lines.find(|line| line.0 == name).map(|line| line.1)
    }

    fn offset(&self) -> usize {
        let offset = self.header("upload-offset");
        offset
            .unwrap_or_else(|| panic!("{self:?}"))
            .parse()
            .unwrap()
    }
}

const ADA: &str = "authorization: Bearer ada\r\ntus-resumable: 1.0.0\r\n";
const BOB: &str = "authorization: Bearer bob\r\ntus-resumable: 1.0.0\r\n";

fn limits() -> UploadLimits {
    let mut limits = UploadLimits::default();
    limits.max_size = 10 * 1024 * 1024;
    limits.max_reserved_bytes = 20 * 1024 * 1024;
    limits.max_open_per_owner = 3;
    limits.max_receiving = 2;
    limits
}

impl Server {
    async fn start(folder: &Folder) -> Self {
        Self::with(folder, limits(), Access::Authenticated).await
    }

    async fn with(folder: &Folder, limits: UploadLimits, access: Access) -> Self {
        Self::with_rules(folder, limits, access, Rules::default()).await
    }

    async fn with_rules(
        folder: &Folder,
        limits: UploadLimits,
        access: Access,
        rules: Rules,
    ) -> Self {
        let rules = Arc::new(rules);
        let uploads = Uploads::new(folder.0.join("unfinished"), limits, rules.clone());
        let running = Api::new("uploads")
            // Far less than a slow client needs, room for one request, and bodies
            // that are much smaller than a file.
            .config(Config {
                request_timeout: ms(2000),
                max_concurrent_requests: 1,
                max_body_bytes: 1000,
            })
            .lifecycle(LifecycleConfig {
                stall_timeout: ms(700),
                ..LifecycleConfig::default()
            })
            .authenticator(Names)
            .uploads("/files", access, uploads.clone())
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
            address,
            rules,
            uploads,
            stop,
            serving,
        }
    }

    async fn stop(self) {
        self.stop.cancel();
        within(self.serving).await.unwrap().unwrap();
    }

    async fn send(&self, head: &str, body: &[u8]) -> TcpStream {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        let head = format!("{head}host: x\r\nconnection: close\r\n\r\n");
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        stream
    }

    async fn ask(&self, head: &str, body: &[u8]) -> Answer {
        read(self.send(head, body).await).await
    }

    async fn begin(&self, caller: &str, size: usize) -> Answer {
        let head = format!("POST /files HTTP/1.1\r\n{caller}upload-length: {size}\r\n");
        self.ask(&head, b"").await
    }

    /// Its path.
    async fn begun(&self, size: usize) -> String {
        let answer = self.begin(ADA, size).await;
        assert_eq!(answer.status, 201, "{answer:?}");
        format!("/{}", answer.header("location").unwrap())
    }

    async fn offset(&self, path: &str) -> Answer {
        self.ask(&format!("HEAD {path} HTTP/1.1\r\n{ADA}"), b"")
            .await
    }

    async fn append(&self, path: &str, offset: usize, bytes: &[u8]) -> Answer {
        self.ask(&piece(path, ADA, offset, bytes.len()), bytes)
            .await
    }
}

fn piece(path: &str, caller: &str, offset: usize, length: usize) -> String {
    format!(
        "PATCH {path} HTTP/1.1\r\n{caller}content-type: application/offset+octet-stream\r\n\
         upload-offset: {offset}\r\ncontent-length: {length}\r\n"
    )
}

async fn read(mut stream: TcpStream) -> Answer {
    let mut answer = Vec::new();
    let _ = within(stream.read_to_end(&mut answer)).await;
    let answer = String::from_utf8(answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").expect("an answer");
    Answer {
        status: head[9..12].parse().unwrap(),
        head: head.to_owned(),
        body: body.to_owned(),
    }
}

#[tokio::test]
async fn a_file_arrives_in_pieces() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let bytes = content(LARGE);
    let begun = server.begin(ADA, LARGE).await;
    assert_eq!(begun.header("tus-resumable"), Some("1.0.0"));
    assert_eq!(begun.offset(), 0);
    let location = begun.header("location").unwrap();
    let id = location.strip_prefix("files/").unwrap();
    assert_eq!(id.len(), 32);
    let path = format!("/{location}");
    let mut offset = 0;
    // Not of the same size, and none of it is.
    for piece in [1, 999_999, 0, 1_500_000, LARGE - 2_500_000] {
        let sent = &bytes[offset..offset + piece];
        let answer = server.append(&path, offset, sent).await;
        offset += piece;
        assert_eq!(
            (answer.status, answer.offset()),
            (204, offset),
            "{answer:?}"
        );
        assert_eq!(answer.header("upload-expires").is_some(), offset < LARGE);
        let status = server.offset(&path).await;
        assert_eq!((status.status, status.offset()), (200, offset));
        assert_eq!(status.header("upload-length"), Some(&*LARGE.to_string()));
        assert_eq!(status.header("cache-control"), Some("no-store"));
    }
    assert!(std::fs::read(folder.0.join("done")).unwrap() == bytes);
    // A last answer that was lost can be asked for, and nothing happens twice.
    let again = server.append(&path, LARGE - 10, &bytes[LARGE - 10..]).await;
    assert_eq!((again.status, again.offset()), (409, LARGE));
    assert_eq!(server.append(&path, LARGE, b"").await.status, 204);
    assert_eq!(*server.rules.finished.lock().unwrap(), 1);
    assert_eq!(folder.unfinished(), [format!("{id}.upload.json")]);
}

#[tokio::test]
async fn a_broken_connection_costs_only_what_was_under_way() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let bytes = content(LARGE);
    let path = server.begun(LARGE).await;
    let head = piece(&path, ADA, 0, LARGE);
    let broken = server.send(&head, &bytes[..2_000_000]).await;
    folder.has_more_than(&path, 0).await;
    drop(broken);
    let mut offset = server.offset(&path).await.offset();
    assert!(offset > 0 && offset <= 2_000_000, "{offset}");

    // Repeated, overlapping and beyond a gap: nothing is written, and the answer
    // says where to go on.
    for wrong in [0, offset - 1, offset + 1] {
        let answer = server
            .append(&path, wrong, &bytes[wrong..wrong + 1000])
            .await;
        assert_eq!((answer.status, answer.offset()), (409, offset));
        assert!(answer.body.contains("upload_offset_mismatch"));
    }
    // A connection that is dead without anybody knowing.
    let head = piece(&path, ADA, offset, LARGE - offset);
    let silent = server.send(&head, &bytes[offset..offset + 300_000]).await;
    folder.has_more_than(&path, offset).await;
    let began = Instant::now();
    let now = server.offset(&path).await.offset();
    assert!(began.elapsed() < ms(600), "it does not wait for the first");
    assert!(now > offset);
    offset = now;
    let rest = server.append(&path, offset, &bytes[offset..]).await;
    assert_eq!(rest.status, 204, "{rest:?}");
    drop(silent);
    assert!(std::fs::read(folder.0.join("done")).unwrap() == bytes);
}

/// Longer than a request may take, while others take the only place.
#[tokio::test]
async fn a_slow_client_goes_on_and_a_silent_one_does_not() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let bytes = content(100_000);
    let path = server.begun(bytes.len()).await;
    let mut slow = server.send(&piece(&path, ADA, 0, bytes.len()), b"").await;
    for part in bytes.chunks(4000) {
        slow.write_all(part).await.unwrap();
        tokio::time::sleep(ms(100)).await;
        let other = server.ask("GET /other HTTP/1.1\r\n", b"").await;
        assert_eq!(other.body, "other");
    }
    assert_eq!(read(slow).await.status, 204);

    let path = server.begun(1000).await;
    let began = Instant::now();
    let silent = server.send(&piece(&path, ADA, 0, 1000), b"some").await;
    let answer = read(silent).await;
    assert_eq!((answer.status, answer.offset()), (408, 4));
    assert!(began.elapsed() > ms(600) && began.elapsed() < ms(3000));
}

#[tokio::test]
async fn an_upload_belongs_to_whoever_began_it() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let path = server.begun(1000).await;
    for head in [
        format!("HEAD {path} HTTP/1.1\r\n{BOB}"),
        format!("DELETE {path} HTTP/1.1\r\n{BOB}"),
        piece(&path, BOB, 0, 0),
    ] {
        assert_eq!(server.ask(&head, b"").await.status, 404);
    }
    let nobody = format!("HEAD {path} HTTP/1.1\r\ntus-resumable: 1.0.0\r\n");
    assert_eq!(server.ask(&nobody, b"").await.status, 401);
    let cancel = format!("DELETE {path} HTTP/1.1\r\n{ADA}");
    assert_eq!(server.ask(&cancel, b"").await.status, 204);
    assert_eq!(server.offset(&path).await.status, 404);
    assert_eq!(server.ask(&cancel, b"").await.status, 404);
    assert!(folder.unfinished().is_empty());

    // Somebody whose access was taken away, in the middle of it.
    let path = server.begun(1_000_000).await;
    let sending = server.send(&piece(&path, ADA, 0, 1_000_000), b"some").await;
    let of_ada = |upload: &Upload| upload.owner().unwrap().subject() == "ada";
    folder.has_more_than(&path, 0).await;
    assert_eq!(within(server.uploads.cancel_where(of_ada)).await, 1);
    assert_eq!(read(sending).await.status, 409);
    assert_eq!(server.offset(&path).await.status, 404);
    assert!(folder.unfinished().is_empty());

    // A credential that ends.
    let brief = "authorization: Bearer ada brief\r\ntus-resumable: 1.0.0\r\n";
    let path = server.begun(50_000).await;
    let sending = server.send(&piece(&path, brief, 0, 50_000), b"").await;
    let (mut answers, mut sends) = sending.into_split();
    let sends = async {
        for _ in 0..49 {
            let _ = sends.write_all(&[1; 1000]).await;
            tokio::time::sleep(ms(60)).await;
        }
    };
    // Bytes for a connection that is closed may cost the answer on it.
    let mut status = [0; 12];
    tokio::select! {
        () = sends => panic!("nobody ended it"),
        read = answers.read_exact(&mut status) => assert_eq!(read.unwrap(), 12),
    }
    assert_eq!(&status, b"HTTP/1.1 401");
    let offset = server.offset(&path).await.offset();
    assert!(offset > 5000 && offset < 25_000, "{offset}");
}

#[tokio::test]
async fn room_is_kept_and_given_back() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    const MIB: usize = 1024 * 1024;
    let large = server.begin(ADA, 10 * MIB + 1).await;
    assert_eq!(large.status, 413);
    let first = server.begun(10 * MIB).await;
    let second = server.begun(9 * MIB).await;
    // The disk may be shared with everybody; the reserved room is, too.
    assert_eq!(server.begin(BOB, 2 * MIB).await.status, 507);
    server.begun(MIB).await;
    assert_eq!(server.begin(ADA, 0).await.status, 429);
    let own = server.rules.begun.lock().unwrap().clone();
    assert_eq!(own, [10 * MIB, 19 * MIB, 20 * MIB].map(|it| it as u64));

    for path in [first, second] {
        let cancel = format!("DELETE {path} HTTP/1.1\r\n{ADA}");
        assert_eq!(server.ask(&cancel, b"").await.status, 204);
    }
    // A refusal of the application keeps nothing either: "../no".
    let refused = format!(
        "POST /files HTTP/1.1\r\n{ADA}upload-length: {}\r\nupload-metadata: filename Li4vbm8=\r\n",
        10 * MIB
    );
    for _ in 0..5 {
        assert_eq!(server.ask(&refused, b"").await.status, 422);
    }
    assert_eq!(server.begin(BOB, 10 * MIB).await.status, 201);
    assert_eq!(folder.unfinished().len(), 4);

    // More than was said does not get in.
    let path = server.begun(1000).await;
    let more = server.append(&path, 0, &[1; 1001]).await;
    assert_eq!(more.status, 413);
    let head = piece(&path, ADA, 0, 0).replace("content-length: 0", "transfer-encoding: chunked");
    let body = [b"44c\r\n".as_slice(), &[1; 1100], b"\r\n0\r\n\r\n"].concat();
    assert_eq!(server.ask(&head, &body).await.status, 413);
    assert!(server.offset(&path).await.offset() <= 1000);
}

#[tokio::test]
async fn it_goes_on_after_a_restart() {
    let folder = Folder::new();
    let bytes = content(LARGE);
    let server = Server::start(&folder).await;
    let finished = server.begun(10).await;
    server.append(&finished, 0, &bytes[..10]).await;
    let path = server.begun(LARGE).await;
    let id = path.strip_prefix("/files/").unwrap();
    let sending = server
        .send(&piece(&path, ADA, 0, LARGE), &bytes[..3_000_000])
        .await;
    tokio::time::sleep(ms(200)).await;
    // Nobody waits for the client: it can go on later.
    let began = Instant::now();
    server.stop().await;
    assert!(began.elapsed() < ms(500), "{:?}", began.elapsed());
    let paused = read(sending).await;
    assert_eq!(
        (paused.status, paused.header("retry-after")),
        (503, Some("1"))
    );

    let own = "0123456789abcdef0123456789abcdef";
    let unfinished = folder.0.join("unfinished");
    std::fs::write(unfinished.join(format!("{own}.upload")), "never confirmed").unwrap();
    std::fs::write(unfinished.join("notes.upload"), "of somebody else").unwrap();
    let server = Server::start(&folder).await;
    assert!(!unfinished.join(format!("{own}.upload")).exists());
    assert!(unfinished.join("notes.upload").exists());
    assert_eq!(server.offset(&finished).await.offset(), 10);
    let other = format!("HEAD {path} HTTP/1.1\r\n{BOB}");
    assert_eq!(server.ask(&other, b"").await.status, 404);
    let offset = server.offset(&path).await.offset();
    assert_eq!(offset, paused.offset());
    assert!(offset > 0);
    // Its room is still kept.
    assert_eq!(server.begin(BOB, 10 * 1024 * 1024).await.status, 201);
    assert_eq!(server.begin(BOB, 6 * 1024 * 1024).await.status, 507);
    let rest = server.append(&path, offset, &bytes[offset..]).await;
    assert_eq!(rest.status, 204);
    assert!(std::fs::read(folder.0.join("done")).unwrap() == bytes);
    assert!(unfinished.join(format!("{id}.upload.json")).exists());

    // Two processes would write into each other's files.
    let rules = Arc::new(Rules::default());
    let uploads = Uploads::new(&unfinished, limits(), rules);
    let second = Api::new("second").uploads("/files", Access::Public, uploads);
    let error = second.build().await.err().unwrap();
    assert_eq!(error.part(), Some("uploads /files"));
}

#[tokio::test]
async fn finishing_happens_once_or_again_after_a_failure() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let bytes = content(1000);
    let path = server.begun(1000).await;
    let failures = vec![
        StatusCode::SERVICE_UNAVAILABLE,
        StatusCode::INTERNAL_SERVER_ERROR,
    ];
    *server.rules.refusals.lock().unwrap() = failures;
    assert_eq!(server.append(&path, 0, &bytes).await.status, 500);
    // The client may not take it for finished.
    assert_eq!(server.offset(&path).await.status, 503);
    let done = server.offset(&path).await;
    assert_eq!((done.status, done.offset()), (200, 1000));
    assert_eq!(server.offset(&path).await.status, 200);
    assert_eq!(*server.rules.finished.lock().unwrap(), 3);

    // Refused for good.
    let path = server.begun(1000).await;
    *server.rules.refusals.lock().unwrap() = vec![StatusCode::UNPROCESSABLE_ENTITY];
    let refused = server.append(&path, 0, &bytes).await;
    assert_eq!(refused.status, 422);
    // Also for a client that did not get that answer.
    assert_eq!(server.offset(&path).await.status, 422);
    let again = server.append(&path, 1000, b"").await;
    assert_eq!(again.status, 422);
    assert!(again.body.contains(r#""code":"refused""#));
    assert_eq!(*server.rules.finished.lock().unwrap(), 4);

    // The client leaves, and others ask, while it is finished.
    let path = server.begun(1000).await;
    *server.rules.takes.lock().unwrap() = ms(400);
    let sending = server.send(&piece(&path, ADA, 0, 1000), &bytes).await;
    tokio::time::sleep(ms(100)).await;
    drop(sending);
    let status = server.offset(&path).await;
    assert_eq!((status.status, status.offset()), (200, 1000));
    assert_eq!(*server.rules.finished.lock().unwrap(), 5);
    // What was said to each, and none of the files.
    assert_eq!(folder.unfinished().len(), 3);
    assert!(folder.unfinished().iter().all(|it| it.ends_with(".json")));

    let empty = server.begin(ADA, 0).await;
    assert_eq!((empty.status, empty.offset()), (201, 0));
    assert_eq!(std::fs::read(folder.0.join("done")).unwrap(), b"");
}

/// The file has its place already when the application fails or the process ends.
#[tokio::test]
async fn a_file_that_was_taken_is_not_lost_or_forgotten() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let bytes = content(1000);
    let path = server.begun(1000).await;
    *server.rules.fails_late.lock().unwrap() = true;
    assert_eq!(server.append(&path, 0, &bytes).await.status, 500);
    assert!(folder.0.join("done").exists());
    let done = server.offset(&path).await;
    assert_eq!((done.status, done.offset()), (200, 1000));

    let path = server.begun(1000).await;
    *server.rules.fails_late.lock().unwrap() = true;
    assert_eq!(server.append(&path, 0, &bytes).await.status, 500);
    server.stop().await;
    let id = path.strip_prefix("/files/").unwrap();
    let record = folder.0.join(format!("unfinished/{id}.upload.json"));
    assert!(!std::fs::read_to_string(&record)
        .unwrap()
        .contains("accepted"));
    // Nobody asks for it. The new process finds it by itself.
    let server = Server::start(&folder).await;
    within(async {
        while !std::fs::read_to_string(&record)
            .unwrap()
            .contains("accepted")
        {
            tokio::time::sleep(ms(10)).await;
        }
    })
    .await;
    assert_eq!(*server.rules.finished.lock().unwrap(), 1);
    let done = server.offset(&path).await;
    assert_eq!((done.status, done.offset()), (200, 1000));

    // A refusal outlives the process as well.
    let path = server.begun(1000).await;
    *server.rules.refusals.lock().unwrap() = vec![StatusCode::UNPROCESSABLE_ENTITY];
    assert_eq!(server.append(&path, 0, &bytes).await.status, 422);
    server.stop().await;
    // Of a later release, perhaps.
    std::fs::write(&record, r#"{"version":2}"#).unwrap();
    let server = Server::start(&folder).await;
    assert_eq!(server.offset(&path).await.status, 422);
    assert_eq!(*server.rules.finished.lock().unwrap(), 0);
    assert!(record.exists());
}

/// Each removal stops after its first step.
#[tokio::test]
async fn one_that_was_cancelled_does_not_come_back() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let path = server.begun(1000).await;
    server.append(&path, 0, &[1; 1000 - 1]).await;
    server.stop().await;
    let id = path.strip_prefix("/files/").unwrap();
    std::fs::remove_file(folder.0.join(format!("unfinished/{id}.upload.json"))).unwrap();
    let server = Server::start(&folder).await;
    assert_eq!(server.offset(&path).await.status, 404);
    assert!(folder.unfinished().is_empty());

    // While the application decides whether it may begin.
    *server.rules.cancels.lock().unwrap() = Some(server.uploads.clone());
    assert_eq!(server.begin(ADA, 10).await.status, 404);
    assert!(folder.unfinished().is_empty());

    // By the rules themselves, while they finish it: it is finished.
    let path = server.begun(10).await;
    *server.rules.cancels.lock().unwrap() = Some(server.uploads.clone());
    let began = Instant::now();
    assert_eq!(server.append(&path, 0, &[1; 10]).await.status, 204);
    assert!(began.elapsed() < ms(2000));
    assert!(folder.0.join("done").exists());
    // And if it fails, it is cancelled.
    let path = server.begun(10).await;
    *server.rules.cancels.lock().unwrap() = Some(server.uploads.clone());
    *server.rules.fails_late.lock().unwrap() = true;
    assert_eq!(server.append(&path, 0, &[1; 10]).await.status, 500);
    assert_eq!(server.offset(&path).await.status, 404);
    for _ in 0..3 {
        server.begun(6 * 1024 * 1024).await;
    }
}

#[tokio::test]
async fn slow_uploads_leave_room_for_others() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let mut slow = Vec::new();
    for _ in 0..2 {
        let path = server.begun(1000).await;
        slow.push(server.send(&piece(&path, ADA, 0, 1000), b"some").await);
        folder.has_more_than(&path, 0).await;
    }
    let path = server.begun(4).await;
    let busy = server.append(&path, 0, b"some").await;
    assert_eq!((busy.status, busy.header("retry-after")), (503, Some("5")));
    assert_eq!(server.offset(&path).await.status, 200);
    drop(slow);
    within(async {
        while server.append(&path, 0, b"some").await.status == 503 {
            tokio::time::sleep(ms(20)).await;
        }
    })
    .await;
    assert_eq!(server.offset(&path).await.offset(), 4);
}

#[tokio::test]
async fn what_nobody_continues_is_removed() {
    let folder = Folder::new();
    let mut limits = limits();
    limits.idle_timeout = ms(1500);
    let server = Server::with(&folder, limits, Access::Authenticated).await;
    let left = server.begun(10 * 1024 * 1024).await;
    let slow = server.begun(1000).await;
    for offset in 0..10 {
        assert_eq!(server.append(&slow, offset, b"1").await.status, 204);
        tokio::time::sleep(ms(250)).await;
    }
    assert_eq!(server.offset(&left).await.status, 404);
    assert_eq!(server.offset(&slow).await.offset(), 10);
    assert_eq!(folder.unfinished().len(), 2);
    server.begun(10 * 1024 * 1024).await;
}

#[tokio::test]
async fn the_address_alone_is_enough_where_nobody_is_verified() {
    let folder = Folder::new();
    let server = Server::with(&folder, limits(), Access::Public).await;
    let answer = server.begin("tus-resumable: 1.0.0\r\n", 4).await;
    let path = format!("/{}", answer.header("location").unwrap());
    let head = piece(&path, "tus-resumable: 1.0.0\r\n", 0, 4);
    assert_eq!(server.ask(&head, b"some").await.status, 204);
    assert_eq!(server.offset("/files/0123").await.status, 404);
}

#[tokio::test]
async fn what_is_not_the_protocol_is_refused() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let options = server.ask("OPTIONS /files HTTP/1.1\r\n", b"").await;
    assert_eq!(options.status, 204);
    assert_eq!(options.header("tus-version"), Some("1.0.0"));
    let extensions = options.header("tus-extension");
    assert_eq!(extensions, Some("creation,expiration,termination"));
    assert_eq!(options.header("tus-max-size"), Some("10485760"));
    let old = "POST /files HTTP/1.1\r\nauthorization: Bearer ada\r\nupload-length: 1\r\n";
    let old = server.ask(old, b"").await;
    assert_eq!(
        (old.status, old.header("tus-version")),
        (412, Some("1.0.0"))
    );
    for wrong in [
        "",
        "upload-length: -1\r\n",
        "upload-length: +1\r\n",
        "upload-length: 1\r\nupload-length: 2\r\n",
        "upload-length: 99999999999999999999999\r\n",
        "upload-length: 1\r\nupload-metadata: name !\r\n",
        "upload-length: 1\r\nupload-metadata: a YQ==,a YQ==\r\n",
        "upload-length: 1\r\nupload-metadata: name /w==\r\n",
    ] {
        let head = format!("POST /files HTTP/1.1\r\n{ADA}{wrong}");
        assert_eq!(server.ask(&head, b"").await.status, 400, "{wrong}");
    }
    assert!(folder.unfinished().is_empty());

    let head = format!(
        "POST /files HTTP/1.1\r\n{ADA}upload-length: 4\r\n\
         upload-metadata: filename Z3LDvMOfZQ==, is_private\r\n"
    );
    let begun = server.ask(&head, b"").await;
    let path = format!("/{}", begun.header("location").unwrap());
    let metadata = server.offset(&path).await;
    let metadata = metadata.header("upload-metadata");
    assert_eq!(metadata, Some("filename Z3LDvMOfZQ==,is_private"));
    let good = piece(&path, ADA, 0, 4);
    for (from, to, status) in [
        ("offset+octet-stream", "octet-stream", 415),
        (
            "content-type:",
            "content-encoding: gzip\r\ncontent-type:",
            415,
        ),
        ("upload-offset: 0\r\n", "", 400),
        ("upload-offset: 0", "upload-offset: 0x0", 400),
        ("tus-resumable: 1.0.0", "tus-resumable: 0.2.2", 412),
    ] {
        assert!(good.contains(from));
        let answer = server.ask(&good.replace(from, to), b"some").await;
        assert_eq!(answer.status, status, "{to}");
    }
    assert_eq!(server.offset(&path).await.offset(), 0);
    assert_eq!(server.ask(&good, b"some").await.status, 204);
}

#[tokio::test]
async fn an_operation_can_begin_one() {
    let folder = Folder::new();
    let rules = Arc::new(Rules::default());
    let uploads = Uploads::new(folder.0.join("unfinished"), limits(), rules);
    let begins = uploads.clone();
    let running = Api::new("uploads")
        .authenticator(Names)
        .uploads("/files", Access::Authenticated, uploads)
        .route(
            Endpoint::new(HttpMethod::Post, "/albums", Access::Authenticated, 200),
            move |State(state): State<AppState>, caller: AuthenticatedRequest| {
                let begins = begins.clone();
                async move {
                    let metadata = BTreeMap::from([("album".to_owned(), "x".to_owned())]);
                    let upload = begins.create(&state, Some(&caller.principal), 3, metadata);
                    Ok::<_, ApiError>(upload.await?.id().to_owned())
                }
            },
        )
        .build()
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let stop = CancellationToken::new();
    let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, stop.clone()));
    let ask = |head: String, body: &'static [u8]| async move {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let head = format!("{head}host: x\r\nconnection: close\r\n\r\n");
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(body).await.unwrap();
        read(stream).await
    };
    let id = ask(
        format!("POST /albums HTTP/1.1\r\n{ADA}content-length: 0\r\n"),
        b"",
    )
    .await;
    let path = format!("/files/{}", id.body);
    assert_eq!(ask(piece(&path, BOB, 0, 3), b"abc").await.status, 404);
    assert_eq!(ask(piece(&path, ADA, 0, 3), b"abc").await.status, 204);
    stop.cancel();
    within(serving).await.unwrap().unwrap();
}

fn caller(name: &str) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("tests").unwrap(),
            SubjectId::new(name).unwrap(),
        ),
        None,
        [],
        [],
        AuthenticationMethod::ApiKey,
        None,
    )
    .unwrap()
}

/// Without any request: from a loop, a timer or a command of the program.
#[tokio::test]
async fn a_program_begins_and_lists_them_itself() {
    let folder = Folder::new();
    let rules = Arc::new(Rules::default());
    let uploads = Uploads::new(folder.0.join("unfinished"), limits(), rules.clone());
    let running = Api::new("uploads")
        .uploads("/files", Access::Public, uploads.clone())
        .build()
        .await
        .unwrap();
    let state = running.state().clone();
    let begin = |name: &str, size: u64| {
        let (uploads, state, caller) = (uploads.clone(), state.clone(), caller(name));
        async move {
            let metadata = BTreeMap::from([("filename".to_owned(), "x".to_owned())]);
            let upload = uploads.create(&state, Some(&caller), size, metadata).await;
            upload.map(|upload| upload.id().to_owned())
        }
    };
    let ada = begin("ada", 3).await.unwrap();
    let bob = begin("bob", 1000).await.unwrap();

    let of = |name: &str| {
        let owner = UploadOwner::of(&caller(name));
        uploads.list_where(move |upload| upload.owner() == Some(&owner))
    };
    let (all, found) = (uploads.list_where(|_| true), of("bob"));
    let mut ids = [&*ada, &*bob];
    ids.sort_unstable();
    assert_eq!([all[0].upload().id(), all[1].upload().id()], ids);
    assert_eq!(found.len(), 1);
    let upload = found[0].upload();
    assert_eq!((upload.id(), upload.size()), (&*bob, 1000));
    assert_eq!(upload.metadata("filename"), Some("x"));
    assert_eq!(found[0].received(), 0);
    let left = found[0].idle_left().unwrap();
    assert!(left <= limits().idle_timeout && left > limits().idle_timeout - ms(20_000));

    // The rules may ask, and what is cancelled is gone from the list at once.
    assert_eq!(uploads.cancel_where(|upload| upload.id() == bob).await, 1);
    assert_eq!(of("bob").len(), 0);

    // An empty file has arrived, so the application has its say now.
    let before = *rules.finished.lock().unwrap();
    begin("ada", 0).await.unwrap();
    assert_eq!(*rules.finished.lock().unwrap(), before + 1);
    assert_eq!(std::fs::metadata(folder.0.join("done")).unwrap().len(), 0);
    *rules.refusals.lock().unwrap() = vec![StatusCode::UNPROCESSABLE_ENTITY];
    let refused = begin("ada", 0).await.unwrap_err();
    assert_eq!(
        (refused.status().as_u16(), refused.code()),
        (422, "refused")
    );
    // Undecided: whoever began it knows its name, and it is finished later.
    *rules.refusals.lock().unwrap() = vec![StatusCode::SERVICE_UNAVAILABLE];
    let undecided = begin("ada", 0).await.unwrap();
    let waiting = uploads.list_where(|upload| upload.size() == 0);
    assert_eq!((waiting.len(), waiting[0].idle_left()), (1, None));
    assert_eq!(waiting[0].upload().id(), undecided);

    within(running.shutdown()).await.unwrap();
    assert_eq!(uploads.list_where(|_| true).len(), 0);
    let late = begin("ada", 3).await.unwrap_err();
    assert_eq!(late.code(), "uploads_unavailable");
}

#[tokio::test]
async fn the_list_tells_how_much_arrived() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let path = server.begun(1000).await;
    assert_eq!(server.append(&path, 0, &[7; 300]).await.status, 204);
    let found = server.uploads.list_where(|_| true);
    assert_eq!((found.len(), found[0].received()), (1, 300));
    let half = server.append(&path, 300, &[7; 700]).await;
    assert_eq!(half.status, 204);
    assert_eq!(server.uploads.list_where(|_| true).len(), 0);
    server.stop().await;
}

/// A client that sends a large piece before it looks at the answer.
#[tokio::test]
async fn a_piece_that_is_refused_gets_its_answer() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let bytes = content(LARGE);
    let path = server.begun(LARGE).await;
    for (caller, path, offset, status) in [
        (ADA, &*path, 1, 409),
        (BOB, &*path, 0, 404),
        ("tus-resumable: 1.0.0\r\n", &*path, 0, 401),
        (ADA, "/files", 0, 413),
    ] {
        let head = piece(path, caller, offset, LARGE);
        let answer = server.ask(&head, &bytes).await;
        assert_eq!(answer.status, status, "{answer:?}");
        if status == 409 {
            assert_eq!(answer.offset(), 0);
        }
    }
    server.stop().await;
}

/// Nor is the answer lost when the server ends while a client sends.
#[tokio::test]
async fn a_piece_that_the_end_cuts_off_gets_its_answer() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let bytes = content(LARGE);
    let path = server.begun(LARGE).await;
    let (first, rest) = bytes.split_at(LARGE / 2);
    let mut sending = server.send(&piece(&path, ADA, 0, LARGE), first).await;
    folder.has_more_than(&path, 0).await;
    let stopping = tokio::spawn(server.stop());
    tokio::time::sleep(ms(200)).await;
    for part in rest.chunks(LARGE / 16) {
        sending.write_all(part).await.unwrap();
        tokio::time::sleep(ms(20)).await;
    }
    let answer = read(sending).await;
    assert_eq!(answer.status, 503, "{answer:?}");
    assert!(answer.body.contains("upload_paused") && answer.offset() > 0);
    // Without an error: nothing was cut off.
    within(stopping).await.unwrap();
}

#[tokio::test]
async fn an_error_tells_which_part_is_missing() {
    let folder = Folder::new();
    let good = || Uploads::new(folder.0.join("good"), limits(), Rules::default());
    // A file is where the folder should be.
    std::fs::write(folder.0.join("file"), "").unwrap();
    let bad = Uploads::new(folder.0.join("file"), limits(), Rules::default());
    let api = Api::new("parts")
        .uploads("/a/b", Access::Public, good())
        .uploads("/a.b", Access::Public, bad);
    let error = api.build().await.err().unwrap();
    assert_eq!(error.part(), Some("uploads /a.b"));

    let mut none = limits();
    none.max_open = 0;
    let none = Uploads::new(folder.0.join("none"), none, Rules::default());
    let api = Api::new("parts").uploads("/files", Access::Public, none);
    let error = api.build().await.err().unwrap();
    assert_eq!(error.part(), Some("uploads /files"));

    for (path, part) in [("/", "folder /"), ("/web", "folder /web")] {
        let missing = apikit_rs::files::StaticFolder::new(folder.0.join("missing"));
        let api = Api::new("parts")
            .uploads("/files", Access::Public, good())
            .folder(path, Access::Public, missing);
        let error = api.build().await.err().unwrap();
        assert_eq!(error.part(), Some(part));
        assert!(error.to_string().contains("no such folder"), "{error}");
    }
    // What it is not about: the application as a whole.
    let error = Api::new("")
        .build()
        .await
        .err()
        .map(|error| error.part().is_none());
    assert_ne!(error, Some(false));
}

/// Until the server did what no client waits for.
async fn until(mut done: impl FnMut() -> bool) {
    within(async {
        while !done() {
            tokio::time::sleep(ms(10)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_bug_in_the_application_does_not_stop_the_rest() {
    let folder = Folder::new();
    let mut limits = limits();
    limits.idle_timeout = ms(2500);
    let server = Server::with(&folder, limits, Access::Authenticated).await;
    let path = server.begun(3).await;
    *server.rules.panics.lock().unwrap() = true;
    assert_eq!(server.append(&path, 0, b"abc").await.status, 500);
    // Now it is the sweeper that calls it, and that meets the bug again.
    *server.rules.panics.lock().unwrap() = true;
    until(|| *server.rules.finished.lock().unwrap() >= 3).await;
    assert_eq!(server.offset(&path).await.status, 200);
    let left = server.begun(1000).await;
    until(|| folder.unfinished().len() == 1).await;
    assert_eq!(server.offset(&left).await.status, 404);
    server.stop().await;
}

/// Complete, but the process ended before the application had said a word, and it
/// was down for long.
#[tokio::test]
async fn a_complete_file_is_offered_before_it_is_given_up() {
    for moved in [false, true] {
        let folder = Folder::new();
        let server = Server::start(&folder).await;
        let path = server.begun(3).await;
        *server.rules.fails_late.lock().unwrap() = true;
        *server.rules.refusals.lock().unwrap() = if moved {
            vec![]
        } else {
            vec![StatusCode::SERVICE_UNAVAILABLE; 2]
        };
        assert!(server.append(&path, 0, b"abc").await.status >= 500);
        server.stop().await;
        let id = path.strip_prefix("/files/").unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(48 * 3600);
        for name in [format!("{id}.upload"), format!("{id}.upload.json")] {
            let path = folder.0.join("unfinished").join(name);
            match std::fs::File::options().write(true).open(path) {
                Ok(file) => file.set_modified(long_ago).unwrap(),
                Err(_) => assert!(moved),
            }
        }
        // The application is not well yet when the next process starts.
        let rules = Rules {
            refusals: Mutex::new(vec![StatusCode::SERVICE_UNAVAILABLE]),
            ..Rules::default()
        };
        let server = Server::with_rules(&folder, limits(), Access::Authenticated, rules).await;
        until(|| *server.rules.finished.lock().unwrap() >= 1).await;
        let done = server.offset(&path).await;
        assert_eq!((done.status, done.offset()), (200, 3), "{moved}");
        assert_eq!(std::fs::read(folder.0.join("done")).unwrap(), b"abc");
        server.stop().await;
    }
}

/// Undecided means that a part of `finish` may have happened.
#[tokio::test]
async fn what_an_undecided_finish_left_is_undone() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    for by_client in [true, false] {
        let path = server.begun(3).await;
        *server.rules.fails_late.lock().unwrap() = true;
        assert_eq!(server.append(&path, 0, b"abc").await.status, 500);
        assert!(folder.0.join("done").exists());
        if by_client {
            let cancel = format!("DELETE {path} HTTP/1.1\r\n{ADA}");
            assert_eq!(server.ask(&cancel, b"").await.status, 204);
        } else {
            assert_eq!(within(server.uploads.cancel_where(|_| true)).await, 1);
        }
        assert_eq!(server.offset(&path).await.status, 404);
        until(|| folder.unfinished().is_empty()).await;
        assert!(!folder.0.join("done").exists());
        let id = path.strip_prefix("/files/").unwrap();
        let undone = std::mem::take(&mut *server.rules.undone.lock().unwrap());
        assert_eq!(undone, [id]);
    }
    // One that is not whole was never offered, and one that was accepted stays.
    let part = server.begun(3).await;
    server.append(&part, 0, b"ab").await;
    let done = server.begun(3).await;
    assert_eq!(server.append(&done, 0, b"abc").await.status, 204);
    for (path, status) in [(part, 204), (done, 409)] {
        let cancel = format!("DELETE {path} HTTP/1.1\r\n{ADA}");
        assert_eq!(server.ask(&cancel, b"").await.status, status);
    }
    assert!(server.rules.undone.lock().unwrap().is_empty());
    assert!(folder.0.join("done").exists());
    server.stop().await;
}

#[tokio::test]
async fn one_that_was_accepted_was_not_cancelled() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let path = server.begun(3).await;
    *server.rules.takes.lock().unwrap() = ms(600);
    let sending = server.send(&piece(&path, ADA, 0, 3), b"abc").await;
    until(|| *server.rules.finished.lock().unwrap() == 1).await;
    // Whoever asks now waits for the answer of the application.
    let head = format!("HEAD {path} HTTP/1.1\r\n{ADA}");
    let asking = server.send(&head, b"").await;
    tokio::time::sleep(ms(100)).await;
    server.uploads.cancel_where(|_| true).await;
    assert_eq!(read(sending).await.status, 204);
    assert_eq!(read(asking).await.status, 200);
    assert_eq!(server.offset(&path).await.status, 200);
    server.stop().await;
}

/// What clients say about a file is kept for all of them, also for those that ended.
#[tokio::test]
async fn metadata_is_small_and_goes_with_the_upload() {
    let folder = Folder::new();
    let server = Server::start(&folder).await;
    let begin = |length: usize| {
        let name = "QUFB".repeat(length / 3);
        format!(
            "POST /files HTTP/1.1\r\n{ADA}upload-length: 0\r\nupload-metadata: filename {name}\r\n"
        )
    };
    assert_eq!(server.ask(&begin(9000), b"").await.status, 400);
    let small = server.ask(&begin(3000), b"").await;
    assert_eq!(small.status, 201);
    let path = format!("/{}", small.header("location").unwrap());
    let ended = server.offset(&path).await;
    assert_eq!((ended.status, ended.header("upload-metadata")), (200, None));
    let record = folder.0.join("unfinished").join(&folder.unfinished()[0]);
    assert!(std::fs::metadata(record).unwrap().len() < 500);
    server.stop().await;
}

/// Many that wait for a slow application, and a server that has to end.
#[tokio::test]
async fn an_ending_server_begins_nothing_new() {
    let folder = Folder::new();
    let mut limits = limits();
    limits.max_open_per_owner = 10;
    let server = Server::with(&folder, limits, Access::Authenticated).await;
    for _ in 0..8 {
        let path = server.begun(3).await;
        *server.rules.refusals.lock().unwrap() = vec![StatusCode::SERVICE_UNAVAILABLE];
        assert_eq!(server.append(&path, 0, b"abc").await.status, 503);
    }
    server.stop().await;
    let rules = Rules {
        takes: Mutex::new(ms(1000)),
        ..Rules::default()
    };
    let server = Server::with_rules(&folder, limits, Access::Authenticated, rules).await;
    until(|| *server.rules.finished.lock().unwrap() == 1).await;
    // Ends without an error, which it would not with all of them.
    server.stop().await;
}

#[test]
fn limits_are_checked_and_do_not_panic() {
    let mut limits = limits();
    limits.max_receiving = usize::MAX;
    let uploads = Uploads::new("unused", limits, Rules::default());
    let api = Api::new("uploads").uploads("/files", Access::Public, uploads);
    assert!(api.check().is_err());
}

#[cfg(feature = "schema-validation")]
#[tokio::test]
async fn bodies_can_be_validated_beside_it() {
    let folder = Folder::new();
    let uploads = Uploads::new(folder.0.join("unfinished"), limits(), Rules::default());
    let running = Api::new("uploads")
        .authenticator(Names)
        .schema_validation(apikit_rs::SchemaValidation::default())
        .uploads("/files", Access::Authenticated, uploads)
        .build()
        .await
        .unwrap();
    let ask = |method: &str, path: &str, headers: &[(&str, &str)], body: &'static str| {
        let mut request = apikit_rs::axum::http::Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", "Bearer ada")
            .header("tus-resumable", "1.0.0");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(apikit_rs::axum::body::Body::from(body));
        tower::ServiceExt::oneshot(running.router(), request.unwrap())
    };
    let begun = ask("POST", "/files", &[("upload-length", "4")], "");
    let begun = begun.await.unwrap();
    assert_eq!(begun.status(), 201);
    let path = format!("/{}", begun.headers()["location"].to_str().unwrap());
    let piece = |offset| {
        [
            ("content-type", "application/offset+octet-stream"),
            ("upload-offset", offset),
        ]
    };
    assert_eq!(
        ask("PATCH", &path, &piece("1"), "ome")
            .await
            .unwrap()
            .status(),
        409
    );
    assert_eq!(
        ask("PATCH", &path, &piece("0"), "some")
            .await
            .unwrap()
            .status(),
        204
    );
    assert_eq!(ask("HEAD", &path, &[], "").await.unwrap().status(), 200);
    running.shutdown().await.unwrap();
}
