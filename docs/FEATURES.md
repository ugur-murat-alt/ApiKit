# Feature inventory

`Implemented` means the stated bounded capability exists. `Partial` means the broader area has the explicit gaps in the last column. `Planned` means roadmap only. Implementation status and CI verification are separate: see [VERIFICATION.md](../VERIFICATION.md) for exact commits and results, and [ROADMAP.md](../ROADMAP.md) for phase acceptance gates. No production-readiness or performance claim follows from this inventory.

| Area | Status | Current behavior | Remaining work / limits |
|---|---|---|---|
| HTTP runtime | Partial | Axum/Tower/Tokio managed GET/POST/PUT/PATCH/DELETE; per-method access/budgets; HEAD follows GET; managed 404/405 fallbacks | Stream/connection/CPU limits and bounded server drain |
| Resource DAG / registry | Partial | Bounded startup waves, immutable typed registry, required/optional behavior, sibling rollback, cancellation-safe result ownership, global startup/shutdown budgets and reverse cleanup | Failed-start handle replacement, automatic recovery policy, stress/soak |
| Resource state / recovery | Partial | Startup evidence retained separately from current state/reason/transition count; explicit opt-in bounded in-place recovery with post-health proof | Event streaming, scheduled retries/backoff, recovery of resources that never started |
| Request lifecycle | Partial | Request ID, one absolute deadline, cooperative cancellation on completion/timeout/future drop, ordered admission/auth/extraction/response stages | Streaming lifetime, complete wire-disconnect detection, detached/blocking-work ownership |
| Error handling | Partial | Correlated RFC 9457 `ApiError`; normalized 404/405/413/raw extractor errors; semantic headers preserved; readiness and explicit app problems retained | App-owned problem validation/redaction and failures after response headers remain outside normalization |
| Validation | Partial | `Validate`, `ValidatedJson/Query/Path`; CLI offline Draft 2020-12 response schemas, JSON-pointer/header/content-type assertions | Derives, complete request/runtime response schema enforcement, external/dynamic schema refs |
| Auth / authorization | Partial | Explicit access, fail-closed missing provider/profile-access checks, deadline-bound authorizer, method/HEAD enforcement; CLI credentials use real middleware | Built-in providers, verified principal context and app-specific object/tenant policies |
| Policy profiles / endpoint limits | Partial | Shared named-profile capacity/deadline/access; typed application → profile → endpoint tightening with widening rejection; route version/deprecation metadata | Full resolved-policy inventory, richer policy tiers and route versioning |
| Configuration / secrets | Partial | Typed JSON settings and explicit dev/test/prod selection; defaults → base → selected profile → allowlisted env; secret references, deadline-bound provider contract, env provider, non-serializable zeroizing values and explicit literal redaction (ADR 0008; new source pending CI) | CLI provider migration, rotation, additional providers, application-specific schemas; no hot reload |
| Resource budgets | Partial | Non-waiting scoped request admission, absolute request deadline/body cap; per-resource and global lifecycle budgets | Opt-in dependency bulkheads now in source; native-pool coordination, CPU/response-stream budgets, server drain and process-RSS bounds |
| Health manager | Partial | On-demand bounded probes, dependency propagation, required/optional readiness, explicit unprobed evidence and terminal-state protection | Polling/hysteresis, whole-probe public deadline, automatic recovery/restart |
| Task supervisor | Partial | Owned named JoinSet tasks, IDs, bounded admission/completion records, visible eviction, failure policy, timeout/panic/abort outcomes and resumable absolute-deadline drain | Whole-app integration, restarts, blocking-work isolation; arbitrary detached work is not discovered |
| Resilience | Partial | Opt-in per-dependency manager; bounded repeatable retry, exponential equal jitter, single half-open probe, generation-safe completion, fail-fast bulkheads, deadline/cancellation, resource-owned close/drain (ADR 0008; new source pending CI) | Automatic adapter adoption, distributed retry budgets, degraded mode, operational stress/soak |
| Macros | Planned | Builder remains canonical | Endpoint/model/validation derives and compile diagnostics |
| OpenAPI / compatibility | Partial | OpenAPI 3.1 inventory, explicit JSON schemas, path parameters, operation IDs, version/deprecation; CLI registered success-schema checks | Derives, status/media schema alternatives, auth schemes, lint/compatibility gates |
| SQLx | Partial | Opt-in native PostgreSQL/SQLite pools, lifecycle/health/bounds; VerifyFull TCP default; disposable service test | MySQL, migrations, transaction helpers and production TLS/failure validation |
| HTTP cache | Planned | No implicit response cache | RFC 9111, ETag/Vary/304, privacy/freshness/invalidation |
| Memory cache | Implemented | Optional Moka TTL/TTI, weighted capacity, bounded values, explicit get/load/invalidate and coalesced loads | Weights are not RSS limits; caller owns tenancy and invalidation; HTTP/distributed cache is separate |
| Distributed cache | Planned | No Redis/Valkey adapter | Namespaces, invalidation, L1/L2 and failure policies |
| HTTP client | Partial | Optional managed native reqwest/rustls client, timeout, disabled automatic redirects/proxy, idle-pool limit | App-controlled egress, active concurrency/response bounds and automatic outbound context propagation |
| Rate limiting | Planned | Capacity shedding is not a rate quota | Bounded per-key local/distributed quotas |
| Idempotency | Planned | No exactly-once guarantee | Explicit scoped atomic claim/replay/storage policies |
| Pagination / filtering / sorting | Partial | Bounded offset pagination and overfetch | Cursor, filtering and sorting helpers |
| Observability | Partial | Request spans/outcomes, correlated errors and bounded in-process stage traces including rejection/cancellation | Metrics, exporters, distributed context and measured performance |
| Audit trail | Planned | Regular logs are not an audit store | Actor/action/outcome, redaction and retention/persistence |
| Embedded CLI / reports | Partial | `routes/check/doctor/health/openapi/call/trace/test/serve`; additive v1 envelopes, stable exits; skipped/empty/unprobed outcomes stay incomplete | Full future command set; human/business-rule correctness is not implied by status/schema checks |
| Fixture / response runner | Partial | Strict fixture v1, env credentials, negative requests through real middleware, per-case factory lifecycles, schema/header/JSON assertions and cleanup evidence | Factory must select disposable resources; legacy `run(Api)` shares resources; transactional and non-resource setup/teardown pending |
| Local / changed / watch modes | Partial | Owned single-connection HTTP/1 loopback; in-process trace; explicit complete changed map with full fallback; serial fresh-build watch | Remote live/TLS/proxy, native file events, compiler-derived map and dependency-aware watch narrowing |
| CLI generator / build / bench / migrate | Planned | Launcher has an internal bounded Cargo build; this is not a standalone `build` command | Standalone tooling and scaffolding commands |
| Test harness / fault simulation | Partial | Deterministic resource/request/CLI failure regressions, SQLite and explicit PostgreSQL service checks | Automatic property/fault generation, transactional fixtures, comprehensive stress/soak |
| SDK generation | Planned | No generated SDK | Existing generator integration and compatibility validation |
| WebSocket / SSE / gRPC | Planned | No stream-specific contract | Transport-specific ownership, quotas and shutdown |
| Jobs / events / outbox / webhooks / storage | Planned | TaskSupervisor is an in-process task owner | Explicit adapter delivery/transaction guarantees |
| Plugin interface | Planned | No runtime plugin loader | Compile-time trait registration first |

## Workspace boundary

Current members: `apikit-core`, `apikit`, `apikit-cli`, and the `quickstart` example. Core stays transport-independent; optional facade adapters use feature flags; CLI is an optional consumer of the same public app/router/lifecycle. Prefer modules before crates. Split only for feature isolation, compile-time macros, public API or clear ownership; do not add empty crates to match future roadmap names.
