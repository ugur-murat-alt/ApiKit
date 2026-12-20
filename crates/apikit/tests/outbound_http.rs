#![cfg(feature = "http-client")]

use apikit_rs::{
    axum::{
        body::Body,
        http::{header, HeaderMap, HeaderValue, Method, StatusCode},
        response::{IntoResponse, Response},
        routing::{any, get},
        Router,
    },
    core::{
        metrics::{Metrics, OperationKind, OperationOutcome},
        resilience::{DependencyPolicy, ResilienceManager, RetryPolicy},
        trace_context::TraceContext,
        CancellationToken, OperationContext, OperationError, Registry, Resource,
    },
    integrations::http::{
        Destination, ManagedHttpClient, OutboundClient, OutboundError, OutboundPolicy,
        OutboundRequest, RetryOn,
    },
    ApiError,
};
use futures_util::stream;
use std::{
    collections::BTreeMap,
    convert::Infallible,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{sync::mpsc, task::JoinHandle, time::Instant};

struct Server {
    address: SocketAddr,
    stop: CancellationToken,
    task: Option<JoinHandle<std::io::Result<()>>>,
}

impl Server {
    async fn start(router: Router) -> Self {
        Self::start_at(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)), router).await
    }

    async fn start_at(address: SocketAddr, router: Router) -> Self {
        let listener = tokio::net::TcpListener::bind(address).await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let cancellation = stop.clone();
        let task = tokio::spawn(async move {
            apikit_rs::axum::serve(listener, router)
                .with_graceful_shutdown(cancellation.cancelled_owned())
                .await
        });
        Self {
            address,
            stop,
            task: Some(task),
        }
    }

    fn destination(&self, capacity: usize) -> Destination {
        Destination::private_service(
            "test-service",
            &format!("http://{}", self.address),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            capacity,
        )
        .unwrap()
    }

    async fn shutdown(mut self) {
        self.stop.cancel();
        let task = self.task.as_mut().unwrap();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        self.task.take();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        CancellationToken::new(),
    )
}

fn request(path: &str) -> OutboundRequest {
    OutboundRequest::new("test-service", Method::GET, path)
}

async fn client(server: &Server, policy: OutboundPolicy) -> OutboundClient {
    let capacity = policy.max_in_flight;
    ManagedHttpClient::new(policy, vec![server.destination(capacity)])
        .start(&Registry::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn outbound_inherits_operation_trace_and_explicit_parent_keeps_precedence() {
    let (observed, mut receiver) = mpsc::channel(2);
    let server = Server::start(Router::new().route(
        "/",
        get(move |headers: HeaderMap| {
            let observed = observed.clone();
            async move {
                observed.send(headers).await.unwrap();
                "ok"
            }
        }),
    ))
    .await;
    let client = client(&server, OutboundPolicy::default()).await;
    let inherited = TraceContext::parse(
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        Some("vendor=private"),
    )
    .unwrap();
    let explicit = TraceContext::new_root();
    let operation = context().with_trace_context(inherited.clone());
    client.execute(request("/"), &operation).await.unwrap();
    client
        .execute(request("/").trace_context(explicit.clone()), &operation)
        .await
        .unwrap();
    for parent in [inherited, explicit] {
        let headers = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        let child =
            TraceContext::parse(headers.get("traceparent").unwrap().to_str().unwrap(), None)
                .unwrap();
        assert_eq!(child.trace_id(), parent.trace_id());
        assert_ne!(child.span_id(), parent.span_id());
        assert!(headers.get("tracestate").is_none());
        assert!(headers.get("baggage").is_none());
    }
    client.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn complete_response_metrics_and_child_trace_are_correlated_without_vendor_state() {
    let (observed, mut receiver) = mpsc::channel(1);
    let server = Server::start(Router::new().route(
        "/",
        get(move |headers: HeaderMap| {
            let observed = observed.clone();
            async move {
                observed.send(headers).await.unwrap();
                (StatusCode::CREATED, "private-response")
            }
        }),
    ))
    .await;
    let metrics = Metrics::new(8).unwrap();
    let client = ManagedHttpClient::new(OutboundPolicy::default(), vec![server.destination(2)])
        .metrics(metrics.clone())
        .start(&Registry::default())
        .await
        .unwrap();
    let parent = TraceContext::parse(
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        Some("vendor=sensitive"),
    )
    .unwrap();
    let response = client
        .execute(request("/").trace_context(parent.clone()), &context())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(response.body(), b"private-response");
    assert!(!format!("{response:?}").contains("private-response"));
    let headers = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    let child =
        TraceContext::parse(headers.get("traceparent").unwrap().to_str().unwrap(), None).unwrap();
    assert_eq!(child.trace_id(), parent.trace_id());
    assert_ne!(child.span_id(), parent.span_id());
    assert!(headers.get("tracestate").is_none());
    assert!(headers.get("baggage").is_none());
    let snapshot = metrics
        .operation(OperationKind::Outbound, "test-service")
        .unwrap()
        .snapshot();
    assert_eq!(snapshot.started, 1);
    assert_eq!(snapshot.completed, 1);
    assert_eq!(snapshot.active, 0);
    assert_eq!(snapshot.outcome_count(OperationOutcome::Success), 1);
    assert_eq!(client.snapshot().active_connection_slots, 0);
    client.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn unknown_length_response_is_bounded_and_encoding_is_rejected() {
    let server = Server::start(
        Router::new()
            .route(
                "/chunks",
                get(|| async {
                    let body = Body::from_stream(stream::iter([
                        Ok::<_, Infallible>("12345"),
                        Ok("67890"),
                    ]));
                    Response::new(body)
                }),
            )
            .route(
                "/encoded",
                get(|| async { ([(header::CONTENT_ENCODING, "gzip")], "opaque") }),
            )
            .route(
                "/repeated-encoding",
                get(|| async {
                    let mut response = Response::new(Body::from("opaque"));
                    response.headers_mut().append(
                        header::CONTENT_ENCODING,
                        HeaderValue::from_static("identity"),
                    );
                    response
                        .headers_mut()
                        .append(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                    response
                }),
            )
            .route("/ok", get(|| async { "ok" })),
    )
    .await;
    let client = client(
        &server,
        OutboundPolicy {
            max_response_bytes: 8,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        client
            .execute(request("/chunks"), &context())
            .await
            .unwrap_err(),
        OutboundError::ResponseTooLarge
    );
    assert_eq!(client.snapshot().active_connection_slots, 0);
    assert_eq!(
        client
            .execute(request("/encoded"), &context())
            .await
            .unwrap_err(),
        OutboundError::UnsupportedEncoding
    );
    assert_eq!(
        client
            .execute(request("/repeated-encoding"), &context())
            .await
            .unwrap_err(),
        OutboundError::UnsupportedEncoding
    );
    assert_eq!(
        client
            .execute(request("/ok"), &context())
            .await
            .unwrap()
            .body(),
        b"ok"
    );
    client.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn response_body_retains_request_and_connection_permits_until_cancellation() {
    let (entered, mut receiver) = mpsc::channel(1);
    let release = CancellationToken::new();
    let server_release = release.clone();
    let server = Server::start(Router::new().route(
        "/",
        get(move || {
            let entered = entered.clone();
            let release = server_release.clone();
            async move {
                Response::new(Body::from_stream(stream::once(async move {
                    entered.send(()).await.unwrap();
                    release.cancelled().await;
                    Ok::<_, Infallible>("complete")
                })))
            }
        }),
    ))
    .await;
    let client = client(
        &server,
        OutboundPolicy {
            max_in_flight: 1,
            max_connections: 1,
            ..Default::default()
        },
    )
    .await;
    let cancellation = CancellationToken::new();
    let operation = OperationContext::new(
        Instant::now() + Duration::from_secs(5),
        cancellation.clone(),
    );
    let worker_client = client.clone();
    let worker = tokio::spawn(async move { worker_client.execute(request("/"), &operation).await });
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(client.snapshot().active_requests, 1);
    assert_eq!(client.snapshot().active_connection_slots, 1);
    assert_eq!(
        client.execute(request("/"), &context()).await.unwrap_err(),
        OutboundError::Capacity
    );
    cancellation.cancel();
    assert_eq!(
        worker.await.unwrap().unwrap_err(),
        OutboundError::Operation(OperationError::Cancelled)
    );
    assert_eq!(client.snapshot().active_requests, 0);
    assert_eq!(client.snapshot().active_connection_slots, 0);
    let worker_client = client.clone();
    let abandoned =
        tokio::spawn(async move { worker_client.execute(request("/"), &context()).await });
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    abandoned.abort();
    assert!(abandoned.await.unwrap_err().is_cancelled());
    assert_eq!(client.snapshot().active_requests, 0);
    assert_eq!(client.snapshot().active_connection_slots, 0);
    release.cancel();
    client.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn distinct_connection_limit_rejects_without_waiting_and_close_drains_clones() {
    let (entered, mut receiver) = mpsc::channel(1);
    let release = CancellationToken::new();
    let server_release = release.clone();
    let server = Server::start(Router::new().route(
        "/",
        get(move || {
            let entered = entered.clone();
            let release = server_release.clone();
            async move {
                entered.send(()).await.unwrap();
                release.cancelled().await;
                "ok"
            }
        }),
    ))
    .await;
    let client = client(
        &server,
        OutboundPolicy {
            max_in_flight: 2,
            max_connections: 1,
            ..Default::default()
        },
    )
    .await;
    let worker_client = client.clone();
    let worker = tokio::spawn(async move { worker_client.execute(request("/"), &context()).await });
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        client.execute(request("/"), &context()).await.unwrap_err(),
        OutboundError::ConnectionCapacity
    );
    tokio::time::timeout(Duration::from_secs(1), client.close_and_drain())
        .await
        .unwrap();
    assert_eq!(worker.await.unwrap().unwrap_err(), OutboundError::Closed);
    assert!(client.snapshot().closed);
    assert_eq!(
        client.execute(request("/"), &context()).await.unwrap_err(),
        OutboundError::Closed
    );
    assert_eq!(client.snapshot().active_requests, 0);
    release.cancel();
    server.shutdown().await;
}

#[tokio::test]
async fn draining_reserved_permits_do_not_inflate_active_request_snapshot() {
    let (entered, mut receiver) = mpsc::channel(1);
    let release = CancellationToken::new();
    let server_release = release.clone();
    let server = Server::start(Router::new().route(
        "/",
        get(move || {
            let entered = entered.clone();
            let release = server_release.clone();
            async move {
                entered.send(()).await.unwrap();
                release.cancelled().await;
                "ok"
            }
        }),
    ))
    .await;
    let client = client(
        &server,
        OutboundPolicy {
            max_in_flight: 4,
            max_connections: 1,
            ..Default::default()
        },
    )
    .await;
    let operation = context();
    let pending = client.execute(request("/"), &operation);
    tokio::pin!(pending);
    tokio::select! {
        result = &mut pending => panic!("request completed before server release: {result:?}"),
        entered = tokio::time::timeout(Duration::from_secs(5), receiver.recv()) => {
            entered.unwrap().unwrap();
        }
    }
    assert_eq!(client.snapshot().active_requests, 1);
    let drain = client.close_and_drain();
    tokio::pin!(drain);
    // Keep the request future unpolled so it cannot yet observe cancellation.
    // acquire_many reserves the three free permits while waiting for its one
    // live owner, but these reservations must not appear as active requests.
    assert!(futures_util::poll!(drain.as_mut()).is_pending());
    assert!(client.snapshot().closed);
    assert_eq!(client.snapshot().active_requests, 1);
    assert_eq!(client.snapshot().active_connection_slots, 1);
    assert_eq!(pending.as_mut().await.unwrap_err(), OutboundError::Closed);
    assert_eq!(client.snapshot().active_requests, 0);
    drain.await;
    release.cancel();
    server.shutdown().await;
}

#[tokio::test]
async fn redirects_require_same_origin_safe_method_and_bounded_hops() {
    let foreign_hits = Arc::new(AtomicUsize::new(0));
    let counted = foreign_hits.clone();
    let foreign = Server::start(Router::new().route(
        "/",
        any(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            async { "must not be requested" }
        }),
    ))
    .await;
    let foreign_url = format!("http://{}/", foreign.address);
    let server = Server::start(
        Router::new()
            .route(
                "/good",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/final")]) }),
            )
            .route("/final", get(|| async { "ok" }))
            .route(
                "/foreign",
                get(move || {
                    let url = foreign_url.clone();
                    async move { (StatusCode::FOUND, [(header::LOCATION, url)]) }
                }),
            )
            .route(
                "/loop",
                get(|| async { (StatusCode::FOUND, [(header::LOCATION, "/loop")]) }),
            )
            .route(
                "/ambiguous",
                get(|| async {
                    let mut response = StatusCode::FOUND.into_response();
                    response
                        .headers_mut()
                        .append(header::LOCATION, HeaderValue::from_static("/final"));
                    response
                        .headers_mut()
                        .append(header::LOCATION, HeaderValue::from_static("/loop"));
                    response
                }),
            )
            .route(
                "/write",
                any(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/final")],
                    )
                }),
            ),
    )
    .await;
    let client = client(
        &server,
        OutboundPolicy {
            max_redirects: 2,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        client
            .execute(request("/good"), &context())
            .await
            .unwrap()
            .body(),
        b"ok"
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer must-stay-local"),
    );
    assert_eq!(
        client
            .execute(request("/foreign").headers(headers), &context())
            .await
            .unwrap_err(),
        OutboundError::RedirectDenied
    );
    assert_eq!(foreign_hits.load(Ordering::SeqCst), 0);
    assert_eq!(
        client
            .execute(request("/loop"), &context())
            .await
            .unwrap_err(),
        OutboundError::RedirectLimit
    );
    assert_eq!(
        client
            .execute(request("/ambiguous"), &context())
            .await
            .unwrap_err(),
        OutboundError::RedirectDenied
    );
    assert_eq!(
        client
            .execute(
                OutboundRequest::new("test-service", Method::POST, "/write").repeatable(),
                &context()
            )
            .await
            .unwrap_err(),
        OutboundError::RedirectDenied
    );
    client.close_and_drain().await;
    server.shutdown().await;
    foreign.shutdown().await;
}

#[tokio::test]
async fn pinned_hostname_uses_per_destination_capacity_without_blocking_other_services() {
    let (entered, mut receiver) = mpsc::channel(1);
    let release = CancellationToken::new();
    let server_release = release.clone();
    let server = Server::start(
        Router::new()
            .route(
                "/slow",
                get(move || {
                    let entered = entered.clone();
                    let release = server_release.clone();
                    async move {
                        entered.send(()).await.unwrap();
                        release.cancelled().await;
                        "done"
                    }
                }),
            )
            .route("/ok", get(|| async { "ok" })),
    )
    .await;
    let pinned_origin = format!("http://private.invalid:{}", server.address.port());
    let destinations = vec![
        Destination::private_service(
            "test-service",
            &pinned_origin,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            1,
        )
        .unwrap(),
        Destination::private_service(
            "other-service",
            &pinned_origin,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            1,
        )
        .unwrap(),
    ];
    let client = ManagedHttpClient::new(
        OutboundPolicy {
            max_in_flight: 2,
            max_connections: 2,
            ..Default::default()
        },
        destinations,
    )
    .start(&Registry::default())
    .await
    .unwrap();
    let worker_client = client.clone();
    let worker =
        tokio::spawn(async move { worker_client.execute(request("/slow"), &context()).await });
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        client
            .execute(request("/ok"), &context())
            .await
            .unwrap_err(),
        OutboundError::Capacity
    );
    let unrelated = OutboundRequest::new("other-service", Method::GET, "/ok");
    assert_eq!(
        client.execute(unrelated, &context()).await.unwrap().body(),
        b"ok"
    );
    release.cancel();
    assert_eq!(worker.await.unwrap().unwrap().body(), b"done");
    client.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn retry_requires_explicit_repeatability_and_classification() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let server = Server::start(Router::new().route(
        "/",
        any(move || {
            let number = counted.fetch_add(1, Ordering::SeqCst);
            async move {
                if number < 2 {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                }
            }
        }),
    ))
    .await;
    let manager = ResilienceManager::new(BTreeMap::from([(
        "gateway".into(),
        DependencyPolicy {
            retry: RetryPolicy {
                max_attempts: 2,
                initial_backoff_ms: 1,
                max_backoff_ms: 1,
            },
            ..Default::default()
        },
    )]))
    .unwrap();
    let destination = server
        .destination(2)
        .resilience("gateway", RetryOn::TransportAndGateway)
        .unwrap();
    let client = ManagedHttpClient::new(OutboundPolicy::default(), vec![destination])
        .resilience(manager.clone())
        .start(&Registry::default())
        .await
        .unwrap();
    assert_eq!(
        client
            .execute(
                OutboundRequest::new("test-service", Method::POST, "/"),
                &context()
            )
            .await
            .unwrap_err(),
        OutboundError::GatewayFailure
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        client
            .execute(
                OutboundRequest::new("test-service", Method::POST, "/").repeatable(),
                &context()
            )
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    client.close_and_drain().await;
    manager.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn expired_parent_and_request_policy_fail_before_io_and_debug_is_redacted() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let server = Server::start(Router::new().route(
        "/",
        any(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            async { "ok" }
        }),
    ))
    .await;
    let client = client(&server, OutboundPolicy::default()).await;
    let expired = OperationContext::new(Instant::now(), CancellationToken::new());
    assert_eq!(
        client.execute(request("/"), &expired).await.unwrap_err(),
        OutboundError::Operation(OperationError::Deadline)
    );
    let mut headers = HeaderMap::new();
    headers.insert("host", HeaderValue::from_static("other.example"));
    assert_eq!(
        client
            .execute(request("/").headers(headers), &context())
            .await
            .unwrap_err(),
        OutboundError::InvalidRequest
    );
    for name in ["traceparent", "tracestate", "baggage"] {
        let mut headers = HeaderMap::new();
        headers.insert(name, HeaderValue::from_static("untrusted"));
        assert_eq!(
            client
                .execute(request("/").headers(headers), &context())
                .await
                .unwrap_err(),
            OutboundError::InvalidRequest
        );
    }
    assert_eq!(
        client
            .execute(request("//other.example/"), &context())
            .await
            .unwrap_err(),
        OutboundError::InvalidRequest
    );
    assert_eq!(
        client
            .execute(request("/#private"), &context())
            .await
            .unwrap_err(),
        OutboundError::EgressDenied
    );
    let sensitive = OutboundRequest::new(
        "secret-destination",
        Method::from_bytes(b"secret-method").unwrap(),
        "/?secret-query",
    )
    .body(b"secret-body".to_vec());
    assert!(!format!("{sensitive:?}").contains("secret"));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    client.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn parent_deadline_covers_response_body_and_releases_capacity() {
    let (entered, mut receiver) = mpsc::channel(1);
    let release = CancellationToken::new();
    let server_release = release.clone();
    let server = Server::start(Router::new().route(
        "/",
        get(move || {
            let entered = entered.clone();
            let release = server_release.clone();
            async move {
                Response::new(Body::from_stream(stream::once(async move {
                    entered.send(()).await.unwrap();
                    release.cancelled().await;
                    Ok::<_, Infallible>("late")
                })))
            }
        }),
    ))
    .await;
    let client = client(
        &server,
        OutboundPolicy {
            timeout: Duration::from_secs(60),
            ..Default::default()
        },
    )
    .await;
    let operation = OperationContext::new(
        Instant::now() + Duration::from_secs(30),
        CancellationToken::new(),
    );
    let worker_client = client.clone();
    let worker = tokio::spawn(async move { worker_client.execute(request("/"), &operation).await });
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(31)).await;
    assert_eq!(
        worker.await.unwrap().unwrap_err(),
        OutboundError::Operation(OperationError::Deadline)
    );
    tokio::time::resume();
    assert_eq!(client.snapshot().active_requests, 0);
    assert_eq!(client.snapshot().active_connection_slots, 0);
    release.cancel();
    client.close_and_drain().await;
    server.shutdown().await;
}

#[tokio::test]
async fn interrupted_response_and_service_restart_preserve_client_capacity() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let client = ManagedHttpClient::new(
        OutboundPolicy {
            max_in_flight: 1,
            max_connections: 1,
            ..Default::default()
        },
        vec![Destination::private_service(
            "test-service",
            &format!("http://{address}"),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            1,
        )
        .unwrap()],
    )
    .start(&Registry::default())
    .await
    .unwrap();
    let interrupted = tokio::spawn(async move {
        tokio::time::timeout(Duration::from_secs(5), async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let count = socket.read(&mut buffer).await.unwrap();
                assert_ne!(count, 0, "client closed before owned fixture request");
                request.extend_from_slice(&buffer[..count]);
                assert!(request.len() <= 4096, "bounded fixture request");
            }
            // The dependency disappears after a success status and some body
            // bytes. Neither a partial result nor its occupied slots may survive.
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\npartial",
                )
                .await
                .unwrap();
            socket.shutdown().await.unwrap();
        })
        .await
        .expect("owned interruption fixture has a finite lifetime");
    });
    assert_eq!(
        client.execute(request("/"), &context()).await.unwrap_err(),
        OutboundError::Transport
    );
    tokio::time::timeout(Duration::from_secs(5), interrupted)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(client.snapshot().active_requests, 0);
    assert_eq!(client.snapshot().active_connection_slots, 0);
    // No retry policy is configured: a new call while the service is absent
    // fails explicitly and still returns both independent capacities.
    assert_eq!(
        client.execute(request("/"), &context()).await.unwrap_err(),
        OutboundError::Transport
    );
    assert_eq!(client.snapshot().active_requests, 0);
    assert_eq!(client.snapshot().active_connection_slots, 0);

    let restarted = Server::start_at(
        address,
        Router::new().route("/", get(|| async { "recovered" })),
    )
    .await;
    assert_eq!(
        client
            .execute(request("/"), &context())
            .await
            .unwrap()
            .body(),
        b"recovered"
    );
    assert_eq!(client.snapshot().active_requests, 0);
    assert_eq!(client.snapshot().active_connection_slots, 0);
    client.close_and_drain().await;
    restarted.shutdown().await;
}

#[test]
fn safe_outbound_errors_map_to_problem_statuses() {
    for (error, status) in [
        (
            OutboundError::Operation(OperationError::Deadline),
            StatusCode::GATEWAY_TIMEOUT,
        ),
        (
            OutboundError::Operation(OperationError::Cancelled),
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (OutboundError::Capacity, StatusCode::SERVICE_UNAVAILABLE),
        (
            OutboundError::ConnectionCapacity,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (OutboundError::Closed, StatusCode::SERVICE_UNAVAILABLE),
        (
            OutboundError::InvalidPolicy,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
        (OutboundError::Transport, StatusCode::BAD_GATEWAY),
        (OutboundError::ResponseTooLarge, StatusCode::BAD_GATEWAY),
        (OutboundError::UnsupportedEncoding, StatusCode::BAD_GATEWAY),
    ] {
        assert_eq!(ApiError::from(error).into_response().status(), status);
    }
}
