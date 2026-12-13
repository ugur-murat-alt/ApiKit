//! Transport-independent, verified identity and explicit authorization contracts.
//!
//! A [`PrincipalContext`] is an application trust boundary, not a credential
//! decoder. Only a trusted authenticator may construct it after checking the
//! credential and its issuer, audience, lifetime and applicable claims. These
//! types deliberately implement neither `Deserialize` nor header conversion.
//! Their constructors validate shape; they cannot prove that caller-owned Rust
//! code performed authentication. No raw token or credential belongs here.

use sha2::{Digest, Sha256};
use std::{
    borrow::Borrow,
    collections::BTreeSet,
    fmt,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Maximum number of input role or permission claims accepted per principal.
/// Duplicate claims also count towards the input bound before deduplication.
pub const MAX_PRINCIPAL_CLAIMS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("invalid identity identifier")]
    InvalidIdentifier,
    #[error("too many identity claims")]
    TooManyClaims,
    #[error("invalid or missing credential expiration")]
    InvalidExpiration,
    #[error("credential expired")]
    Expired,
}

fn visible_ascii(value: &str, limit: usize) -> bool {
    !value.is_empty() && value.len() <= limit && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn identifier(value: &str, limit: usize) -> bool {
    visible_ascii(value, limit)
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn claim_name(value: &str) -> bool {
    visible_ascii(value, 128)
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':' | b'/')
        })
}

macro_rules! identity_type {
    ($name:ident, $description:literal, $validate:expr) => {
        #[doc = $description]
        ///
        /// Values are compared exactly and are never trimmed, lowercased or
        /// Unicode-normalized. `Debug` redacts the value; use `as_str()` only
        /// at an explicit, application-controlled boundary.
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, IdentityError> {
                let value = value.into();
                if !($validate)(&value) {
                    return Err(IdentityError::InvalidIdentifier);
                }
                Ok(Self(value))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                self.as_str()
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdentityError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = IdentityError;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "([REDACTED])"))
            }
        }
    };
}

identity_type!(
    SubjectId,
    "Opaque issuer-local subject identifier; 1..=255 visible ASCII bytes.",
    |value: &str| visible_ascii(value, 255)
);
identity_type!(
    IssuerId,
    "Exact trusted issuer namespace; 1..=2048 visible ASCII bytes. URL validation belongs to the adapter.",
    |value: &str| visible_ascii(value, 2048)
);
identity_type!(
    TenantId,
    "Canonical tenant identifier; 1..=128 ASCII alphanumeric, dash, underscore or dot bytes.",
    |value: &str| identifier(value, 128)
);
identity_type!(
    Role,
    "Exact role claim; 1..=128 ASCII alphanumeric or -_./: bytes. Wildcards have no meaning and are rejected.",
    claim_name
);
identity_type!(
    Permission,
    "Exact permission claim; 1..=128 ASCII alphanumeric or -_./: bytes. Wildcards have no meaning and are rejected.",
    claim_name
);
identity_type!(
    ResourceKind,
    "Application-owned resource category; the same syntax and bound as a permission.",
    claim_name
);
identity_type!(
    ResourceId,
    "Opaque application-owned resource identifier; 1..=255 visible ASCII bytes.",
    |value: &str| visible_ascii(value, 255)
);

/// A subject is unique only within its verified issuer namespace.
///
/// Use this full key, together with the tenant where applicable, in consuming
/// modules. Comparing subject strings alone can conflate separate issuers.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrincipalId {
    issuer: IssuerId,
    subject: SubjectId,
}

impl PrincipalId {
    pub fn new(issuer: IssuerId, subject: SubjectId) -> Self {
        Self { issuer, subject }
    }

    pub fn issuer(&self) -> &IssuerId {
        &self.issuer
    }

    pub fn subject(&self) -> &SubjectId {
        &self.subject
    }

    /// Stable bounded key for identity consumers such as traffic scopes and
    /// audit actors. The versioned domain and length-delimited issuer/subject
    /// preserve issuer separation and component boundaries without truncation.
    /// This is an identifier, not anonymization or proof of authentication.
    pub fn opaque_key(&self) -> String {
        let mut hash = Sha256::new();
        for component in [
            b"apikit-principal-v1".as_slice(),
            self.issuer.as_str().as_bytes(),
            self.subject.as_str().as_bytes(),
        ] {
            hash.update((component.len() as u64).to_be_bytes());
            hash.update(component);
        }
        format!("{:x}", hash.finalize())
    }
}

/// Verification mechanism, never a raw token or untrusted issuer claim.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthenticationMethod {
    ApiKey,
    Jwt,
    Oidc,
    Custom,
}

/// Immutable request identity established by a trusted credential verifier.
///
/// Roles and permissions must originate in validated, explicitly mapped claims
/// or trusted server configuration. A tenant header cannot establish tenant
/// membership. Cloning this context does not renew its credential expiration.
#[derive(Clone)]
pub struct PrincipalContext {
    inner: Arc<VerifiedPrincipal>,
}

// Verified claims are immutable. Requests and deferred work share their
// ownership instead of copying claim strings and trees at each boundary.
struct VerifiedPrincipal {
    identity: PrincipalId,
    tenant: Option<TenantId>,
    roles: BTreeSet<Role>,
    permissions: BTreeSet<Permission>,
    method: AuthenticationMethod,
    expires_at: Option<SystemTime>,
}

impl PrincipalContext {
    /// Trusted-verifier boundary; this performs structural validation only.
    ///
    /// Call only after credential verification. JWT/OIDC identities require
    /// an expiration. Expiration is rechecked by `check_validity` and policy
    /// evaluation, including contexts retained after their creation. No clock
    /// skew allowance is added here; adapters must document any such policy.
    pub fn from_verified(
        identity: PrincipalId,
        tenant: Option<TenantId>,
        roles: impl IntoIterator<Item = Role>,
        permissions: impl IntoIterator<Item = Permission>,
        method: AuthenticationMethod,
        expires_at: Option<SystemTime>,
    ) -> Result<Self, IdentityError> {
        if (matches!(
            method,
            AuthenticationMethod::Jwt | AuthenticationMethod::Oidc
        ) && expires_at.is_none())
            || expires_at.is_some_and(|expiration| expiration <= UNIX_EPOCH)
        {
            return Err(IdentityError::InvalidExpiration);
        }
        Ok(Self {
            inner: Arc::new(VerifiedPrincipal {
                identity,
                tenant,
                roles: bounded_claims(roles)?,
                permissions: bounded_claims(permissions)?,
                method,
                expires_at,
            }),
        })
    }

    pub fn identity(&self) -> &PrincipalId {
        &self.inner.identity
    }

    pub fn issuer(&self) -> &IssuerId {
        self.inner.identity.issuer()
    }

    pub fn subject(&self) -> &SubjectId {
        self.inner.identity.subject()
    }

    pub fn tenant(&self) -> Option<&TenantId> {
        self.inner.tenant.as_ref()
    }

    pub fn roles(&self) -> &BTreeSet<Role> {
        &self.inner.roles
    }

    pub fn permissions(&self) -> &BTreeSet<Permission> {
        &self.inner.permissions
    }

    pub fn has_role(&self, role: &str) -> bool {
        self.inner.roles.contains(role)
    }

    pub fn has_permission(&self, permission: &str) -> bool {
        self.inner.permissions.contains(permission)
    }

    pub fn authentication_method(&self) -> AuthenticationMethod {
        self.inner.method
    }

    pub fn expires_at(&self) -> Option<SystemTime> {
        self.inner.expires_at
    }

    /// Equality with the expiration instant is expired. A clone never resets it.
    pub fn is_current_at(&self, now: SystemTime) -> bool {
        self.inner
            .expires_at
            .is_none_or(|expiration| now < expiration)
    }

    pub fn check_validity(&self) -> Result<(), IdentityError> {
        // Non-expiring server-assigned credentials have no clock-dependent
        // condition. Expiring credentials still use a fresh clock reading at
        // every check, including equality with the expiration instant.
        if self
            .inner
            .expires_at
            .is_some_and(|expiration| SystemTime::now() >= expiration)
        {
            Err(IdentityError::Expired)
        } else {
            Ok(())
        }
    }
}

fn bounded_claims<T: Ord>(
    values: impl IntoIterator<Item = T>,
) -> Result<BTreeSet<T>, IdentityError> {
    let mut claims = BTreeSet::new();
    for (index, value) in values.into_iter().enumerate() {
        if index >= MAX_PRINCIPAL_CLAIMS {
            return Err(IdentityError::TooManyClaims);
        }
        claims.insert(value);
    }
    Ok(claims)
}

impl fmt::Debug for PrincipalContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PrincipalContext")
            .field("identity", &"[REDACTED]")
            .field("tenant_present", &self.inner.tenant.is_some())
            .field("role_count", &self.inner.roles.len())
            .field("permission_count", &self.inner.permissions.len())
            .field("authentication_method", &self.inner.method)
            .field("expires", &self.inner.expires_at.is_some())
            .finish()
    }
}

/// Authoritative resource metadata loaded by the application.
///
/// A path, query parameter or header may select an object for lookup, but must
/// never be treated as proof of its tenant or owner. The application supplies
/// these fields from its trusted repository or an equivalent domain authority.
/// Passing a resource to a policy always checks exact tenant equality, even
/// when no explicit `same_tenant` requirement was added.
#[derive(Clone, Debug)]
pub struct ResourceContext {
    kind: ResourceKind,
    id: ResourceId,
    tenant: Option<TenantId>,
    owner: Option<PrincipalId>,
}

impl ResourceContext {
    pub fn new(kind: ResourceKind, id: ResourceId) -> Self {
        Self {
            kind,
            id,
            tenant: None,
            owner: None,
        }
    }

    pub fn tenant(mut self, tenant: TenantId) -> Self {
        self.tenant = Some(tenant);
        self
    }

    pub fn owner(mut self, owner: PrincipalId) -> Self {
        self.owner = Some(owner);
        self
    }

    pub fn kind(&self) -> &ResourceKind {
        &self.kind
    }

    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn tenant_id(&self) -> Option<&TenantId> {
        self.tenant.as_ref()
    }

    pub fn owner_id(&self) -> Option<&PrincipalId> {
        self.owner.as_ref()
    }
}

/// Categorical authorization failures contain neither claim nor resource values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizationError {
    #[error("access denied")]
    Denied,
    #[error("authentication required")]
    Unauthenticated,
    #[error("credential expired")]
    Expired,
    #[error("required role missing")]
    MissingRole,
    #[error("required permission missing")]
    MissingPermission,
    #[error("tenant context required")]
    MissingTenant,
    #[error("tenant access denied")]
    TenantMismatch,
    #[error("resource context required")]
    MissingResource,
    #[error("resource access denied")]
    ResourceMismatch,
    #[error("resource ownership required")]
    OwnerMismatch,
}

/// Restrictive all-of requirements with no implicit superuser or wildcard grant.
///
/// `Default` denies. Start with `authenticated()` to explicitly allow a verified,
/// current principal, then add requirements. `require_*` does not convert a
/// default-deny policy into an allow policy. Tenant/resource ownership data is
/// required whenever the corresponding rule is enabled.
#[derive(Clone, Default)]
pub struct AuthorizationPolicy {
    allow_authenticated: bool,
    roles: BTreeSet<Role>,
    permissions: BTreeSet<Permission>,
    tenant_required: bool,
    tenant: Option<TenantId>,
    kind: Option<ResourceKind>,
    same_tenant: bool,
    owner_only: bool,
}

impl AuthorizationPolicy {
    pub fn authenticated() -> Self {
        Self {
            allow_authenticated: true,
            ..Self::default()
        }
    }

    pub fn require_role(mut self, role: Role) -> Self {
        self.roles.insert(role);
        self
    }

    pub fn require_permission(mut self, permission: Permission) -> Self {
        self.permissions.insert(permission);
        self
    }

    pub fn require_tenant(mut self) -> Self {
        self.tenant_required = true;
        self
    }

    pub fn tenant(mut self, tenant: TenantId) -> Self {
        self.tenant_required = true;
        self.tenant = Some(tenant);
        self
    }

    pub fn resource_kind(mut self, kind: ResourceKind) -> Self {
        self.kind = Some(kind);
        self
    }

    /// Requires a resource and a nonempty, matching tenant on both identities.
    pub fn same_tenant(mut self) -> Self {
        self.tenant_required = true;
        self.same_tenant = true;
        self
    }

    /// Requires authoritative ownership equal to the full issuer/subject key.
    /// Tenant equality is also enforced whenever a resource is supplied.
    pub fn owner_only(mut self) -> Self {
        self.owner_only = true;
        self
    }

    pub fn requires_resource(&self) -> bool {
        self.kind.is_some() || self.same_tenant || self.owner_only
    }

    pub fn required_roles(&self) -> &BTreeSet<Role> {
        &self.roles
    }

    pub fn required_permissions(&self) -> &BTreeSet<Permission> {
        &self.permissions
    }

    pub fn requires_tenant(&self) -> bool {
        self.tenant_required
    }

    pub fn required_tenant(&self) -> Option<&TenantId> {
        self.tenant.as_ref()
    }

    pub fn required_resource_kind(&self) -> Option<&ResourceKind> {
        self.kind.as_ref()
    }

    pub fn requires_same_tenant(&self) -> bool {
        self.same_tenant
    }

    pub fn requires_owner(&self) -> bool {
        self.owner_only
    }

    pub fn is_deny_all(&self) -> bool {
        !self.allow_authenticated
    }

    pub fn authorize(
        &self,
        principal: &PrincipalContext,
        resource: Option<&ResourceContext>,
    ) -> Result<(), AuthorizationError> {
        self.evaluate(Some(principal), resource)
    }

    pub fn evaluate(
        &self,
        principal: Option<&PrincipalContext>,
        resource: Option<&ResourceContext>,
    ) -> Result<(), AuthorizationError> {
        self.evaluate_at(principal, resource, SystemTime::now())
    }

    /// Explicit time makes expiration-boundary tests deterministic without
    /// installing a process-wide clock or changing runtime authentication.
    pub fn evaluate_at(
        &self,
        principal: Option<&PrincipalContext>,
        resource: Option<&ResourceContext>,
        now: SystemTime,
    ) -> Result<(), AuthorizationError> {
        if !self.allow_authenticated {
            return Err(AuthorizationError::Denied);
        }
        let principal = principal.ok_or(AuthorizationError::Unauthenticated)?;
        if !principal.is_current_at(now) {
            return Err(AuthorizationError::Expired);
        }
        if !self.roles.is_subset(principal.roles()) {
            return Err(AuthorizationError::MissingRole);
        }
        if !self.permissions.is_subset(principal.permissions()) {
            return Err(AuthorizationError::MissingPermission);
        }
        if self.tenant_required && principal.tenant().is_none() {
            return Err(AuthorizationError::MissingTenant);
        }
        if self
            .tenant
            .as_ref()
            .is_some_and(|tenant| principal.tenant() != Some(tenant))
        {
            return Err(AuthorizationError::TenantMismatch);
        }
        if self.requires_resource() && resource.is_none() {
            return Err(AuthorizationError::MissingResource);
        }
        if let Some(resource) = resource {
            if resource.tenant_id() != principal.tenant() {
                return Err(AuthorizationError::TenantMismatch);
            }
            if self.same_tenant && resource.tenant_id().is_none() {
                return Err(AuthorizationError::MissingTenant);
            }
            if self
                .kind
                .as_ref()
                .is_some_and(|kind| resource.kind() != kind)
            {
                return Err(AuthorizationError::ResourceMismatch);
            }
            if self.owner_only && resource.owner_id() != Some(principal.identity()) {
                return Err(AuthorizationError::OwnerMismatch);
            }
        }
        Ok(())
    }
}

impl fmt::Debug for AuthorizationPolicy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthorizationPolicy")
            .field("allow_authenticated", &self.allow_authenticated)
            .field("role_count", &self.roles.len())
            .field("permission_count", &self.permissions.len())
            .field("tenant_required", &self.tenant_required)
            .field("resource_required", &self.requires_resource())
            .field("requirements", &"[REDACTED]")
            .finish()
    }
}
