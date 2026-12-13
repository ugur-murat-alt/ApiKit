#![forbid(unsafe_code)]

mod handlers;
pub mod resources;
#[path = "../../support/settings.rs"]
pub mod settings;

use apikit::{
    auth::{AuthorizationPolicy, Permission},
    core::OperationContext,
    events::{Event, EventBusPolicy, EventError, EventHandlerPolicy, LocalEventBusBuilder},
    integrations::sql::PoolBudget,
    jobs::{Job, JobConfig, JobFailure, JobPolicy, Jobs},
    outbox::{LocalEventDelivery, Outbox, OutboxPolicy},
    prelude::*,
    secrets::{SecretProvider, SecretRef},
    Config, LifecycleConfig, SecurityScheme,
};
use identity_domain::{Preferences, Profile, ProfileChanged, User, UserPage};
use identity_session::{CallbackQuery, CleanupCounts, SessionInfo, COOKIE_NAME, CSRF_HEADER};
use resources::{
    ConfigSecrets, SessionResource, DATABASE, OUTBOX, OUTBOX_CAPACITY, OUTBOX_NAMESPACE, SESSIONS,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use settings::Settings;
use std::{sync::Arc, time::Duration};

pub const CLEANUP: Job<(), CleanupCounts> = Job::new("identity-retention");

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProfileEvent(pub ProfileChanged);
impl Event for ProfileEvent {
    const NAME: &'static str = "identity.profile.changed";
    const VERSION: u32 = 1;
}

pub fn session_error(error: identity_session::Error) -> ApiError {
    ApiError::new(
        axum::http::StatusCode::from_u16(error.status_code()).expect("fixed status"),
        "identity_rejected",
        error.to_string(),
    )
}

fn contract(operation: &str, summary: &str) -> Contract {
    let mut contract = Contract::default()
        .operation(operation, summary)
        .private_no_store();
    for status in [400, 401, 403, 404, 409, 413, 415, 422, 429, 500, 503, 504] {
        contract = contract.problem(status);
    }
    contract
}

fn protected(
    method: HttpMethod,
    path: &str,
    operation: &str,
    summary: &str,
    success: u16,
) -> Endpoint {
    let mut contract = contract(operation, summary).requires_authenticated_context();
    if method != HttpMethod::Get {
        contract = contract.csrf(CSRF_HEADER);
    }
    Endpoint::new(method, path, Access::Authenticated, success).contract(contract)
}

fn json_endpoint<T: JsonSchema>(
    method: HttpMethod,
    path: &str,
    operation: &str,
    summary: &str,
) -> Endpoint {
    protected(method, path, operation, summary, 200)
        .map_contract(|contract| contract.response_json(apikit::response_schema::<T>()))
}

/// Pure composition: resources, policies, contracts and handlers use the same
/// registry. Neither construction nor discovery connects to PostgreSQL/OIDC.
pub fn application(settings: Settings) -> Api {
    let settings = Arc::new(settings);
    let secrets: Arc<dyn SecretProvider> = Arc::new(ConfigSecrets(settings.clone()));
    let infrastructure = Infrastructure::new(secrets.clone());
    let configure = settings.clone();
    let mut database = infrastructure
        .postgres(
            SecretRef::parse("config:database").expect("static reference"),
            PoolBudget {
                max_connections: 8,
                min_connections: 0,
                acquire_timeout: Duration::from_secs(2),
                idle_timeout: Duration::from_secs(30),
            },
        )
        .with_connect_options(move |options| configure.connection_options(options));
    if settings.isolated {
        database = database.allow_unencrypted_test_connection();
    }
    let bus = LocalEventBusBuilder::new(EventBusPolicy::default())
        .subscribe::<ProfileEvent, _, _>(
            "profile-receiver", EventHandlerPolicy::system().concurrency(4),
            |event, context| async move {
                let pool = DATABASE.require(context.resources()).map_err(|_| EventError::HandlerFailed)?;
                context.operation().run(async {
                    // This receipt is a system audit effect, not restoration of
                    // a serialized principal. Event ID makes redelivery harmless.
                    sqlx::query("INSERT INTO identity_profile_receipts(event_id,user_id,tenant_id) VALUES($1,$2,$3) ON CONFLICT(event_id) DO NOTHING")
                        .bind(event.id()).bind(&event.payload().0.user_id).bind(&event.payload().0.tenant_id)
                        .execute(pool.as_ref()).await.map_err(|_| EventError::HandlerFailed)?;
                    Ok(())
                }).await.map_err(EventError::from)?
            },
        ).expect("static event contract")
        .build().expect("bounded event bus");
    let outbox = Outbox::new(
        &OUTBOX,
        OutboxPolicy {
            workers: 1,
            batch_size: 4,
            lease_duration: Duration::from_secs(10),
            delivery_timeout: Duration::from_secs(3),
            storage_timeout: Duration::from_secs(2),
            poll_interval: Duration::from_millis(50),
        },
    )
    .destination(
        "profile-receiver",
        Arc::new(LocalEventDelivery::new(bus.clone())),
    )
    .expect("static destination");
    let jobs = Jobs::new(JobConfig {
        workers: 1,
        queue_capacity: 2,
        history_capacity: 4,
        max_payload_bytes: 16,
        max_result_bytes: 256,
    })
    .register(
        CLEANUP,
        JobPolicy {
            max_concurrency: 1,
            timeout_ms: 5000,
            attempt_timeout_ms: 5000,
            ..JobPolicy::default()
        },
        |context, ()| async move {
            let service = SESSIONS
                .require(context.resources())
                .map_err(|_| JobFailure::Permanent)?;
            context
                .operation()
                .run(service.service.cleanup_expired(128))
                .await
                .map_err(|_| JobFailure::Permanent)?
                .map_err(|_| JobFailure::Permanent)
        },
    );
    let reads =
        RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant());
    let directory = RoutePolicy::new().authorization(
        AuthorizationPolicy::authenticated()
            .require_tenant()
            .require_permission(Permission::new("directory:read").expect("static permission")),
    );
    let api = infrastructure
        .api("Identity workflow reference")
        .version("1.0.0")
        .config(Config {
            request_timeout: Duration::from_secs(10),
            max_concurrent_requests: 64,
            max_body_bytes: 16 * 1024,
        })
        .lifecycle(LifecycleConfig {
            startup_timeout: Duration::from_secs(20),
            shutdown_timeout: Duration::from_secs(10),
            drain_timeout: Duration::from_secs(6),
            abort_timeout: Duration::from_secs(1),
            task_grace_timeout: Duration::from_secs(2),
            task_abort_timeout: Duration::from_secs(1),
            max_connections: 128,
            max_background_tasks: 7,
        })
        .isolated_test_environment(settings.isolated)
        .resource_key(&DATABASE, database)
        .resource(
            SESSIONS
                .spec(SessionResource { settings, secrets })
                .depends_on_key(&DATABASE),
        )
        .authenticator_resource(
            &SESSIONS,
            SecurityScheme::Cookie {
                name: COOKIE_NAME.into(),
            },
        )
        .resource(
            infrastructure
                .postgres_outbox(&OUTBOX, &DATABASE, OUTBOX_NAMESPACE, OUTBOX_CAPACITY)
                .expect("static outbox"),
        )
        .events(bus)
        .outbox(outbox)
        .jobs(jobs)
        .route(
            Endpoint::new(HttpMethod::Get, "/auth/login", Access::Public, 303).contract(
                contract("login", "Begin a one-time browser-bound OIDC login")
                    .redirect()
                    .protocol_transition()
                    .query(json!({"type":"object","properties":{},"additionalProperties":false})),
            ),
            handlers::login,
        )
        .route(
            Endpoint::new(HttpMethod::Get, "/auth/callback", Access::Public, 303).contract(
                contract(
                    "callback",
                    "Exchange and verify the provider authorization code",
                )
                .redirect()
                .protocol_transition()
                .query(apikit::request_schema::<CallbackQuery>()),
            ),
            handlers::callback,
        )
        .route_with_policy(
            protected(
                HttpMethod::Post,
                "/auth/refresh",
                "refresh",
                "Rotate provider credentials durably",
                204,
            ),
            &reads,
            handlers::refresh,
        )
        .route_with_policy(
            protected(
                HttpMethod::Post,
                "/auth/logout",
                "logout",
                "Revoke the local session; provider SSO is unchanged",
                204,
            ),
            &reads,
            handlers::logout,
        )
        .route_with_policy(
            json_endpoint::<Profile>(
                HttpMethod::Get,
                "/me",
                "me",
                "Read the persisted current profile and synchronizer header",
            )
            .map_contract(|contract| {
                contract.response_header(
                    200,
                    CSRF_HEADER,
                    json!({"type":"string","minLength":1,"maxLength":256}),
                )
            }),
            &reads,
            handlers::me,
        )
        .route_with_policy(
            json_endpoint::<Profile>(
                HttpMethod::Patch,
                "/me",
                "updateProfile",
                "Update allowed fields and stage an outbox event atomically",
            )
            .map_contract(|contract| {
                contract.request_json(apikit::request_schema::<identity_domain::PatchProfile>())
            }),
            &reads,
            handlers::patch_profile,
        )
        .route_with_policy(
            json_endpoint::<Preferences>(
                HttpMethod::Get,
                "/me/preferences",
                "preferences",
                "Read persisted preferences or documented defaults",
            ),
            &reads,
            handlers::preferences,
        )
        .route_with_policy(
            json_endpoint::<Preferences>(
                HttpMethod::Put,
                "/me/preferences",
                "replacePreferences",
                "Validate and replace current preferences",
            )
            .map_contract(|contract| {
                contract.request_json(apikit::request_schema::<Preferences>())
            }),
            &reads,
            handlers::put_preferences,
        )
        .route_with_policy(
            json_endpoint::<Vec<SessionInfo>>(
                HttpMethod::Get,
                "/me/sessions",
                "sessions",
                "List up to fifty current-user sessions without credentials",
            ),
            &reads,
            handlers::sessions,
        )
        .route_with_policy(
            protected(
                HttpMethod::Delete,
                "/me/sessions/{session_id}",
                "revokeSession",
                "Revoke an owned local session",
                204,
            )
            .map_contract(|contract| {
                contract.path_parameter("session_id", apikit::request_schema::<String>())
            }),
            &reads,
            handlers::revoke_session,
        )
        .route_with_policy(
            protected(
                HttpMethod::Delete,
                "/me/sessions",
                "revokeSessions",
                "Revoke all current-user sessions in the current tenant",
                204,
            ),
            &reads,
            handlers::revoke_all,
        )
        .route_with_policy(
            json_endpoint::<UserPage>(
                HttpMethod::Get,
                "/users",
                "users",
                "Read the authorized tenant directory",
            )
            .map_contract(|contract| {
                contract.query(apikit::request_schema::<handlers::DirectoryQuery>())
            }),
            &directory,
            handlers::users,
        )
        .route_with_policy(
            json_endpoint::<User>(
                HttpMethod::Get,
                "/users/{user_id}",
                "user",
                "Read an authorized same-tenant public profile",
            )
            .map_contract(|contract| {
                contract.path_parameter("user_id", apikit::request_schema::<String>())
            }),
            &directory,
            handlers::user,
        );
    api.route_with_policy(
        json_endpoint::<Vec<String>>(
            HttpMethod::Get,
            "/me/permissions",
            "permissions",
            "Read current authoritative local grants",
        ),
        &reads,
        handlers::permissions,
    )
}

pub fn fixture_operation() -> OperationContext {
    OperationContext::new(
        tokio::time::Instant::now() + Duration::from_secs(20),
        tokio_util::sync::CancellationToken::new(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_identity_contract_is_valid_without_credentials_or_service_io() {
        let api = application(Settings::default());
        assert!(api.check().is_ok(), "{:?}", api.check());
        let document = api.openapi().expect("canonical offline OpenAPI");
        assert_eq!(
            document["paths"]
                .as_object()
                .unwrap()
                .values()
                .map(|path| path
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|method| ["get", "post", "put", "patch", "delete"]
                        .contains(&method.as_str()))
                    .count())
                .sum::<usize>(),
            14
        );
    }
}
