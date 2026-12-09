# Security and operational boundaries

## Seed behavior

- Explicit `Access` declaration per route. Protected routes require a configured `Authorizer`; missing provider rejects configuration, not just requests. Actual verification, principal construction, tenant and resource permission checks must be implemented by the app. The demo is public and in-memory, not a production authentication example.
- Bound handler concurrency, input body size, handler time and CLI capture size/time. Do not advertise these as total connection, process RAM or stream limits. No TLS in the example; bind to loopback by default. Terminate TLS via a trusted proxy until a reviewed server TLS adapter exists.
- Controlled `ApiError` messages use RFC 9457-compatible fields. Never interpolate raw provider errors, passwords, tokens, PII, SQL parameters or stack traces into public errors. No CORS policy is enabled by default. Headers/query values and bodies are not logged by request middleware.
- CLI `test --all` skips protected positive cases without credentials and skips unsafe writes absent both explicit opt-ins. It returns an incomplete exit code if any case is skipped. Test data isolation is an application contract, not OS isolation. A GET handler must be side-effect free. Do not run tests with production dependencies. `call` prints the response body; do not send secrets to CI logs. Read-only calls may still have external side effects if the handler violates HTTP semantics.
- No live network endpoint scanner, arbitrary remote-target testing, credential guessing, retry of arbitrary POSTs or default public caching. Future live mode must require an explicit user-owned/authorized base URL, safe defaults, limited requests and no uncontrolled redirects.

## Pre-production gates

1. Verify compilation and CI, lock dependencies, scan dependency advisories/license inventory, document supported Rust version.
2. Negative access tests for every protected endpoint, identity verification, authorization at object and tenant level, and non-disclosure of secrets.
3. Check request size/time/concurrency limits, slow clients, streams, queue/fan-out, pool exhaustion, graceful stop and failed startup rollback.
4. HTTP semantics: safe/idempotent methods, correct status and headers; schema validation; no response cache without explicit privacy and invalidation policy.
5. Real TLS, network/proxy, auth provider and DB tests. Audit logs must be scoped, redacted and bound to retention/access policy.
6. Threat model, security review and documented incident/disclosure process before any stable public release.

Standards to follow: RFC 9110 HTTP semantics, RFC 9111 caching, RFC 9457 problem details, OWASP API Security Top 10, OpenAPI specification. Dependencies supply crypto/transport implementations; never hand-roll cryptography.

## 0.2 amendment

- PostgreSQL adapter forces VerifyFull for TCP by default; explicit unencrypted test opt-out is only for disposable isolated DBs. SQLx driver URLs/config remain sensitive, never put them in diagnostic output. Unix sockets have separate trust semantics. No auto-migration.
- Moka cache is explicitly application data, not automatic response caching. Callers own principal/tenant scoping, authorization and invalidation; byte weights are not hard RSS limits. Raw outbound HTTP client does not automatically enforce app-specific destination/response limits; configure these in application.
- Trace captures static stage/outcome labels, not input payloads. App-provided stage names must not contain secrets. Real HTTP CLI tests use ephemeral loopback, proxies and redirects disabled, bounded payload and timeout.
- OpenAPI export is a registered metadata subset, not complete authorization/schema proof. A missing `security` definition does not imply an endpoint is public; inspect `x-apikit-access`.
