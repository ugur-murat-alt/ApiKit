#![cfg(feature = "macros")]

//! The ergonomic entry points and shared runtime state use the same request,
//! verified identity, resource and task owners after PRs #35 and #37 combine.

use apikit_rs::{
    auth::{
        bearer_token, AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalId,
        SubjectId,
    },
    axum::{
        body::{to_bytes, Body},
        http::{HeaderMap, Request},
        Extension,
    },
    core::{
        metrics::{Metrics, OperationKind, OperationOutcome},
        OperationContext, SpawnError,
    },
    prelude::*,
};
use async_trait::async_trait;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, SystemTime},
};
use tokio::sync::mpsc;
use tower::ServiceExt;

const RECORDS: ResourceKey<Records> = ResourceKey::new("runtime-ergonomics-records");

struct Captured {
    state: AppState,
    principal: PrincipalContext,
    cancellation: RequestCancellation,
}

#[derive(Clone)]
struct Records {
    handoff: mpsc::Sender<Captured>,
    starts: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    workers_finished: Arc<AtomicUsize>,
    stops: Arc<AtomicUsize>,
}

#[async_trait]
impl Resource for Records {
    type Handle = Self;

    async fn start(&self, _: &Registry) -> Result<Self, ResourceError> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Ok(self.clone())
    }

    async fn stop(&self, _: Arc<Self>) -> Result<(), ResourceError> {
        assert_eq!(
            self.workers_finished.load(Ordering::SeqCst),
            self.calls.load(Ordering::SeqCst),
            "the shared task owner must finish workers before stopping resources"
        );
        self.stops.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

// A deterministic test-only verifier; native credential verification is covered
// by the existing adapter suites. The HTTP request cannot supply these claims.
struct FixtureVerifier(PrincipalContext);

#[async_trait]
impl Authenticator for FixtureVerifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        if bearer_token(headers)? != "fixture-token" {
            return Err(AuthenticationError::InvalidCredentials);
        }
        Ok(self.0.clone())
    }

    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
}

#[endpoint(method = GET, path = "/records", access = authenticated,
    security = bearer, status = 200, operation_id = "integrationRecords",
    summary = "Exercise shared runtime ownership through typed public APIs")]
async fn records(
    State(state): State<AppState>,
    Extension(principal): Extension<PrincipalContext>,
    FromScope(cancellation): FromScope<RequestCancellation>,
) -> ApiResult<&'static str> {
    let records = state.require(&RECORDS)?;
    assert!(Arc::ptr_eq(
        &records,
        &RECORDS.require(state.clone().resources()).unwrap()
    ));
    assert_eq!(principal.tenant().unwrap().as_str(), "tenant-a");
    assert!(principal.has_permission("records:read"));
    assert_eq!(records.stops.load(Ordering::SeqCst), 0);
    records.calls.fetch_add(1, Ordering::SeqCst);

    let worker_records = records.clone();
    let worker_principal = principal.clone();
    state
        .tasks()
        .spawn_named("integration-record-worker", move |token| async move {
            token.cancelled().await;
            assert_eq!(worker_principal.tenant().unwrap().as_str(), "tenant-a");
            assert!(worker_principal.has_permission("records:read"));
            assert_eq!(worker_records.stops.load(Ordering::SeqCst), 0);
            worker_records
                .workers_finished
                .fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .map_err(|_| ApiError::internal())?;
    records
        .handoff
        .send(Captured {
            state: state.clone(),
            principal: principal.clone(),
            cancellation,
        })
        .await
        .map_err(|_| ApiError::internal())?;
    Ok("accepted")
}

fn request(authenticated: bool) -> Request<Body> {
    let mut builder = Request::builder().uri("/records");
    if authenticated {
        builder = builder.header("authorization", "Bearer fixture-token");
    }
    builder.body(Body::empty()).unwrap()
}

async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .expect("bounded integration ownership check")
}

#[tokio::test]
async fn typed_policy_routes_keep_shared_state_identity_and_owned_shutdown_after_cancellation() {
    let (handoff, mut receiver) = mpsc::channel(2);
    let tracked = Records {
        handoff,
        starts: Arc::default(),
        calls: Arc::default(),
        workers_finished: Arc::default(),
        stops: Arc::default(),
    };
    let expiry = SystemTime::now() + Duration::from_secs(60);
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("integration-fixture").unwrap(),
            SubjectId::new("verified-caller").unwrap(),
        ),
        Some(TenantId::new("tenant-a").unwrap()),
        [],
        [Permission::new("records:read").unwrap()],
        AuthenticationMethod::Custom,
        Some(expiry),
    )
    .unwrap();
    let metrics = Metrics::new(16).unwrap();
    let policy = RoutePolicy::new()
        .authorization(AuthorizationPolicy::authenticated().require_tenant())
        .limits(RequestLimits::new().concurrency(1));
    let api = routes_with_policy!(
        Api::new("runtime ergonomics integration")
            .metrics(metrics.clone())
            .authenticator(FixtureVerifier(principal.clone()))
            .resource_key(&RECORDS, tracked.clone()),
        &policy,
        records
    );
    assert_eq!(
        api.openapi().unwrap()["paths"]["/records"]["get"]["operationId"],
        "integrationRecords"
    );
    let running = within(api.build()).await.unwrap();
    let router = running.router();

    let denied = within(router.clone().oneshot(request(false)))
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    // Finish the expected rejection: dropping an unconsumed managed response
    // would deliberately add another cancellation to the metrics below.
    let denial: serde_json::Value =
        serde_json::from_slice(&within(to_bytes(denied.into_body(), 4096)).await.unwrap()).unwrap();
    assert_eq!(denial["code"], "authentication_required");
    assert_eq!(tracked.calls.load(Ordering::SeqCst), 0);

    let parent = RequestCancellation::new();
    let mut incoming = request(true);
    incoming.extensions_mut().insert(parent.clone());
    let held = within(router.clone().oneshot(incoming)).await.unwrap();
    assert_eq!(held.status(), StatusCode::OK);
    let retained = within(receiver.recv()).await.unwrap();
    assert_eq!(retained.principal.identity(), principal.identity());
    assert_eq!(retained.principal.expires_at(), Some(expiry));
    assert!(!retained.principal.clone().is_current_at(expiry));
    assert!(!retained.cancellation.is_cancelled());

    let rejected = within(router.clone().oneshot(request(true))).await.unwrap();
    assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
    let problem: serde_json::Value =
        serde_json::from_slice(&within(to_bytes(rejected.into_body(), 4096)).await.unwrap())
            .unwrap();
    assert_eq!(problem["code"], "endpoint_capacity_exceeded");
    assert_eq!(tracked.calls.load(Ordering::SeqCst), 1);

    parent.cancel();
    assert!(within(to_bytes(held.into_body(), 4096)).await.is_err());
    assert!(retained.cancellation.is_cancelled());
    let live_handle = retained.state.require(&RECORDS).unwrap();
    assert_eq!(live_handle.stops.load(Ordering::SeqCst), 0);

    let unaffected_parent = RequestCancellation::new();
    let mut incoming = request(true);
    incoming.extensions_mut().insert(unaffected_parent.clone());
    let resumed = within(router.clone().oneshot(incoming)).await.unwrap();
    assert_eq!(resumed.status(), StatusCode::OK);
    let resumed_state = within(receiver.recv()).await.unwrap();
    assert!(Arc::ptr_eq(
        &live_handle,
        &resumed_state.state.require(&RECORDS).unwrap()
    ));
    assert_eq!(
        within(to_bytes(resumed.into_body(), 4096))
            .await
            .unwrap()
            .as_ref(),
        b"accepted"
    );
    assert!(resumed_state.cancellation.is_cancelled());
    assert!(!unaffected_parent.is_cancelled());
    let inbound = metrics
        .operation(OperationKind::Inbound, "GET /records")
        .unwrap()
        .snapshot();
    assert_eq!(inbound.active, 0);
    assert_eq!(inbound.outcome_count(OperationOutcome::Cancelled), 1);
    assert_eq!(inbound.outcome_count(OperationOutcome::Success), 1);

    let tasks = retained.state.tasks().clone();
    within(running.shutdown()).await.unwrap();
    assert_eq!(tracked.starts.load(Ordering::SeqCst), 1);
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
    assert_eq!(tracked.workers_finished.load(Ordering::SeqCst), 2);
    assert_eq!(
        (tasks.report().completed, tasks.report().unfinished),
        (2, 0)
    );
    assert!(matches!(
        retained
            .state
            .clone()
            .tasks()
            .spawn_named("late-retained-state", |_| async { Ok(()) }),
        Err(SpawnError::Closed)
    ));
    let stopped = within(router.oneshot(request(true))).await.unwrap();
    assert_eq!(stopped.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop((stopped, retained, resumed_state, live_handle));
    assert_eq!(tracked.calls.load(Ordering::SeqCst), 2);
    assert_eq!(tracked.stops.load(Ordering::SeqCst), 1);
}
