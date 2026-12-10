use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, IssuerId, PrincipalId, SubjectId,
    },
    axum::extract::Extension,
    prelude::*,
    secrets::SecretRef,
};

pub fn authenticator(infrastructure: &Infrastructure) -> ApiKeyAuthenticator {
    // This is an operator-assigned service identity, never a request assertion.
    // The secret itself is resolved by SecretProvider under the request deadline.
    let principal = PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("{{project_name}}-keys").expect("static issuer"),
            SubjectId::new("local-service").expect("static subject"),
        ),
        Some(TenantId::new("local-development").expect("static tenant")),
        [],
        [],
        AuthenticationMethod::ApiKey,
        None,
    )
    .expect("static service identity");
    infrastructure
        .api_keys(
            "x-api-key",
            vec![ApiKeyCredential::new(
                SecretRef::parse("env:APIKIT_API_KEY").expect("static reference"),
                principal,
            )],
        )
        .expect("static API key configuration")
}

pub fn register(api: Api) -> Api {
    api.route(
        Endpoint::new(HttpMethod::Get, "/v1/private", Access::Authenticated, 200)
            .policy("private-read"),
        |Extension(_principal): Extension<PrincipalContext>| async {
            Json(serde_json::json!({"authenticated": true}))
        },
    )
}
