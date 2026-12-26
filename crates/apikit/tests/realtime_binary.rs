//! Real native clients on owned loopback; no authenticated-as or remote targets.
#![cfg(all(feature = "byte-streams", feature = "websocket"))]

use apikit_rs::{
    axum::{body::Bytes, http::StatusCode},
    realtime::{ConnectionContext, ConnectionError, ConnectionPolicy, RealtimeCapacity},
    Access, Api, Endpoint, HttpMethod, RunningApi,
};
use futures_util::{SinkExt, StreamExt};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{net::TcpStream, sync::mpsc, task::JoinHandle};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        client::IntoClientRequest,
        protocol::frame::{
            coding::{Data, OpCode},
            Frame,
        },
        Message,
    },
    MaybeTlsStream, WebSocketStream,
};
use tokio_util::sync::CancellationToken;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn policy() -> ConnectionPolicy {
    ConnectionPolicy {
        max_connections: 8,
        max_lifetime: Some(Duration::from_secs(10)),
        idle_timeout: Duration::from_secs(5),
        heartbeat_interval: Duration::from_millis(250),
        heartbeat_timeout: Duration::from_secs(2),
        send_timeout: Duration::from_millis(150),
        queue_capacity: 8,
        max_message_bytes: 4096,
        max_buffered_bytes: 16 * 1024,
        ..ConnectionPolicy::default()
    }
}

fn endpoint(path: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 101)
}

struct Server {
    authority: String,
    running: RunningApi,
    stop: CancellationToken,
    task: JoinHandle<std::io::Result<()>>,
}

impl Server {
    async fn start(api: Api) -> Self {
        let running = api.build().await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let authority = listener.local_addr().unwrap().to_string();
        let stop = CancellationToken::new();
        let signal = stop.clone();
        let router = running.router();
        let task = tokio::spawn(async move {
            apikit_rs::axum::serve(listener, router)
                .with_graceful_shutdown(signal.cancelled_owned())
                .await
        });
        Self {
            authority,
            running,
            stop,
            task,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("ws://{}{path}", self.authority)
    }

    async fn finish(self) {
        tokio::time::timeout(Duration::from_secs(2), self.running.shutdown())
            .await
            .unwrap()
            .unwrap();
        self.stop.cancel();
        tokio::time::timeout(Duration::from_secs(2), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

async fn binary(socket: &mut Socket) -> Bytes {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match socket.next().await.unwrap().unwrap() {
                Message::Binary(bytes) => return bytes,
                Message::Ping(_) => socket.flush().await.unwrap(),
                Message::Pong(_) => {}
                _ => panic!("expected binary message"),
            }
        }
    })
    .await
    .unwrap()
}

async fn closed(socket: &mut Socket) {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match socket.next().await {
                Some(Ok(Message::Ping(_))) => {
                    let _ = socket.flush().await;
                }
                Some(Ok(Message::Pong(_))) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                _ => panic!("application message after terminal decision"),
            }
        }
        let _ = socket.flush().await;
    })
    .await
    .unwrap();
}

async fn rejected(url: &str, key: Option<&str>, expected: StatusCode) {
    let mut request = url.into_client_request().unwrap();
    if let Some(key) = key {
        request
            .headers_mut()
            .insert("x-api-key", key.parse().unwrap());
    }
    match connect_async(request).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            assert_eq!(response.status(), expected)
        }
        _ => panic!("expected categorical handshake rejection"),
    }
}

async fn reconnect(url: &str, key: Option<&str>) -> Socket {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let mut request = url.into_client_request().unwrap();
            if let Some(key) = key {
                request
                    .headers_mut()
                    .insert("x-api-key", key.parse().unwrap());
            }
            match connect_async(request).await {
                Ok((socket, _)) => return socket,
                Err(tokio_tungstenite::tungstenite::Error::Http(response))
                    if response.status() == StatusCode::SERVICE_UNAVAILABLE =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                _ => panic!("unexpected handshake result"),
            }
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn native_binary_integrity_empty_fragmented_control_frames_and_shutdown() {
    let api = Api::new("binary-integrity").websocket_binary(
        endpoint("/bytes"),
        policy(),
        |_, mut connection| async move {
            while let Some(bytes) = connection.recv().await? {
                connection.send(bytes).await?;
            }
            Ok(())
        },
    );
    let contracts = api.connection_contracts();
    assert_eq!(contracts[0].codec, "opaque-binary");
    assert_eq!(contracts[0].framing, "binary-message");
    assert_eq!(contracts[0].max_message_bytes, 4096);
    let server = Server::start(api).await;
    let (mut socket, _) = connect_async(server.url("/bytes")).await.unwrap();
    for bytes in [
        Bytes::new(),
        Bytes::from_static(&[0, 255, 128, 13, 10]),
        Bytes::from(vec![7; 4096]),
    ] {
        socket.send(Message::Binary(bytes.clone())).await.unwrap();
        assert_eq!(binary(&mut socket).await, bytes);
    }
    socket
        .send(Message::Frame(Frame::message(
            Bytes::from_static(b"first"),
            OpCode::Data(Data::Binary),
            false,
        )))
        .await
        .unwrap();
    socket
        .send(Message::Ping(Bytes::from_static(b"control")))
        .await
        .unwrap();
    socket
        .send(Message::Frame(Frame::message(
            Bytes::from_static(b"second"),
            OpCode::Data(Data::Continue),
            true,
        )))
        .await
        .unwrap();
    assert_eq!(binary(&mut socket).await.as_ref(), b"firstsecond");
    server.finish().await;
    closed(&mut socket).await;
}

#[tokio::test]
async fn codecs_do_not_guess_or_convert_the_other_wire_representation() {
    let delivered = Arc::new(AtomicUsize::new(0));
    let count = delivered.clone();
    let api = Api::new("explicit-codecs")
        .websocket_binary(endpoint("/binary"), policy(), move |_, mut connection| {
            let count = count.clone();
            async move {
                while connection.recv().await?.is_some() {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            }
        })
        .websocket::<serde_json::Value, serde_json::Value, _, _>(
            endpoint("/json"),
            policy(),
            |_, mut connection| async move {
                while let Some(value) = connection.recv().await? {
                    connection.send(value).await?;
                }
                Ok(())
            },
        );
    let server = Server::start(api).await;
    let (mut binary_socket, _) = connect_async(server.url("/binary")).await.unwrap();
    binary_socket
        .send(Message::Text("{\"binary\":false}".into()))
        .await
        .unwrap();
    closed(&mut binary_socket).await;
    assert_eq!(delivered.load(Ordering::SeqCst), 0);
    let (mut json_socket, _) = connect_async(server.url("/json")).await.unwrap();
    json_socket
        .send(Message::Binary(Bytes::from_static(b"{}")))
        .await
        .unwrap();
    closed(&mut json_socket).await;
    server.finish().await;
}

#[tokio::test]
async fn native_fragment_limit_prevents_delivery_of_an_oversized_message() {
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let server = Server::start(Api::new("binary-limit").websocket_binary(
        endpoint("/bytes"),
        ConnectionPolicy {
            max_message_bytes: 512,
            ..policy()
        },
        move |_, mut connection| {
            let count = observed.clone();
            async move {
                while connection.recv().await?.is_some() {
                    count.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            }
        },
    ))
    .await;
    let (mut socket, _) = connect_async(server.url("/bytes")).await.unwrap();
    socket
        .send(Message::Frame(Frame::message(
            vec![1; 300],
            OpCode::Data(Data::Binary),
            false,
        )))
        .await
        .unwrap();
    socket
        .send(Message::Frame(Frame::message(
            vec![2; 300],
            OpCode::Data(Data::Continue),
            true,
        )))
        .await
        .unwrap();
    closed(&mut socket).await;
    assert_eq!(count.load(Ordering::SeqCst), 0);
    server.finish().await;
}

#[tokio::test]
async fn retained_binary_values_consume_connection_bytes_after_recv() {
    let (contexts, mut received) = mpsc::channel::<ConnectionContext>(1);
    let server = Server::start(Api::new("retained-bytes").websocket_binary(
        endpoint("/bytes"),
        ConnectionPolicy {
            max_message_bytes: 512,
            max_buffered_bytes: 1024,
            queue_capacity: 16,
            ..policy()
        },
        move |_, mut connection| {
            let contexts = contexts.clone();
            async move {
                contexts.send(connection.context().clone()).await.unwrap();
                let mut retained = Vec::new();
                while let Some(bytes) = connection.recv().await? {
                    retained.push(bytes);
                }
                Ok(())
            }
        },
    ))
    .await;
    let (mut socket, _) = connect_async(server.url("/bytes")).await.unwrap();
    let context = received.recv().await.unwrap();
    for _ in 0..3 {
        socket
            .send(Message::Binary(Bytes::from(vec![3; 512])))
            .await
            .unwrap();
    }
    closed(&mut socket).await;
    assert_eq!(context.check(), Err(ConnectionError::Backpressure));
    server.finish().await;
}

#[tokio::test]
async fn global_admission_is_shared_across_routes_and_released_on_disconnect() {
    let api = Api::new("shared-capacity").realtime_capacity(RealtimeCapacity {
        max_connections: 1,
        max_connections_per_tenant: 1,
        ..RealtimeCapacity::default()
    });
    let api = ["/first", "/second"].into_iter().fold(api, |api, path| {
        api.websocket_binary(endpoint(path), policy(), |_, mut connection| async move {
            while connection.recv().await?.is_some() {}
            Ok(())
        })
    });
    let server = Server::start(api).await;
    let (socket, _) = connect_async(server.url("/first")).await.unwrap();
    rejected(
        &server.url("/second"),
        None,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    drop(socket); // Abrupt native disconnect, no WebSocket close handshake.
    let mut next = reconnect(&server.url("/second"), None).await;
    let _ = next.close(None).await;
    drop(next);
    server.finish().await;
}

#[tokio::test]
async fn escaped_binary_slice_keeps_its_window_but_sender_context_alone_does_not() {
    let (values, mut received) = mpsc::channel(1);
    let api = Api::new("slice-accounting")
        .realtime_capacity(RealtimeCapacity {
            max_connections: 1,
            max_connections_per_tenant: 1,
            ..RealtimeCapacity::default()
        })
        .websocket_binary(endpoint("/bytes"), policy(), move |_, mut connection| {
            let values = values.clone();
            async move {
                if let Some(bytes) = connection.recv().await? {
                    values
                        .send((
                            bytes.slice(0..1),
                            connection.sender(),
                            connection.context().clone(),
                        ))
                        .await
                        .unwrap();
                    connection.close();
                }
                Ok(())
            }
        });
    let server = Server::start(api).await;
    let (mut socket, _) = connect_async(server.url("/bytes")).await.unwrap();
    socket
        .send(Message::Binary(Bytes::from(vec![9; 4096])))
        .await
        .unwrap();
    let (slice, sender, context) = received.recv().await.unwrap();
    assert_eq!(slice.as_ref(), &[9]);
    closed(&mut socket).await;
    rejected(&server.url("/bytes"), None, StatusCode::SERVICE_UNAVAILABLE).await;
    assert!(sender.send(Bytes::new()).await.is_err());
    assert!(context.check().is_err());
    drop(slice);
    let next = reconnect(&server.url("/bytes"), None).await;
    // Deliberately retain sender/context while proving the empty window recovered.
    drop((sender, context, next));
    server.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_slow_reader_closes_with_backpressure_and_releases_capacity() {
    let (contexts, mut received) = mpsc::channel(1);
    let api = Api::new("slow-binary-peer").websocket_binary(
        endpoint("/bytes"),
        ConnectionPolicy {
            max_message_bytes: 64 * 1024,
            max_buffered_bytes: 256 * 1024,
            send_timeout: Duration::from_millis(80),
            heartbeat_interval: Duration::from_secs(5),
            ..policy()
        },
        move |_, connection| {
            let contexts = contexts.clone();
            async move {
                contexts.send(connection.context().clone()).await.unwrap();
                let payload = Bytes::from(vec![13; 64 * 1024]);
                for _ in 0..4096 {
                    connection.send(payload.clone()).await?;
                }
                Ok(())
            }
        },
    );
    let server = Server::start(api).await;
    let (socket, _) = connect_async(server.url("/bytes")).await.unwrap();
    let context = received.recv().await.unwrap();
    // Keep the native client open without reading; TCP eventually applies pressure.
    tokio::time::timeout(Duration::from_secs(6), context.cancelled())
        .await
        .unwrap();
    assert_eq!(context.check(), Err(ConnectionError::Backpressure));
    drop(socket);
    server.finish().await;
}

#[test]
fn impossible_aggregate_window_and_missing_verified_auth_fail_at_configuration() {
    let small = RealtimeCapacity {
        max_buffered_bytes: 1024,
        max_buffered_bytes_per_tenant: 1024,
        ..RealtimeCapacity::default()
    };
    assert!(Api::new("too-small")
        .realtime_capacity(small)
        .websocket_binary(endpoint("/bytes"), policy(), |_, _| async { Ok(()) })
        .check()
        .is_err());
    assert!(Api::new("missing-verifier")
        .websocket_binary(
            Endpoint::new(HttpMethod::Get, "/bytes", Access::Authenticated, 101),
            policy(),
            |_, _| async { Ok(()) }
        )
        .check()
        .is_err());
}

#[cfg(feature = "auth-api-key")]
mod authenticated {
    use super::*;
    use apikit_rs::{
        auth::{
            api_key::{ApiKeyAuthenticator, ApiKeyCredential},
            AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalContext,
            PrincipalId, ResourceContext, ResourceId, ResourceKind, SubjectId, TenantId,
        },
        secrets::{SecretError, SecretProvider, SecretRef, SecretValue},
    };
    use async_trait::async_trait;
    use std::{collections::BTreeMap, time::SystemTime};

    struct Provider(BTreeMap<String, String>);
    #[async_trait]
    impl SecretProvider for Provider {
        async fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
            if reference.provider() != "fixture" {
                return Err(SecretError::UnsupportedProvider);
            }
            SecretValue::new(
                self.0
                    .get(reference.key())
                    .ok_or(SecretError::Missing)?
                    .clone(),
            )
        }
    }

    fn verifier(expiry: Option<SystemTime>) -> (ApiKeyAuthenticator, String, String) {
        let keys: Vec<String> = (0..2)
            .map(|_| {
                format!(
                    "{}{}",
                    uuid::Uuid::new_v4().simple(),
                    uuid::Uuid::new_v4().simple()
                )
            })
            .collect();
        let credentials: Vec<_> = ["alpha", "beta"]
            .into_iter()
            .map(|tenant| {
                ApiKeyCredential::new(
                    SecretRef::parse(&format!("fixture:{tenant}")).unwrap(),
                    PrincipalContext::from_verified(
                        PrincipalId::new(
                            IssuerId::new("binary-acceptance").unwrap(),
                            SubjectId::new(tenant).unwrap(),
                        ),
                        Some(TenantId::new(tenant).unwrap()),
                        [],
                        [Permission::new("bytes:exchange").unwrap()],
                        AuthenticationMethod::ApiKey,
                        expiry,
                    )
                    .unwrap(),
                )
            })
            .collect();
        let provider = Provider(BTreeMap::from([
            ("alpha".into(), keys[0].clone()),
            ("beta".into(), keys[1].clone()),
        ]));
        (
            ApiKeyAuthenticator::new("x-api-key", Arc::new(provider), credentials).unwrap(),
            keys[0].clone(),
            keys[1].clone(),
        )
    }

    fn protected(path: &str) -> Endpoint {
        Endpoint::new(
            HttpMethod::Get,
            path,
            Access::Permission("bytes:exchange".into()),
            101,
        )
    }

    #[tokio::test]
    async fn real_verifier_tenant_capacity_object_policy_and_empty_bucket_recovery() {
        let (auth, alpha_key, beta_key) = verifier(None);
        let capacity = RealtimeCapacity {
            max_connections: 4,
            max_connections_per_tenant: 1,
            max_active_tenants: 1,
            ..RealtimeCapacity::default()
        };
        let api = Api::new("verified-tenant-bytes")
            .authenticator(auth)
            .realtime_capacity(capacity);
        let api = ["/first", "/second"].into_iter().fold(api, |api, path| {
            api.websocket_binary_authorized(
                protected(path),
                AuthorizationPolicy::authenticated().require_tenant(),
                policy(),
                |_, mut connection| async move {
                    while let Some(bytes) = connection.recv().await? {
                        let own_resource = ResourceContext::new(
                            ResourceKind::new("feed").unwrap(),
                            ResourceId::new("own-feed").unwrap(),
                        )
                        .tenant(connection.context().tenant().unwrap().clone());
                        connection.context().authorize(
                            &AuthorizationPolicy::authenticated().same_tenant(),
                            &own_resource,
                        )?;
                        let foreign_resource = ResourceContext::new(
                            ResourceKind::new("feed").unwrap(),
                            ResourceId::new("foreign-feed").unwrap(),
                        )
                        .tenant(TenantId::new("foreign").unwrap());
                        assert_eq!(
                            connection.context().authorize(
                                &AuthorizationPolicy::authenticated().same_tenant(),
                                &foreign_resource
                            ),
                            Err(ConnectionError::Unauthorized)
                        );
                        connection.send(bytes).await?;
                    }
                    Ok(())
                },
            )
        });
        let server = Server::start(api).await;
        rejected(&server.url("/first"), None, StatusCode::UNAUTHORIZED).await;
        let mut alpha = reconnect(&server.url("/first"), Some(&alpha_key)).await;
        alpha
            .send(Message::Binary(Bytes::from_static(b"verified")))
            .await
            .unwrap();
        assert_eq!(binary(&mut alpha).await.as_ref(), b"verified");
        rejected(
            &server.url("/second"),
            Some(&alpha_key),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        rejected(
            &server.url("/second"),
            Some(&beta_key),
            StatusCode::SERVICE_UNAVAILABLE,
        )
        .await;
        drop(alpha);
        // The map is bounded to one active tenant; a different verified tenant
        // can enter after the first connection and its complete window are gone.
        let mut beta = reconnect(&server.url("/second"), Some(&beta_key)).await;
        beta.send(Message::Binary(Bytes::from_static(b"beta")))
            .await
            .unwrap();
        assert_eq!(binary(&mut beta).await.as_ref(), b"beta");
        drop(beta);
        server.finish().await;
    }

    #[tokio::test]
    async fn real_verified_credential_expiry_closes_a_silent_binary_peer() {
        let (auth, key, _) = verifier(Some(SystemTime::now() + Duration::from_millis(600)));
        let (contexts, mut received) = mpsc::channel(1);
        let server = Server::start(
            Api::new("expiry")
                .authenticator(auth)
                .websocket_binary_authorized(
                    protected("/bytes"),
                    AuthorizationPolicy::authenticated().require_tenant(),
                    policy(),
                    move |_, mut connection| {
                        let contexts = contexts.clone();
                        async move {
                            contexts.send(connection.context().clone()).await.unwrap();
                            while connection.recv().await?.is_some() {}
                            Ok(())
                        }
                    },
                ),
        )
        .await;
        let mut socket = reconnect(&server.url("/bytes"), Some(&key)).await;
        let context = received.recv().await.unwrap();
        closed(&mut socket).await;
        assert_eq!(context.check(), Err(ConnectionError::Expired));
        rejected(&server.url("/bytes"), Some(&key), StatusCode::UNAUTHORIZED).await;
        server.finish().await;
    }
}

#[tokio::test]
async fn unchanged_messages_forward_with_exactly_one_window() {
    let discarded = Arc::new(tokio::sync::Notify::new());
    let observed = discarded.clone();
    let server = Server::start(Api::new("owned-window").websocket_binary(
        endpoint("/forward"),
        ConnectionPolicy {
            max_message_bytes: 512,
            max_buffered_bytes: 512,
            queue_capacity: 1,
            ..policy()
        },
        move |_, mut connection| {
            let observed = observed.clone();
            async move {
                while let Some(message) = connection.recv_binary().await? {
                    if message.as_bytes() == b"drop" {
                        drop(message);
                        observed.notify_one();
                        continue;
                    }
                    message.forward().await?;
                }
                Ok(())
            }
        },
    ))
    .await;
    let (mut socket, _) = connect_async(server.url("/forward")).await.unwrap();
    socket
        .send(Message::Binary(Bytes::from_static(b"drop")))
        .await
        .unwrap();
    // Sending the next frame before the application consumes the first
    // can legitimately overflow the one-item inbound queue.
    tokio::time::timeout(Duration::from_secs(2), discarded.notified())
        .await
        .expect("application discarded the first message");
    // A second byte reservation for an unchanged full-window payload
    // would block forever behind its own input and hit the send deadline.
    for data in [
        Bytes::new(),
        Bytes::from(vec![7; 512]),
        Bytes::from(vec![11; 512]),
    ] {
        socket.send(Message::Binary(data.clone())).await.unwrap();
        assert_eq!(binary(&mut socket).await, data);
    }
    socket.close(None).await.unwrap();
    server.finish().await;
}
