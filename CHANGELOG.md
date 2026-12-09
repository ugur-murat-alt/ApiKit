# Changelog

## Unreleased: core lifecycle and supervisor hardening

- Cancellation-safe startup coordination and result delivery; global startup
  and shutdown/rollback budgets, deterministic sibling cleanup and panic isolation.
- Separate bounded lifecycle snapshots/reasons, preserved failure evidence,
  serialized opt-in in-place recovery with health verification and terminal-state protection.
- Named task ownership/IDs, bounded completion details with visible eviction,
  task deadlines, child cancellation scope, opt-in sibling cancellation and
  resumable absolute-deadline shutdown.
- Failure/cancellation/deadline regressions; Cargo-generated workspace lockfile
  and independent Linux/Windows core tests, strict Clippy and formatting CI.
- Existing entry points retained; new public error variants, TaskReport fields,
  maximum task capacity and default global resource budgets affect compatibility.
  Wider P0 gates and facade/CLI adoption remain open; see VERIFICATION.md.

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
