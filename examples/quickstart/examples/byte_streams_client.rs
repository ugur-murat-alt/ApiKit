//! Real Hyper HTTP/1.1, HTTP/2 and Tungstenite acceptance against an owned loopback API.
//! No endpoint argument is accepted. Both credential values come from the environment.
#[path = "byte_streams_support/mod.rs"]
pub mod byte_streams_support;

use apikit::{
    axum::{
        body::Body,
        http::{header, HeaderValue, Request, StatusCode, Version},
    },
    core::CancellationToken,
};
use byte_streams_support::{CHUNK_BYTES, DOWNLOAD_BYTES, OTHER_KEY_ENV, PRIMARY_KEY_ENV};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{io, net::SocketAddr, time::Duration};
use tokio::{net::TcpStream, task::JoinHandle};
use tokio_tungstenite::{
    tungstenite::{client::IntoClientRequest, Message},
    MaybeTlsStream, WebSocketStream,
};

type Result<T> = std::result::Result<T, io::Error>;
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn error(message: &'static str) -> io::Error {
    io::Error::other(message)
}
fn require(condition: bool, message: &'static str) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(error(message))
    }
}

fn credential(name: &'static str) -> Result<HeaderValue> {
    let text = std::env::var(name)
        .map_err(|_| error("both APIKIT_BYTE_KEY and APIKIT_BYTE_OTHER_KEY are required"))?;
    require(
        text.len() >= 32,
        "reference keys must contain at least 32 printable bytes",
    )?;
    let mut value =
        HeaderValue::from_str(&text).map_err(|_| error("invalid reference credential header"))?;
    value.set_sensitive(true);
    Ok(value)
}

enum Sender {
    Http1(hyper::client::conn::http1::SendRequest<Body>),
    Http2(hyper::client::conn::http2::SendRequest<Body>),
}

struct Session {
    sender: Option<Sender>,
    driver: Option<JoinHandle<std::result::Result<(), hyper::Error>>>,
    address: SocketAddr,
    http2: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(driver) = &self.driver {
            driver.abort();
        }
    }
}

struct Observation {
    status: StatusCode,
    length: Option<u64>,
    bytes: usize,
    digest: String,
    receipt: Vec<u8>,
}

impl Session {
    async fn connect(address: SocketAddr, http2: bool) -> Result<Self> {
        let stream = TcpStream::connect(address)
            .await
            .map_err(|_| error("native TCP connection failed"))?;
        let (sender, driver) = if http2 {
            let (sender, connection) = hyper::client::conn::http2::handshake::<_, _, Body>(
                TokioExecutor::new(),
                TokioIo::new(stream),
            )
            .await
            .map_err(|_| error("native HTTP/2 handshake failed"))?;
            (Sender::Http2(sender), tokio::spawn(connection))
        } else {
            let (sender, connection) =
                hyper::client::conn::http1::handshake::<_, Body>(TokioIo::new(stream))
                    .await
                    .map_err(|_| error("native HTTP/1.1 handshake failed"))?;
            (Sender::Http1(sender), tokio::spawn(connection))
        };
        Ok(Self {
            sender: Some(sender),
            driver: Some(driver),
            address,
            http2,
        })
    }

    async fn request(
        &mut self,
        method: &str,
        path: &str,
        key: Option<&HeaderValue>,
        body: Body,
        retain_receipt: bool,
    ) -> Result<Observation> {
        let version = if self.http2 {
            Version::HTTP_2
        } else {
            Version::HTTP_11
        };
        let mut request = Request::builder()
            .method(method)
            .uri(format!("http://{}{path}", self.address))
            .version(version)
            .header(header::HOST, self.address.to_string());
        if let Some(key) = key {
            request = request.header("x-api-key", key.clone());
        }
        // A supplied tenant header is deliberately irrelevant to trusted object ownership.
        request = request.header("x-tenant-id", byte_streams_support::tenant().as_str());
        if method == "POST" {
            request = request.header(header::CONTENT_TYPE, "application/octet-stream");
        }
        let request = request
            .body(body)
            .map_err(|_| error("native request construction failed"))?;
        let response = match self
            .sender
            .as_mut()
            .ok_or_else(|| error("native connection already closed"))?
        {
            Sender::Http1(sender) => {
                sender
                    .ready()
                    .await
                    .map_err(|_| error("native HTTP/1.1 readiness failed"))?;
                sender
                    .send_request(request)
                    .await
                    .map_err(|_| error("native HTTP/1.1 send failed"))
            }
            Sender::Http2(sender) => {
                sender
                    .ready()
                    .await
                    .map_err(|_| error("native HTTP/2 readiness failed"))?;
                sender
                    .send_request(request)
                    .await
                    .map_err(|_| error("native HTTP/2 send failed"))
            }
        }?;
        require(
            response.version() == version,
            "native response used the wrong HTTP version",
        )?;
        let status = response.status();
        let length = response
            .headers()
            .get(header::CONTENT_LENGTH)
            .map(|value| {
                value
                    .to_str()
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .ok_or_else(|| error("invalid native content length"))
            })
            .transpose()?;
        let mut incoming: Incoming = response.into_body();
        let mut bytes = 0usize;
        let mut digest = Sha256::new();
        let mut receipt = Vec::new();
        while let Some(frame) = incoming.frame().await {
            let frame = frame.map_err(|_| error("native response body failed before EOF"))?;
            if let Ok(data) = frame.into_data() {
                bytes = bytes
                    .checked_add(data.len())
                    .ok_or_else(|| error("native response byte count overflow"))?;
                require(
                    bytes <= DOWNLOAD_BYTES + 4096,
                    "native response exceeded the client bound",
                )?;
                digest.update(&data);
                if retain_receipt {
                    require(
                        bytes <= 4096,
                        "native JSON receipt exceeded the client bound",
                    )?;
                    receipt.extend_from_slice(&data);
                }
            }
        }
        Ok(Observation {
            status,
            length,
            bytes,
            digest: format!("{:x}", digest.finalize()),
            receipt,
        })
    }

    async fn close(mut self) -> Result<()> {
        self.sender.take();
        let mut driver = self
            .driver
            .take()
            .ok_or_else(|| error("native driver already stopped"))?;
        match tokio::time::timeout(Duration::from_secs(3), &mut driver).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(_) => Err(error("native HTTP connection did not finish cleanly")),
            Err(_) => {
                driver.abort();
                let _ = driver.await;
                Err(error("native HTTP driver cleanup timed out"))
            }
        }
    }
}

async fn http_acceptance(
    address: SocketAddr,
    primary: &HeaderValue,
    other: &HeaderValue,
    http2: bool,
) -> Result<usize> {
    let mut client = Session::connect(address, http2).await?;
    let accepted: Result<usize> = async {
        for known in [true, false] {
            let body = Body::new(byte_streams_support::PatternBody::new(
                DOWNLOAD_BYTES,
                known,
            ));
            let receipt = client
                .request("POST", "/v1/bytes/digest", Some(primary), body, true)
                .await?;
            require(
                receipt.status == StatusCode::OK,
                "authorized native upload was not accepted",
            )?;
            let value: serde_json::Value = serde_json::from_slice(&receipt.receipt)
                .map_err(|_| error("native upload did not return a JSON receipt"))?;
            require(
                value["bytes"] == DOWNLOAD_BYTES
                    && value["sha256"] == byte_streams_support::pattern_digest(DOWNLOAD_BYTES)
                    && value["persisted"] == false
                    && value["declared_length"] == json!(known.then_some(DOWNLOAD_BYTES)),
                "native upload receipt did not match complete bytes",
            )?;
        }
        for (path, known) in [("/v1/bytes/known", true), ("/v1/bytes/unknown", false)] {
            let response = client
                .request("GET", path, Some(primary), Body::empty(), false)
                .await?;
            require(
                response.status == StatusCode::OK,
                "authorized native download was not accepted",
            )?;
            require(
                response.bytes == DOWNLOAD_BYTES
                    && response.digest == byte_streams_support::pattern_digest(DOWNLOAD_BYTES),
                "native download bytes or digest did not match",
            )?;
            require(
                response.length == known.then_some(DOWNLOAD_BYTES as u64),
                "native download length contract did not match",
            )?;
        }
        let unauthenticated = client
            .request("GET", "/v1/bytes/known", None, Body::empty(), true)
            .await?;
        require(
            unauthenticated.status == StatusCode::UNAUTHORIZED,
            "missing native credential was accepted",
        )?;
        let cross_tenant = client
            .request("GET", "/v1/bytes/known", Some(other), Body::empty(), true)
            .await?;
        require(
            cross_tenant.status == StatusCode::FORBIDDEN,
            "cross-tenant native object access was accepted",
        )?;
        Ok(6)
    }
    .await;
    let cleanup = client.close().await;
    let count = accepted?;
    cleanup?;
    Ok(count)
}

async fn websocket(address: SocketAddr, path: &str, key: &HeaderValue) -> Result<Socket> {
    let mut request = format!("ws://{address}{path}")
        .into_client_request()
        .map_err(|_| error("native WebSocket request construction failed"))?;
    request.headers_mut().insert("x-api-key", key.clone());
    let (socket, response) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(|_| error("native WebSocket handshake failed"))?;
    require(
        response.status() == StatusCode::SWITCHING_PROTOCOLS,
        "native WebSocket upgrade was not accepted",
    )?;
    Ok(socket)
}

async fn binary(socket: &mut Socket) -> Result<apikit::axum::body::Bytes> {
    while let Some(message) = socket.next().await {
        match message.map_err(|_| error("native WebSocket read failed"))? {
            Message::Binary(bytes) => return Ok(bytes),
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return Err(error("native WebSocket did not return the binary codec")),
        }
    }
    Err(error(
        "native WebSocket closed before the expected binary message",
    ))
}

async fn closed(socket: &mut Socket, expected_code: u16) -> Result<()> {
    while let Some(message) = socket.next().await {
        match message
            .map_err(|_| error("native WebSocket negative case failed without a close frame"))?
        {
            Message::Close(Some(frame)) => {
                return require(
                    u16::from(frame.code) == expected_code,
                    "native WebSocket closed with the wrong failure code",
                )
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => {
                return Err(error(
                    "native WebSocket accepted a rejected application message",
                ))
            }
        }
    }
    Err(error(
        "native WebSocket negative case did not report a close frame",
    ))
}

async fn websocket_acceptance(
    address: SocketAddr,
    primary: &HeaderValue,
    other: &HeaderValue,
) -> Result<usize> {
    let mut echo = websocket(address, "/v1/bytes/echo", primary).await?;
    echo.send(Message::Ping(vec![9, 0].into()))
        .await
        .map_err(|_| error("native ping failed"))?;
    require(
        matches!(echo.next().await, Some(Ok(Message::Pong(ref bytes))) if bytes.as_ref() == [9, 0]),
        "native WebSocket control frame was not preserved",
    )?;
    for length in [0, 7, CHUNK_BYTES] {
        let bytes = byte_streams_support::pattern(0, length);
        echo.send(Message::Binary(bytes.clone()))
            .await
            .map_err(|_| error("native binary send failed"))?;
        require(
            binary(&mut echo).await? == bytes,
            "native binary echo changed message boundaries or bytes",
        )?;
    }
    echo.close(None)
        .await
        .map_err(|_| error("native binary echo cleanup failed"))?;

    let mut feed = websocket(address, "/v1/bytes/feed", primary).await?;
    for sequence in 0..3 {
        require(
            binary(&mut feed).await? == byte_streams_support::feed_message(sequence),
            "native binary feed changed record order or bytes",
        )?;
    }
    feed.send(Message::Binary(apikit::axum::body::Bytes::from_static(
        b"ack",
    )))
    .await
    .map_err(|_| error("native binary feed acknowledgement failed"))?;
    feed.close(None)
        .await
        .map_err(|_| error("native binary feed cleanup failed"))?;

    let mut denied = websocket(address, "/v1/bytes/echo", other).await?;
    denied
        .send(Message::Binary(vec![1, 2, 3].into()))
        .await
        .map_err(|_| error("native tenant probe send failed"))?;
    closed(&mut denied, 1008).await?;
    let mut invalid = websocket(address, "/v1/bytes/echo", primary).await?;
    invalid
        .send(Message::Text("wrong-codec".into()))
        .await
        .map_err(|_| error("native codec probe send failed"))?;
    closed(&mut invalid, 1007).await?;
    Ok(4)
}

async fn acceptance() -> Result<serde_json::Value> {
    let primary = credential(PRIMARY_KEY_ENV)?;
    let other = credential(OTHER_KEY_ENV)?;
    require(primary != other, "reference credentials must be distinct")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| error("owned loopback bind failed"))?;
    let address = listener
        .local_addr()
        .map_err(|_| error("owned loopback address unavailable"))?;
    let app = byte_streams_support::factory()
        .build()
        .await
        .map_err(|_| error("reference API build failed"))?;
    let stop = CancellationToken::new();
    let mut server = tokio::spawn(app.serve_listener_with_shutdown(listener, stop.clone()));
    let result = tokio::time::timeout(Duration::from_secs(45), async {
        let http1 = http_acceptance(address, &primary, &other, false).await?;
        let http2 = http_acceptance(address, &primary, &other, true).await?;
        let websocket = websocket_acceptance(address, &primary, &other).await?;
        Ok::<_, io::Error>(
            json!({"schema_version":1,"status":"passed","http1_cases":http1,
            "http2_cases":http2,"websocket_cases":websocket,"response_streams_consumed_to_eof":true,
            "online_revocation":false,"tls_deployment_acceptance":false}),
        )
    })
    .await
    .map_err(|_| error("native acceptance deadline elapsed"))
    .and_then(|value| value);
    stop.cancel();
    let cleanup = match tokio::time::timeout(Duration::from_secs(8), &mut server).await {
        Ok(Ok(Ok(()))) => Ok(()),
        Ok(_) => Err(error("owned reference API did not shut down cleanly")),
        Err(_) => {
            server.abort();
            let _ = server.await;
            Err(error("owned reference API shutdown timed out"))
        }
    };
    let report = result?;
    cleanup?;
    Ok(report)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match acceptance().await {
        Ok(report) => {
            println!("{report}");
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Byte native acceptance failed: {error}");
            std::process::ExitCode::from(1)
        }
    }
}
