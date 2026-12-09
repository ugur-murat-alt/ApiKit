# Architecture

## Layers

```mermaid
flowchart TD
    App[Application: domain, services, DTOs] --> Kit[APIKit: route contracts and policy]
    CLI[CLI embedded in app binary] --> Kit
    Kit --> Req[Request lifecycle and resource budget]
    Kit --> Life[Resource lifecycle and typed registry]
    Kit --> Contract[Contract metadata / planned OpenAPI and macros]
    Life --> Core[apikit-core: graph, traits, registry]
    Life --> Adapters[Optional future SQL/cache/client adapters]
    Req --> Axum[Axum / Tower / Hyper]
    Core --> Tokio[Tokio]
    Axum --> Tokio
```

Core has no Axum dependency. The facade owns HTTP integration. CLI is a separate crate, not required by deployed APIs. The example imports both. Optional SQL/cache adapters are not compiled into this seed at all; future Cargo features must isolate their dependencies. A conventional application can call `Api::build()` then `RunningApi::serve()` without CLI. Keep the ordinary Axum types visible rather than inventing duplicate transport types.

## Resource graph lifecycle

```mermaid
stateDiagram-v2
    [*] --> Registered
    Registered --> Validated
    Validated --> Starting
    Starting --> Ready
    Starting --> Failed
    Starting --> DependencyUnavailable
    Failed --> Rollback: required
    DependencyUnavailable --> Rollback: required
    Failed --> Degraded: optional
    DependencyUnavailable --> Degraded: optional
    Ready --> Stopping
    Stopping --> Stopped
    Stopping --> StopFailed
    Rollback --> Stopping
```

Seed: validate names, missing deps, DAG cycles and nonzero timeouts before I/O. Start in stable topological order; pass only declared dependencies. Resource handles are `Arc<T>` by name with checked downcasts. Required failure aborts startup and shuts down previously started resources; optional failure records degraded state and skips its dependent resources unless they can be explicitly configured without that dependency. A required dependent of a failed optional resource still aborts. Shutdown stops in reverse start order, accumulates failures, and keeps trying the rest. Resource adapters must make start/stop cancellation-safe; dropping a timed-out future cannot undo a network/DB side effect. Resource dependencies must be immutable during a running instance. Never leak raw connection details into reports.

Planned: bounded parallel DAG-level initialization, a supervised health/recovery loop and a state machine with stable reason codes. Drivers own their native connection recovery; central manager coordinates health and policy, not duplicate connection pools. Parallel startup must account for each successfully started adapter even if a sibling fails. Registry updates on recovery need a safe handle replacement protocol; do not add dynamic registry mutation prematurely.

## Request path

The same request coordinator owns admission, authorization, deadline/cancellation and response completion for each Axum method handler and the routing fallbacks. The selected policy/runtime is bound to the method router at construction; `MatchedPath` is used only for sanitized tracing. Axum remains responsible for path/method matching, HEAD, nesting and protocol routing behavior; APIKit does not implement a second router or resolve security policy from URL text. Built-in health routes and unmatched-path/method fallbacks use the application budget; only a matched endpoint adds its profile/endpoint budgets and access checks.

| Stage | Managed behavior |
|---|---|
| Context and policy | Generate a request ID and use the selected method's prevalidated limits. HEAD uses the GET declaration. A missing policy is rejected during configuration, never treated as implicit public access. |
| Admission | Try global, shared-profile and explicit endpoint permits in that order. Reject immediately with 503 when a scope is full; previously acquired permits are released. There is no pending queue. |
| Authorization | Evaluate the declared access before extraction/handler execution. Protected routes require an authorizer at configuration time; errors deny the request. |
| Body and handler | Reuse Tower request-body limits and Axum extractors. Authorization, reading, validation and handler execution consume the same absolute deadline. |
| Completion | Normalize errors, correlate the response with the request ID, record a terminal outcome and release permits. Signal cooperative cancellation when the request completes, expires or its future is dropped. |

The absolute deadline starts when the managed middleware receives the routed request, not when a socket first accepts bytes. The effective duration is selected before authorization; moving to a later stage never renews it. `RequestContext` retains its public `id`/`deadline` fields and `remaining()` method. `RequestContext::run(&cancellation, future)` lets app-owned dependency work observe that same deadline and a separate `RequestCancellation` extension. A trusted in-process context may shorten the deadline, and a supplied cancellation parent is linked through a child token. Completion of the child does not cancel the parent. HTTP request headers cannot supply or widen these trusted controls.

Admission bounds active managed request futures through response creation. Streaming response duration, connection limits, blocking work and process memory are not bounded by these semaphores. Timeout drops the current future and signals cooperative cancellation; it does not roll back committed database/network effects, discover detached jobs or prove a transport disconnect was detected. Applications must keep ownership of spawned work and propagate cancellation explicitly. Default max body is 2 MiB, handler deadline 10 s, concurrency 128; tune these development defaults with measurements.

### Policy precedence

`Config` > optional named `PolicyProfile` > endpoint `RequestLimits`. `Api::check()` validates the entire configuration before starting resources. An unset endpoint value inherits the parent limit; zero or an explicit increase over its parent is rejected. Profile timeout/concurrency cannot exceed the application; endpoint timeout/concurrency cannot exceed its selected profile or application. Body limits inherit directly from the application because `PolicyProfile` keeps its existing public fields.

Every request uses the global capacity pool. All routes naming a profile also use the same profile pool; an explicit endpoint concurrency setting adds a per-endpoint pool even when numerically equal to its parent. Deadline ties retain the higher-priority scope for error attribution; only a strictly shorter budget changes the deadline error code. Endpoint overrides cannot change access, and profile access must exactly match the endpoint declaration. These rules preserve the existing `Config`, `Endpoint` and `PolicyProfile` struct shapes; `Api::route_with_limits` is additive.

Environment/resource policy tiers, stream/dependency budgets, retries, caches and idempotency are separate roadmap work. Cache must follow identity and relevant authorization; public/private scopes remain explicit. CORS/TLS are deployment policy with no permissive default.

### Error and observability boundary

`ApiError` supplies RFC 9457 problem data with the actual HTTP status, `code`, controlled `detail`, `request_id` and a non-dereferenceable `urn:uuid:` instance. A finalizer uses typed response metadata to add correlation without parsing response bodies. Unmanaged 4xx/5xx bodies, including Axum 404/405/413 and extractor rejections, become generic safe problems with their original status. Relevant headers such as `Allow`, `WWW-Authenticate` and `Retry-After` survive; stale body/framing metadata is removed. Axum's native final response handling supplies `Allow` and removes HEAD bodies, including early rejection and deadline paths; APIKit does not implement separate HEAD body stripping.

This intentionally changes custom non-problem error bodies. Use `ApiError` for managed detail, or explicitly return `application/problem+json` when the app owns the full error representation. Explicit app problem bodies are preserved without inspection: the app owns their validity, redaction and body correlation; APIKit still adds the request-ID header. Built-in readiness JSON is preserved through a private marker, including its 503 status representation. Ordinary success and redirect bodies are untouched. An `ApiError` disguised as 1xx/2xx/3xx by a status tuple or middleware becomes a generic correlated 500; its original detail/code are discarded. Failures after response headers and arbitrary handler panics are outside this normalization contract.

Request spans/logs use the route pattern, method, ID, outcome, status and elapsed time. `TraceCapture` remains an opt-in in-process extension with a bounded event list and static stage/outcome labels. It records admission, authorization, extraction and terminal decisions; it does not pretend to instrument database calls or expose diagnostics through public request headers. Metrics and distributed trace propagation remain planned. See [ADR 0006](adr/0006-http-request-lifecycle.md).

## API contract

The seed stores method, path, access, success status and optional smoke fixture. The fixture is intentionally not serialized by route listing. Metadata is not yet OpenAPI, and success status is an assertion target, not enforced on all runtime responses. No generated schema or macros yet. Future macro emits builder registrations plus type metadata; do not build a second router or a parallel policy system. Builder must remain usable without macros.

## CLI execution boundary

`apikit` launcher -> Cargo app binary -> embedded `apikit_cli::run(Api)` -> validation/build -> `Router::oneshot` -> bounded response capture -> explicit resource shutdown -> report/exit. Build is paid on first run only (or after changes); use compiled binary for low latency. CLI doesn't load Rust code from arbitrary files or pretend to reflect the app process. In-process means no listening socket, not necessarily no external DB/network connections. Choose the isolated test resource configuration before building the app. `doctor` starts resources and can have side effects defined by adapters; `check` and `routes` perform no resource I/O. Real HTTP/live TLS tests require a separate planned transport path.

## Known seed limitations

The initial delivery was not compiler-verified and contained no Cargo.lock; verification status is recorded separately from implemented source. Later amendments below supersede the original sequential-resource and optional-adapter descriptions. Continuous readiness, complete schema/macros/OIDC, streaming budgets and bounded server drain remain open. Request cancellation is cooperative and ends at response creation. Async cleanup requires callers to use `serve` or `shutdown`; abrupt process termination or dropping an in-progress build is not covered by this HTTP change. No automatic response body schema validation. Route-level authorization is not a substitute for business-object access checks. Test cases in a suite share one app instance; truly independent test-case fixtures are future work.

## 0.2 implementation amendment

The initial sequential startup/startup-only readiness design is superseded by bounded waves and on-demand health. The caller must await startup and explicit shutdown to completion. All successful resources in the current wave are registered before required failure rollback. Live probes use a shared non-waiting gate and up to four probes per group; no implicit monitor tasks or resource replacement. Runtime readiness exposes counts/status, not connection details. `Unprobed` explicitly means startup-only evidence.

The HTTP lifecycle amendment above extends named profiles with restrictive endpoint limits, centralized cancellation/deadlines and error normalization. CLI `--local` uses an ephemeral loopback socket; it is not a remote network scan.

SQLx, Moka and reqwest are opt-in adapters within `apikit::integrations`; native driver types are retained. CLI owns its own HTTP client for loopback tests. TaskSupervisor is an independently owned cooperative async task group, not an implicit global runtime. See [V0.2-GUIDE.md](V0.2-GUIDE.md).
