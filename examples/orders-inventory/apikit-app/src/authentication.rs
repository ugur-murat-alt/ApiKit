use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, AuthorizationPolicy, IssuerId, Permission, PrincipalId, Role,
        SubjectId,
    },
    prelude::*,
    secrets::{EnvironmentSecretProvider, SecretRef},
};
use std::sync::Arc;

pub fn authenticator() -> ApiKeyAuthenticator {
    let identities = [
        (
            "ORDER_TENANT_A_ADMIN_KEY",
            "tenant-a",
            "tenant-a-admin",
            true,
        ),
        (
            "ORDER_TENANT_A_READER_KEY",
            "tenant-a",
            "tenant-a-reader",
            false,
        ),
        (
            "ORDER_TENANT_B_ADMIN_KEY",
            "tenant-b",
            "tenant-b-admin",
            true,
        ),
    ];
    let credentials = identities
        .into_iter()
        .map(|(environment, tenant, subject, admin)| {
            let permissions = if admin {
                vec![
                    "products:read",
                    "orders:read",
                    "orders:create",
                    "inventory:write",
                    "audit:read",
                    "metrics:read",
                ]
            } else {
                vec!["products:read", "orders:read"]
            };
            let principal = PrincipalContext::from_verified(
                PrincipalId::new(
                    IssuerId::new("orders-reference").expect("static issuer"),
                    SubjectId::new(subject).expect("static subject"),
                ),
                Some(TenantId::new(tenant).expect("static tenant")),
                [Role::new(if admin { "admin" } else { "reader" }).expect("static role")],
                permissions
                    .into_iter()
                    .map(|name| Permission::new(name).expect("static permission")),
                AuthenticationMethod::ApiKey,
                None,
            )
            .expect("operator-assigned identity");
            ApiKeyCredential::new(
                SecretRef::parse(&format!("env:{environment}")).expect("static reference"),
                principal,
            )
        })
        .collect();
    ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(EnvironmentSecretProvider),
        credentials,
    )
    .expect("static authenticator")
}

pub fn policy(permission: &str, admin: bool) -> AuthorizationPolicy {
    let policy = AuthorizationPolicy::authenticated()
        .require_tenant()
        .require_permission(Permission::new(permission).expect("static permission"));
    if admin {
        policy.require_role(Role::new("admin").expect("static role"))
    } else {
        policy
    }
}
