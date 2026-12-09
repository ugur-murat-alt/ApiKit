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

Validate names, missing dependencies, DAG cycles and nonzero representable timeouts before I/O. Start in stable bounded topological waves; pass only declared dependencies. Resource handles are `Arc<T>` by name with checked downcasts. A coordinator owns successful handles until delivery, including successful siblings of failed or cancelled starts. Required failure, caller cancellation and the global startup deadline trigger deterministic reverse rollback. An undelivered successful result also triggers cleanup. Optional failure degrades dependents; a required dependent of a failed optional resource still aborts.

Startup and shutdown have separate 30-second global defaults. Adapter budgets only tighten the remaining global time. Shutdown includes the health/recovery gate and all stops in one budget; failures and skipped stops at the cutoff remain visible. Once polled, shutdown has an owned finalizer so dropping the caller's wait does not discard remaining cleanup. Explicitly await shutdown to receive failures. Runtime/process destruction and non-cooperative work are outside this guarantee. Adapters own cancellation-safe partial initialization and cannot treat a dropped future as rollback of committed side effects.

Startup reports remain immutable evidence; current lifecycle snapshots retain a bounded last transition and stable reason per resource. On-demand probes propagate unavailable dependencies, preserve initial failure evidence and cannot revive terminal shutdown states. Recovery is an explicitly enabled, serialized single attempt on an existing handle, followed by health verification under one deadline. Drivers retain native recovery and pooling ownership; registry handles are never replaced. Automatic recovery/backoff, continuous polling and transition-event streams remain planned. See [core lifecycle contract](CORE-LIFECYCLE.md) and [ADR 0006](adr/0006-core-lifecycle-supervision.md).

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

The original source-only seed limitations are superseded by the amendments below and [VERIFICATION.md](../VERIFICATION.md). Core resource startup/cleanup now has global budgets, but Axum server drain and response streaming still have no whole-operation hard bound. Continuous readiness, automatic recovery, full request cancellation supervision, OIDC and schema validation remain open. Callers must explicitly shut down resources and supervisor owners; abrupt process/runtime termination is not covered. Some built-in HTTP rejections are not problem JSON. Route-level authorization is not a substitute for business-object access checks. Test cases in a suite share one app instance; independent per-case fixtures are future work.

## 0.2 implementation amendment

The initial sequential/startup-only readiness design is superseded by bounded waves, cancellation-safe startup/result handoff and on-demand health. All successful resources in a wave are registered before rollback. Live probes and explicit recovery share a non-waiting gate; at most four health probes run per group. Shutdown cancels those operations before stopping resources. There are no implicit monitor tasks or replacement handles. Runtime health exposes status and stable reasons, not connection details. `Unprobed` means startup-only evidence and cannot clear a known failed recovery without a positive probe.

Policy profiles tighten global handler budgets and retain explicit access declarations. `TraceCapture` is an opt-in in-process extension: no public diagnostic HTTP header or fake database trace. CLI `--local` uses an ephemeral loopback socket; it is not a remote network scan.

SQLx, Moka and reqwest are opt-in adapters within `apikit::integrations`; native driver types are retained. CLI owns its own HTTP client for loopback tests. TaskSupervisor is independently owned: bounded admission/completion records, task IDs, child cancellation scope, explicit failure policy and absolute job/drain deadlines. It does not discover arbitrary spawned work or restart jobs. See [V0.2-GUIDE.md](V0.2-GUIDE.md) and [CORE-LIFECYCLE.md](CORE-LIFECYCLE.md).
