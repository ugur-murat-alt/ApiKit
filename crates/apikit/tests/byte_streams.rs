#![cfg(feature = "byte-streams")]

use apikit::{
    axum::{
        body::{to_bytes, Body, Bytes},
        http::{Request, StatusCode},
    },
    byte_streams::{ByteCapacityPolicy, ByteDownload, ByteUpload},
    Access, Api, ApiResult, ByteStreamContract, Config, Contract, Endpoint, HttpMethod,
    RequestLimits,
};
use futures_util::stream;
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

async fn digest(mut upload: ByteUpload<8>) -> ApiResult<ByteDownload> {
    let mut digest = Sha256::new();
    while let Some(chunk) = upload.next_chunk().await? {
        digest.update(chunk);
    }
    ByteDownload::bytes(Bytes::copy_from_slice(&digest.finalize()), 32)
}

fn api() -> Api {
    Api::new("byte-transfer")
        .byte_capacity(ByteCapacityPolicy::default())
        .config(Config {
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .route(byte_endpoint(HttpMethod::Post, "/upload"), digest)
        .route_with_limits(
            byte_endpoint(HttpMethod::Post, "/native-limit"),
            RequestLimits::new().max_body_bytes(4),
            digest,
        )
        .route(byte_endpoint(HttpMethod::Get, "/download"), || async {
            ByteDownload::bytes(Bytes::from_static(b"\x00\xffabc"), 8)
        })
        .route(byte_endpoint(HttpMethod::Get, "/oversize"), || async {
            let body = Body::from_stream(stream::iter([
                Ok::<_, std::io::Error>(Bytes::from_static(b"abc")),
                Ok(Bytes::from_static(b"def")),
            ]));
            ByteDownload::stream(body, 5, 3)
        })
        .route(
            byte_endpoint(HttpMethod::Get, "/producer-error"),
            || async {
                let body = Body::from_stream(stream::iter([
                    Ok(Bytes::from_static(b"a")),
                    Err(std::io::Error::other("producer failure")),
                ]));
                ByteDownload::stream(body, 8, 4)
            },
        )
}

fn byte_endpoint(method: HttpMethod, path: &str) -> Endpoint {
    let mut contract = Contract::default().response_bytes(ByteStreamContract::new(32, 32, 64));
    if method == HttpMethod::Post {
        contract = contract.request_bytes(ByteStreamContract::new(8, 8, 16));
    }
    Endpoint::new(method, path, Access::Public, 200).contract(contract)
}

fn upload(path: &str, body: Body) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/octet-stream")
        .body(body)
        .unwrap()
}

fn get(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

#[tokio::test]
async fn empty_fragmented_and_unknown_length_uploads_preserve_digest() {
    let running = api().build().await.unwrap();
    let router = running.router();
    for chunks in [
        vec![],
        vec![Bytes::from_static(b"\x00\xffabc")],
        vec![
            Bytes::from_static(b"\x00"),
            Bytes::new(),
            Bytes::from_static(b"\xffab"),
            Bytes::from_static(b"c"),
        ],
    ] {
        let expected = if chunks.is_empty() {
            Sha256::digest(b"")
        } else {
            Sha256::digest(b"\x00\xffabc")
        };
        let body = Body::from_stream(stream::iter(
            chunks.into_iter().map(Ok::<_, std::io::Error>),
        ));
        let response = router
            .clone()
            .oneshot(upload("/upload", body))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["content-type"],
            "application/octet-stream"
        );
        assert_eq!(
            to_bytes(response.into_body(), 32).await.unwrap().as_ref(),
            &expected[..]
        );
    }
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn bad_media_partial_length_and_both_limits_fail_closed() {
    let running = api().build().await.unwrap();
    let router = running.router();
    let mut bad = upload("/upload", Body::empty());
    bad.headers_mut()
        .insert("content-encoding", "gzip".parse().unwrap());
    let mut partial = upload("/upload", Body::from("ab"));
    partial
        .headers_mut()
        .insert("content-length", "3".parse().unwrap());
    let too_large = Body::from_stream(stream::iter([
        Ok::<_, std::io::Error>(Bytes::from_static(b"1234")),
        Ok(Bytes::from_static(b"56789")),
    ]));
    let native_limit = Body::from_stream(stream::iter([
        Ok::<_, std::io::Error>(Bytes::from_static(b"123")),
        Ok(Bytes::from_static(b"45")),
    ]));
    for (request, status) in [
        (bad, StatusCode::UNSUPPORTED_MEDIA_TYPE),
        (partial, StatusCode::BAD_REQUEST),
        (upload("/upload", too_large), StatusCode::PAYLOAD_TOO_LARGE),
        (
            upload("/native-limit", native_limit),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
    ] {
        let response = router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), status);
        drop(response);
    }
    drop(router);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn response_errors_release_original_request_capacity() {
    let running = api().build().await.unwrap();
    let router = running.router();
    for path in ["/oversize", "/producer-error"] {
        let response = router.clone().oneshot(get(path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let blocked = router.clone().oneshot(get("/download")).await.unwrap();
        assert_eq!(blocked.status(), StatusCode::SERVICE_UNAVAILABLE);
        drop(blocked);
        assert!(to_bytes(response.into_body(), 64).await.is_err());
        let recovered = router.clone().oneshot(get("/download")).await.unwrap();
        assert_eq!(recovered.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(recovered.into_body(), 8).await.unwrap().as_ref(),
            b"\x00\xffabc"
        );
    }
    drop(router);
    running.shutdown().await.unwrap();
}

async fn exchange(address: std::net::SocketAddr, request: &[u8]) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut socket = TcpStream::connect(address).await.unwrap();
        socket.write_all(request).await.unwrap();
        let mut response = Vec::new();
        socket.take(4096).read_to_end(&mut response).await.unwrap();
        response
    })
    .await
    .unwrap()
}

fn response_bytes(response: &[u8]) -> &[u8] {
    let boundary = response
        .windows(4)
        .position(|part| part == b"\r\n\r\n")
        .unwrap();
    let headers = std::str::from_utf8(&response[..boundary]).unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"));
    assert!(headers
        .to_ascii_lowercase()
        .contains("content-type: application/octet-stream"));
    &response[boundary + 4..]
}

#[tokio::test]
async fn loopback_http_chunked_upload_and_binary_download() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let running = api().build().await.unwrap();
    let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, shutdown.clone()));

    let uploaded = exchange(
        address,
        b"POST /upload HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n\x00\xff\r\n3\r\nabc\r\n0\r\n\r\n",
    )
    .await;
    assert_eq!(
        response_bytes(&uploaded),
        &Sha256::digest(b"\x00\xffabc")[..]
    );

    let downloaded = exchange(
        address,
        b"GET /download HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(response_bytes(&downloaded), b"\x00\xffabc");
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(5), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn native_slow_writer_deadline_and_mid_upload_disconnect_recover_capacity() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let running = api()
        .config(Config {
            max_concurrent_requests: 1,
            request_timeout: Duration::from_millis(150),
            ..Config::default()
        })
        .build()
        .await
        .unwrap();
    let serving = tokio::spawn(running.serve_listener_with_shutdown(listener, shutdown.clone()));
    let partial = b"POST /upload HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/octet-stream\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n";
    let timed_out = exchange(address, partial).await;
    let text = std::str::from_utf8(&timed_out).unwrap();
    assert!(text.starts_with("HTTP/1.1 503"));
    assert!(text.contains("request_deadline_exceeded"));

    let mut disconnected = TcpStream::connect(address).await.unwrap();
    disconnected.write_all(partial).await.unwrap();
    // The native peer disappears before chunked EOF; the next admission must
    // eventually recover without a successful upload acknowledgement.
    drop(disconnected);
    let recovered = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let response = exchange(
                address,
                b"GET /download HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            )
            .await;
            if response.starts_with(b"HTTP/1.1 200") {
                break response;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(response_bytes(&recovered), b"\x00\xffabc");
    shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(3), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
