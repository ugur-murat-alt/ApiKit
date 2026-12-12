# Security and operational boundaries

[Disclosure/support policy](../SECURITY.md), [threat model and source review](THREAT-MODEL.md),
[release policy](RELEASE-POLICY.md), [dependency policy](SUPPLY-CHAIN.md) and
[ADR 0018](adr/0018-security-release-stability.md) describe the current security
and release baseline. Exact candidate CI outcomes are in VERIFICATION; none of
these documents certifies a production deployment.

## Current behavior

- Explicit `Access` declaration per route. Protected routes require a configured `Authenticator` or legacy `Authorizer`; missing provider rejects configuration. Optional API-key/JWT/OIDC adapters establish the shared verified PrincipalContext; typed tenant/resource/owner policies require explicit registration or authoritative domain evaluation. A legacy Authorizer alone does not produce this context. The demo is public and in-memory, not a production authentication example.
- Bound handler concurrency, input body size, handler time and CLI capture size/time. Do not advertise these as total connection, process RAM or stream limits. No TLS in the example; bind to loopback by default. Terminate TLS via a trusted proxy until a reviewed server TLS adapter exists.
- Controlled `ApiError` messages use RFC 9457-compatible fields and request correlation. Unmanaged HTTP/extractor error bodies are replaced with generic safe detail without reading their contents. Never interpolate raw provider errors, passwords, tokens, PII, SQL parameters or stack traces into public errors. No CORS policy is enabled by default. Headers/query values and bodies are not logged by request middleware.
- CLI `test --all` executes registered credential fixtures through the real authorizer and skips protected positive cases without fixtures/credentials and skips unsafe writes absent both explicit opt-ins. It returns an incomplete exit code if any case is skipped. Test data isolation is an application contract, not OS isolation. A GET handler must be side-effect free. Do not run tests with production dependencies. `call` prints a bounded response body with resolved-secret/common-field redaction; application-specific sensitive data can still appear, so fixtures and CI logs require appropriate handling. Read-only calls may still have external side effects if the handler violates HTTP semantics.
- No unbounded live scanner, arbitrary remote-target discovery, credential guessing, retry of arbitrary POSTs or default public caching. The existing live CLI requires a named explicitly authorized target, bounded read-only requests and no redirects/proxies/native retries. Production targets require verified HTTPS; literal-loopback HTTP is available only for explicit development/test targets.

## Pre-production gates

The post-PR-34 [P0–P3 acceptance matrix](PRODUCTION-READINESS.md) identifies
candidate/platform evidence, deployment responsibilities and unresolved blockers.
Owned loopback TLS fixtures do not certify production ingress, identity-provider
rotation, native-service IAM or network ACLs.

1. Verify compilation and CI, lock dependencies, scan dependency advisories/license inventory, document supported Rust version.
2. Negative access tests for every protected endpoint, identity verification, authorization at object and tenant level, and non-disclosure of secrets.
3. Check request size/time/concurrency limits, slow clients, streams, queue/fan-out, pool exhaustion, graceful stop and failed startup rollback.
4. HTTP semantics: safe/idempotent methods, correct status and headers; schema validation; no response cache without explicit privacy and invalidation policy.
5. Real production TLS, network/proxy, auth provider and DB acceptance. Audit logs must be scoped, redacted and bound to retention/access policy.
6. Keep the ADR 0018 threat model, source review and disclosure process current; verify the private reporting channel and resolve release blockers before any stable public release.

External writes retain uncertainty after dispatch: an invalid/lost small-PUT
receipt, lost multipart completion response or lost outbox settlement can follow
a committed effect. Keep the unknown outcome and reconciliation evidence; do
not automatically retry or claim rollback. In-process cleanup owns its writer
and buffer; crash orphan cleanup still requires provider lifecycle policy.
[ADR 0031](adr/0031-production-readiness.md) records the test-proven receipt fix.

Standards to follow: RFC 9110 HTTP semantics, RFC 9111 caching, RFC 9457 problem details, OWASP API Security Top 10, OpenAPI specification. Dependencies supply crypto/transport implementations; never hand-roll cryptography.

## HTTP policy and cancellation amendment

- Limits follow application > named profile > endpoint precedence and are checked before resource startup. Unknown profiles, access mismatches, zero limits and overrides that widen their parent are rejected. An absent override inherits the parent; it never disables protection. HEAD uses the GET policy and each method on a shared path retains its own access declaration.
- Global, profile and optional endpoint capacity are acquired without waiting. Saturation yields 503, distinct from a rate-limit quota; no queue or automatic retry is created. Permits are scoped to the active request future and released after rejection or terminal response-body EOF/error/drop, timeout or cancellation.
- Authorization and input/handler execution share one absolute deadline. `RequestCancellation` uses Tokio cancellation tokens, and `RequestContext::run` can bound app-owned dependency futures. Trusted in-process extensions may shorten a deadline or provide a parent cancellation token; HTTP headers do not set either. Cancelled work must cooperate. No promise is made about undoing side effects, stopping blocking code, supervising detached jobs or detecting every network disconnect.
- Rewritten problem responses retain their error HTTP status and meaningful headers, including `Allow`, `WWW-Authenticate` and `Retry-After`; they remove stale body metadata. A managed `ApiError` overridden to 1xx/2xx/3xx becomes a generic 500 rather than disguising a failure as success or a redirect. Its original detail/code are discarded. The `request_id`/`instance` identify the occurrence without embedding request paths, queries or credentials. Incoming request IDs are not trusted as the generated ID.
- `ApiError` detail is application-controlled and must already be safe to disclose. An explicit app `application/problem+json` body is preserved without inspection and remains the app's responsibility. Built-in readiness failure JSON is deliberately preserved as a resource-state representation. Custom non-problem 4xx/5xx bodies now become generic problems; transport failures after headers are outside this contract.
- Tower limits a consumed body and pre-rejects an oversized declared content length. APIKit does not eagerly buffer every request: unknown-length data that a handler never reads cannot produce a size rejection. Custom body consumers must propagate length/read errors safely. Request concurrency/body caps are not response-stream, CPU, connection or process-memory limits.
- Request spans and bounded traces contain static outcomes and route patterns, not raw body/query/header values. Application-added trace labels and logs still require the same redaction discipline. Metrics exporters and distributed trace context are not enabled by this change.

## Optional adapters and lifecycle ownership

- PostgreSQL adapter forces VerifyFull for TCP by default; explicit unencrypted test opt-out is only for disposable isolated DBs. SQLx driver URLs/config remain sensitive, never put them in diagnostic output. Unix sockets have separate trust semantics. No auto-migration.
- Moka cache is explicitly application data, not automatic response caching. Callers own principal/tenant scoping, authorization and invalidation; byte weights are not hard RSS limits. Raw outbound HTTP client does not automatically enforce app-specific destination/response limits; configure these in application.
- Trace captures static stage/outcome labels, not input payloads. App-provided stage names must not contain secrets. Real HTTP CLI tests use ephemeral loopback, proxies and redirects disabled, bounded payload and timeout.
- OpenAPI is a registered metadata subset, not complete authorization/schema proof. With an Authenticator, security metadata derives from the actual verifier and incompatible explicit declarations fail configuration. Legacy authorizers may remain unspecified; absence of `security` is not proof of public access. Inspect `x-apikit-access` and `x-apikit-verified-principal`.

- Core startup handoff, facade lifetime and CLI loopback task lifetime retain one cleanup owner. Cancelling a wait does not authorize stopping resources beneath an active handler; the connection retains the application until work is dropped. Explicit shutdown returns failures; abandoned cleanup can only log them. All async cleanup requires a live Tokio runtime.
- Core startup/cleanup budgets do not bound total server drain or undo committed database effects. Raw RunningResources direct drop still requires an explicit cleanup owner, and detached application tasks remain the application's responsibility.
- CLI schemas are offline; environment names, not plaintext sensitive header values, are registered. Unsupported schema references fail configuration rather than fetching network/filesystem content.

## Configuration, secrets and resilience amendment (ADR 0008)

- Select dev/test/prod explicitly. Invalid profile, unreadable configured file, unknown fields, malformed environment overrides and invalid final limits fail closed. The config file is bounded and read explicitly; profile/map overrides replace maps wholesale. Do not place actual credentials in config files, aliases, dependency labels or environment-override JSON. Environment secret references are not automatically inferred from arbitrary strings.
- SecretValue deliberately has no Serialize, Clone or plaintext Debug/Display; its owned buffer is zeroized on drop using zeroize. This does not wipe OS environment, driver buffers, copies, memory snapshots or logs. SecretRef Debug masks the provider/key. Provider and configuration errors carry safe categories without raw values. Explicit redact_secrets masks known literal values in already-bounded diagnostic strings only; it is not a general sensitive-data filter and does not protect transformed values or arbitrary app logs. Use static diagnostics and never pass secrets to user-visible errors.
- Retry is disabled by default and never inferred from a route or driver. Only an explicit Repeatable assertion allows bounded retries for classified transient errors/attempt timeout. Deadline/cancellation, saturation, permanent error and open-circuit rejection do not retry. Timeouts cannot prove that external writes were not committed. Bulkheads do not enforce RSS or external driver pool limits. No implicit degraded-mode bypass, credential rotation, remote provider or production-write replay.

## Verified authentication amendment (ADR 0011)

- Never derive identity or tenant membership from unverified HTTP headers/decoded JWTs. Managed ingress removes existing principal extensions and, when an Authenticator is configured, previous TrustedScope on every route. Only configured trusted verification installs a principal; public/legacy-only routes have none. The public trusted-verifier constructor validates shape, not cryptographic proof.
- Pin JWT issuer, API audience and asymmetric algorithm/key type; require expiration and a deliberate access-token discriminator. Validate key material with the crypto provider before publishing a JWKS snapshot. No signing service, symmetric JWT mode, token-directed key retrieval or implicit role/scope escalation.
- OIDC uses pinned HTTPS discovery and same-origin JWKS unless administrator configuration adds an origin; no redirects/proxies or caller credential forwarding. Documents/keys, refresh concurrency, TTL/cooldown and caller budgets are bounded. Expired snapshots fail closed. In-date keys retain their configured lifetime; this is not instant revocation.
- API-key references resolve through SecretProvider under the same deadline, with server-controlled identity and high-entropy key requirements. Duplicate matching material/provider failure fails closed. Errors/Debug do not expose credentials or principal values.
- CORS stays disabled until configured. Only exact origins/methods/headers and explicit credential opt-in are supported. CORS does not enforce auth, tenant isolation or CSRF defenses. Real production issuer/TLS tests, dependency/security audits and stress acceptance remain open.

Consumer and compatibility contract: [AUTHENTICATION.md](AUTHENTICATION.md).
## Observability, audit and outbound amendment (ADR 0013)

- Metric registration is bounded and deployment-owned. Raw paths/URLs, request/trace IDs, principals, tenant IDs, SQL text, cache keys and errors are excluded from metric labels. Scrape authorization and OpenTelemetry SDK transport/queue/shutdown are application-owned; no server/provider is installed by enabling a feature. Unknown pool waiters are omitted rather than reported as zero.
- W3C context is strictly validated correlation data, never identity or trusted deadline. The runtime generates request IDs and local span IDs. Responses do not echo tracestate/baggage; managed outbound tracestate forwarding needs explicit destination trust. Static labels and typed error categories avoid driver diagnostics.
- Audit identifiers are bounded/opaque and Debug-redacted; default delivery redacts actor/tenant/resource IDs. Preserving identifiers is explicit and does not license credentials/PII as identifiers. Typed records have no free-form payload/error metadata. There is no hidden retry/logging fallback or storage success claim; a timeout may leave persistence unknown. The sink owns access isolation, retention, integrity and durability.
- Managed outbound egress uses finite exact HTTPS origins and conservative public-address filtering, with explicit pinned private-service opt-in. Every followed redirect remains same-origin; credentials cannot move to another origin. Proxy, native retry and decompression are disabled. HTTP/1 exchange permits span response bodies, and request permits span retries/backoff. These are not a hard OS socket/RSS bound. Raw legacy clients retain application-owned policy responsibility.
- Shared OperationContext/ResilienceManager behavior is preserved: no inferred repeatability and no assumption that cancellation reverses a write. Inbound authorization and outbound network policy remain separate. See the [guide](OBSERVABILITY-OUTBOUND.md) for bounds and remaining production-network acceptance.
## Optional traffic policies (ADR 0012)

- TrustedScope is a bounded application assertion created after verification,
  not a verifier. No Deserialize/header/IP/proxy fallback exists. Integrate the
  verified PrincipalContext inside the authentication stage; preserve issuer and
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

## Integrated identity, reuse and trace boundary

Configured authentication is authoritative: no failure falls back to an external scope. Principal-scope keys and verified audit actors use one canonical issuer/subject encoding with an exact separate tenant. Tenant scope intentionally uses the application-wide TenantId; a custom multi-issuer verifier must map unrelated issuer-local tenant values safely. Missing tenants deny scoped traffic. Existing legacy assertions are trusted application code, not transport input.

Cache/replay/304 authorize on every request; expiry is rechecked after dependency waits and before protected response delivery. A late 401, deadline or cancellation does not prove that an earlier mutation rolled back. Uncertain claims remain persistent and namespace migration must not erase evidence without reconciliation. The default OIDC source now uses managed public HTTPS/DNS/egress controls, with explicit custom-source responsibility for private enterprise services. TraceContext inside OperationContext is correlation only and never an authentication/deadline authority. Native CORS preflight remains outside managed request metrics/quotas.

## Security and release-stability amendment (ADR 0018)

- Rust 1.95.0 is the declared source support floor. CI checks minimal facade and
  all-target/all-feature workspace graphs on Linux/Windows; stable runtime,
  independent optional features and strict Clippy remain separate gates.
- cargo-audit checks every committed Rust lock; cargo-deny checks the supported
  target/feature graph, license/source policy and dependency consistency.
  [SUPPLY-CHAIN](SUPPLY-CHAIN.md) records advisory disposition. The CI-discovered
  SQLite issue is addressed by SQLx 0.9.1 and a direct patched SQLite requirement;
  the updated SQLx crypto graph also removes the original RSA exception. A
  documented remediation is not evidence until candidate CI passes.
- Raw JSON CLI input now contributes known sensitive fields to redaction before
  diagnostics. Wire bytes and malformed negative tests are preserved. Unknown
  or transformed secrets and arbitrary application data remain outside this
  bounded known-value/common-field filter.
- Redis/Valkey delegates TLS provider selection to redis-rs/rustls. The standalone
  cache-redis feature retains an explicit provider feature. URL parsing and
  plaintext test resource startup do not install a process-wide provider. An
  application enabling multiple providers or custom-provider must install its
  chosen provider before resources start; the native builder treats ambiguity
  as invalid and panics. An installed application provider is preserved. Removal
  of the deprecated factory call does not migrate the ring graph to post-quantum
  TLS or prove a different crypto provider was tested.
- Provider-ownership/failed-handshake tests use an owned loopback listener. They
  do not replace real certificate-chain, hostname, expiry or production proxy
  acceptance. PostgreSQL VerifyFull/MySQL VerifyIdentity and verified Redis,
  HTTPS/OIDC defaults remain; no insecure certificate verifier was introduced.
- Public Rust, feature, macro, HTTP, CLI and persisted coordination changes follow
  [RELEASE-POLICY](RELEASE-POLICY.md). Rust API and OpenAPI checks complement
  source/behavior review. No merge, license change, tag or package publication is
  performed by this increment.

## Optional gRPC boundary (ADR 0023)

- Native generated Tonic services use the same configured verifier,
  PrincipalContext, authorization policy, resource registry and operation owner.
  Metadata and protobuf tenant/object fields remain untrusted inputs; shared
  domain code checks authoritative resource context. Client timeouts only
  tighten server deadlines. Cancellation does not prove external rollback.
- Per-message codec bounds, finite request/task capacity and bounded producer
  queues complement native HTTP/2 flow control. The request owner extends
  through stream termination; supervised producers stop before resources.
  These controls do not promise process-RSS, blocking-work or distributed quotas.
- Framework outcomes remain categorical gRPC statuses/trailers, without JSON
  problem/body/schema rewriting or automatic HTTP cache/idempotency. Native
  application Status messages/details must already be redacted. Descriptors
  are public contract metadata; never embed credentials or sensitive examples.
- CLI gRPC exchanges contact owned loopback only and require write permission
  plus an isolated factory. They retain existing SecretProvider references and
  cleanup/report semantics. A gRPC OK status is checked independently of HTTP;
  no observed HTTP status is fabricated when native Tonic does not expose it.
- The built-in example uses plaintext HTTP/2. Production TLS/mTLS/proxy trust,
  online revocation and sustained-load acceptance remain separate gates. This
  adapter adds no reflection scanner or arbitrary external test target.
  See [GRPC](GRPC.md) and [ADR 0023](adr/0023-grpc-transport.md).
