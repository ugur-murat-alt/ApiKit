# Security and operational boundaries

## Current behavior

- Explicit `Access` declaration per route. Protected routes require a configured `Authorizer`; missing provider rejects configuration, not just requests. Actual verification, principal construction, tenant and resource permission checks must be implemented by the app. The demo is public and in-memory, not a production authentication example.
- Bound handler concurrency, input body size, handler time and CLI capture size/time. Do not advertise these as total connection, process RAM or stream limits. No TLS in the example; bind to loopback by default. Terminate TLS via a trusted proxy until a reviewed server TLS adapter exists.
- Controlled `ApiError` messages use RFC 9457-compatible fields and request correlation. Unmanaged HTTP/extractor error bodies are replaced with generic safe detail without reading their contents. Never interpolate raw provider errors, passwords, tokens, PII, SQL parameters or stack traces into public errors. No CORS policy is enabled by default. Headers/query values and bodies are not logged by request middleware.
- CLI `test --all` executes registered credential fixtures through the real authorizer and skips protected positive cases without fixtures/credentials and skips unsafe writes absent both explicit opt-ins. It returns an incomplete exit code if any case is skipped. Test data isolation is an application contract, not OS isolation. A GET handler must be side-effect free. Do not run tests with production dependencies. `call` prints a bounded response body with resolved-secret/common-field redaction; application-specific sensitive data can still appear, so fixtures and CI logs require appropriate handling. Read-only calls may still have external side effects if the handler violates HTTP semantics.
- No live network endpoint scanner, arbitrary remote-target testing, credential guessing, retry of arbitrary POSTs or default public caching. Future live mode must require an explicit user-owned/authorized base URL, safe defaults, limited requests and no uncontrolled redirects.

## Pre-production gates

1. Verify compilation and CI, lock dependencies, scan dependency advisories/license inventory, document supported Rust version.
2. Negative access tests for every protected endpoint, identity verification, authorization at object and tenant level, and non-disclosure of secrets.
3. Check request size/time/concurrency limits, slow clients, streams, queue/fan-out, pool exhaustion, graceful stop and failed startup rollback.
4. HTTP semantics: safe/idempotent methods, correct status and headers; schema validation; no response cache without explicit privacy and invalidation policy.
5. Real TLS, network/proxy, auth provider and DB tests. Audit logs must be scoped, redacted and bound to retention/access policy.
6. Threat model, security review and documented incident/disclosure process before any stable public release.

Standards to follow: RFC 9110 HTTP semantics, RFC 9111 caching, RFC 9457 problem details, OWASP API Security Top 10, OpenAPI specification. Dependencies supply crypto/transport implementations; never hand-roll cryptography.

## HTTP policy and cancellation amendment

- Limits follow application > named profile > endpoint precedence and are checked before resource startup. Unknown profiles, access mismatches, zero limits and overrides that widen their parent are rejected. An absent override inherits the parent; it never disables protection. HEAD uses the GET policy and each method on a shared path retains its own access declaration.
- Global, profile and optional endpoint capacity are acquired without waiting. Saturation yields 503, distinct from a rate-limit quota; no queue or automatic retry is created. Permits are scoped to the active request future and released after rejection, completion, timeout or cancellation.
- Authorization and input/handler execution share one absolute deadline. `RequestCancellation` uses Tokio cancellation tokens, and `RequestContext::run` can bound app-owned dependency futures. Trusted in-process extensions may shorten a deadline or provide a parent cancellation token; HTTP headers do not set either. Cancelled work must cooperate. No promise is made about undoing side effects, stopping blocking code, supervising detached jobs or detecting every network disconnect.
- Rewritten problem responses retain their error HTTP status and meaningful headers, including `Allow`, `WWW-Authenticate` and `Retry-After`; they remove stale body metadata. A managed `ApiError` overridden to 1xx/2xx/3xx becomes a generic 500 rather than disguising a failure as success or a redirect. Its original detail/code are discarded. The `request_id`/`instance` identify the occurrence without embedding request paths, queries or credentials. Incoming request IDs are not trusted as the generated ID.
- `ApiError` detail is application-controlled and must already be safe to disclose. An explicit app `application/problem+json` body is preserved without inspection and remains the app's responsibility. Built-in readiness failure JSON is deliberately preserved as a resource-state representation. Custom non-problem 4xx/5xx bodies now become generic problems; transport failures after headers are outside this contract.
- Tower limits a consumed body and pre-rejects an oversized declared content length. APIKit does not eagerly buffer every request: unknown-length data that a handler never reads cannot produce a size rejection. Custom body consumers must propagate length/read errors safely. Request concurrency/body caps are not response-stream, CPU, connection or process-memory limits.
- Request spans and bounded traces contain static outcomes and route patterns, not raw body/query/header values. Application-added trace labels and logs still require the same redaction discipline. Metrics exporters and distributed trace context are not enabled by this change.

## Optional adapters and lifecycle ownership

- PostgreSQL adapter forces VerifyFull for TCP by default; explicit unencrypted test opt-out is only for disposable isolated DBs. SQLx driver URLs/config remain sensitive, never put them in diagnostic output. Unix sockets have separate trust semantics. No auto-migration.
- Moka cache is explicitly application data, not automatic response caching. Callers own principal/tenant scoping, authorization and invalidation; byte weights are not hard RSS limits. Raw outbound HTTP client does not automatically enforce app-specific destination/response limits; configure these in application.
- Trace captures static stage/outcome labels, not input payloads. App-provided stage names must not contain secrets. Real HTTP CLI tests use ephemeral loopback, proxies and redirects disabled, bounded payload and timeout.
- OpenAPI export is a registered metadata subset, not complete authorization/schema proof. A missing `security` definition does not imply an endpoint is public; inspect `x-apikit-access`.

- Core startup handoff, facade lifetime and CLI loopback task lifetime retain one cleanup owner. Cancelling a wait does not authorize stopping resources beneath an active handler; the connection retains the application until work is dropped. Explicit shutdown returns failures; abandoned cleanup can only log them. All async cleanup requires a live Tokio runtime.
- Core startup/cleanup budgets do not bound total server drain or undo committed database effects. Raw RunningResources direct drop still requires an explicit cleanup owner, and detached application tasks remain the application's responsibility.
- CLI schemas are offline; environment names, not plaintext sensitive header values, are registered. Unsupported schema references fail configuration rather than fetching network/filesystem content.

## Configuration, secrets and resilience amendment (ADR 0008)

- Select dev/test/prod explicitly. Invalid profile, unreadable configured file, unknown fields, malformed environment overrides and invalid final limits fail closed. The config file is bounded and read explicitly; profile/map overrides replace maps wholesale. Do not place actual credentials in config files, aliases, dependency labels or environment-override JSON. Environment secret references are not automatically inferred from arbitrary strings.
- SecretValue deliberately has no Serialize, Clone or plaintext Debug/Display; its owned buffer is zeroized on drop using zeroize. This does not wipe OS environment, driver buffers, copies, memory snapshots or logs. SecretRef Debug masks the provider/key. Provider and configuration errors carry safe categories without raw values. Explicit redact_secrets masks known literal values in already-bounded diagnostic strings only; it is not a general sensitive-data filter and does not protect transformed values or arbitrary app logs. Use static diagnostics and never pass secrets to user-visible errors.
- Retry is disabled by default and never inferred from a route or driver. Only an explicit Repeatable assertion allows bounded retries for classified transient errors/attempt timeout. Deadline/cancellation, saturation, permanent error and open-circuit rejection do not retry. Timeouts cannot prove that external writes were not committed. Bulkheads do not enforce RSS or external driver pool limits. No implicit degraded-mode bypass, credential rotation, remote provider or production-write replay.

## Optional traffic policies (ADR 0012)

- TrustedScope is a bounded application assertion created after verification,
  not a verifier. No Deserialize/header/IP/proxy fallback exists. Integrate the
  final verified Principal Context before managed dispatch; preserve issuer and
  tenant membership boundaries and reauthorize every cache hit/replay/304.
- Namespaces and policy dimensions come from static configuration. New
  coordination keys fail closed at capacity; live records are not evicted. Global
  ingress quota counts denied credentials; scoped quotas run after authorization.
  429 includes no-store and a conservative Retry-After; backend failure is not a
  quota reset or permission to continue.
- Pending and uncertain idempotency evidence never expires automatically.
  Completion TTL defines a finite replay window, not exactly-once execution.
  Timeout/cancellation/storage acknowledgement loss never proves rollback and
  never authorizes a retry. Fenced reconciliation is an administrative operation
  requiring authoritative business evidence; do not expose it using only a
  client-supplied idempotency key. Local restart or remote persistence loss needs
  an application-specific recovery policy.
- Redis coordination requires namespace ACL ownership and explicit noeviction
  deployment attestation; the adapter does not reconfigure servers. Ordinary
  operations fail closed when the initialized namespace marker disappears or a
  live admission member loses its value.
  Persistence/failover is not atomic with external business effects. Isolated CI
  tests only delete their own randomized keys and never flush the service.
- HTTP cache is opt-in and scoped; protected routes cannot select public cache.
  Public authenticated/scoped and cookie requests bypass with private/no-store;
  unknown Vary, no-cache/no-store, Set-Cookie and streaming representations are not
  stored. Set-Cookie responses also force private/no-store downstream, preserving
  the cookie and no-transform directive. Only fresh complete representations can generate cached 304/HEAD.
  Tenant scope requires that all authorized tenant members may share the result.
  CacheAside invalidation is exact and instance-local; failed invalidation cannot
  trigger repetition of the completed write. See [TRAFFIC](TRAFFIC.md).
