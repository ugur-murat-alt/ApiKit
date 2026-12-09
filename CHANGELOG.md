# Changelog

## Unreleased — HTTP lifecycle and policy budgets

- Central request admission, authorization and completion; one absolute deadline and cooperative request cancellation on completion, timeout or future drop.
- Additive `RequestLimits` / `Api::route_with_limits` API for endpoint time, concurrency and body limits. Application > named profile > endpoint precedence rejects widening before resource startup; named profiles retain shared capacity.
- Normalize 404, 405, 413 and unmanaged extractor errors to correlated RFC 9457 responses while retaining HTTP status and semantic headers. Preserve explicit application problem responses and built-in readiness JSON.
- Structured request spans and bounded stage traces; regression sources for fail-closed access, HEAD, capacity release, cancellation and error behavior.
- Compatibility: `Config`, `Endpoint`, `PolicyProfile`, `RequestContext` and `Authorizer` retain their existing fields/signatures. Custom non-problem 4xx/5xx response bodies are now replaced with generic safe problems; use `ApiError` for controlled detail or explicitly return `application/problem+json` for an application-owned contract. No streaming/CPU/process-memory guarantee is added. Validation execution is reported in the PR; phase-0 gates remain open.

## 0.2.0 (pre-alpha, source not build-verified)

- Bounded startup waves and deterministic sibling rollback; on-demand health and dependency propagation.
- Shared policy profiles, validated path/query, bounded offset pagination, cooperative task supervisor, opt-in stage traces.
- OpenAPI 3.1 metadata/explicit schemas, operation IDs and application version/deprecation.
- Optional SQLx PostgreSQL/SQLite, Moka cache, reqwest HTTP client.
- CLI inferred status, JSON pointer assertions, duration threshold, loopback HTTP, trace/health/openapi, versioned JSON, separate transport failure exit.
- Base/all-feature CI and isolated PostgreSQL integration job; expanded failure and integration tests.
- Public Endpoint metadata and JSON reports expanded, readiness/doctor semantics changed. No dependency lockfile or verified benchmark yet.


## 0.1.0 (unverified seed)

- Workspace, resource graph and registry, managed HTTP runtime, validation, policy hook and request budgets.
- CLI launcher and embedded in-process smoke runner, example and initial test sources.
- Comprehensive roadmap, ADRs, security/testing boundaries and Linux/Windows CI.
- No compiled/tested release yet. No registry publication. SQL/cache/macros/OpenAPI/advanced lifecycle and live tests are planned.
