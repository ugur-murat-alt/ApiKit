//! A folder with a web interface, over real connections: only its files, with
//! the headers they need, and nothing that hides a missing path of the API.
#![cfg(feature = "files")]
use apikit_rs::{
    auth::{AuthenticationError, PrincipalContext},
    axum::http::{header::CONTENT_SECURITY_POLICY, HeaderMap, HeaderValue},
    core::{CancellationToken, OperationContext},
    files::StaticFolder,
    prelude::*,
    AppError,
};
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

/// Gone with the test.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("apikit-static-{}-{next}", std::process::id());
        let folder = Self(std::env::temp_dir().join(name));
        for (name, content) in [
            ("secret.txt", "secret"),
            ("web/index.html", "index"),
            ("web/live.html", "live"),
            ("web/docs/index.html", "docs"),
            ("web/assets/app-3f2a.js", "script"),
            ("web/.env", "secret"),
            ("web/.git/config", "secret"),
        ] {
            let path = folder.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        folder
    }

    fn web(&self) -> StaticFolder {
        StaticFolder::new(self.0.join("web"))
            .immutable_under("/assets/")
            .headers(|name, headers| {
                let policy = match name {
                    "live.html" => "sandbox",
                    _ => "default-src 'self'",
                };
                headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(policy));
            })
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    address: SocketAddr,
    serving: JoinHandle<Result<(), AppError>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.serving.abort();
    }
}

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
}

impl Server {
    async fn start(api: Api) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let running = api.build().await.unwrap();
        let serving = running.serve_listener_with_shutdown(listener, CancellationToken::new());
        let serving = tokio::spawn(serving);
        Self { address, serving }
    }

    async fn ask(&self, line: &str, headers: &str) -> Answer {
        let exchange = async {
            let mut stream = TcpStream::connect(self.address).await.unwrap();
            let request =
                format!("{line} HTTP/1.1\r\nhost: x\r\nconnection: close\r\n{headers}\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).await.unwrap();
            String::from_utf8(answer).unwrap()
        };
        let answer = tokio::time::timeout(Duration::from_secs(20), exchange);
        let answer = answer.await.expect("bounded");
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        Answer {
            status: head[9..12].parse().unwrap(),
            head: head.to_owned(),
            body: body.to_owned(),
        }
    }

    async fn get(&self, path: &str) -> Answer {
        self.ask(&format!("GET {path}"), "").await
    }

    /// As a browser does when somebody opens it.
    async fn open(&self, path: &str) -> Answer {
        let headers = "accept: text/html,application/xhtml+xml\r\nsec-fetch-mode: navigate\r\n";
        self.ask(&format!("GET {path}"), headers).await
    }
}

fn api() -> Api {
    let product = Endpoint::new(HttpMethod::Get, "/products/{id}", Access::Public, 200);
    let order = Endpoint::new(HttpMethod::Post, "/orders", Access::Public, 200);
    Api::new("shop")
        .route(product, |Path(id): Path<u32>| async move { id.to_string() })
        .route(order, || async { "ordered" })
}

#[tokio::test]
async fn an_interface_and_an_api_share_a_server() {
    let folder = Folder::new();
    let server = Server::start(api().folder("/", Access::Public, folder.web())).await;
    for (path, body, media, cache, policy) in [
        (
            "/",
            "index",
            "text/html; charset=utf-8",
            "no-cache",
            "default-src 'self'",
        ),
        (
            "/index.html",
            "index",
            "text/html; charset=utf-8",
            "no-cache",
            "default-src 'self'",
        ),
        (
            "/live.html?x=1",
            "live",
            "text/html; charset=utf-8",
            "no-cache",
            "sandbox",
        ),
        (
            "/docs/",
            "docs",
            "text/html; charset=utf-8",
            "no-cache",
            "default-src 'self'",
        ),
        (
            "/assets/app-3f2a.js",
            "script",
            "text/javascript; charset=utf-8",
            "public, max-age=31536000, immutable",
            "default-src 'self'",
        ),
    ] {
        let file = server.get(path).await;
        assert_eq!((file.status, &*file.body), (200, body), "{path}");
        assert_eq!(file.header("content-type"), Some(media));
        assert_eq!(file.header("cache-control"), Some(cache));
        assert_eq!(file.header("content-security-policy"), Some(policy));
        assert_eq!(file.header("x-content-type-options"), Some("nosniff"));
    }
    assert_eq!(server.get("/products/7").await.body, "7");
    assert!(server.get("/health/live").await.body.contains("alive"));
    let unknown = server.get("/products/7/reviews").await;
    assert_eq!(unknown.status, 404);
    assert!(
        unknown.body.contains(r#""code":"not_found""#),
        "{}",
        unknown.body
    );
    assert_eq!(unknown.header("cache-control"), Some("no-store"));
    assert_eq!(server.get("/orders").await.status, 405);
    assert_eq!(server.ask("POST /index.html", "").await.status, 405);
    // Nothing pretends to be a page unless that was asked for.
    assert_eq!(server.open("/basket").await.status, 404);

    // What a browser has is still current, with the same rules for it.
    tokio::time::sleep(Duration::from_millis(2100)).await;
    let live = server.get("/live.html").await;
    let condition = format!("if-none-match: {}\r\n", live.header("etag").unwrap());
    let same = server.ask("GET /live.html", &condition).await;
    assert_eq!(same.status, 304);
    assert_eq!(same.header("content-security-policy"), Some("sandbox"));
    let head = server.ask("HEAD /live.html", "").await;
    assert_eq!(
        (head.header("content-length"), &*head.body),
        (Some("4"), "")
    );
}

#[tokio::test]
async fn nothing_else_of_the_disk_is_served() {
    let folder = Folder::new();
    let web = folder.0.join("web");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("../secret.txt", web.join("out.txt")).unwrap();
        symlink("..", web.join("up")).unwrap();
        symlink("/etc", web.join("etc")).unwrap();
        // Under a name that lets a page do more.
        symlink("index.html", web.join("alias.html")).unwrap();
        symlink("round", web.join("round")).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(web.join("pipe"))
            .status();
        assert!(made.unwrap().success());
    }
    #[cfg(windows)]
    let _ = &web;
    let server = Server::start(api().folder("/", Access::Public, folder.web())).await;
    for path in [
        "/../secret.txt",
        "/docs/../../secret.txt",
        "/%2e%2e/secret.txt",
        "/..%2fsecret.txt",
        "/..%5csecret.txt",
        "/..\\secret.txt",
        "//secret.txt",
        "/.env",
        "/%2eenv",
        "/.git/config",
        "/out.txt",
        "/up/secret.txt",
        "/up/web/index.html",
        "/etc/hostname",
        "/alias.html",
        "/round",
        "/round/x",
        "/pipe",
        "/docs",
        "/assets/",
        "/INDEX.HTML",
        "/index.html.",
        "/index.html%20",
        "/index.html::$DATA",
        "/index.html/",
        "/GIT~1/config",
        "/index.html%00.js",
        "/%ff",
        "/C:/Windows/win.ini",
        "/%5c%5c?%5cC:%5cWindows%5cwin.ini",
        "/NUL",
        "/con.txt",
    ] {
        let answer = server.open(path).await;
        assert!(
            matches!(answer.status, 400 | 404),
            "{path}: {}",
            answer.head
        );
        assert!(!answer.body.contains("secret"), "{path}: {}", answer.body);
    }
    // A long name is nothing special either.
    let long = format!("/{}", "a".repeat(5000));
    assert_eq!(server.get(&long).await.status, 404);
}

#[tokio::test]
async fn an_interface_with_pages_of_its_own() {
    let folder = Folder::new();
    let web = folder.web().page_for_unknown("index.html");
    let server = Server::start(api().folder("/", Access::Public, web)).await;
    for path in ["/basket", "/users/ada.lovelace", "/docs"] {
        let page = server.open(path).await;
        assert_eq!((page.status, &*page.body), (200, "index"), "{path}");
        assert_eq!(page.header("cache-control"), Some("no-cache"));
        assert_eq!(page.header("vary"), Some("accept, sec-fetch-mode"));
    }
    let old = server.ask("GET /basket", "accept: text/html\r\n").await;
    assert_eq!(old.body, "index");
    // A page in place of these would hide the mistake, or be kept for a year.
    let script = "accept: */*\r\nsec-fetch-mode: no-cors\r\n";
    assert_eq!(server.ask("GET /assets/gone.js", script).await.status, 404);
    let page = server.open("/assets/gone.js").await;
    assert_eq!(page.header("cache-control"), Some("no-cache"));
    let call = server
        .ask("GET /products/7/x", "accept: application/json\r\n")
        .await;
    assert_eq!(call.status, 404);
    assert_eq!(server.open("/.env").await.status, 404);
    assert_eq!(server.open("/a%2fb").await.status, 404);
}

#[tokio::test]
async fn a_folder_below_a_path() {
    let folder = Folder::new();
    let server = Server::start(api().folder("/app", Access::Public, folder.web())).await;
    // Links of a page at `/app` would not lead below it.
    let without = server.get("/app?tab=1").await;
    assert_eq!(without.status, 307);
    assert_eq!(without.header("location"), Some("app/?tab=1"));
    assert_eq!(server.get("/app/").await.body, "index");
    assert_eq!(server.get("/app/assets/app-3f2a.js").await.body, "script");
    assert_eq!(server.get("/app/.env").await.status, 404);
    assert_eq!(server.get("/index.html").await.status, 404);
    assert_eq!(server.get("/application/index.html").await.status, 404);
}

#[cfg(unix)]
#[tokio::test]
async fn a_new_release_takes_its_place() {
    use std::os::unix::fs::symlink;
    let folder = Folder::new();
    let current = folder.0.join("current");
    symlink("web", &current).unwrap();
    let web = StaticFolder::new(&current);
    let server = Server::start(api().folder("/", Access::Public, web)).await;
    assert_eq!(server.get("/").await.body, "index");
    std::fs::create_dir(folder.0.join("next")).unwrap();
    std::fs::write(folder.0.join("next/index.html"), "next").unwrap();
    symlink("next", folder.0.join("link")).unwrap();
    std::fs::rename(folder.0.join("link"), &current).unwrap();
    assert_eq!(server.get("/").await.body, "next");
}

struct Nobody;

#[async_trait::async_trait]
impl Authenticator for Nobody {
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
    async fn authenticate(
        &self,
        _: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        Err(AuthenticationError::InvalidCredentials)
    }
}

#[tokio::test]
async fn a_folder_has_an_access_policy_and_has_to_be_there() {
    let folder = Folder::new();
    let closed = api().folder("/", Access::Authenticated, folder.web());
    assert!(closed.check().is_err(), "nobody can prove who they are");
    let server = Server::start(api().authenticator(Nobody).folder(
        "/",
        Access::Authenticated,
        folder.web(),
    ))
    .await;
    for path in ["/", "/index.html", "/unknown", "/.env"] {
        assert_eq!(server.open(path).await.status, 401, "{path}");
    }

    // A contract can be made before the interface is.
    let missing = || StaticFolder::new(folder.0.join("missing"));
    let api = || api().folder("/", Access::Public, missing());
    api().check().unwrap();
    let document = api().openapi().unwrap();
    let paths: Vec<_> = document["paths"].as_object().unwrap().keys().collect();
    assert_eq!(paths, ["/orders", "/products/{id}"]);
    let error = api().build().await.err().unwrap().to_string();
    assert!(error.contains("no such folder"), "{error}");
    std::fs::write(folder.0.join("web/a b.html"), "spaced").unwrap();
    for (page, there) in [
        ("app.html", false),
        ("", false),
        ("docs/", false),
        ("a%20b.html", false),
        ("a b.html", true),
    ] {
        let api = self::api().folder("/", Access::Public, folder.web().page_for_unknown(page));
        let built = api.build().await;
        assert_eq!(built.is_ok(), there, "{page}");
    }

    for path in ["app", "/app/", "/{app}", "/a//b"] {
        let api = self::api().folder(path, Access::Public, folder.web());
        assert!(api.check().is_err(), "{path}");
    }
    let twice = self::api()
        .folder("/", Access::Public, folder.web())
        .folder("/", Access::Public, folder.web());
    assert!(twice.check().is_err());
}

#[tokio::test]
async fn own_routes_go_first() {
    let folder = Folder::new();
    let index = Endpoint::new(HttpMethod::Get, "/", Access::Public, 200);
    let robots = Endpoint::new(HttpMethod::Get, "/robots.txt", Access::Public, 200);
    let api = api()
        .folder("/", Access::Public, folder.web())
        .folder("/manual", Access::Public, folder.web())
        .route(index, || async { "own" })
        .route(robots, || async { "none" });
    let server = Server::start(api).await;
    assert_eq!(server.get("/").await.body, "own");
    assert_eq!(server.get("/robots.txt").await.body, "none");
    assert_eq!(server.get("/index.html").await.body, "index");
    assert_eq!(server.get("/manual/docs/").await.body, "docs");
}

/// A path that could be a file and something of the application is said when the
/// routes are checked, not by a panic when they are built.
#[tokio::test]
async fn a_capture_beside_a_folder_is_an_error() {
    let folder = Folder::new();
    for (mount, route, fits) in [
        ("/", "/{slug}", false),
        ("/", "/{slug}/edit", false),
        ("/", "/pages/{slug}", true),
        ("/app", "/app/{slug}", false),
        ("/app", "/app/pages/{slug}", true),
        ("/app", "/{tenant}/{slug}", true),
        ("/app", "/{slug}", true),
        ("/app", "/{tenant}/x/{slug}", true),
        ("/a/b", "/a/{slug}", true),
        ("/a/b", "/a/{slug}/{other}", true),
        ("/a/b", "/a/b/{slug}/{other}", false),
    ] {
        for method in [HttpMethod::Get, HttpMethod::Post] {
            let own = Endpoint::new(method, route, Access::Public, 200);
            let api = || {
                Api::new("shop")
                    .route(own.clone(), || async { "own" })
                    .folder(mount, Access::Public, folder.web())
            };
            assert_eq!(api().check().is_ok(), fits, "{mount} {route}");
            assert_eq!(api().build().await.is_ok(), fits, "{mount} {route}");
        }
    }
}

#[tokio::test]
async fn what_the_application_sets_goes_first() {
    let folder = Folder::new();
    std::fs::write(folder.0.join("web/list.rows"), "1").unwrap();
    let web = StaticFolder::new(folder.0.join("web"))
        .immutable_under("/")
        .headers(|name, headers| {
            if name == "list.rows" {
                headers.insert("content-type", HeaderValue::from_static("text/csv"));
                headers.insert("cache-control", HeaderValue::from_static("no-store"));
            }
        });
    let versioned = Endpoint::new(HttpMethod::Get, "/v1/x", Access::Public, 200);
    let version = apikit_rs::ApiVersion::new(1).unwrap();
    let api = Api::new("shop")
        .path_versioning()
        .route(
            versioned.contract(Contract::default().version(version)),
            || async { "own" },
        )
        .folder("/", Access::Public, web);
    let server = Server::start(api).await;
    let rows = server.get("/list.rows").await;
    assert_eq!(rows.header("content-type"), Some("text/csv"));
    assert_eq!(rows.header("cache-control"), Some("no-store"));
    let index = server.get("/index.html").await;
    assert!(index
        .header("cache-control")
        .unwrap()
        .ends_with("immutable"));
}

/// Of the kinds of routes that are made of one call.
#[tokio::test]
async fn addresses_can_have_a_version() {
    use apikit_rs::files::{FileReply, ReadLink, ReadLinkLimits, ReadLinks};
    for (path, fits) in [("/v2/shown", true), ("/shown", false), ("/v0/shown", false)] {
        let links = ReadLinks::new(ReadLinkLimits::default());
        let api = Api::new("shop").path_versioning();
        let api = api.read_links(path, links, |_, link: ReadLink| async move {
            FileReply::open(link.target()).await
        });
        assert_eq!(api.check().is_ok(), fits, "{path}");
    }
}
