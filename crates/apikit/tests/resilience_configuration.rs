use apikit_rs::{
    configuration::{ConfigurationManager, Profile},
    resilience::{OperationError, ResilienceError},
    Api, ApiError, Config, RequestCancellation, RequestContext,
};
use std::time::{Duration, Instant};

#[test]
fn typed_settings_feed_existing_api_validation() {
    let settings = ConfigurationManager::load_with(Profile::Test, None, |name| {
        Ok((name == "APIKIT_MAX_CONCURRENT_REQUESTS").then(|| "5".to_string()))
    })
    .unwrap();
    let config = Config::try_from(&settings).unwrap();
    assert_eq!(config.max_concurrent_requests, 5);
    assert_eq!(config.request_timeout, Duration::from_secs(5));
    assert!(Api::new("configured").config(config).check().is_ok());
}

#[tokio::test]
async fn request_context_preserves_parent_deadline_and_cancellation() {
    let request = RequestContext {
        id: "test".into(),
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let cancellation = RequestCancellation::new();
    let operation = request.operation_context(&cancellation);
    assert_eq!(operation.deadline().into_std(), request.deadline);
    cancellation.cancel();
    assert_eq!(
        operation.run(async { 1 }).await,
        Err(OperationError::Cancelled)
    );
}

#[tokio::test]
async fn ready_dependency_cannot_succeed_after_cancelling_its_request() {
    use apikit_rs::axum::{http::StatusCode, response::IntoResponse};

    let request = RequestContext {
        id: "cancel-on-completion".into(),
        deadline: Instant::now() + Duration::from_secs(1),
    };
    let cancellation = RequestCancellation::new();
    let result = request
        .run(&cancellation, async {
            cancellation.cancel();
            Ok(42)
        })
        .await;
    assert_eq!(
        result.unwrap_err().into_response().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test(start_paused = true)]
async fn request_and_operation_reject_ready_work_at_the_same_deadline() {
    use apikit_rs::axum::{http::StatusCode, response::IntoResponse};
    use std::sync::atomic::{AtomicBool, Ordering};

    let deadline = tokio::time::Instant::now() + Duration::from_millis(50);
    let request = RequestContext {
        id: "shared-deadline".into(),
        deadline: deadline.into_std(),
    };
    let cancellation = RequestCancellation::new();
    let operation = request.operation_context(&cancellation);
    tokio::time::advance(Duration::from_millis(50)).await;
    let polled = AtomicBool::new(false);
    let result = request
        .run(&cancellation, async {
            polled.store(true, Ordering::SeqCst);
            Ok(42)
        })
        .await;
    assert_eq!(
        result.unwrap_err().into_response().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        operation.run(async { 42 }).await,
        Err(OperationError::Deadline)
    );
    assert!(!polled.load(Ordering::SeqCst));
}

#[test]
fn safe_dependency_errors_map_to_existing_problem_statuses() {
    use apikit_rs::axum::{http::StatusCode, response::IntoResponse};
    for (error, status) in [
        (ResilienceError::Capacity, StatusCode::SERVICE_UNAVAILABLE),
        (
            ResilienceError::CircuitOpen,
            StatusCode::SERVICE_UNAVAILABLE,
        ),
        (ResilienceError::AttemptTimeout, StatusCode::GATEWAY_TIMEOUT),
        (ResilienceError::Transient, StatusCode::BAD_GATEWAY),
        (
            ResilienceError::UnknownDependency,
            StatusCode::INTERNAL_SERVER_ERROR,
        ),
    ] {
        assert_eq!(ApiError::from(error).into_response().status(), status);
    }
}
