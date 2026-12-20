use apikit_rs::{
    axum::{
        body::Body,
        http::{header, HeaderName, Method, Request, StatusCode},
    },
    Access, Api, CorsPolicy, Endpoint, HttpMethod,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tower::ServiceExt;

fn endpoint() -> Endpoint {
    Endpoint::new(HttpMethod::Get, "/public", Access::Public, 200)
}

#[tokio::test]
async fn cors_is_disabled_until_explicitly_configured() {
    let running = Api::new("no-cors")
        .route(endpoint(), || async { "public" })
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .uri("/public")
                .header(header::ORIGIN, "https://ui.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response
        .headers()
        .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
    drop(response);
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn explicit_origin_is_required_for_response_sharing_and_credentials() {
    let policy = CorsPolicy::new(["https://ui.example.com"])
        .unwrap()
        .allow_credentials(true);
    let running = Api::new("cors")
        .cors(policy)
        .route(endpoint(), || async { "public" })
        .build()
        .await
        .unwrap();
    for (origin, allowed) in [
        ("https://ui.example.com", true),
        ("https://unlisted.example.com", false),
        ("null", false),
    ] {
        let response = running
            .router()
            .oneshot(
                Request::builder()
                    .uri("/public")
                    .header(header::ORIGIN, origin)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            allowed
        );
        if allowed {
            assert_eq!(
                response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                origin
            );
            assert_eq!(
                response.headers()[header::ACCESS_CONTROL_ALLOW_CREDENTIALS],
                "true"
            );
        }
        let vary = response
            .headers()
            .get_all(header::VARY)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>()
            .join(",")
            .to_ascii_lowercase();
        assert!(vary.contains("origin"));
    }
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn preflight_uses_only_declared_methods_headers_and_never_dispatches_handler() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_handler = calls.clone();
    let policy = CorsPolicy::new(["https://ui.example.com"])
        .unwrap()
        .allow_methods([Method::GET, Method::HEAD])
        .allow_headers([header::AUTHORIZATION, HeaderName::from_static("x-api-key")]);
    let running = Api::new("cors-preflight")
        .cors(policy)
        .route(endpoint(), move || {
            let calls = calls_handler.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                "public"
            }
        })
        .build()
        .await
        .unwrap();
    let response = running
        .router()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/public")
                .header(header::ORIGIN, "https://ui.example.com")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "GET")
                .header(
                    header::ACCESS_CONTROL_REQUEST_HEADERS,
                    "authorization,x-api-key",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(response.status().is_success());
    assert_eq!(
        response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        "https://ui.example.com"
    );
    let methods = response.headers()[header::ACCESS_CONTROL_ALLOW_METHODS]
        .to_str()
        .unwrap();
    assert!(methods.contains("GET") && methods.contains("HEAD") && !methods.contains("POST"));
    assert!(!response
        .headers()
        .contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    // Unsupported requested methods/headers must never be reflected into allowlists.
    let denied = running
        .router()
        .oneshot(
            Request::builder()
                .method(Method::OPTIONS)
                .uri("/public")
                .header(header::ORIGIN, "https://ui.example.com")
                .header(header::ACCESS_CONTROL_REQUEST_METHOD, "DELETE")
                .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "x-unknown")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!denied.headers()[header::ACCESS_CONTROL_ALLOW_METHODS]
        .to_str()
        .unwrap()
        .contains("DELETE"));
    assert!(!denied.headers()[header::ACCESS_CONTROL_ALLOW_HEADERS]
        .to_str()
        .unwrap()
        .contains("x-unknown"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    running.shutdown().await.unwrap();
}

#[test]
fn invalid_cors_policy_fails_api_check() {
    let policy = CorsPolicy::new(["https://ui.example.com"])
        .unwrap()
        .allow_credentials(true)
        .allow_headers([HeaderName::from_static("*")]);
    assert!(Api::new("invalid-cors")
        .cors(policy)
        .route(endpoint(), || async { "public" })
        .check()
        .is_err());
}
