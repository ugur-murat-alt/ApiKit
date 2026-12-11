//! Typed notifications and data exchange using existing authentication and CLI.
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalContext,
        PrincipalId, ResourceContext, ResourceId, ResourceKind, SubjectId, TenantId,
    },
    core::metrics::Metrics,
    realtime::{ConnectionPolicy, SseEvent},
    secrets::{EnvironmentSecretProvider, SecretRef},
    Access, Api, Endpoint, HeaderSpec, HeaderValueError, HttpMethod, RoutePolicy,
};
use apikit_cli::{
    HeaderSource, RealtimeExchange, RequestSpec, RunnerServices, TestFixture, TestSuite,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum ClientMessage {
    Echo { sequence: u64 },
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum ServerMessage {
    EchoAck { sequence: u64 },
}

#[derive(Serialize)]
struct Notification {
    sequence: u64,
    message: &'static str,
}

#[derive(Clone)]
struct ClientVersion;

impl HeaderSpec for ClientVersion {
    const NAME: &'static str = "x-client-version";
    const MAX_BYTES: usize = 8;

    fn schema() -> serde_json::Value {
        json!({"type": "string", "enum": ["1"]})
    }

    fn parse(value: &str) -> Result<Self, HeaderValueError> {
        if value == "1" {
            Ok(Self)
        } else {
            Err(HeaderValueError)
        }
    }
}

fn tenant() -> TenantId {
    TenantId::new("example-tenant").expect("static tenant")
}

fn resource() -> ResourceContext {
    ResourceContext::new(
        ResourceKind::new("notifications").expect("static resource kind"),
        ResourceId::new("example-stream").expect("static resource ID"),
    )
    .tenant(tenant())
}

fn factory() -> Api {
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("example-key-registry").expect("static issuer"),
            SubjectId::new("example-client").expect("static subject"),
        ),
        Some(tenant()),
        [],
        [Permission::new("realtime:read").expect("static permission")],
        AuthenticationMethod::ApiKey,
        None,
    )
    .expect("static verified credential assignment");
    let authenticator = ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(EnvironmentSecretProvider),
        vec![ApiKeyCredential::new(
            SecretRef::parse("env:APIKIT_REALTIME_KEY").expect("static secret reference"),
            principal,
        )],
    )
    .expect("static API-key configuration");
    let policy = ConnectionPolicy {
        max_connections: 16,
        max_lifetime: Duration::from_secs(300),
        idle_timeout: Duration::from_secs(30),
        heartbeat_interval: Duration::from_secs(10),
        heartbeat_timeout: Duration::from_secs(5),
        send_timeout: Duration::from_secs(2),
        queue_capacity: 8,
        max_message_bytes: 4096,
        ..ConnectionPolicy::default()
    };
    let route_policy =
        RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant());
    Api::new("Realtime notifications")
        // Fresh per-case app and no persistent store: this example is isolated.
        .isolated_test_environment(true)
        .authenticator(authenticator)
        .metrics(Metrics::new(32).expect("finite metric catalog"))
        .websocket_with_policy::<ClientMessage, ServerMessage, _, _>(
            Endpoint::new(
                HttpMethod::Get,
                "/v1/echo",
                Access::Permission("realtime:read".into()),
                101,
            ),
            &route_policy,
            policy.clone(),
            |_, mut connection| async move {
                while let Some(ClientMessage::Echo { sequence }) = connection.recv().await? {
                    connection.context().authorize(
                        &AuthorizationPolicy::authenticated().same_tenant(),
                        &resource(),
                    )?;
                    connection.send(ServerMessage::EchoAck { sequence }).await?;
                }
                Ok(())
            },
        )
        .request_header::<ClientVersion>(HttpMethod::Get, "/v1/echo")
        .sse_with_policy::<Notification, _, _>(
            Endpoint::new(
                HttpMethod::Get,
                "/v1/notifications",
                Access::Permission("realtime:read".into()),
                200,
            ),
            &route_policy,
            policy,
            |_, connection| async move {
                for sequence in 1..=4 {
                    connection.context().authorize(
                        &AuthorizationPolicy::authenticated().same_tenant(),
                        &resource(),
                    )?;
                    connection
                        .send_event(
                            SseEvent::new(Notification {
                                sequence,
                                message: "ready",
                            })
                            .event("notification")?
                            .id(sequence.to_string())?,
                        )
                        .await?;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Ok(())
            },
        )
        .request_header::<ClientVersion>(HttpMethod::Get, "/v1/notifications")
}

fn authenticated_request(path: &str) -> RequestSpec {
    let mut request = RequestSpec::new("GET", path);
    request.headers.insert(
        "x-api-key".into(),
        HeaderSource::Env {
            env: "APIKIT_REALTIME_KEY".into(),
        },
    );
    request.headers.insert(
        "x-client-version".into(),
        HeaderSource::Literal("1".into()),
    );
    request
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut missing_header = authenticated_request("/v1/notifications");
    missing_header.headers.remove("x-client-version");
    let mut invalid_header = authenticated_request("/v1/notifications");
    invalid_header.headers.insert(
        "x-client-version".into(),
        HeaderSource::Literal("2".into()),
    );
    let suite = TestSuite::new()
        .case(TestFixture::new(
            "echo",
            authenticated_request("/v1/echo"),
            101,
        ))
        .case(TestFixture::new(
            "notifications",
            authenticated_request("/v1/notifications"),
            200,
        ))
        .case(TestFixture::new(
            "unauthorized",
            RequestSpec::new("GET", "/v1/notifications"),
            401,
        ))
        .case(TestFixture::new("missing-header", missing_header, 400))
        .case(TestFixture::new("invalid-header", invalid_header, 400));
    let services = RunnerServices::new()
        .with_realtime_exchange(
            "echo",
            RealtimeExchange::WebSocket {
                send: vec![json!({"kind": "echo", "sequence": 7})],
                receive: vec![json!({"kind": "echo_ack", "sequence": 7})],
            },
        )
        .expect("static websocket fixture")
        .with_realtime_exchange(
            "notifications",
            RealtimeExchange::Sse {
                receive: vec![
                    json!({"sequence": 1, "message": "ready"}),
                    json!({"sequence": 2, "message": "ready"}),
                ],
            },
        )
        .expect("static SSE fixture");
    std::process::ExitCode::from(
        apikit_cli::run_with_factory_services(factory, suite, services).await,
    )
}
