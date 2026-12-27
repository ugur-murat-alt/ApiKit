//! Realtime ownership regressions. All network traffic stays on owned loopback.
#![cfg(any(feature = "websocket", feature = "sse"))]

#[cfg(feature = "sse")]
use apikit_rs::axum::{body::Body, http::Request};
use apikit_rs::{
    axum::http::StatusCode, realtime::ConnectionPolicy, Access, Api, Config, Endpoint, HttpMethod,
};
use std::time::Duration;
#[cfg(feature = "sse")]
use tower::ServiceExt;

fn policy() -> ConnectionPolicy {
    ConnectionPolicy {
        max_connections: 2,
        max_lifetime: Some(Duration::from_secs(2)),
        idle_timeout: Duration::from_secs(1),
        heartbeat_interval: Duration::from_millis(100),
        heartbeat_timeout: Duration::from_millis(100),
        send_timeout: Duration::from_millis(100),
        queue_capacity: 2,
        max_message_bytes: 1024,
        ..ConnectionPolicy::default()
    }
}

fn endpoint(path: &str, status: u16) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, status)
}

#[cfg(feature = "sse")]
fn request(method: &str, path: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

#[test]
fn ordinary_routes_cannot_claim_a_websocket_handshake() {
    assert!(Api::new("ordinary-101")
        .route(endpoint("/ordinary", 101), || async { StatusCode::OK })
        .check()
        .is_err());
}

#[cfg(feature = "sse")]
mod sse {
    use super::*;
    use apikit_rs::{
        auth::{AuthenticationError, Authenticator},
        axum::{
            body::to_bytes,
            http::{HeaderMap, HeaderValue},
        },
        core::{
            identity::{
                AuthenticationMethod, AuthorizationPolicy, IssuerId, PrincipalContext, PrincipalId,
                ResourceContext, ResourceId, ResourceKind, SubjectId, TenantId,
            },
            OperationContext,
        },
        realtime::ConnectionError,
        SecurityScheme,
    };
    use async_trait::async_trait;
    use serde_json::{json, Value};
    use std::{
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        time::SystemTime,
    };

    fn principal(tenant: &str, expires: Option<SystemTime>) -> PrincipalContext {
        PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("realtime-fixture").unwrap(),
                SubjectId::new("fixture-user").unwrap(),
            ),
            Some(TenantId::new(tenant).unwrap()),
            [],
            [],
            AuthenticationMethod::Custom,
            expires,
        )
        .unwrap()
    }

    // Test-only verifier double; real API-key verification is used by the example.
    struct Verifier(PrincipalContext);
    #[async_trait]
    impl Authenticator for Verifier {
        async fn authenticate(
            &self,
            headers: &HeaderMap,
            context: &OperationContext,
        ) -> Result<PrincipalContext, AuthenticationError> {
            context.check()?;
            if headers.get("authorization") != Some(&HeaderValue::from_static("Bearer fixture")) {
                return Err(AuthenticationError::InvalidCredentials);
            }
            Ok(self.0.clone())
        }
        fn security_scheme(&self) -> SecurityScheme {
            SecurityScheme::Bearer
        }
    }

    fn authenticated_request(path: &str) -> Request<Body> {
        Request::builder()
            .uri(path)
            .header("authorization", "Bearer fixture")
            .body(Body::empty())
            .unwrap()
    }

    #[test]
    fn invalid_connection_limits_fail_before_resource_start() {
        for invalid in [
            ConnectionPolicy {
                queue_capacity: 0,
                ..policy()
            },
            ConnectionPolicy {
                max_connections: 0,
                ..policy()
            },
            ConnectionPolicy {
                max_message_bytes: 0,
                ..policy()
            },
            ConnectionPolicy {
                idle_timeout: Duration::ZERO,
                ..policy()
            },
            ConnectionPolicy {
                max_lifetime: Some(Duration::ZERO),
                ..policy()
            },
            ConnectionPolicy {
                allowed_origins: vec!["*".into()],
                ..policy()
            },
        ] {
            assert!(Api::new("invalid")
                .sse::<Value, _, _>(endpoint("/events", 200), invalid, |_, _| async { Ok(()) })
                .check()
                .is_err());
        }
    }

    #[tokio::test]
    async fn sse_outlives_http_deadline_and_releases_request_capacity() {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let running = Api::new("sse-handoff")
            .config(Config {
                request_timeout: Duration::from_secs(5),
                max_concurrent_requests: 1,
                ..Config::default()
            })
            .sse::<Value, _, _>(
                endpoint("/events", 200),
                ConnectionPolicy {
                    idle_timeout: Duration::from_secs(10),
                    max_lifetime: Some(Duration::from_secs(20)),
                    ..policy()
                },
                {
                    let entered = entered.clone();
                    let release = release.clone();
                    move |_, connection| {
                        let entered = entered.clone();
                        let release = release.clone();
                        async move {
                            entered.notify_one();
                            release.notified().await;
                            connection.send(json!({"sequence": 1})).await
                        }
                    }
                },
            )
            .route(endpoint("/ordinary", 200), || async { "available" })
            .build()
            .await
            .unwrap();
        let router = running.router();
        // RequestContext uses the unpaused standard monotonic clock. Pause only
        // after build, then give
        // the request a known earlier parent deadline so the effective HTTP
        // deadline can be crossed explicitly after the handoff is established.
        tokio::time::pause();
        let http_deadline = std::time::Instant::now() + Duration::from_secs(1);
        let mut event_request = request("GET", "/events");
        event_request
            .extensions_mut()
            .insert(apikit_rs::RequestContext {
                id: "sse-handoff-fixture".into(),
                deadline: http_deadline,
            });
        let response = router.clone().oneshot(event_request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream"));
        let ordinary = router.oneshot(request("GET", "/ordinary")).await.unwrap();
        assert_eq!(ordinary.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(ordinary.into_body(), 32).await.unwrap().as_ref(),
            b"available"
        );
        tokio::time::timeout(Duration::from_secs(1), entered.notified())
            .await
            .expect("the committed connection must start its producer");
        let http_deadline = tokio::time::Instant::from_std(http_deadline);
        tokio::time::advance(
            http_deadline.saturating_duration_since(tokio::time::Instant::now())
                + Duration::from_millis(1),
        )
        .await;
        assert!(tokio::time::Instant::now() > http_deadline);
        release.notify_one();
        let bytes =
            tokio::time::timeout(Duration::from_secs(2), to_bytes(response.into_body(), 4096))
                .await
                .unwrap()
                .unwrap();
        assert!(String::from_utf8(bytes.to_vec())
            .unwrap()
            .contains(r#""sequence":1"#));
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn head_does_not_launch_a_producer_and_origin_denial_does_not_consume_capacity() {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        let running = Api::new("sse-head")
            .sse::<Value, _, _>(
                endpoint("/events", 200),
                ConnectionPolicy {
                    max_connections: 1,
                    allowed_origins: vec!["https://app.example".into()],
                    ..policy()
                },
                move |_, connection| {
                    let calls = observed.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let origin = connection.context().origin();
                        connection.send(json!({"from": origin})).await
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        let head = router
            .clone()
            .oneshot(request("HEAD", "/events"))
            .await
            .unwrap();
        assert_eq!(head.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(head.headers()["allow"], "GET");
        assert!(to_bytes(head.into_body(), 4096).await.unwrap().is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let denied = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/events")
                    .header("origin", "https://unlisted.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        drop(denied);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let mut listed = request("GET", "/events");
        let origin = "https://app.example".parse().unwrap();
        listed.headers_mut().insert("origin", origin);
        let accepted = router.oneshot(listed).await.unwrap();
        assert_eq!(accepted.status(), StatusCode::OK);
        let bytes = to_bytes(accepted.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8(bytes.to_vec())
            .unwrap()
            .contains(r#""from":"https://app.example""#));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn stream_drop_cancels_the_producer_and_releases_connection_capacity() {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        let running = Api::new("sse-capacity")
            .sse::<Value, _, _>(
                endpoint("/events", 200),
                ConnectionPolicy {
                    max_connections: 1,
                    ..policy()
                },
                move |_, connection| {
                    let calls = observed.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        connection.send(json!({"ready": true})).await?;
                        std::future::pending::<Result<(), ConnectionError>>().await
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        let first = router
            .clone()
            .oneshot(request("GET", "/events"))
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let denied = router
            .clone()
            .oneshot(request("GET", "/events"))
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::SERVICE_UNAVAILABLE);
        drop(denied);
        drop(first);
        // Reap cooperatively cancelled supervisor work; bounded and independent of wall-clock load.
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let next = router
                    .clone()
                    .oneshot(request("GET", "/events"))
                    .await
                    .unwrap();
                if next.status() == StatusCode::OK {
                    drop(next);
                    break;
                }
                assert_eq!(next.status(), StatusCode::SERVICE_UNAVAILABLE);
                drop(next);
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        running.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn verified_tenant_policy_is_reused_for_each_authoritative_resource() {
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = calls.clone();
        let running = Api::new("sse-tenant")
            .authenticator(Verifier(principal("tenant-a", None)))
            .sse_authorized::<Value, _, _>(
                Endpoint::new(HttpMethod::Get, "/events", Access::Authenticated, 200),
                AuthorizationPolicy::authenticated().require_tenant(),
                policy(),
                move |_, connection| {
                    let calls = observed.clone();
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        let resource = |tenant| {
                            ResourceContext::new(
                                ResourceKind::new("notification").unwrap(),
                                ResourceId::new("notice-1").unwrap(),
                            )
                            .tenant(TenantId::new(tenant).unwrap())
                        };
                        let authorization = AuthorizationPolicy::authenticated().same_tenant();
                        assert!(connection
                            .context()
                            .authorize(&authorization, &resource("tenant-a"))
                            .is_ok());
                        assert!(connection
                            .context()
                            .authorize(&authorization, &resource("tenant-b"))
                            .is_err());
                        assert_eq!(connection.context().tenant().unwrap().as_str(), "tenant-a");
                        connection.send(json!({"authorized": true})).await
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let router = running.router();
        let mut forged = request("GET", "/events");
        forged.extensions_mut().insert(principal("tenant-b", None));
        let denied = router.clone().oneshot(forged).await.unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
        drop(denied);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        let response = router
            .oneshot(authenticated_request("/events"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8(bytes.to_vec())
            .unwrap()
            .contains(r#""authorized":true"#));
        running.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn silent_authenticated_stream_ends_when_credential_expires() {
        let running = Api::new("sse-expiry")
            .authenticator(Verifier(principal(
                "tenant-a",
                Some(SystemTime::now() + Duration::from_secs(5)),
            )))
            .sse::<Value, _, _>(
                Endpoint::new(HttpMethod::Get, "/events", Access::Authenticated, 200),
                ConnectionPolicy {
                    max_lifetime: Some(Duration::from_secs(20)),
                    idle_timeout: Duration::from_secs(10),
                    ..policy()
                },
                |_, connection| async move {
                    let _connection = connection;
                    std::future::pending::<Result<(), ConnectionError>>().await
                },
            )
            .build()
            .await
            .unwrap();
        let response = running
            .router()
            .oneshot(authenticated_request("/events"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096);
        tokio::pin!(body);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), &mut body)
                .await
                .is_err(),
            "the producer and stream must remain alive before credential expiry"
        );
        tokio::time::timeout(Duration::from_secs(5), &mut body)
            .await
            .expect("credential expiry must precede the longer idle and connection limits")
            .unwrap();
        running.shutdown().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn idle_stream_and_graceful_shutdown_are_bounded() {
        let running = Api::new("sse-idle")
            .sse::<Value, _, _>(
                endpoint("/events", 200),
                ConnectionPolicy {
                    idle_timeout: Duration::from_millis(80),
                    heartbeat_interval: Duration::from_millis(20),
                    heartbeat_timeout: Duration::from_millis(20),
                    ..policy()
                },
                |_, connection| async move {
                    let _connection = connection;
                    std::future::pending::<Result<(), ConnectionError>>().await
                },
            )
            .build()
            .await
            .unwrap();
        let response = running
            .router()
            .oneshot(request("GET", "/events"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096);
        tokio::pin!(body);
        assert!(
            tokio::time::timeout(Duration::from_millis(40), &mut body)
                .await
                .is_err(),
            "a live producer must not close before the idle budget"
        );
        tokio::time::timeout(Duration::from_millis(200), &mut body)
            .await
            .expect("heartbeats must not reset the application idle timer")
            .unwrap();
        let second = running
            .router()
            .oneshot(request("GET", "/events"))
            .await
            .unwrap();
        assert_eq!(second.status(), StatusCode::OK);
        tokio::time::timeout(Duration::from_secs(1), running.shutdown())
            .await
            .unwrap()
            .unwrap();
        assert!(tokio::time::timeout(
            Duration::from_millis(100),
            to_bytes(second.into_body(), 4096)
        )
        .await
        .is_ok());
    }
}

#[cfg(feature = "websocket")]
mod websocket {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{json, Value};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn real_websocket_exchanges_after_http_deadline_and_closes_on_shutdown() {
        let running = Api::new("ws-wire")
            .config(Config {
                request_timeout: Duration::from_millis(25),
                ..Config::default()
            })
            .websocket::<Value, Value, _, _>(
                endpoint("/socket", 101),
                policy(),
                |_, mut connection| async move {
                    while let Some(value) = connection.recv().await? {
                        connection.send(value).await?;
                    }
                    Ok(())
                },
            )
            .build()
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let signal = stop.clone();
        let router = running.router();
        let server = tokio::spawn(async move {
            apikit_rs::axum::serve(listener, router)
                .with_graceful_shutdown(signal.cancelled_owned())
                .await
        });
        let (mut socket, handshake) = connect_async(format!("ws://{address}/socket"))
            .await
            .unwrap();
        assert_eq!(handshake.status(), StatusCode::SWITCHING_PROTOCOLS);
        tokio::time::sleep(Duration::from_millis(70)).await;
        socket
            .send(Message::Text(json!({"sequence": 7}).to_string().into()))
            .await
            .unwrap();
        let received = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                match socket.next().await.unwrap().unwrap() {
                    Message::Text(value) => break serde_json::from_str::<Value>(&value).unwrap(),
                    Message::Ping(_) | Message::Pong(_) => {}
                    message => panic!("unexpected websocket message: {message:?}"),
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(received, json!({"sequence": 7}));
        tokio::time::timeout(Duration::from_secs(1), running.shutdown())
            .await
            .unwrap()
            .unwrap();
        let closed = tokio::time::timeout(Duration::from_secs(1), async {
            while let Some(message) = socket.next().await {
                match message {
                    Ok(Message::Close(_)) | Err(_) => return,
                    _ => {}
                }
            }
        })
        .await;
        assert!(closed.is_ok());
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn invalid_json_terminates_session_without_domain_callback_receiving_it() {
        let delivered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = delivered.clone();
        let running = Api::new("ws-invalid")
            .websocket::<Value, Value, _, _>(
                endpoint("/socket", 101),
                policy(),
                move |_, mut connection| {
                    let delivered = observed.clone();
                    async move {
                        while connection.recv().await?.is_some() {
                            delivered.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        Ok(())
                    }
                },
            )
            .build()
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let signal = stop.clone();
        let router = running.router();
        let server = tokio::spawn(async move {
            apikit_rs::axum::serve(listener, router)
                .with_graceful_shutdown(signal.cancelled_owned())
                .await
        });
        let (mut socket, _) = connect_async(format!("ws://{address}/socket"))
            .await
            .unwrap();
        socket.send(Message::Text("{invalid".into())).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    message => panic!("unexpected response to invalid JSON: {message:?}"),
                }
            }
        })
        .await
        .unwrap();
        drop(socket);
        running.shutdown().await.unwrap();
        assert_eq!(delivered.load(std::sync::atomic::Ordering::SeqCst), 0);
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}
