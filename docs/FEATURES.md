# Feature inventory

`Seed`: implemented source, not build-verified. `Partial`: seed subset, listed gap. `Planned`: roadmap only. All names are working names; do not invent a crate or command merely because it appears here.

| Area | Status | Current behavior / remaining work |
|---|---|---|
| HTTP runtime (Axum/Tower/Tokio) | Partial | Central managed GET/POST/PUT/PATCH/DELETE lifecycle; HEAD follows GET access/budget; normalized protocol errors; no streaming SLA |
| Resource DAG / Registry | Partial | Bounded parallel waves, required/optional, typed registry, sibling rollback, reverse stop, on-demand probes; cancellation of entire startup and active recovery pending |
| Request lifecycle | Partial | ID, one absolute deadline, cooperative cancellation on completion/timeout/future drop, ordered admission/auth/extraction/response stages; stream and transport cancellation guarantees pending |
| Error handling | Partial | Correlated RFC 9457 ApiError and normalized 404/405/413/raw extractor errors; semantic headers preserved; explicit app problem responses and readiness JSON retained; transport errors after response headers out of scope |
| Validation | Partial | Explicit `Validate`, `ValidatedJson/Query/Path`; derive and schema validation pending |
| Auth / authorization | Partial | Explicit access, missing-provider/profile-access rejection, authorizer within request deadline, per-method/HEAD enforcement; no built-in provider, principal or object-level policy yet |
| Policy profiles, API version/deprecation | Partial | Named shared capacity/deadline/access profiles; typed endpoint limits with application > profile > endpoint precedence and widening rejection; full resolved policy export and route versioning pending |
| Configuration/secret provider | Partial | Programmatic bounded `Config`; env/file profiles, secret provider pending |
| Resource budget | Partial | No handler waiting queue; global/shared-profile/per-endpoint admission, absolute deadline/body cap, permit release on exits; per-dependency/CPU/stream/drain limits pending |
| Health manager | Partial | On-demand bounded probes, dependency propagation, required/optional readiness, explicit unprobed status; polling/hysteresis/restart pending |
| Task supervisor | Partial | Owned bounded JoinSet, cancellation, drain, abort and counts; global integration/restart policy pending |
| Resilience | Planned | Retry/circuit/bulkhead/jitter/deadline/degrade |
| Macros | Planned | Endpoint/model/validation macros, compile diagnostics |
| OpenAPI / compatibility | Partial | OpenAPI 3.1 registered metadata with explicit JSON schemas, path parameters, operation ID, deprecation; derive/security schemes/full validation/compatibility pending |
| SQLx | Partial | Opt-in PostgreSQL/SQLite native pools, lifecycle, health, bounds, PostgreSQL VerifyFull default; MySQL/migration/transaction utilities pending |
| HTTP cache | Planned | RFC 9111, ETag, Vary, 304 |
| Memory cache | Seed | Optional Moka TTL/TTI, weighted capacity, size limits, explicit get/load/invalidate; distributed/HTTP cache and freshness policy pending |
| Distributed cache | Planned | Redis/Valkey, namespaces, invalidation, L1/L2 |
| HTTP client | Partial | Optional managed reqwest/rustls, timeout, no automatic redirects/proxy, idle-pool limit; app-controlled egress, body limits and active concurrency pending |
| Rate limiting | Planned | Local/distributed, per-key budgets |
| Idempotency | Planned | Explicit scoped storage/claim/replay |
| Pagination/filtering/sorting | Partial | Bounded offset pagination and overfetch; cursor/filter/sort pending |
| Observability | Partial | Request span and terminal outcome, correlated errors, bounded in-process stage capture including rejection/cancellation; metrics, exporters and distributed context pending |
| Audit trail | Planned | Actor/action/outcome, redaction |
| CLI / in-process call and smoke test | Seed | routes/check/doctor/health/openapi/call/trace/test/serve, JSON pointer assertions, duration threshold, inferred status, report version, exit codes, write opt-in |
| Local/live/watch/changed/trace test modes | Partial | Local ephemeral real HTTP and opt-in in-process trace; external live/watch/changed/auth fixture pending |
| CLI generator/build/bench/migrate/health | Planned | Explicit subcommands and safety gates |
| Test harness/fault simulation | Partial | Rust tests, loopback mode, SQLite and PostgreSQL service checks, smoke fixtures; per-case isolation, schema checks and injection pending |
| SDK generation | Planned | Existing generator integration |
| WebSocket/SSE/gRPC | Planned | Transport-specific resource constraints |
| Jobs/events/outbox/webhooks/storage | Planned | Optional adapters; explicit delivery guarantees |
| Plugin interface | Planned | Compile-time Rust registration first |

## Workspace boundary

Current: `apikit-core`, `apikit`, `apikit-cli`, `quickstart` example. Prefer modules before crates; split only when feature isolation, compile-time macros, public API or ownership warrants it. Candidate future crates: `apikit-macros`, `apikit-openapi`, `apikit-testing`, `apikit-sqlx`, `apikit-cache`, `apikit-auth`, `apikit-observability`, `apikit-client`. Never add empty crates merely to match the roadmap.
