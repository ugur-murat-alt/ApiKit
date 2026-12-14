# Shared provider and session adapter

This crate is reference application infrastructure. It is counted on **both**
the APIKit and native Axum sides of the E1 comparison. `identity-domain` owns
business schemas and SQL; this crate owns provider, browser-session and
credential integration. It has no APIKit dependency, second pool, dependency
container, background task or transport owner.

## Supported provider profile

The selected profile is a confidential Keycloak browser client, authorization
code flow, **S256 PKCE and RS256 ID tokens**. Configured issuer, client and callback
are operator input. Tokens and browser input cannot choose the application
tenant. Existing local issuer/subject mapping and active default membership
select that tenant.

`huskarl` 0.11.11 owns OAuth request encoding, random state/nonce, S256 PKCE,
serializable pending-flow state, callback completion and token-response parsing.
Its `IdTokenValidator` owns signature, exact issuer, audience, expiration,
not-before and nonce validation. `huskarl-crypto-native` 0.11.4 provides the
maintained native verifier using RSA PKCS#1 SHA-256 with 2048–8192-bit public
keys; its selected RSA dependency is 0.10.0. The adapter pins RS256, requires a
known key ID and signing-key use, rejects critical or external-key token
headers, and sets zero clock leeway. It additionally checks a present authorized
party against this client, issuance/authentication-time bounds and subject size.
An optional, already-verified access-token hash is checked with the established
base64 decoder, RustCrypto SHA-256 and a constant-time comparison. Refresh may
omit its nonce; a present nonce must match the original login. A refresh ID
token, if present, must preserve issuer, subject and authentication time. Access
tokens are never accepted as ID tokens.

The OpenID Foundation's public certification register lists **Huskarl 0.11.3**
for Basic RP, Config RP, Form Post RP and FAPI RP profiles. That certification
is version-specific: it is not a certification claim for this application or
for every later library release. This application uses a narrower confidential
Keycloak code-flow profile and keeps its own negative and real-provider tests.

The earlier OAuth/OpenID/biscuit chain required the unmaintained `chrono`
dependency covered by
[RUSTSEC-2026-0543](https://rustsec.org/advisories/RUSTSEC-2026-0543.html).
`openidconnect` 4.1 also resolves the older RSA line affected by
[RUSTSEC-2023-0071](https://rustsec.org/advisories/RUSTSEC-2023-0071.html).
The selected graph removes those chains and the MPL-licensed Fernet dependency.
Repository advisory policy, license policy and licenses remain unchanged.

All discovery, JWKS and token requests use the adapter's single HTTP client.
The library's optional HTTP, token-cache and refresh owners are not enabled.
Before each request the
adapter requires HTTPS, the exact configured issuer origin and no URL
credentials or fragment. Redirect following, proxies and automatic retries are
disabled. Each code/refresh exchange also has a one-send transport budget, so a
library-level DPoP nonce retry cannot resend a rotating credential. This profile
uses neither DPoP nor PAR and rejects discovery that requires PAR. Connect
timeout is two seconds; the request/body timeout is five
seconds. Requests and streamed response bodies are limited to 64 KiB; at most
16 provider requests are admitted concurrently. Discovery validates the exact
issuer and S256/RS256 support before fetching its same-origin JWKS, limited to
32 keys. Rustls uses a client-local ring provider, normal WebPKI roots and an
optional explicit fixture root. Certificate validation is never disabled.

The verifier snapshot is immutable for a started resource. A new signing key
ID fails closed until resource/application restart loads its JWKS. Doctor
checks current discovery/JWKS without replacing the live snapshot. This is a
bounded reference profile, not a claim of transparent provider-key rollover.

Primary API references:

- [Huskarl 0.11.11](https://docs.rs/huskarl/0.11.11/huskarl/)
- [Huskarl native verifier 0.11.4](https://docs.rs/huskarl-crypto-native/0.11.4/huskarl_crypto_native/)
- [OpenID Foundation certification register](https://openid.net/certification/certified-openid-connect-implementations/)
- [Cookie PrivateJar](https://docs.rs/cookie/0.18.4/cookie/struct.PrivateJar.html)
- [OIDC Core token validation and refresh](https://openid.net/specs/openid-connect-core-1_0.html)

## Session authorities and transaction boundaries

`tower-sessions` and its SQLx PostgreSQL store own the browser record format.
The secure, HTTP-only, host-only `__Host-apikit-session` cookie contains that
store's random opaque ID. The public UUID in session-management responses is a
different identifier and grants no authentication capability. Cookies use
`Path=/` and `SameSite=Lax`. Unsafe operations require both the exact configured
Origin and the session's random synchronizer token in `X-CSRF-Token`.

An expiring, one-time database challenge binds state to the browser record.
Huskarl's pending-flow state and server-side refresh credentials are protected
using the established `cookie::PrivateJar` mechanism. That library owns its
authenticated encryption, nonce generation and HKDF key expansion. Separate
cookie names authenticate the challenge and credential purposes. These private
values remain in PostgreSQL; they are never sent as browser cookies. The
enclosing application obtains 32 random bytes, encoded as padded URL-safe
base64 in the existing `session_key_base64` setting, through its existing secret
provider. The stored value is prefixed with `cookie-private-v1:` to identify the
persisted representation; the remaining ciphertext is the library's unchanged
format. There is no application cryptographic primitive or encryption envelope.

Unrecognized formats, old Fernet records, wrong keys and tampered records fail
closed and require a new login. No automatic migration or fallback decoder
deletes or changes persisted in-flight/uncertain outcomes or refresh fences.
Challenge deletion is acknowledged before authorization-code exchange; callback
creates a fresh browser ID after library verification.

Authoritative session rows contain local ownership, expiry, revocation and
refresh generation. Every authentication checks those rows and current
membership. Handlers recheck authority in the short SQL transaction that owns
their work. `authorize_connection` lets each application hold this same check
through its profile mutation and transactional outbox staging. Membership locks
prevent a concurrent entitlement removal from being skipped between check and
mutation. Session-set mutations serialize briefly per local user/tenant; no
provider I/O occurs while those locks or SQL transactions are held.

Refresh commits an in-flight attempt and increments its generation **before**
contacting Keycloak. Only that attempt can publish the successor credential.
Another local request sees the live attempt and receives conflict rather than
independently sending the old credential. Logout and revocation permanently
advance the fence and clear stored credentials, so late results cannot revive
the session. Only the provider's OAuth `invalid_grant` response confirms grant
rejection and records revocation. Other provider errors (including
`temporarily_unavailable` and `server_error`), uncertain HTTP, invalid rotated
responses or incomplete exchange record an uncertain outcome
and require a new login. No old-credential retry is scheduled. An acknowledged
new database credential is recovery evidence if a final commit acknowledgment
was lost; HTTP and SQL are not described as one atomic transaction.

A request-scoped in-memory witness distinguishes a currently running refresh
from an abandoned one. Clones of a started service share that witness; another
process does not. A different process therefore rejects an in-flight session
until its owner commits. After owner death/restart it remains rejected and is
never reclaimed for retry. PostgreSQL still provides cross-process fencing;
this design deliberately has conservative availability during a live refresh
handled by a different process. It does not claim distributed owner-liveness
recognition.

Logout revokes the local application session and clears its cookie. Provider
SSO logout is **not requested**, and each application reports that separate
outcome explicitly. REST revocation says nothing about an already-open stream.

## Bounds and lifecycle

Migration is an explicit fixture/deployment command. Startup checks existing
tables and discovery; it never auto-migrates. The caller provides the only
`PgPool`, the existing operation deadline/cancellation and supervised cleanup.
SQL statements use 4.5-second statement and 1.5-second lock timeouts, bounded by
the caller's potentially shorter original deadline.

Database admission limits are 10,000 challenge rows, 10,000 authoritative
session rows, 20 live sessions per user/tenant and 20,000 native browser records.
The native-store insert trigger includes short-lived orphan records in its
bound. Provider-response body limits also bound encrypted credential input.
Cleanup accepts a batch size from 1 to 256, removes expired challenges/browser
records, and retains expired authoritative outcome rows for seven days before
bounded deletion. A deleted expired row never makes its random ID or upstream
refresh credential reusable. Closed/explicitly uncertain credentials are
cleared immediately; encrypted abandoned in-flight credentials remain
unusable until retention cleanup. The application supervisor owns all cleanup
and shutdown work.

Runtime assertions belong to the shared isolated acceptance driver under
`../scripts`; this document describes the design and limits, not an execution
result. Consult the exact-candidate acceptance report for observed outcomes.
