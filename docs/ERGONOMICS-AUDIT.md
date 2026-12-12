# Consumer API ergonomics audit after PR #34

Baseline: merged main `ee4dee40d00299459775b8f365f397d57842059f`.
Scope: the implemented public modules, executable examples and current
application-facing composition paths. This is a source/API review, not a claim
that every module or productivity target has been experimentally accepted.
[ADR 0030](adr/0030-developer-agent-ergonomics.md) records the decision;
[PRODUCT-TARGETS](PRODUCT-TARGETS.md) defines the independent measurement lanes.

## Findings acted on

1. **Typed endpoint macros could not reuse RoutePolicy.** Consumers using shared
   typed authorization, limits or traffic had to register each handler through
   the explicit builder, repeat metadata references and separately retain typed
   request-header registrations. The additive `routes_with_policy!(api, &policy,
   first, second)` and generated `handler::register_with_policy` now use the
   existing route registration and header declarations. Access, named profiles
   and contract metadata still come from each endpoint. Neither macro infers
   permissions nor installs a verifier. Existing `routes!` and `register` remain.
2. **Managed HTTP duplicated resilience names and dependency edges.** Selecting
   `ManagedHttpClient::resilience_resource` also required the same independent
   `ResourceSpec::depends_on` declaration. `Infrastructure::managed_http` accepts
   typed client/manager keys, supplies the shared optional metrics and records
   the typed edge together. Driver construction, bounded requests, egress and
   reverse cleanup remain in the original adapter. Retry stays explicit on
   each destination and call. `None` installs no resilience manager.
3. **PostgreSQL outbox repeated its pool binding.** Its resource constructor
   takes a typed pool key, but consumers separately needed to register that edge.
   `Infrastructure::postgres_outbox` constructs the same resource spec with the
   typed dependency. Namespace/capacity validation and native SQLx pool type
   remain. This does not install schema, register destinations or dispatch work;
   the host still performs those explicit actions.
4. **S3 repeated provider and observation configuration.** The file example
   independently passed the same provider to its authenticator/storage and
   manually bound an operation metric. `Infrastructure::s3` uses the shared
   provider and optional metric catalog, with the typed resource name as the
   deployment-time metric name. `S3Config`, credentials, tenant permissions and
   all transfer/buffer bounds remain explicit. The native `S3Resource` remains
   available for lower-level customization, including explicit resilience.
5. **HTTP handlers repeated typed handle lookup and the same error bridge.**
   `AppState::require(&KEY)` now returns the existing `Arc<T>` or the same
   categorical internal error as an explicit lookup/mapping. It keeps resource
   names out of HTTP errors and does not imply registration or authorization.
   Optional-resource decisions remain on `ResourceKey::get`. The file/outbox
   examples use it, and the enterprise reference removes its duplicate Services
   lookup helper without changing domain errors or transaction handling.

These additions are composition during application construction. They add no
resource manager, task supervisor, routing registry, request middleware, default
feature, dependency or automatic network operation. Their failure paths use the
existing graph and route checks. The new macro preserves latched header errors;
typed dependency mismatches fail graph preflight before resource startup.

## Module review and remaining application decisions

“Retained” below means the existing explicit contract was reviewed and remains
appropriate for this increment; it does not mean the larger roadmap area is
complete. The table links the public guide a consumer should read instead of
indexing the implementation.

| Area | Public entry point and recurring burden | Decision / remaining gap | Native access and focused guide |
|---|---|---|---|
| App/resource composition | `Api`, `Infrastructure`, `ResourceKey`, `ResourceSpec`; names, shared providers and dependency edges | Extend the existing context for HTTP/outbox/S3 and add typed `AppState::require`; keep handles native and ownership in one graph. Factory construction must remain free of I/O. | Direct `Api::resource`, `Resource` and `Registry`; [composition](COMPOSITION.md) |
| Lifecycle, recovery and health | `ResourceGraph`, `LifecycleConfig`, `HealthPollingPolicy`; budgets and probes | Retained: declare real dependencies, recovery and health explicitly. Successful construction/startup is not a healthy service probe. | Resource hooks and native adapter handles; [lifecycle](CORE-LIFECYCLE.md) |
| Supervised tasks | `TaskSupervisor`, `AppTasks`; capacity, cancellation and named jobs | Retained: one owner and finite task history. Framework cannot infer ownership of detached tasks created by application code. | Existing Tokio futures under explicit owners; [lifecycle](CORE-LIFECYCLE.md) |
| HTTP routing and request policy | `Endpoint`, `PolicyProfile`, `RoutePolicy`, `RequestLimits`; repeated policy registration | New macro policy registration keeps the same request coordinator. Sharing a RoutePolicy shares declarations; named PolicyProfile remains the mechanism for shared capacity. | Explicit route builder and native Axum handlers; [HTTP guide](V0.2-GUIDE.md), [composition](COMPOSITION.md) |
| Errors and validation | `ApiError`, `Validate`, `ValidatedJson/Query/Path`; safe public error mapping | Retained: domain status/detail mapping is explicit. Blanket conversion would conceal business conflicts or uncertain transaction outcomes. | Native extractors and explicit builder; [HTTP guide](V0.2-GUIDE.md) |
| Request headers | `HeaderSpec`, `RequestHeader`, `OptionalRequestHeader`; metadata/runtime correspondence | New policy macro preserves automatically registered required/optional headers. Cache/replay identity remains an explicit policy decision. | Manual `request_header` registration remains; [agent guide](AGENT-GUIDE.md) |
| Pagination/query contracts | `PageQuery`, `Page`, cursor/filter/sort types | Retained: bounds and transport contracts are reusable; SQL filtering and stable domain ordering belong to the application. | Native query construction; [pagination](PAGINATION.md) |
| Configuration and secrets | Typed configuration, `SecretRef`, `SecretProvider`, `Infrastructure` | Shared S3/provider adoption reduces repeated wiring. Environment/profile and secret source choices remain explicit; no ambient credential fallback. | Custom providers and native constructors; [configuration](CONFIGURATION-RESILIENCE.md) |
| Resilience and operation budgets | `ResilienceResource`, `OperationContext`, `OperationBudget` | Typed HTTP wiring closes a missing-edge hazard. Existing injected `Extension<OperationContext>` can replace a repeated RequestContext/cancellation pair without inventing a new timeout. | Native manager/helper calls; [configuration](CONFIGURATION-RESILIENCE.md) |
| Authentication | `Authenticator`, API key/JWT/OIDC adapters, shared `PrincipalContext` | Retained: actual verifier and credential semantics are required; do not infer them from macros or a compiled feature. | Custom verifier contract and native options; [authentication](AUTHENTICATION.md) |
| Authorization and tenancy | Explicit `Access` and typed `AuthorizationPolicy` | Shared macro policy keeps verified tenant checks. Resource/object authorization still needs authoritative application data; route registration cannot supply it. | Direct authorization evaluator and `ResourceContext`; [authentication](AUTHENTICATION.md) |
| CORS | `CorsPolicy` | Retained: explicit bounded allowlists; no generator shortcut enabling wildcard credentials. | Existing Tower-based implementation; [authentication](AUTHENTICATION.md) |
| Native SQL and migrations | PostgreSQL/MySQL/SQLite resources, `PoolBudget`, typed transaction helpers | Retained: native connection/pool access and explicit migration approval. SQL acquisition/domain error mapping can be verbose but cannot erase unknown COMMIT/rollback states. | SQLx pools, transactions and trusted configuration hooks; [data/cache](DATA-CACHE.md) |
| Data cache | `CacheAside`, `LayeredCache`, typed store keys and `CacheLoadError` | Existing typed context already removes repeated store wiring. Scope, freshness and strict failure policy remain explicit rather than automatically caching business data. | Moka/Redis and CacheStore contracts; [data/cache](DATA-CACHE.md), [composition](COMPOSITION.md) |
| Rate limits, idempotency and HTTP cache | `TrafficConfig` and `TrafficPolicy` | New RoutePolicy macro can reuse existing traffic declarations. It does not infer repeatability, trusted identity, vary keys, reconciliation or TTL. | Existing native coordination/cache contracts; [traffic](TRAFFIC.md) |
| Metrics and tracing | Shared `Metrics`, `TraceContext`, optional Prometheus/OpenTelemetry | HTTP/S3 reuse the existing bounded catalog. Static names stay separate from request/tenant values; exporter ownership is still explicit. | Native OpenTelemetry and tracing integration; [operations](OBSERVABILITY-OUTBOUND.md) |
| Audit | `AuditEvent::prepare`, `AuditTrail::prepare` and sink contract | Retained: prepared records already remove staging sinks; durable audit transaction and retention remain app-owned. Preparation is not persistence. | Native transaction insertion / custom sink; [operations](OBSERVABILITY-OUTBOUND.md) |
| Outbound HTTP | `ManagedHttpClient`, typed `OutboundClient` resource | New context method joins shared metrics and typed optional resilience dependency. No default retries, redirects or broader egress are introduced. | Raw `HttpClient`/reqwest and native managed builder; [operations](OBSERVABILITY-OUTBOUND.md) |
| WebSocket/SSE | Typed connection callbacks and `*_with_policy` registration | Retained: those registration paths already accept RoutePolicy. Handshake/session budgets, bounded queues and supervised shutdown remain independent of ordinary HTTP request lifetime. | Axum transport under existing managed contract; [realtime](REALTIME.md) |
| gRPC | `GrpcService` and generated Tonic/Prost service contracts | Retained: descriptors, canonical methods, native statuses and four RPC forms. REST macros should not imitate protobuf codegen or infer per-method safety. | Native Tonic/Prost services and codegen; [gRPC](GRPC.md) |
| Background jobs | `Job`, `Jobs`, `JobPolicy`, owning running handle | Retained: explicit bounded schedules/workers, overlap and repeatability. Ergonomic registration must not imply durable delivery or install another scheduler. | Native typed async handler / persistence extension; [jobs](JOBS.md) |
| Events | Typed event envelope, `LocalEventBusBuilder`, handler policy | Retained: bounded registration and existing task owner. Admission, local completion and durable delivery remain distinct. No generic helper should collapse those outcomes. | External transport contract / native handler futures; [events](EVENTS-WEBHOOKS.md) |
| Webhooks | `WebhookSigner`, `WebhookVerifier`, `WebhookSender` | Retained: sender destination, keys, receiver dedup scope and completion remain explicit. Shared provider is available through `Infrastructure::secret_provider`; a second sender framework is unnecessary. | Existing Standard Webhooks library and managed HTTP; [events](EVENTS-WEBHOOKS.md) |
| Transactional outbox | `PostgresOutboxResource`, `Outbox` and explicit `start_outbox` | New typed pool spec avoids duplicate wiring; migration, transaction inclusion, destination acknowledgement and host activation remain explicit. | Native SQLx transaction and OutboxStore adapter; [outbox](OUTBOX.md) |
| Object storage | S3 resource and managed `ObjectStorage` | New shared context helper removes provider/metric plumbing. Tenant ACL, limits, multipart cleanup and GET-only presign capability remain unchanged. | Native S3Resource/configuration and storage adapter trait; [storage](OBJECT-STORAGE.md) |
| Static plugins | `Plugin`, `PluginRegistrar`, manifests | Retained: typed contributions already delegate to the same builders. Dependency manifests are compatibility metadata; resource lifetime edges remain separate. | Trusted native Rust crate implementation; [plugins](PLUGINS.md) |
| Endpoint/model macros | `#[endpoint]`, `ApiModel`, `routes!` | Add `routes_with_policy!` without changing accepted old syntax, generated metadata or renamed-crate resolution. Empty/duplicate endpoint lists remain actionable compile errors. | Explicit builders stay available; [macros](ENDPOINT-MACROS.md) |
| OpenAPI/SDK/protobuf contracts | Single route/schema registry, contract CLI | Retained: generated contracts come from actual registered endpoints. New policy registration preserves operation/schema/header metadata; external generator support limits remain visible. | Native OpenAPI Generator / Tonic build tooling; [contracts](CONTRACT-TOOLING.md) |
| CLI discovery/diagnostics/tests | `discover`, `check`, `doctor`, original fixture runner | Focused discovery and additive fixture builders reduce lookup/authoring load in this increment. Static metadata, actual execution, skipped tests and cleanup outcomes keep their existing distinctions. | Versioned CLI reports and explicit runner services; [agent guide](AGENT-GUIDE.md), [runner](CLI-RUNNER.md) |
| Project generation and local workflow | Minimal/SQL/enterprise templates, `new`, `generate`, build/watch | Generated guidance and capability lookup are maintained with current features. Templates must leave unsupported domain work explicit and avoid enabling every optional adapter. | Editable generated Rust and Cargo files; [development](CLI-RUNNER.md) |

## Compatibility and evidence

No existing public struct gains a required field; no enum variant, trait method,
feature default or native type is changed by these composition additions.
Different modules retain established constructor naming (`with_*`, `metrics`,
etc.); adding aliases solely for visual uniformity would enlarge the consumer's
decision surface without removing work. The context offers a consistent typed
composition path while preserving original constructors for uncommon settings.

The renamed-dependency consumer exercises policy registration through the `api`
Cargo alias. The real file API uses the shared S3/provider/metrics path, and the
transactional outbox example uses the typed pool spec. `macro_policy` tests cover
required/optional headers, independent endpoint capacity through response-body
lifetime, verified tenant checks, missing verifiers, widening limits, duplicates
and latched registration failures. `advanced_composition` tests cover typed graph
failure before startup, shared metrics, deferred secret resolution, inert native
outbox construction and retained-handle closure under the existing graph.
The default-feature state lookup test covers native handle identity and the
same redacted HTTP error for missing or incorrectly typed registrations.

These tests are bounded correctness evidence, not source-reduction or latency
measurements. Exact commands/results and unavailable platform/service checks
belong in [VERIFICATION](../VERIFICATION.md). Matched portfolio measurements,
including failures or unequal scopes, must retain their own classification;
this audit cannot turn an unmeasured productivity target into a pass.
