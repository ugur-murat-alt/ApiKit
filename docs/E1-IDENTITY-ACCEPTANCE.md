# E1 acceptance contract (frozen before implementation)

Base: `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`.
Status: **open; requirements, not implemented endpoints or executed evidence**.
This is the E1 reference-consumer scope under ADR 0033/0035, not a production
approval or a change to existing report meanings.

## Profile and trust boundaries

Select an isolated Keycloak realm as the first mature OIDC provider. It supports
Authorization Code + PKCE (S256), provider-managed keys, refresh-token rotation
and end-session behavior without writing an identity server. Pin and record the
actual tested provider image/digest and client configuration before execution;
provider availability, behavior and dependency compatibility are not assumed.
Use a confidential server-side browser client (BFF) with an established OIDC
client library, exact issuer/client/redirect settings and bounded HTTP I/O.
Use Secure, HttpOnly, host-only session cookies over trusted HTTPS, explicit
SameSite and CSRF validation for unsafe methods. Provider tokens remain
server-side, protected using an established session/secret storage mechanism;
never emit them through discovery, OpenAPI examples, logs or telemetry.

A successful callback must validate the one-time, browser-bound, expiring
state/nonce, PKCE and provider ID token using the library; access tokens are not
ID tokens. Persist the exact issuer + subject mapped to an authoritative local
user and tenant membership. Provider-supplied untrusted input or request
headers cannot select a tenant. Use existing managed principal/authorization
and resource/task/operation owners; no hidden database access in extractors,
implicit object permission, detached tasks or second registry. Server-side
session authentication must reject revoked or expired sessions before dispatch.
Provider SSO, local application sessions and immutable principal snapshots
are different authorities.

## Required HTTP behavior (14 operations)

All protected operations require a verified current local session and
authoritative membership. Object ownership is checked from persisted data, not
from path/headers. For a nonexistent or foreign object use the same 404 to
avoid existence disclosure; insufficient route permission is 403; missing or
invalid credentials are 401. Validate bounded request data with typed schemas,
use generic redacted errors and no credential-dependent caching. Session data
and directory responses are private/no-store.

| Method/path | Success and observable effect |
| --- | --- |
| GET /auth/login | 302 or 303 to exact configured provider authorization endpoint; expiring one-time browser-bound login state; no durable business mutation |
| GET /auth/callback | 303 to fixed allowed application destination after real code exchange and validated identity; create/rotate local session, consume challenge; failed/replayed callback creates no authenticated session |
| POST /auth/refresh | 204 after provider rotation and durable local session update; no returned provider credential; concurrent requests cannot use the same upstream refresh credential independently |
| POST /auth/logout | 204, local session permanently revoked and cookie cleared; separately declare provider logout/SSO outcome, not implicit global provider logout |
| GET /me | 200, persisted profile for current issuer/subject and tenant |
| PATCH /me | 200, validated allowed fields only; profile mutation and outbox event in the same PostgreSQL transaction |
| GET /me/preferences | 200, persisted preferences or documented initial defaults |
| PUT /me/preferences | 200, bounded validated replacement persisted for current user/tenant |
| GET /me/sessions | 200, bounded list of caller's sessions and safe metadata only |
| DELETE /me/sessions/{session_id} | 204 for owned session; subsequent use fails; foreign/missing session indistinguishable |
| DELETE /me/sessions | 204, revoke all caller's local sessions in the current tenant, including current, and clear current cookie |
| GET /users | 200, paginated tenant directory only with explicit directory-read permission |
| GET /users/{user_id} | 200, authorized same-tenant safe public profile; foreign/missing indistinguishable |
| GET /me/permissions | 200, current effective local grants from authoritative membership, not client-selected claims |

Login initiation/callback are intentional protocol state transitions despite
their GET method; the existing generic read-only live scanner must not follow
them or perform the login exchange. Use an explicit isolated browser acceptance
driver instead of silently treating them as read-only fixture successes.
Document cookie, redirect and CSRF contracts in the actual route/contract and
client acceptance. All other GETs must remain read-only.

## Required failure and lifecycle evidence

- Isolated real provider/browser flow: successful consent/login, exact issuer
  and subject, wrong state/nonce, expired challenge, replay, invalid/expired
  credentials, rejected redirects and absent/invalid CSRF. No verifier bypass.
- Real user/member fixtures: two tenants, multiple sessions, users with and
  without directory permission, object denial and persistence across restart.
- Refresh: serialize per session using durable ownership; distinguish
  concurrent legitimate refresh from confirmed provider reuse/revocation.
  If the provider exchange has an unknown result (including crash after
  rotation), fail closed and require reauthentication unless reconciliation
  proves recovery. No unsafe automatic retry or claim of atomicity across HTTP
  and SQL. Prove logout/revocation cannot resurrect a session via late refresh.
- Provider failure/deadline/cancellation and cleanup with actual owner; bounded
  expired challenge/session retention and non-disclosure in reports.
- Profile/outbox: prove both commit and forced rollback with real PostgreSQL;
  event and row share a transaction; retained uncertain outcomes, no false
  exactly-once claim. Confirm worker shutdown and restart under the existing
  supervisor. Independent provider/session outage does not imply database
  rollback.
- Native Axum and APIKit implementations run the same observable acceptance,
  provider version/config, domain/migrations, permission rules and service
  conditions. Test both with supported generated clients and real browser
  redirect/cookie behavior. APIKit discovery/check are offline; doctor probes
  real configured resources; live tests require isolation and write opt-in.
- E2/E4a: do not introduce a parallel transport/connection owner. REST
  revocation does not prove real-time revocation of already open streams.

## Measurement boundaries and gates

Predeclare the identity profile as applicable to the >=20% recurring authored
infrastructure reduction target; report >=40% separately. Count both sides'
routing, policy, resource/session/provider wiring and transport/SQL/error
bridges. Keep shared business rules and domain SQL separate; separately count
authored configuration/manual contracts, tests/scripts and generated files;
report combined authored burden to detect transfer of work. Do not compare
an incomplete implementation against a working native one. Existing SQLite
and enterprise historical results remain immutable.

Freeze a new equivalent maintenance task and acceptance once both references
work; use the ADR 0033 independent-cohort controller with clean session/source,
matched tool/model/cache/service conditions, actual provider counters and
every attempted run. Report time, tokens, tools, correction and configuration
work only from executed trials; unknown telemetry remains null. Human and agent
lanes stay separate. Run matched runtime and disabled/enabled-unused/active
feature checks after implementation. Required fmt/check/test/clippy,
default/all-features, MSRV, supported platform, service, CLI and contract/SDK
gates remain open until exact candidate evidence exists.

## Status

No E1 endpoint, provider, native comparator, real trial or runtime measurement
is accepted by this document. The first bounded source change may consolidate
the already duplicated managed request-extension extraction in the enterprise
consumer; this is not an E1 provider/session implementation. Keep the product
roadmap open and record execution blockers and exact evidence on the draft.

## First implementation increment and discovered blockers

The current branch adds a shared managed `AuthenticatedRequest` extractor
and adopts it in eight existing enterprise handlers; the macro recognizes
the same type without inferring access. Existing principal, operation,
trace, explicit policy and domain lookups remain unchanged. The real
API-key adapter regression tests are source only until executed; they are
not a substitute for the required OIDC flow.

Inspection of the base identifies two additional public-contract gaps:
`Api::check` validates 2xx success (apart from existing realtime transport
success), and endpoint macros also reject non-2xx success. A real 302/303
login/callback needs a deliberately supported redirect response contract,
not a fabricated 200. `SecurityScheme` currently supports Bearer and
ApiKeyHeader only; a real cookie profile needs an explicit cookie scheme
and compatible CLI/OpenAPI/SDK/CSRF acceptance. Neither gap is closed by
this increment. Do not weaken generic live-test safety to permit the login
exchange. The identity profile, native comparator, deployment and trial
gates remain open.
