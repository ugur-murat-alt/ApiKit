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

```mermaid
flowchart TD
    HTTP[HTTP request] --> Routing[Axum route matching]
    Routing --> Context[Request ID + handler deadline + capacity]
    Context --> Limit[Body limit]
    Limit --> Auth[Declared access / authorizer]
    Auth --> Extract[Extractor and input validation]
    Extract --> Domain[Application logic]
    Domain --> Response[Response or controlled problem details]
    Response --> Log[Request status / elapsed / request ID]
```

Seed only bounds handler futures; streaming response duration, connection limits and blocking work are not bounded by this semaphore. Timeout drops the handler future; it does not prove that a database write or a spawned task was rolled back. No framework-owned unbounded waiting queue. Auth hook evaluates declared policy before the handler; tenant/object checks remain app responsibility. Authorizer must verify credentials, never trust arbitrary headers, and deny unknown decisions. Request logs use route patterns rather than query parameters. Default max body 2 MiB, handler deadline 10 s, concurrency 128; illustrative safe development defaults, tune with measurements.

Planned policy precedence: mandatory safety constraints > environment/application limits > resource policy > route profile > validated route override. Limits cannot be raised silently by lower-trust overrides. Cache after identity and relevant authorization; public and private cache namespaces separated, default disabled. Explicit idempotency is required for retrying unsafe write requests; deadlines flow downstream. CORS/TLS are explicit deployment policy; do not default to wildcard origins with credentials.

## API contract

The seed stores method, path, access, success status and optional smoke fixture. The fixture is intentionally not serialized by route listing. Metadata is not yet OpenAPI, and success status is an assertion target, not enforced on all runtime responses. No generated schema or macros yet. Future macro emits builder registrations plus type metadata; do not build a second router or a parallel policy system. Builder must remain usable without macros.

## CLI execution boundary

`apikit` launcher -> Cargo app binary -> embedded `apikit_cli::run(Api)` -> validation/build -> `Router::oneshot` -> bounded response capture -> explicit resource shutdown -> report/exit. Build is paid on first run only (or after changes); use compiled binary for low latency. CLI doesn't load Rust code from arbitrary files or pretend to reflect the app process. In-process means no listening socket, not necessarily no external DB/network connections. Choose the isolated test resource configuration before building the app. `doctor` starts resources and can have side effects defined by adapters; `check` and `routes` perform no resource I/O. Real HTTP/live TLS tests require a separate planned transport path.

## Known seed limitations

No compiler verification in delivery environment; no Cargo.lock. Sequential lifecycle, no continuous readiness, limited route pattern grammar, no schema/macros/cache/SQL/OIDC, no full request cancellation supervision or streaming budget. Graceful shutdown awaits Axum drain; a hard upper bound for server drain is not implemented. Async cleanup requires callers to use `serve` or `shutdown`; abrupt process termination or dropping an in-progress build is not covered. Some built-in HTTP rejections are not problem JSON. The CLI increment below adds explicit offline response schema validation. Route-level authorization is not a substitute for business-object access checks. Legacy run(Api) smoke suites share one app instance; run_with_factory creates independent per-case lifecycles.

## 0.2 implementation amendment

The initial sequential startup/startup-only readiness design is superseded by bounded waves and on-demand health. The caller must await startup and explicit shutdown to completion. All successful resources in the current wave are registered before required failure rollback. Live probes use a shared non-waiting gate and up to four probes per group; no implicit monitor tasks or resource replacement. Runtime readiness exposes counts/status, not connection details. `Unprobed` explicitly means startup-only evidence.

Policy profiles tighten global handler budgets and retain explicit access declarations. `TraceCapture` is an opt-in in-process extension: no public diagnostic HTTP header or fake database trace. CLI `--local` uses an ephemeral loopback socket; it is not a remote network scan.

SQLx, Moka and reqwest are opt-in adapters within `apikit::integrations`; native driver types are retained. CLI owns its own HTTP client for loopback tests. TaskSupervisor is an independently owned cooperative async task group, not an implicit global runtime. See [V0.2-GUIDE.md](V0.2-GUIDE.md).

## CLI/test runner ownership amendment

The CLI crate contains inputs, offline response validation, fixture planning, reports, conservative selection and transport modules. It consumes existing public APIs from the facade; no core/runtime fields or traits are changed. `run_with_factory(factory, suite)` constructs an inventory-only app, preflights selected fixtures, then creates a fresh `Api` for each executable case. Every successful build is followed by explicit shutdown, including request/assertion failures. Startup, request and cleanup failures retain the case inventory and prior assertion outcomes.

Fixtures are sequential, and application-selected resources must be disposable. A factory that captures a shared external database does not provide isolation. Legacy `run(Api)` remains supported with a visibly shared lifecycle; external fixture files require the factory entry point. The runner does not prevalidate request JSON against success schemas, so intentionally invalid requests reach the real extractor/middleware.

In-process dispatch owns the request/body future. Loopback dispatch owns one HTTP/1 connection through Hyper and drops/joins it before resource shutdown; it does not detach Axum accept-loop connection tasks. Only 127.0.0.1 ephemeral ports are used. Response validation never retrieves schema references over network or filesystem.

Watch belongs to the launcher because changed Rust code requires recompilation. It owns bounded serial build/app processes, suppresses stale run reports after observed changes, and falls back to full-suite execution. Application factories alone cannot reload compiled handlers. See [CLI-RUNNER.md](CLI-RUNNER.md) for JSON contracts, migration notes and future upstream API requests.
