# Changelog

## 0.2.0 (pre-alpha; local build and tests verified 2026-12-09; remote CI passed on 8e11dc5)

- Bounded startup waves and deterministic sibling rollback; on-demand health and dependency propagation.
- Shared policy profiles, validated path/query, bounded offset pagination, cooperative task supervisor, opt-in stage traces.
- OpenAPI 3.1 metadata/explicit schemas, operation IDs and application version/deprecation.
- Optional SQLx PostgreSQL/SQLite, Moka cache, reqwest HTTP client.
- CLI inferred status, JSON pointer assertions, duration threshold, loopback HTTP, trace/health/openapi, versioned JSON, separate transport failure exit.
- Base/all-feature CI and isolated PostgreSQL integration job; expanded failure and integration tests.
- Public Endpoint metadata and JSON reports expanded, readiness/doctor semantics changed. Cargo.lock is committed; no verified benchmark yet.


## 0.1.0 (unverified seed)

- Workspace, resource graph and registry, managed HTTP runtime, validation, policy hook and request budgets.
- CLI launcher and embedded in-process smoke runner, example and initial test sources.
- Comprehensive roadmap, ADRs, security/testing boundaries and Linux/Windows CI.
- No compiled/tested release yet. No registry publication. SQL/cache/macros/OpenAPI/advanced lifecycle and live tests are planned.
