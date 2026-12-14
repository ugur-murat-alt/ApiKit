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

## Post-PR-38 follow-up: ADR 0033

This follow-up reviews main `88d72022b2ab9764522ee0535f8651936162c27e`
and the additive [ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md) changes. The
preceding PR-34/ADR-0030 findings retain their historical scope; they are not
retrospectively reclassified. For the current APIs, this section updates the
earlier table where an ADR 0033 helper addresses a previously retained burden.
It is a source/API review, separate from executed acceptance, source accounting
and matched human/agent experiments.

Three recurring consumer responsibilities now have general public solutions:

- `Endpoint::map_contract` extends an existing route contract without repeating
  its operation, response, version and error declarations. The returned contract
  still uses the canonical validator. Access and route policy stay outside the
  transform; replacing a contract deliberately remains possible.
- `core::OperationError` and `SqlError` have controlled HTTP-category conversions.
  `TransactionError<E>::into_api_error(map_domain)` keeps application domain
  mapping explicit and preserves the typed helper's confirmed-rollback and
  uncertain-outcome precedence. These are conversions of known infrastructure
  categories, not a blanket conversion of arbitrary driver/domain messages.
  Migration uncertainty has its own ledger-inspection category.
- `RedisCoordinationResource::into_spec` derives the typed Redis dependency
  from the constructor's existing resource name. Registration remains offline;
  noeviction acknowledgement, namespace, capacity, persistence policy and the
  native Redis owner remain explicit. The resulting ordinary spec can be used
  by applications or plugins.

The SQLite reference also removes an endpoint body-limit declaration that was
identical to the still-enforced global request limit. It adopts the existing
runtime operation-error categories instead of its local `operation_unavailable`
mapper. The enterprise adoption keeps native schema selection and server-side
SQL bounds, transactional audit, tenant predicates, domain errors and traffic
policies. Domain/configuration/comparator source is not moved to disguise burden.

### Joint review of the eight requested module families

| Family | Source/API reviewed | ADR 0033 decision and remaining explicit work |
|---|---|---|
| REST | [Endpoint](../crates/apikit/src/endpoint.rs), [request coordinator](../crates/apikit/src/request.rs), [SQL helpers](../crates/apikit/src/integrations/sql.rs) | Adopt contract transforms and controlled HTTP error bridges. Keep auth, object policy, body limits, domain validation and native SQL decisions in their existing layers. |
| Realtime | [ConnectionContext](../crates/apikit/src/realtime/mod.rs), `websocket_with_policy` / `sse_with_policy` | Retain separate handshake and connection lifetimes. `ConnectionContext::operation` bounds work by remaining connection/credential life; no HTTP helper should renew that life or hide backpressure and cleanup. |
| gRPC | [GrpcContext and GrpcService](../crates/apikit/src/grpc.rs) | Retain native Tonic status, protobuf descriptors and per-method policy. `GrpcContext::run` already uses the shared operation; no automatic HTTP error conversion or replacement code generator is introduced. |
| Jobs | [Jobs::register and JobContext](../crates/apikit/src/jobs/mod.rs) | Retain the existing supervisor and typed handlers. Schedules, overlap, capacities, `JobFailure` retry decisions and volatile delivery remain explicit; a common registration helper must not imply durability. |
| Events | [LocalEventBusBuilder and EventContext](../crates/apikit/src/events.rs) | Retain typed subscriptions and the original task/operation owner. Queue admission, handler completion and durable delivery remain distinct. No common result wrapper collapses these outcomes. |
| Outbox | [Outbox registration and activation](../crates/apikit/src/outbox/runtime.rs), [PostgreSQL adapter](../crates/apikit/src/outbox/postgres.rs) | Retain inert construction, explicit migration/`start_outbox`, same-transaction insertion and receiver acknowledgement. SQL error mapping neither settles delivery nor removes lease/fencing or reconciliation requirements. |
| Storage | [ObjectStorage](../crates/apikit/src/object_storage/mod.rs), [S3 adapter](../crates/apikit/src/object_storage/s3.rs) | Retain native configuration, verified tenant permissions, streaming/memory admission and multipart cleanup ownership. Existing shared provider/spec composition is used; no full-file buffering or implicit ACL is added. |
| Plugin | [PluginRegistrar](../crates/apikit/src/plugins.rs) | Existing typed resource/route/jobs/events/gRPC/realtime methods forward to the same builders. Contract/spec helpers work through those paths without another plugin lifecycle. Manifest compatibility, capabilities and resource dependency edges remain separate checks. |

The broader modules are reviewed for consistent composition, not rewritten to
make their constructors look alike. No new scheduler, resource owner, ORM,
dependency or enabled-by-default integration follows from this increment.
The SQL and enterprise source comparisons apply only to their declared profiles;
they do not measure source or task savings for every row in this table.
Development time, reported tokens, tool invocations, correction cycles and
configuration operations require independent matched attempts with retained
telemetry and acceptance results. Missing observations remain unverified;
source review and functional tests cannot supply those measurements.

## E1 first bounded consumer change (unverified execution)

At base `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`, the enterprise
`apikit-app/src/handlers.rs` locally implemented a three-extension extractor
and repeated its ownership boundary. Eight handlers consumed it. Move that
extraction into the existing facade as `AuthenticatedRequest`; the consumer
retains the explicit tenant and SQL metric policy in a local extension trait.
Source inspection of this single classified infrastructure file counts
298 -> 269 nonblank/noncomment physical lines (net 29 fewer);
no domain, configuration, generated output or native comparator source was
changed. This is a file-local arithmetic observation, not a new matched
acceptance or identity-profile reduction. No new feature or dependency is
activated. The enterprise generator uses only a principal extension today,
so it retains the cheaper single-extension handler rather than acquiring
unused context. Macro and explicit builder support are source changes;
the new real API-key adapter regressions require execution.
The [E1 acceptance contract](E1-IDENTITY-ACCEPTANCE.md) remains open.
