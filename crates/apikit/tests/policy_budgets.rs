use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
        response::Response,
        Router,
    },
    Access, Api, Config, Endpoint, HttpMethod, PolicyProfile, RequestLimits,
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::Notify;
use tower::ServiceExt;

const WAIT: Duration = Duration::from_secs(2);

fn endpoint(path: &str) -> Endpoint {
    Endpoint::new(HttpMethod::Get, path, Access::Public, 200)
}

fn get(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

async fn send(router: Router, path: &str) -> Response {
    tokio::time::timeout(WAIT, router.oneshot(get(path)))
        .await
        .expect("request must be admitted or rejected without waiting for capacity")
        .unwrap()
}

async fn assert_capacity(response: Response, code: &str) {
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        response.headers()["content-type"],
        "application/problem+json"
    );
    assert!(response.headers().contains_key("x-request-id"));
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let problem: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(problem["code"], code);
}

#[test]
fn registration_rejects_overrides_that_relax_profile_or_app_limits() {
    let config = Config {
        request_timeout: Duration::from_secs(5),
        max_concurrent_requests: 4,
        max_body_bytes: 128,
    };
    for limits in [
        RequestLimits::new().timeout(Duration::from_secs(3)),
        RequestLimits::new().concurrency(3),
        RequestLimits::new().max_body_bytes(129),
        RequestLimits::new().timeout(Duration::ZERO),
        RequestLimits::new().concurrency(0),
        RequestLimits::new().max_body_bytes(0),
    ] {
        let api = Api::new("limits")
            .config(config.clone())
            .policy(
                "small",
                PolicyProfile::new(Access::Public, Duration::from_secs(2), 2),
            )
            .route_with_limits(endpoint("/limited").policy("small"), limits, || async {
                "limited"
            });
        assert!(
            api.check().is_err(),
            "invalid override accepted: {limits:?}"
        );
    }
    let api = Api::new("limits")
        .config(config)
        .policy(
            "small",
            PolicyProfile::new(Access::Public, Duration::from_secs(2), 2),
        )
        .route_with_limits(
            endpoint("/limited").policy("small"),
            RequestLimits::new()
                .timeout(Duration::from_secs(1))
                .concurrency(1)
                .max_body_bytes(64),
            || async { "limited" },
        );
    assert!(api.check().is_ok());
}

#[test]
fn endpoint_limits_cannot_replace_declared_access() {
    let api = Api::new("access")
        .policy(
            "protected",
            PolicyProfile::new(Access::Authenticated, Duration::from_secs(1), 1),
        )
        .route_with_limits(
            endpoint("/private").policy("protected"),
            RequestLimits::new().concurrency(1),
            || async { "private" },
        );
    assert!(api.check().is_err());
}

#[tokio::test]
async fn profile_capacity_is_shared_and_rejection_releases_global_permit() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let running = Api::new("shared")
        .config(Config {
            max_concurrent_requests: 2,
            ..Config::default()
        })
        .policy(
            "shared",
            PolicyProfile::new(Access::Public, Duration::from_secs(5), 1),
        )
        .route(endpoint("/first").policy("shared"), {
            let entered = entered.clone();
            let release = release.clone();
            move || {
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    entered.notify_one();
                    release.notified().await;
                    "first"
                }
            }
        })
        .route(endpoint("/second").policy("shared"), || async { "second" })
        .route(endpoint("/independent"), || async { "independent" })
        .build()
        .await
        .unwrap();
    let active = tokio::spawn(running.router().oneshot(get("/first")));
    tokio::time::timeout(WAIT, entered.notified())
        .await
        .unwrap();

    assert_capacity(
        send(running.router(), "/second").await,
        "policy_capacity_exceeded",
    )
    .await;
    assert_eq!(
        send(running.router(), "/independent").await.status(),
        StatusCode::OK,
        "a rejected profile admission must release its global permit"
    );

    release.notify_one();
    let response = tokio::time::timeout(WAIT, active)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    to_bytes(response.into_body(), 4096).await.unwrap();
    assert_eq!(
        send(running.router(), "/second").await.status(),
        StatusCode::OK,
        "successful completion must release the shared profile permit"
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn endpoint_capacity_rejection_releases_global_and_profile_permits() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let running = Api::new("endpoint")
        .config(Config {
            max_concurrent_requests: 2,
            ..Config::default()
        })
        .policy(
            "shared",
            PolicyProfile::new(Access::Public, Duration::from_secs(5), 2),
        )
        .route_with_limits(
            endpoint("/limited").policy("shared"),
            RequestLimits::new().concurrency(1),
            {
                let entered = entered.clone();
                let release = release.clone();
                move || {
                    let entered = entered.clone();
                    let release = release.clone();
                    async move {
                        entered.notify_one();
                        release.notified().await;
                        "limited"
                    }
                }
            },
        )
        .route(endpoint("/sibling").policy("shared"), || async {
            "sibling"
        })
        .build()
        .await
        .unwrap();
    let active = tokio::spawn(running.router().oneshot(get("/limited")));
    tokio::time::timeout(WAIT, entered.notified())
        .await
        .unwrap();

    assert_capacity(
        send(running.router(), "/limited").await,
        "endpoint_capacity_exceeded",
    )
    .await;
    assert_eq!(
        send(running.router(), "/sibling").await.status(),
        StatusCode::OK,
        "rejected endpoint admission must release both parent permits"
    );

    release.notify_one();
    assert_eq!(
        tokio::time::timeout(WAIT, active)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .status(),
        StatusCode::OK
    );
    release.notify_one();
    assert_eq!(
        send(running.router(), "/limited").await.status(),
        StatusCode::OK,
        "successful completion must release the endpoint permit"
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn global_capacity_still_limits_endpoints_using_different_profiles() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let running = Api::new("global")
        .config(Config {
            max_concurrent_requests: 1,
            ..Config::default()
        })
        .policy(
            "one",
            PolicyProfile::new(Access::Public, Duration::from_secs(5), 1),
        )
        .policy(
            "two",
            PolicyProfile::new(Access::Public, Duration::from_secs(5), 1),
        )
        .route(endpoint("/first").policy("one"), {
            let entered = entered.clone();
            let release = release.clone();
            move || {
                let entered = entered.clone();
                let release = release.clone();
                async move {
                    entered.notify_one();
                    release.notified().await;
                    "first"
                }
            }
        })
        .route(endpoint("/second").policy("two"), || async { "second" })
        .build()
        .await
        .unwrap();
    let active = tokio::spawn(running.router().oneshot(get("/first")));
    tokio::time::timeout(WAIT, entered.notified())
        .await
        .unwrap();

    assert_capacity(send(running.router(), "/second").await, "capacity_exceeded").await;
    release.notify_one();
    assert_eq!(
        tokio::time::timeout(WAIT, active)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        send(running.router(), "/second").await.status(),
        StatusCode::OK
    );
    running.shutdown().await.unwrap();
}
