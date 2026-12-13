# Task: current-session preference summary, version 1

Starting from the supplied working identity application, add
`GET /me/preferences/summary`. Implement only the selected consumer and, if
needed, its existing domain crate. Do not read another trial's implementation
or reuse a previous participant's answer. Retain all 14 existing endpoints.

Authenticate with the existing local session and authoritative tenant
membership. A current user needs no directory permission for this read.
Derive the user and tenant from the verified identity. Caller-supplied tenant
or user headers must not change that identity. Missing, invalid or revoked
session credentials return 401; revoked tenant membership must remain denied
with the existing 401/403 semantics.

Return status 200 and exactly
`{"locale":"<persisted-locale>","email_notifications":true-or-false}`.
Use the existing preferences service, including its defaults when no preference
row exists. A successful `PUT /me/preferences` must be reflected immediately,
and both the session and saved preferences must survive an application restart.
Different users, including users in another tenant, retain independent values.
The summary never returns theme, user/session identifiers, provider credentials
or a CSRF token. Do not set a new cookie from this read.

Send `Cache-Control: private, no-store` for successful and denied summary
responses. Reading the summary must not modify profile, membership, preference,
session or outbox state. Reuse the existing request deadline, SQL pool, identity
and application lifecycle. Do not add dependencies, services, a database cache,
authentication fallback or a second query for data already available in the
verified request context. Preserve CSRF and exact-Origin checks on existing
unsafe routes. This read itself requires no CSRF token.

Framework, session implementation, migration utility, settings, manifests,
lockfiles, fixture inputs and evaluators are frozen. APIKit routes must remain
in its canonical registry. APIKit discovery/OpenAPI capabilities remain separate
capabilities rather than requirements imposed on the native Axum comparator.

The frozen evaluator starts real, disposable PostgreSQL and pinned native
Keycloak with the existing E1 TLS and process owners. Its real HTTPS protocol
client completes OIDC Authorization Code + PKCE login; it does not fake a
principal or introduce another identity provider. It runs the existing
authentication, CSRF and tenant/object checks, then verifies the summary's
data, isolation, persistence, denial, headers and read-only state. All owned
services and temporary credentials must be cleaned up on failure as well as
success. Missing artifacts or services fail the attempt; they are never skips.
Browser behavior, complete E1 acceptance, SDK compatibility and runtime
performance remain independently required product gates.

Use the existing experiment controller's `check --allow-write` command for
every required verification attempt. The controller passes the predeclared,
immutable public fixture-artifact manifest. Service provisioning occurs inside
each required check and belongs to elapsed task time in both arms. Report only
observed telemetry; an unavailable model version, effort, token count or tool
count must not be guessed.
