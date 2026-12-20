#![cfg(feature = "macros")]

use apikit_rs::{
    auth::{
        bearer_token, AuthenticationMethod, AuthorizationPolicy, IssuerId, PrincipalId, SubjectId,
    },
    axum::{
        body::{to_bytes, Body},
        http::{HeaderMap, Request},
    },
    core::OperationContext,
    prelude::*,
};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{cell::Cell, time::Duration};
use tower::ServiceExt;

#[derive(Clone)]
struct Label(String);

impl HeaderSpec for Label {
    const NAME: &'static str = "x-label";
    const MAX_BYTES: usize = 8;
    fn schema() -> Value {
        json!({"type":"string", "minLength":1})
    }
    fn parse(value: &str) -> Result<Self, HeaderValueError> {
        if value.is_empty() {
            Err(HeaderValueError)
        } else {
            Ok(Self(value.into()))
        }
    }
}

#[endpoint(method = GET, path = "/public", access = public, status = 200,
    operation_id = "publicLabel", summary = "Read a label")]
async fn public_label(RequestHeader(label): RequestHeader<Label>) -> String {
    label.0
}

#[endpoint(method = GET, path = "/other", access = public, status = 200,
    operation_id = "otherLabel", summary = "Read an optional label")]
async fn optional_label(OptionalRequestHeader(label): OptionalRequestHeader<Label>) -> String {
    label
        .map(|value| value.0)
        .unwrap_or_else(|| "absent".into())
}

#[endpoint(method = GET, path = "/private", access = authenticated, security = bearer, status = 200,
    operation_id = "privateLabel", summary = "Read a protected label")]
async fn private_label(RequestHeader(label): RequestHeader<Label>) -> String {
    label.0
}

// Deterministic boundary double. Real credential verification has its own adapter tests.
struct Verifier {
    tenant: bool,
}
#[async_trait]
impl Authenticator for Verifier {
    async fn authenticate(
        &self,
        headers: &HeaderMap,
        _: &OperationContext,
    ) -> Result<PrincipalContext, AuthenticationError> {
        if bearer_token(headers)? != "fixture-token" {
            return Err(AuthenticationError::InvalidCredentials);
        }
        Ok(PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("fixture").unwrap(),
                SubjectId::new("caller").unwrap(),
            ),
            self.tenant.then(|| TenantId::new("tenant-a").unwrap()),
            [],
            [],
            AuthenticationMethod::Custom,
            None,
        )
        .unwrap())
    }
    fn security_scheme(&self) -> SecurityScheme {
        SecurityScheme::Bearer
    }
}

fn request(path: &str, authenticated: bool, label: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder().uri(path);
    if authenticated {
        builder = builder.header("authorization", "Bearer fixture-token");
    }
    if let Some(label) = label {
        builder = builder.header("x-label", label);
    }
    builder.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn shared_policy_keeps_macro_contracts_headers_and_per_endpoint_capacity() {
    let evaluated = Cell::new(0);
    // The caller's policy deliberately has the same name as the generated app
    // binding. Both inputs must see the caller's scope, once, from left to right.
    let api = RoutePolicy::new().limits(RequestLimits::new().concurrency(1));
    let api = routes_with_policy!(
        {
            assert_eq!(evaluated.get(), 0);
            evaluated.set(1);
            Api::new("macro policy")
        },
        {
            assert_eq!(evaluated.get(), 1);
            evaluated.set(2);
            &api
        },
        public_label,
        optional_label
    );
    assert_eq!(evaluated.get(), 2);
    let document = api.openapi().unwrap();
    assert_eq!(
        document["paths"]["/public"]["get"]["parameters"][0]["required"],
        true
    );
    assert_eq!(
        document["paths"]["/other"]["get"]["parameters"][0]["required"],
        false
    );
    assert_eq!(
        document["paths"]["/public"]["get"]["operationId"],
        "publicLabel"
    );
    let running = api.build().await.unwrap();
    let held = running
        .router()
        .oneshot(request("/public", false, Some("first")))
        .await
        .unwrap();
    assert_eq!(held.status(), StatusCode::OK);
    let rejected = running
        .router()
        .oneshot(request("/public", false, Some("second")))
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::SERVICE_UNAVAILABLE);
    let problem: Value =
        serde_json::from_slice(&to_bytes(rejected.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(problem["code"], "endpoint_capacity_exceeded");
    // Sharing declarations does not accidentally share endpoint permits.
    let other = running
        .router()
        .oneshot(request("/other", false, None))
        .await
        .unwrap();
    assert_eq!(other.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(other.into_body(), 4096).await.unwrap().as_ref(),
        b"absent"
    );
    drop(held);
    let missing = running
        .router()
        .oneshot(request("/public", false, None))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::BAD_REQUEST);
    drop(missing);
    let valid = running
        .router()
        .oneshot(request("/public", false, Some("final")))
        .await
        .unwrap();
    assert_eq!(
        to_bytes(valid.into_body(), 4096).await.unwrap().as_ref(),
        b"final"
    );
    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn shared_policy_preserves_verified_tenant_checks_before_header_validation() {
    let policy =
        RoutePolicy::new().authorization(AuthorizationPolicy::authenticated().require_tenant());
    for tenant in [false, true] {
        let running = routes_with_policy!(
            Api::new("protected macro").authenticator(Verifier { tenant }),
            &policy,
            private_label
        )
        .build()
        .await
        .unwrap();
        for (authenticated, label, expected) in [
            (false, None, StatusCode::UNAUTHORIZED),
            (
                true,
                None,
                if tenant {
                    StatusCode::BAD_REQUEST
                } else {
                    StatusCode::FORBIDDEN
                },
            ),
            (
                true,
                Some("value"),
                if tenant {
                    StatusCode::OK
                } else {
                    StatusCode::FORBIDDEN
                },
            ),
        ] {
            let response = running
                .router()
                .oneshot(request("/private", authenticated, label))
                .await
                .unwrap();
            assert_eq!(response.status(), expected);
            drop(response);
        }
        running.shutdown().await.unwrap();
    }
}

#[test]
fn shared_policy_cannot_widen_limits_infer_access_or_hide_registration_errors() {
    let protected = RoutePolicy::new().authorization(AuthorizationPolicy::authenticated());
    assert!(routes_with_policy!(
        Api::new("public cannot infer auth"),
        &protected,
        public_label
    )
    .check()
    .is_err());
    assert!(
        routes_with_policy!(Api::new("missing verifier"), &protected, private_label)
            .check()
            .is_err()
    );
    let wider = RoutePolicy::new().limits(RequestLimits::new().timeout(Duration::from_secs(3600)));
    assert!(routes_with_policy!(Api::new("wide"), &wider, public_label)
        .check()
        .is_err());
    let invalid = Api::new("latched").request_header::<Label>(HttpMethod::Get, "/missing");
    assert!(
        routes_with_policy!(invalid, &RoutePolicy::new(), public_label)
            .check()
            .is_err()
    );
    let duplicate = routes!(Api::new("duplicate"), public_label);
    assert!(
        routes_with_policy!(duplicate, &RoutePolicy::new(), public_label)
            .check()
            .is_err()
    );
}
