use apikit_rs_core::identity::{
    AuthenticationMethod, AuthorizationError, AuthorizationPolicy, IdentityError, IssuerId,
    Permission, PrincipalContext, PrincipalId, ResourceContext, ResourceId, ResourceKind, Role,
    SubjectId, TenantId, MAX_PRINCIPAL_CLAIMS,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn identity(issuer: &str, subject: &str) -> PrincipalId {
    PrincipalId::new(
        IssuerId::new(issuer).unwrap(),
        SubjectId::new(subject).unwrap(),
    )
}

fn principal(issuer: &str, tenant: Option<&str>) -> PrincipalContext {
    PrincipalContext::from_verified(
        identity(issuer, "alice"),
        tenant.map(|value| TenantId::new(value).unwrap()),
        [Role::new("editor").unwrap()],
        [Permission::new("invoices:read").unwrap()],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap()
}

fn invoice() -> ResourceContext {
    ResourceContext::new(
        ResourceKind::new("invoice").unwrap(),
        ResourceId::new("42").unwrap(),
    )
}

#[test]
fn identity_validation_is_bounded_exact_and_does_not_normalize() {
    for invalid in [
        "",
        " leading",
        "trailing ",
        "a b",
        "line\nfeed",
        "nul\0",
        "é",
    ] {
        assert_eq!(
            SubjectId::new(invalid).unwrap_err(),
            IdentityError::InvalidIdentifier
        );
        assert!(IssuerId::new(invalid).is_err());
        assert!(TenantId::new(invalid).is_err());
        assert!(Role::new(invalid).is_err());
        assert!(Permission::new(invalid).is_err());
    }
    for invalid in ["tenant/other", "tenant:other", "*", "tenant?x=y"] {
        assert!(TenantId::new(invalid).is_err());
    }
    for invalid in ["*", "invoice:*", "admin,operator", "role=admin"] {
        assert!(Role::new(invalid).is_err());
        assert!(Permission::new(invalid).is_err());
    }
    assert!(SubjectId::new("s".repeat(255)).is_ok());
    assert!(SubjectId::new("s".repeat(256)).is_err());
    assert!(IssuerId::new("s".repeat(2048)).is_ok());
    assert!(IssuerId::new("s".repeat(2049)).is_err());
    assert!(TenantId::new("t".repeat(128)).is_ok());
    assert!(TenantId::new("t".repeat(129)).is_err());
    assert!(Role::new("r".repeat(129)).is_err());
    assert!(Permission::new("p".repeat(129)).is_err());
    assert_ne!(
        TenantId::new("Acme").unwrap(),
        TenantId::new("acme").unwrap()
    );
    assert_ne!(
        IssuerId::new("https://issuer.example").unwrap(),
        IssuerId::new("https://issuer.example/").unwrap()
    );
    assert_eq!(
        Permission::new("invoices:read").unwrap().as_str(),
        "invoices:read"
    );
}

#[test]
fn issuer_is_part_of_the_subject_identity() {
    assert_ne!(
        identity("https://issuer-a.example", "alice"),
        identity("https://issuer-b.example", "alice")
    );
    let principal = principal("https://issuer-a.example", Some("acme"));
    assert_eq!(principal.subject().as_str(), "alice");
    assert_eq!(principal.issuer().as_str(), "https://issuer-a.example");
    assert_eq!(principal.tenant().unwrap().as_str(), "acme");
}

#[test]
fn duplicate_claims_cannot_bypass_input_bounds() {
    let build = |roles: Vec<Role>, permissions: Vec<Permission>| {
        PrincipalContext::from_verified(
            identity("test-issuer", "alice"),
            None,
            roles,
            permissions,
            AuthenticationMethod::Custom,
            None,
        )
    };
    let role = Role::new("editor").unwrap();
    let permission = Permission::new("invoices:read").unwrap();
    let accepted = build(
        vec![role.clone(); MAX_PRINCIPAL_CLAIMS],
        vec![permission.clone(); MAX_PRINCIPAL_CLAIMS],
    )
    .unwrap();
    assert_eq!(accepted.roles().len(), 1);
    assert_eq!(accepted.permissions().len(), 1);
    assert_eq!(
        build(vec![role; MAX_PRINCIPAL_CLAIMS + 1], vec![]).unwrap_err(),
        IdentityError::TooManyClaims
    );
    assert_eq!(
        build(vec![], vec![permission; MAX_PRINCIPAL_CLAIMS + 1]).unwrap_err(),
        IdentityError::TooManyClaims
    );
}

#[test]
fn jwt_and_oidc_principals_require_an_expiration() {
    for method in [AuthenticationMethod::Jwt, AuthenticationMethod::Oidc] {
        assert_eq!(
            PrincipalContext::from_verified(
                identity("https://issuer.example", "alice"),
                None,
                [],
                [],
                method,
                None,
            )
            .unwrap_err(),
            IdentityError::InvalidExpiration
        );
    }
    assert_eq!(
        PrincipalContext::from_verified(
            identity("test-issuer", "alice"),
            None,
            [],
            [],
            AuthenticationMethod::ApiKey,
            Some(UNIX_EPOCH),
        )
        .unwrap_err(),
        IdentityError::InvalidExpiration
    );
}

#[test]
fn credential_lifetime_is_checked_at_every_policy_use_and_not_renewed_by_cloning() {
    let expiry = UNIX_EPOCH + Duration::from_secs(100);
    let principal = PrincipalContext::from_verified(
        identity("https://issuer.example", "alice"),
        None,
        [],
        [],
        AuthenticationMethod::Jwt,
        Some(expiry),
    )
    .unwrap();
    let cloned = principal.clone();
    let policy = AuthorizationPolicy::authenticated();
    // Use a representable instant on every platform: Windows SystemTime has
    // coarser precision than one nanosecond. Equality must still expire below.
    assert_eq!(
        policy.evaluate_at(Some(&principal), None, expiry - Duration::from_millis(1)),
        Ok(())
    );
    assert_eq!(
        policy.evaluate_at(Some(&cloned), None, expiry),
        Err(AuthorizationError::Expired)
    );
    assert_eq!(cloned.expires_at(), Some(expiry));
    assert_eq!(cloned.check_validity(), Err(IdentityError::Expired));
}

#[test]
fn retained_clone_preserves_claims_tenant_owner_and_redaction_after_original_drop() {
    let expiry = UNIX_EPOCH + Duration::from_secs(100);
    let principal = PrincipalContext::from_verified(
        identity("https://issuer.example", "private-subject"),
        Some(TenantId::new("private-tenant").unwrap()),
        [Role::new("private-role").unwrap()],
        [Permission::new("private:permission").unwrap()],
        AuthenticationMethod::Oidc,
        Some(expiry),
    )
    .unwrap();
    let retained = principal.clone();
    let authorized_resource = invoice()
        .tenant(TenantId::new("private-tenant").unwrap())
        .owner(principal.identity().clone());
    let foreign_resource = invoice()
        .tenant(TenantId::new("another-tenant").unwrap())
        .owner(principal.identity().clone());
    drop(principal);
    let policy = AuthorizationPolicy::authenticated()
        .require_role(Role::new("private-role").unwrap())
        .require_permission(Permission::new("private:permission").unwrap())
        .same_tenant()
        .owner_only();
    let now = expiry - Duration::from_millis(1);
    assert_eq!(
        policy.evaluate_at(Some(&retained), Some(&authorized_resource), now),
        Ok(())
    );
    assert_eq!(
        policy.evaluate_at(Some(&retained), Some(&foreign_resource), now),
        Err(AuthorizationError::TenantMismatch)
    );
    assert_eq!(
        policy.evaluate_at(Some(&retained), Some(&authorized_resource), expiry),
        Err(AuthorizationError::Expired)
    );
    assert_eq!(retained.authentication_method(), AuthenticationMethod::Oidc);
    assert_eq!(retained.subject().as_str(), "private-subject");
    assert_eq!(retained.issuer().as_str(), "https://issuer.example");
    assert_eq!(retained.tenant().unwrap().as_str(), "private-tenant");
    assert_eq!(retained.roles().len(), 1);
    assert_eq!(retained.permissions().len(), 1);
    assert!(retained.has_role("private-role"));
    assert!(retained.has_permission("private:permission"));
    let debug = format!("{retained:?}");
    for private in [
        "https://issuer.example",
        "private-subject",
        "private-tenant",
        "private-role",
        "private:permission",
    ] {
        assert!(!debug.contains(private));
    }
}

#[test]
fn policy_defaults_deny_and_unauthenticated_never_inherits_access() {
    let principal = principal("test-issuer", None);
    assert_eq!(
        AuthorizationPolicy::default().authorize(&principal, None),
        Err(AuthorizationError::Denied)
    );
    assert_eq!(
        AuthorizationPolicy::default()
            .require_role(Role::new("editor").unwrap())
            .authorize(&principal, None),
        Err(AuthorizationError::Denied)
    );
    assert_eq!(
        AuthorizationPolicy::authenticated().evaluate(None, None),
        Err(AuthorizationError::Unauthenticated)
    );
    assert_eq!(
        AuthorizationPolicy::authenticated().authorize(&principal, None),
        Ok(())
    );
}

#[test]
fn roles_and_permissions_are_all_of_exact_matches_without_superuser_bypass() {
    let principal = principal("test-issuer", None);
    let permitted = AuthorizationPolicy::authenticated()
        .require_role(Role::new("editor").unwrap())
        .require_permission(Permission::new("invoices:read").unwrap());
    assert_eq!(permitted.authorize(&principal, None), Ok(()));
    assert_eq!(
        permitted
            .clone()
            .require_role(Role::new("admin").unwrap())
            .authorize(&principal, None),
        Err(AuthorizationError::MissingRole)
    );
    assert_eq!(
        permitted
            .require_permission(Permission::new("invoices:write").unwrap())
            .authorize(&principal, None),
        Err(AuthorizationError::MissingPermission)
    );
    assert!(!principal.has_role("Editor"));
    assert!(!principal.has_permission("invoices:*"));
    let admin = PrincipalContext::from_verified(
        identity("test-issuer", "admin"),
        None,
        [Role::new("admin").unwrap()],
        [],
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap();
    assert_eq!(
        AuthorizationPolicy::authenticated()
            .require_permission(Permission::new("invoices:read").unwrap())
            .authorize(&admin, None),
        Err(AuthorizationError::MissingPermission)
    );
}

#[test]
fn tenant_route_policies_reject_missing_and_different_tenants() {
    let acme = principal("test-issuer", Some("acme"));
    let other = principal("test-issuer", Some("other"));
    let unscoped = principal("test-issuer", None);
    let policy = AuthorizationPolicy::authenticated().tenant(TenantId::new("acme").unwrap());
    assert_eq!(policy.authorize(&acme, None), Ok(()));
    assert_eq!(
        policy.authorize(&other, None),
        Err(AuthorizationError::TenantMismatch)
    );
    assert_eq!(
        policy.authorize(&unscoped, None),
        Err(AuthorizationError::MissingTenant)
    );
    assert_eq!(
        AuthorizationPolicy::authenticated()
            .require_tenant()
            .authorize(&unscoped, None),
        Err(AuthorizationError::MissingTenant)
    );
}

#[test]
fn resource_rules_fail_closed_without_authoritative_resource_context() {
    let principal = principal("test-issuer", Some("acme"));
    for policy in [
        AuthorizationPolicy::authenticated().same_tenant(),
        AuthorizationPolicy::authenticated().owner_only(),
        AuthorizationPolicy::authenticated().resource_kind(ResourceKind::new("invoice").unwrap()),
    ] {
        assert_eq!(
            policy.authorize(&principal, None),
            Err(AuthorizationError::MissingResource)
        );
    }
    let resource = invoice().tenant(TenantId::new("acme").unwrap());
    assert_eq!(
        AuthorizationPolicy::authenticated()
            .resource_kind(ResourceKind::new("payment").unwrap())
            .authorize(&principal, Some(&resource)),
        Err(AuthorizationError::ResourceMismatch)
    );
    assert_eq!(
        AuthorizationPolicy::authenticated()
            .owner_only()
            .authorize(&principal, Some(&resource)),
        Err(AuthorizationError::OwnerMismatch)
    );
}

#[test]
fn every_resource_policy_enforces_tenant_isolation_even_without_same_tenant_rule() {
    let scoped = principal("test-issuer", Some("acme"));
    let unscoped = principal("test-issuer", None);
    let acme_resource = invoice().tenant(TenantId::new("acme").unwrap());
    let other_resource = invoice().tenant(TenantId::new("other").unwrap());
    let global_resource = invoice();
    let policy = AuthorizationPolicy::authenticated();
    assert_eq!(policy.authorize(&scoped, Some(&acme_resource)), Ok(()));
    assert_eq!(policy.authorize(&unscoped, Some(&global_resource)), Ok(()));
    for (principal, resource) in [
        (&scoped, &other_resource),
        (&scoped, &global_resource),
        (&unscoped, &acme_resource),
    ] {
        assert_eq!(
            policy.authorize(principal, Some(resource)),
            Err(AuthorizationError::TenantMismatch)
        );
    }
    assert_eq!(
        policy
            .same_tenant()
            .authorize(&unscoped, Some(&global_resource)),
        Err(AuthorizationError::MissingTenant)
    );
}

#[test]
fn owner_authorization_checks_issuer_subject_and_tenant_together() {
    let alice = principal("issuer-a", Some("acme"));
    let same_subject_other_issuer = principal("issuer-b", Some("acme"));
    let same_subject_other_tenant = principal("issuer-a", Some("other"));
    let invoice = invoice()
        .tenant(TenantId::new("acme").unwrap())
        .owner(alice.identity().clone());
    let policy = AuthorizationPolicy::authenticated()
        .same_tenant()
        .owner_only();
    assert_eq!(policy.authorize(&alice, Some(&invoice)), Ok(()));
    assert_eq!(
        policy.authorize(&same_subject_other_issuer, Some(&invoice)),
        Err(AuthorizationError::OwnerMismatch)
    );
    assert_eq!(
        policy.authorize(&same_subject_other_tenant, Some(&invoice)),
        Err(AuthorizationError::TenantMismatch)
    );
}

#[test]
fn debug_and_errors_do_not_disclose_identity_resource_or_claim_values() {
    let subject = "private-subject";
    let tenant = "private-tenant";
    let issuer = "https://private-issuer.example";
    let role = "private-role";
    let permission = "private:permission";
    let principal = PrincipalContext::from_verified(
        identity(issuer, subject),
        Some(TenantId::new(tenant).unwrap()),
        [Role::new(role).unwrap()],
        [Permission::new(permission).unwrap()],
        AuthenticationMethod::Custom,
        Some(SystemTime::now() + Duration::from_secs(3600)),
    )
    .unwrap();
    let resource = ResourceContext::new(
        ResourceKind::new("private-kind").unwrap(),
        ResourceId::new("private-resource").unwrap(),
    )
    .tenant(TenantId::new(tenant).unwrap())
    .owner(principal.identity().clone());
    let policy = AuthorizationPolicy::authenticated()
        .require_role(Role::new(role).unwrap())
        .require_permission(Permission::new(permission).unwrap())
        .tenant(TenantId::new(tenant).unwrap());
    let diagnostic = format!(
        "{principal:?} {:?} {resource:?} {policy:?} {}",
        principal.identity(),
        AuthorizationError::TenantMismatch
    );
    for private in [
        subject,
        tenant,
        issuer,
        role,
        permission,
        "private-kind",
        "private-resource",
    ] {
        assert!(!diagnostic.contains(private));
    }
    assert!(diagnostic.contains("[REDACTED]"));
}
