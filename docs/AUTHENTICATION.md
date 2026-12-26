# Authentication, authorization and principal context

This guide describes the ADR 0011 implementation slice. Execution evidence for the exact revision lives in [VERIFICATION](../VERIFICATION.md); implemented source is not a production-readiness claim.

## Choose an explicit verifier

| Cargo feature | Adapter | Credential and trust source |
|---|---|---|
| none | Application `Authenticator` or legacy `Authorizer` | The application owns verification. Only Authenticator produces the common PrincipalContext. |
| `auth-api-key` | `auth::api_key::ApiKeyAuthenticator` | Dedicated single header; exact key material from SecretProvider; identity assignment from trusted server configuration. |
| `auth-jwt` | `auth::jwt::JwtAuthenticator` | Single bearer access token, immutable configured public JWKS and pinned issuer/audience/algorithm. |
| `auth-oidc` | `auth::oidc::OidcAuthenticator` | JWT access token plus pinned HTTPS discovery and bounded dynamic JWKS refresh. Includes `auth-jwt` and the existing `http-client` feature. |

All adapters are optional. One authenticator is configured per Api; there is no implicit fallback among schemes, issuers or providers. API construction/check/openapi perform no credential resolution or discovery. OIDC builds a client without sending requests; optional `warm_up` is explicit I/O under a supplied OperationContext. Core stays independent of HTTP, credential verification backends and identity servers; its canonical opaque identity key uses the already locked SHA-256 library.

## Shared principal contract

Use `apikit::auth` or `apikit::core::identity`. The runtime installs `PrincipalContext` as an Axum extension only after verification and authorization on a protected endpoint. Handlers can use `Extension<PrincipalContext>`.

| Value | Contract |
|---|---|
| `PrincipalId` | Exact `IssuerId` + `SubjectId`. A subject alone is not globally unique. |
| `TenantId` | 1..=128 ASCII alphanumeric, dash, underscore or dot bytes. No trimming/case folding or implicit default tenant. |
| `SubjectId` / `IssuerId` | Bounded, nonempty visible ASCII identifiers. Adapter validates issuer URL semantics where applicable. |
| `Role` / `Permission` | Exact validated names, maximum 128 bytes; no wildcard or implicit superuser semantics. At most 128 input values of each kind, including duplicates. |
| `PrincipalContext` | Immutable identity, optional tenant, roles, permissions, authentication method and optional expiry. JWT/OIDC expiry is mandatory. No raw token, Serialize or Deserialize; Debug hides identities and claims. |
| `ResourceContext` | Authoritative application-loaded kind/id/tenant/owner. Request path/header values select a lookup but cannot establish resource ownership. |

`PrincipalContext::from_verified` validates structure and marks a trusted verifier boundary. A custom verifier must first prove credentials. The constructor cannot cryptographically attest what arbitrary application Rust code did. Do not use it to turn `X-User-Id`, `X-Tenant-Id`, decoded-but-unverified JWT claims, or a successful legacy `Authorizer` result into a principal. The managed ingress discards existing principal extensions and ignores identity headers. Public and legacy-only routes execute without a common principal.

Traffic and audit consume this immutable context. With traffic enabled, successful managed authentication installs TrustedScope using `TrustedScope::from_principal`; injected scope is removed whenever an Authenticator is configured. The canonical `PrincipalId::opaque_key()` preserves exact issuer/subject through versioned length-delimited SHA-256; tenant remains a separate validated component. Missing tenant cannot satisfy tenant/principal-scoped traffic. The application maps provider tenants into its canonical tenant namespace; it must not combine unrelated issuer-local tenant values.

`AuditActor::from_principal(kind, &principal)` uses that same canonical identity and exact tenant, checks lifetime and rejects anonymous actor kinds. Default audit redaction remains enabled. Construct audit actors from the installed principal, never request headers or the old Authorizer's Boolean decision. `Api::route_authorized_with_traffic` and its limits variant combine the existing typed policy with cache/replay/quota policies. Every reuse still authorizes, and principal lifetime is rechecked after delayed traffic work. Object permissions and safe tenant-wide sharing remain application responsibilities.

Clones retain expiry. `principal.check_validity()` and policy evaluation recheck it; the runtime checks before and after custom authorization. Long-running/retained context consumers must check lifetime themselves. Claims do not update mid-request. Clock leeway is zero, so issuer/server clocks must be synchronized.

## Access and typed policies

`Access::Public` is explicit anonymous access. `Access::Authenticated` requires a current verified principal when an authenticator is installed. `Access::Permission(name)` additionally checks that exact permission before any application Authorizer can allow the request.

```rust
use apikit::{Api, Access, Endpoint, HttpMethod};
use apikit::auth::{AuthorizationPolicy, Permission, Role, TenantId};

// `verifier` is a constructed Authenticator chosen from the table above.
let policy = AuthorizationPolicy::authenticated()
    .require_role(Role::new("operator")?)
    .require_permission(Permission::new("records:read")?)
    .tenant(TenantId::new("acme")?);
let api = Api::new("Records")
    .authenticator(verifier)
    .route_authorized(
        Endpoint::new(HttpMethod::Get, "/records", Access::Authenticated, 200),
        policy,
        || async { "authorized" },
    );
```

Snippets are application fragments; `?` assumes an enclosing Result-returning function. `AuthorizationPolicy::default()` denies. Adding requirements to a default-deny policy does not turn it into a grant; start from `authenticated()` deliberately. Multiple roles/permissions are all-of. `.require_tenant()` requires a verified tenant without hard-coding one; `.tenant(...)` also requires equality. Typed route policies need a protected endpoint and an Authenticator; configuration otherwise fails before resource I/O.

Object authorization happens after loading trusted domain metadata:

```rust
use apikit::{ApiError, auth::{AuthorizationPolicy, ResourceContext, ResourceId, ResourceKind}};

// `record.tenant` and `record.owner` come from the application repository.
let resource = ResourceContext::new(ResourceKind::new("record")?, ResourceId::new(record.id)?)
    .tenant(record.tenant)
    .owner(record.owner);
AuthorizationPolicy::authenticated()
    .same_tenant()
    .owner_only()
    .authorize(&principal, Some(&resource))
    .map_err(ApiError::from)?;
```

Supplying any ResourceContext always compares its tenant with the principal tenant, including Some/None mismatch. Owner checks compare the full issuer/subject identity. `.same_tenant()`, `.owner_only()` and `.resource_kind(...)` require a resource; missing metadata denies. These policies cannot be registered directly on a route because routing cannot prove object ownership; `Api::check` rejects that misuse. Applications own fetching the correct record and applying this check before exposing or changing it.

## Where a caller comes from

To limit attempts to sign in, to show users their devices or to write a log, ask
for the address of callers. It is off unless asked for.

```rust,ignore
Api::new("chat").client_info(TrustedProxies::new(["10.0.0.0/8", "::1"])?) // or ::none()
```

`OperationContext::client()` then tells it, the same for a request over HTTP, a
connection with the credential in the handshake and one that
[signs in with its first message](OPERATIONS.md#sign-in-with-the-first-message).
An authenticator has that context, a handler takes it with `FromScope`, an
operation with `call.context()`, and `ConnectionContext::client()` has it for as
long as a connection is open.

| | |
|-|-|
| `peer()` | the other end of the socket: the client, or the proxy next to this server |
| `address()` | `Direct(ip)`: no sign of a proxy. `Forwarded(ip)`: a trusted proxy named it. `Unknown`: a proxy passed it on and nobody who is trusted said for whom |
| `address().network()` | the same as the key for a limit; of IPv6 the first 64 bits, because one customer has all addresses below them |
| `user_agent()` | what the program calls itself; only to show |

- `X-Forwarded-For` is read from the right, only when the socket belongs to a
  trusted proxy, and only up to the first address that is not one. A header of
  anybody else changes nothing. The proxy has to append to or set the header. No
  other header names an address.
- A request from a loopback address with any forwarding header is `Unknown` unless
  that address is trusted: a tunnel on this machine must not make the internet
  look local.
- A proxy that leaves no trace cannot be recognized. nginx is one until
  `proxy_set_header X-Forwarded-For` is set, and so is `ssh -R`. Where one runs,
  name its address as trusted: whatever comes from there without a header is then
  `Unknown`. **Never grant anything for an address**, not even for loopback.
- A server that serves `running.router()` itself ([how](OPERATIONS.md#inside-another-program)) passes the address on with
  `running.make_service(router)`, or without `running.listener(..)` with
  `router.into_make_service_with_connect_info::<SocketAddr>()`, or inserts
  `axum::extract::ConnectInfo<SocketAddr>` into each request. Without that
  `client()` is `None` and a warning is logged once. So it is in tests in process.
- Traffic policies (`TRAFFIC.md`) keep ignoring addresses.

## Which names a server answers for

A server on `127.0.0.1` or in a private network is reached by the browsers next to
it. Whoever owns a domain can let it point there after their page was loaded (DNS
rebinding). To the browser that server is then part of their page, so neither CORS
nor the origin of a WebSocket helps. The request still names the foreign domain:

```rust,ignore
Api::new("auction").allowed_hosts(AllowedHosts::new(["auction.example", "localhost"])?)
```

- It is off unless asked for, and then applies to everything of the application
  before a credential is looked at: routes, unknown paths and methods, health
  checks, preflights and WebSocket handshakes. Another name gets 421
  `host_not_allowed`; a missing, repeated or malformed one 400 `invalid_host`.
  Metrics count both as `routing.host_refused`.
- `localhost:8080` wants this port, `localhost` takes any. `*.shop.example` is
  every name below that one. `::1` and `[::1]:8080` both work.
- `with_addresses()` also lets in every address written as such, for a machine
  whose own changes. A rebound page never sends one: its name is a domain.
- Behind a proxy list what it sends as `Host`. `X-Forwarded-Host` is never read.
  A health check of an orchestrator often sends an address.
- Pages a program merges with `running.router()` ask with `AllowedHosts::check`.
- The runner of `api test` calls the application by the first name of its list. A
  test that uses `running.router()` directly sends `AllowedHosts::example()`.

It says for whom the server answers, not who asks: a program on the same machine
sends any name it likes. Protected routes still need a credential.

## Turn a caller away with a reason

Wrong credentials, a missing one and a failing provider have fixed answers that
tell nothing. When there is something the client should know, the authenticator
says it:

```rust,ignore
let from = context.client().map_or(ClientAddress::Unknown, |it| it.address().network());
if let Some(left) = self.blocked(from) {
    return Err(AuthenticationError::too_many_attempts(left));
}
let user = self.verify(headers).await?;
if user.locked {
    return Err(AuthenticationRefusal::new("account_locked", "Ask your administrator.").into());
}
```

| | HTTP and handshake | First message | Close code |
|-|-|-|-|
| with a time | 429, `Retry-After` | the same error with `retry_after` | 1013 |
| without | 403 | the same error | 1008 |
| wrong credential | 401 | the same error | 1008 |

Times are whole seconds, rounded up. A
[`close_rule`](REALTIME.md#connectionpolicy) sees `ConnectionError::Refused { code,
retry_after }` and can tell it from `Unauthorized`. The code of the reason is also
the text of the close, past `Operations::present_errors`.

Code and detail are `&'static str`, so nothing about a caller can get into them.
Which one is chosen can still tell something: a reason only existing accounts can
have says that the account exists. Give it after the credential was verified, and
before that only what depends on the address. The attempts are the application's
to count; [examples/chat](../examples/chat/src/lib.rs) does. Over gRPC only the
status arrives (`RESOURCE_EXHAUSTED` or `PERMISSION_DENIED`).

Any other error can carry a time as well: `ApiError::with_retry_after`.

## Existing Authorizer compatibility

The required method remains `async fn authorize(&self, headers: &HeaderMap, access: &Access) -> ApiResult<()>`. Existing implementations compile unchanged. When an Authenticator exists, the new default `authorize_principal` hook runs after verification and built-in requirements; by default it delegates to `authorize`. Override it for additional context-aware checks. The hook can only restrict access already granted by the verified path. With only a legacy Authorizer, its previous decisions remain authoritative and no PrincipalContext is created.

Malformed/missing credentials return generic 401 with a static challenge; valid identity with insufficient permission/role/tenant returns generic 403. Provider/discovery failure returns 503, never anonymous fallback. Context cancellation/deadline retain existing request lifecycle semantics; direct adapter calls may return their typed OperationError. No raw provider errors or token values are put in problem details.

## API keys and SecretProvider

```rust
use std::sync::Arc;
use apikit::auth::{AuthenticationMethod, IssuerId, PrincipalId, PrincipalContext, SubjectId, TenantId, Permission};
use apikit::auth::api_key::{ApiKeyAuthenticator, ApiKeyCredential};
use apikit::secrets::{EnvironmentSecretProvider, SecretRef};

let service = PrincipalContext::from_verified(
    PrincipalId::new(IssuerId::new("service-key-registry")?, SubjectId::new("report-worker")?),
    Some(TenantId::new("acme")?), [], [Permission::new("records:read")?],
    AuthenticationMethod::ApiKey, None,
)?;
let verifier = ApiKeyAuthenticator::new(
    "x-api-key", Arc::new(EnvironmentSecretProvider),
    vec![ApiKeyCredential::new(SecretRef::parse("env:RECORDS_API_KEY")?, service)],
)?;
```

Set the secret outside code/fixtures/CLI arguments. Use externally generated high-entropy keys of 32..=4096 printable non-comma bytes; the length rule does not prove randomness. This is not a password verifier or key issuer. References map to trusted identity and cannot be selected as tenants through a header. At most 64 unique references are resolved sequentially per request with the original deadline. The adapter has no provider-result cache; custom providers may implement their own documented freshness policy. Provider-side replacement is observed on the next resolution. Overlapping rotation can use distinct references/keys for the same principal; duplicate matching material is an unavailable configuration, not an arbitrary identity choice. An unavailable reference fails the whole attempt even if another matched. Optional principal expiry can retire a credential assignment.

`doctor` and `preflight` call `Authenticator::check_credentials` once after startup. The API-key adapter then reports a configured key that no request can succeed with: too short, malformed, duplicated or expired (`AK_CREDENTIAL_UNUSABLE`), or a secret this environment does not hold (`AK_CREDENTIAL_UNAVAILABLE`, incomplete). The report names the position and the header, never the value or its reference. Serving never calls it. Custom authenticators may implement it; the default checks nothing.

The existing SecretValue owns zeroizing storage; copies in header maps, providers or drivers are not guaranteed erased. SHA-256 and fixed-size comparison are supplied by sha2/subtle. The complete request/provider I/O path is not claimed constant-time.

## JWT access tokens

```rust
use apikit::auth::jwt::{JwtAlgorithm, JwtAuthenticator, JwtConfig};

let config = JwtConfig::new("https://identity.example.com", "records-api", [JwtAlgorithm::Rs256])?
    .tenant_claim("tenant_id")?
    .roles_claim("roles")?
    .permissions_claim("permissions")?;
let verifier = JwtAuthenticator::from_jwks(config, configured_public_jwks_bytes)?;
```

Issuer/audience are exact and mandatory; sub/exp are required, nbf is checked when present and must be an integer. The algorithm allowlist cannot come from the token. Public keys are bounded and must fit the selected algorithm/curve; RSA is restricted to minimally encoded, odd 2048..=8192-bit moduli and bounded odd public exponents of at least three. EC and Ed25519 points are validated eagerly with p256/p384/ed25519-dalek before a snapshot is published; invalid lengths and weak Ed25519 keys are rejected. Cryptographic signature verification remains in jsonwebtoken and its mature backend. If a key omits `alg`, configuration must unambiguously select one compatible algorithm. Incompatible use/key_ops are not used for verification. Duplicate kid, private/symmetric material and empty usable key sets are rejected. Unknown kid denies in the static adapter. Rotate by installing a new trusted verifier explicitly, or choose the OIDC adapter.

Default token type is `typ: at+jwt` (also accepts `application/at+jwt`). If the issuer uses a signed access-token discriminator instead, deliberately configure `.access_token_claim("token_use", "access")?`. Pin an API resource audience, not the login client ID; never configure an ID-token discriminator. This limited profile does not claim all RFC 9068 requirements. Header token-directed URLs/embedded keys/unsupported extensions are rejected, not fetched. No custom cryptography, HMAC secret mode or unsigned tokens.

Claim mappings are optional and explicit: tenant is a string, roles/permissions are arrays of validated strings. Missing mapped tenant stays absent and tenant-required policies deny; wrong types deny authentication. A scope string does not automatically become permissions. Additional domain roles/entitlements are application work. Static JWKS contains public material and does not need SecretProvider; private signing keys are unsupported. jsonwebtoken 12 uses RustCrypto and declares Rust 1.88; workspace supported MSRV remains a separate acceptance decision.

## OIDC discovery and JWKS rotation

```rust
use apikit::auth::oidc::{OidcAuthenticator, OidcConfig};
use std::time::Duration;

let oidc = OidcConfig::new(config)?
    .refresh_policy(Duration::from_secs(300), Duration::from_secs(30))?;
let verifier = OidcAuthenticator::new(oidc)?; // no network request here
// Optional startup: verifier.warm_up(&operation_context).await?;
```

Discovery uses the configured HTTPS issuer's `/.well-known/openid-configuration`; the returned issuer must match the original exact string. JWKS origin is restricted to the issuer by default. If the provider deliberately hosts keys elsewhere, `.allow_jwks_origin("https://keys.example.com")?` adds an administrator-owned origin. The default transport reuses ManagedHttpClient: configured finite public HTTPS origins, validated DNS/egress, TLS, one active request/exchange, bounded headers/body, disabled redirect/proxy/native retry, document GET and JSON media-type checks. Private literal destinations are rejected offline; enterprise private access uses the explicit trusted custom source. No incoming header/token is forwarded. A custom `OidcDocumentSource` is an explicit trusted transport boundary for enterprise TLS or deterministic tests, not a relaxation of issuer/origin/size validation.

| Bound | Value |
|---|---|
| Token size | 16 KiB including the bounded Authorization header |
| Discovery/JWKS document | 256 KiB each |
| Public keys | At most 64 |
| Key snapshot TTL | Default 300 s; configurable 1..=3600 s |
| Minimum refresh interval | Default 30 s; configurable 1 s through TTL |
| Refresh concurrency | One refresh; contenders fail fast, no queue |
| Default document transport | 3 s connect / 5 s request cap, further bounded by caller context and inherited request trace |

Unknown kid can refresh only after the cooldown; a newly rotated key may therefore be unavailable until that interval passes. The cooldown is recorded before I/O and survives cancellation/failure. A valid known key is usable until snapshot expiry; revocation is not instantaneous. A new successful snapshot replaces the old set. Expired keys never fall back on network/parse failure. Reusing the same kid for new key material is observed when the snapshot refreshes; use distinct kids during normal provider rotation. No periodic task, retry loop, introspection endpoint, login/session management or automatic issuer dispatch exists.

## OpenAPI and CORS

Missing protected security metadata is derived from the registered verifier: bearer, exact header API key, or OIDC discovery URL. Explicit incompatible declarations fail `Api::check`; a generic bearer declaration from existing macros is transport-compatible with OIDC and resolves to the actual OIDC metadata. Public routes export empty security. Legacy authorizers keep explicitly declared documentation or the unspecified marker; APIKit cannot prove their custom credential behavior. OpenAPI publishes `x-apikit-verified-principal` and typed policy requirement metadata; fixed tenant values stay private. Standard OpenAPI security does not fully express all-of application roles/object authorization, so those extensions are supplemental rather than a replacement for runtime checks.

```rust
use apikit::{CorsPolicy, axum::http::{header, Method}};

let cors = CorsPolicy::new(["https://ui.example.com"])?
    .allow_methods([Method::GET, Method::HEAD, Method::POST])
    .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE]);
let api = api.cors(cors);
```

CORS is disabled by default. Explicit HTTPS origins and explicit loopback HTTP origins are supported; wildcard/null/reflected origins, malformed ports and origins containing path/query/fragment/credentials are rejected. Credentials default false and require `.allow_credentials(true)` with the same exact allowlist. Method/header lists are concrete; even unsupported preflight requests cannot get their requested values reflected. Preflight does not run authentication/handlers, while actual requests retain all checks. Disallowed origins receive no matching allow-origin response; CORS does not block a non-browser caller or provide CSRF protection. Avoid cookie authentication without a separate application CSRF design.

## Regression scope and remaining work

Core tests cover identity bounds, expiry, default denial, issuer separation and tenant/owner/resource rules. Facade tests cover real request lifecycle, legacy compatibility, invalid/ambiguous credentials, injected-context removal, 401/403, OpenAPI agreement, API-key provider rotation/deadline/failure and CORS. JWT/OIDC cases sign local disposable fixtures and inject document sources; they never target external systems. CI runs default and all-feature Linux/Windows jobs plus independent `auth-api-key`, `auth-jwt`, `auth-oidc` and macro/all-auth combinations. Existing service tests and feature gates remain.

Production issuer/TLS/proxy integration, revocation/entitlement freshness, security/dependency audits, stress/soak, sessions/PKCE/opaque tokens and supported workspace MSRV remain open. See [ADR 0011](adr/0011-authentication-authorization.md), [ROADMAP](../ROADMAP.md) and [verification evidence](../VERIFICATION.md).

## Managed HTTP handler context (E1 first increment)

Use `AuthenticatedRequest` (also in `apikit::prelude`) when a protected
handler needs the installed principal, operation budget and trace together.
The extractor reads the three existing extensions; it never verifies a
credential, queries a database, creates a budget or checks object ownership.
Missing extensions fail with the existing safe internal error. Use the
individual native extensions if only one input is needed. Declare access
and tenant/permission policy explicitly in the builder or endpoint macro;
authoritative domain/resource authorization is still the handler's duty.
This does not implement provider login, cookies, refresh or revocation.
See the [E1 contract](E1-IDENTITY-ACCEPTANCE.md).

## Confidential browser OIDC client (`auth-oidc-client`)

Use `apikit::auth::oidc_client::Config::new(issuer, client_id, redirect_uri)`
with operator-selected HTTPS URLs, then explicitly await
`OidcClient::discover(config, secret)` inside the resource startup
`OperationContext::run`. `login`, `exchange_code`, `exchange_refresh` and
read-only `check` use the same caller-owned future model. All returned state,
nonce, PKCE and refresh credentials remain server-side secrets.

The adapter pins RS256, S256 and `client_secret_basic`, the exact issuer and
same-origin provider endpoints. It rejects credential-bearing/fragment URLs,
redirect following, unbounded bodies and repeat exchange sends. It uses the
mature Huskarl/native verifier APIs and an immutable discovered key snapshot;
explicitly recreating the resource is required for new signing keys. There is
no automatic key-rotation or online-session-revocation claim.

The application must atomically consume its browser-bound expiring challenge,
keep authoritative user/tenant/session checks, protect stored credentials and
durably fence refresh before polling the provider future. `RefreshFailure::Unknown`
is not rollback and never authorizes replay of a rotating credential. The
[identity example](../examples/identity-workflow/README.md) demonstrates those
responsibilities using the same PostgreSQL authority as its independent native
provider comparator. This client alone does not log in a local application user.

A verifier that declares `provides_request_context` can implement only
`authenticate_request`. Default principal and CSRF methods forward the original
operation context; CSRF forwarding additionally requires `supports_csrf`.
Absent capabilities/implementation remain errors. A successful result must still
come from the real verifier; no endpoint obtains a principal from request headers.
