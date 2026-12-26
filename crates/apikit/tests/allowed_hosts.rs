//! A page whose domain was pointed at this server gets nothing from it, on no
//! way in.
#![cfg(all(feature = "operations", feature = "websocket"))]
use apikit_rs::{
    auth::{
        AuthenticationError, AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId,
        SubjectId,
    },
    axum::http::{HeaderMap, Method},
    core::{CancellationToken, OperationContext},
    metrics::Metrics,
    operations::{Call, Operation, OperationSocket, Operations, SignIn},
    prelude::*,
    realtime::ConnectionPolicy,
    AllowedHosts,
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// Counts how often a credential was looked at.
#[derive(Clone, Default)]
struct Door(Arc<AtomicUsize>);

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
        self.0.fetch_add(1, Ordering::SeqCst);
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

#[derive(Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit_rs::schemars")]
struct Open {
    token: String,
}

struct Server {
    address: SocketAddr,
    door: Door,
    metrics: Metrics,
    stop: CancellationToken,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Server {
    async fn start(hosts: Option<AllowedHosts>) -> Self {
        let door = Door::default();
        let metrics = Metrics::new(64).unwrap();
        let policy = ConnectionPolicy {
            allowed_origins: vec!["https://app.example".into()],
            ..ConnectionPolicy::default()
        };
        let mut api = Api::new("names")
            .authenticator(door.clone())
            .metrics(metrics.clone())
            .cors(
                CorsPolicy::new(["https://app.example"])
                    .unwrap()
                    .allow_methods([Method::GET]),
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/secret", Access::Authenticated, 200),
                || async { "secret" },
            )
            .route(
                Endpoint::new(HttpMethod::Get, "/open", Access::Public, 200),
                || async { "open" },
            )
            .operations(Operations::new().add(
                Operation::new("open", Access::Authenticated),
                |_: Call, _: Open| async { Ok(1) },
            ))
            .operation_socket(
                Endpoint::new(HttpMethod::Get, "/socket", Access::Public, 101),
                OperationSocket::new(policy)
                    .sign_in(SignIn::new("open", |open: Open| open.token).or_headers()),
            );
        if let Some(hosts) = hosts {
            api = api.allowed_hosts(hosts);
        }
        let running = api.build().await.unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let token = stop.clone();
        tokio::spawn(async move {
            let _ = running.serve_listener_with_shutdown(listener, token).await;
        });
        Self {
            address,
            door,
            metrics,
            stop,
        }
    }

    /// The status and everything after it.
    async fn send(&self, line: &str, host: &str, more: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        let connection = if more == UPGRADE {
            "upgrade, close"
        } else {
            "close"
        };
        let text = format!(
            "{line} HTTP/1.1\r\n{host}connection: {connection}\r\n\
             authorization: Bearer x\r\n{more}\r\n"
        );
        stream.write_all(text.as_bytes()).await.unwrap();
        let mut answer = Vec::new();
        let mut buffer = [0; 4096];
        tokio::time::timeout(Duration::from_secs(20), async {
            // An accepted WebSocket stays open: its answer has no body.
            while !answer.starts_with(b"HTTP/1.1 101") || !answer.ends_with(b"\r\n\r\n") {
                match stream.read(&mut buffer).await.unwrap() {
                    0 => break,
                    read => answer.extend_from_slice(&buffer[..read]),
                }
            }
        })
        .await
        .expect("bounded");
        let answer = String::from_utf8(answer).unwrap();
        (answer[9..12].parse().unwrap(), answer)
    }
}

const UPGRADE: &str = "upgrade: websocket\r\n\
    sec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
const PREFLIGHT: &str = "origin: https://app.example\r\naccess-control-request-method: GET\r\n";

/// Every way in, and what it answers to somebody who names the server rightly.
const WAYS: [(&str, &str, u16); 9] = [
    ("GET /open", "", 200),
    ("HEAD /open", "", 200),
    ("GET /secret", "", 200),
    ("POST /open", "content-length: 0\r\n", 405),
    ("GET /nothing", "", 404),
    ("GET /health/live", "", 200),
    ("GET /health/ready", "", 200),
    ("OPTIONS /secret", PREFLIGHT, 200),
    ("GET /socket", UPGRADE, 101),
];

#[tokio::test]
async fn a_foreign_name_gets_nothing_on_any_way_in() {
    let hosts = AllowedHosts::new(["localhost", "chat.example"]).unwrap();
    let server = Server::start(Some(hosts)).await;
    let port = server.address.port();
    for (line, more, expected) in WAYS {
        for host in ["localhost".to_owned(), format!("Chat.Example:{port}")] {
            let (status, answer) = server.send(line, &format!("host: {host}\r\n"), more).await;
            assert_eq!(status, expected, "{line} as {host}: {answer}");
        }
    }
    let asked = server.door.0.swap(0, Ordering::SeqCst);
    assert_eq!(asked, 4, "the protected route and the socket, twice each");

    for (line, more, _) in WAYS {
        for (host, status, code) in [
            ("host: evil.example\r\n", 421, "host_not_allowed"),
            ("host: 127.0.0.1\r\n", 421, "host_not_allowed"),
            // An application behind a proxy does not believe this either.
            (
                "host: evil.example\r\nx-forwarded-host: localhost\r\n",
                421,
                "host_not_allowed",
            ),
            ("", 400, "invalid_host"),
            ("host:\r\n", 400, "invalid_host"),
            ("host: localhost, evil.example\r\n", 400, "invalid_host"),
            (
                "host: localhost\r\nhost: localhost\r\n",
                400,
                "invalid_host",
            ),
        ] {
            let (actual, answer) = server.send(line, host, more).await;
            assert_eq!(actual, status, "{line} with {host:?}: {answer}");
            assert!(!answer.contains("evil"), "{answer}");
            assert!(!answer.contains("access-control-"), "{answer}");
            assert!(answer.contains("x-request-id: "), "{answer}");
            // Which paths and methods there are is not told either.
            let allow = answer.lines().find(|line| line.starts_with("allow:"));
            assert_eq!(allow.map(str::trim_end), Some("allow:"), "{line}");
            let body = answer.split_once("\r\n\r\n").unwrap().1;
            if line.starts_with("HEAD") {
                assert_eq!(body, "");
            } else {
                let problem: Value = serde_json::from_str(body).unwrap();
                assert_eq!(problem["code"], code, "{answer}");
            }
        }
    }
    assert_eq!(
        server.door.0.load(Ordering::SeqCst),
        0,
        "no credential seen"
    );
    let refused = server
        .metrics
        .snapshot()
        .operations
        .iter()
        .find(|operation| operation.name == "routing.host_refused")
        .map(|operation| operation.completed);
    assert_eq!(refused, Some(9 * 7));
}

#[tokio::test]
async fn every_name_is_fine_unless_there_is_a_list() {
    let server = Server::start(None).await;
    for (line, more, expected) in WAYS {
        let host = "host: evil.example\r\n";
        let (status, answer) = server.send(line, host, more).await;
        assert_eq!(status, expected, "{line}: {answer}");
    }
}

#[tokio::test]
async fn a_list_that_lets_nobody_in_is_a_mistake() {
    let empty = AllowedHosts::new(std::iter::empty::<&str>()).unwrap();
    let error = Api::new("names").allowed_hosts(empty).build().await.err();
    assert!(error.unwrap().to_string().contains("allowed hosts"));
}
