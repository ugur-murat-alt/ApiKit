# Roadmap checkpoint history

These are retained implementation and integration checkpoints through PRs
#39–#41. Words such as "current" refer to each entry's original checkpoint,
not the latest source. Their evidence, failures and acceptance limits have not
been reclassified. Relative links and above/below navigation were adjusted when moving this history.
Use [ROADMAP](../ROADMAP.md) for the current plan and
[VERIFICATION](../VERIFICATION.md) for candidate-specific execution.

## Verified performance gaps after PR #38

[ADR 0032](adr/0032-verified-performance-gaps.md) implements focused changes
to ready-operation bookkeeping, optional future state, worker linkage and one
Outbox producer round trip. The measured source is `302cfb0`; the
[record](performance/verified-gaps-pr38/README.md) and
[inventory](verification/verified-gaps-pr38-targets.json) keep observed
numerical results separate from complete evidence delivery and production
acceptance. Targets remain 20% RSS/15% CPU primary and unchanged advanced limits.

API-key primary CPU and repeated direct-Axum allocation-count scopes meet their
limits. Public RSS still misses; unused-feature RSS/startup costs, active
allocation regressions, universal disabled work and historical Outbox causality
remain open. Five final-source hosted workflows passed, but the execution
environment disconnected during final raw-evidence packaging. Reconstructed
observed summaries are committed; the original final local artifacts and
complete delivery remain unverified. This increment closes no roadmap phase
and authorizes no merge, release or production acceptance.

## Production acceptance after PR #38 (ADR 0034)

The [current acceptance matrix](PRODUCTION-READINESS.md) and
[ADR 0034](adr/0034-production-acceptance-recovery.md) extend existing
capabilities with real HTTPS issuer/JWKS/secret and entitlement changes,
application/outbox-worker process death with authoritative inbox reconciliation,
native orphan multipart observation, encrypted WS/SSE/gRPC failure paths and a
repeatable independent-process fixed-arrival soak with post-load accounting.
The CLI compatibility classifier no longer depends on a one-second filesystem/
process race; actual child deadlines and native compatibility checks remain.
Expired tool output is rejected at completion, and native WebSocket write
backpressure keeps its terminal reason through connection cleanup.

Executed local results, failed attempts and selected-candidate CI remain
separate in [VERIFICATION](../VERIFICATION.md). Deployment identity/ingress/IAM,
open-stream revocation, host/power-loss/HA acceptance, automatic provider
lifecycle execution, production-duration independent-host soak and release
decisions remain open. Persisted formats, public APIs, feature defaults, quality
gates and numerical product targets are unchanged. No P0–P3 phase is closed.

## Consumer cost after PR #38 (ADR 0033)

[ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md) removes
repeated operation/SQL error bridges, preserves an endpoint's existing contract
while extending it and binds Redis coordination dependencies through the native
resource adapter. SQLite and enterprise consumers retain business logic, native
access, security policy and resource/transaction ownership. Configuration and
the direct-Axum comparators are unchanged.

Current source arithmetic is 118/161 infrastructure lines for SQLite (26.71%)
and 1,149/1,440 for enterprise (20.21%). Configuration-inclusive reductions are
20.18% and 20.26%. Both applicable 20% arithmetic targets are met; both 40%
advanced targets remain missed. The historical misses below retain their own
checkpoint. [Current evidence](DEVELOPER-PRODUCTIVITY.md) keeps common-profile
acceptance, whole-product equivalence and developer/agent productivity separate.

Independent maintenance-task briefs, frozen acceptance and an experiment
controller now support matched human/agent trials. Actual task time, provider
tokens, tool calls, correction cycles and manual configuration operations still
require completed independent cohorts; no unmeasured savings is asserted.
The complete module roadmap and all phase/quality gates remain open as before.

## Integration of PRs #35, #36 and #37

The [combined candidate](INTEGRATION-PRS-35-36-37.md) composes ADRs
0029–0031 on the current main while preserving their histories and measurement
artifacts. New regressions cover typed-policy routes with shared state/principal
and request/task ownership, plus multipart tail cancellation and shutdown cleanup.
Fresh source/performance reports assess this candidate; the production matrix and
[complete target inventory](verification/integration-pr-35-36-37-targets.json)
retain missed, inconclusive and unverified outcomes. The source-reduction counts
remain below the primary and advanced thresholds. No roadmap phase is closed and
no new large module is introduced by integration.

## Developer and coding-agent ergonomics after PR #34

[ADR 0030](adr/0030-developer-agent-ergonomics.md) extends shared typed
registration, advanced native-resource composition and fixture builders without
changing their existing owners or low-level access. Focused discovery validates
the full application before selecting output and exposes public-document pointers
for all current modules. The minimal/SQL/enterprise templates emit project-local
agent instructions and use the current public contracts.

[The module audit](ERGONOMICS-AUDIT.md) records implemented improvements and
remaining explicit responsibilities. [Developer measurements](DEVELOPER-PRODUCTIVITY.md)
add minimal and SQLite reference profiles alongside the existing enterprise
reference. Each profile declares applicable scope, code/configuration accounting,
behavioral differences and actual execution separately. Unmeasured human/agent
costs remain unmeasured; the 20% minimum, advanced targets and all phase/quality
gates are unchanged. Exact candidate validation belongs in
[VERIFICATION](../VERIFICATION.md).

At the ADR 0030 checkpoint, applicable infrastructure counts were 134/161 lines for SQLite
(16.77%) and 1,193/1,440 for enterprise (17.15%). Both remain below the unchanged
20% minimum; authored configuration, capability differences and unmeasured
development/token/tool costs remain visible in the measurement report.

## Production acceptance after PR #34 (ADR 0031)

[The P0–P3 acceptance matrix](PRODUCTION-READINESS.md) assesses every open
phase criterion, its executable evidence and remaining release condition.
Candidate verification, deployment acceptance and product-owner publication
approval remain separate. No phase or parent criterion is closed by this work.

The bounded increment adds native peer-disconnect and service-restart
regressions, owned TLS-proxy acceptance, uncertain storage/outbox settlement
tests, actual-base protobuf compatibility and unpublished source-candidate
preparation. A test-proven small-PUT receipt fix preserves unknown outcomes
after a possible remote commit. Actual results and unexecuted gates remain in
[VERIFICATION](../VERIFICATION.md). Production identity/IAM, native HA/failover,
orphan multipart lifecycle, long deployment soak, full platform compatibility,
signed/registry packaging and owner decisions stay open. Performance and
developer-productivity workstreams retain their existing targets.
[ADR 0031](adr/0031-production-readiness.md).

## Runtime cost follow-up after PR #34

[ADR 0029](adr/0029-runtime-cost-followup.md) reduces concrete request
composition, immutable-state cloning, trace/key formatting and multipart-buffer
costs while retaining the existing owners and access checks. The
[measurement record](performance/runtime-cost-2026-12-12/README.md) separates
direct-Axum overhead, previous-APIKit regression, compiled-but-unused features
and active module operations. Native PostgreSQL and HTTP/2 probes add bounded
operation evidence; they do not establish full service or production acceptance.

Primary and advanced thresholds, phase gates and the complete module roadmap
remain unchanged. Allocation/instruction samples, short shared-host timings,
cached builds and missing service/platform checks keep their explicit limits.
[Verification](../VERIFICATION.md) records current local execution separately from
remote CI and earlier PR results. No phase is closed by this increment.

## Integration of PRs #31, #32 and #33

ADRs 0026–0028 compose through the [typed plugin registrar](PLUGINS.md).
The host retains dispatch activation and shared worker capacity. Storage
retains its resource lifetime, byte limits and verified tenant checks.
[Verification](../VERIFICATION.md) separates local checks from integrated CI.
The phase and product acceptance thresholds are unchanged.

## Optional object storage after PR #30

Baseline: merged main `e07133b43df0f1213b2bb47bf697601711cdff04`.
[ADR 0027](adr/0027-object-storage.md) adds an optional provider-neutral
contract and native Apache OpenDAL S3-compatible adapter with verified tenant access, streamed
upload/download, bounded metadata/list/delete, sequential multipart and owned
cleanup. Resource Lifecycle, SecretProvider, OperationContext, optional metadata
resilience and finite metrics remain the existing shared mechanisms. The
[file API example and guide](OBJECT-STORAGE.md) use the existing CLI;
discovery resolves no secrets and executes no storage I/O.

S3 presigned GET is supported with bounded lifetime and explicit sharing grant.
S3 presigned PUT is deliberately unsupported because no native exact-length
capability contract is verified for this increment; nominal header metadata is
not an enforced upload limit. Managed uploads remain bounded. Crash/unknown-ID multipart cleanup needs
the bucket's native lifecycle rule; no durable local journal or exactly-once
write claim is introduced. Default health is unprobed; service evidence is separate.

The existing MSRV, optional dependency isolation and CI gates are preserved.
Current-head compilation, regression/service checks and any unavailable checks
belong in VERIFICATION and the PR; source presence is not a pass. Matched
consumer-productivity/runtime measurements and production acceptance remain open.

## Static plugin interface after PR #30

Baseline: merged main `e07133b43df0f1213b2bb47bf697601711cdff04`.
[ADR 0028](adr/0028-static-plugin-interface.md) adds the default-disabled
`plugins` feature, typed Rust plugin/registrar contracts, bounded public
identity/version/capability metadata and dependency-first compatibility checks.
Contributions use the existing resource, route, policy and optional adapter
registration; Resource Lifecycle and TaskSupervisor retain runtime ownership.
Invalid registration fails static validation before resource startup.

[The guide](PLUGINS.md) documents human/agent development, discovery,
diagnostics and trust boundaries. [External consumer examples](../examples/external-plugins/README.md)
exercise a managed catalog and optional native cache composition. CLI
discovery/check/doctor use the same application and resource inventory.
Plugin metadata is not a sandbox or an authorization grant; no dynamic
libraries, runtime loading, hot replacement or separate plugin manager is added.

This implements the first bounded P2 plugin interface. Current-head execution
remains in [VERIFICATION](../VERIFICATION.md); functional source or historical
PR #30 success does not establish a passing candidate, productivity target,
zero runtime cost or production readiness. Existing quality gates remain.

## Integration of PRs #27, #28 and #29

The combined candidate based on main `b6eeae7` retains native gRPC, bounded jobs,
events and signed webhooks under the existing Resource Lifecycle and
TaskSupervisor. Aggregate job/event/health capacity is validated before resource
I/O; real combined workflows and CLI composition have focused regressions.
The [integration ledger](INTEGRATION-PRS-27-28-29.md) records exact source
heads and their independent CI. Combined product `a3a70ec` passed all five
GitHub workflows (**82/82 jobs**), including the actual native gRPC/job/event/
signed-webhook chain and Linux/Windows CLI regressions. Exact evidence is in
[VERIFICATION](../VERIFICATION.md); later documentation commits have their own
PR checks.

Existing measurement tools add `product-targets-2026-12-11-v1` primary/advanced
verdicts without reinterpreting legacy fields or overwriting historical reports.
Missing or unequal measurements remain unverified. ADRs 0026–0028 cover the three subsequent increments. No phase,
production-readiness or numerical target completion is claimed.

The [combined measurements](PERFORMANCE.md) do not close runtime or
productivity acceptance: direct-Axum authentication/cache CPU overhead misses
both target levels, the cache regression lane has an observed throughput loss,
and applicable source reduction is unverified for the unequal reference scope.
These findings remain visible alongside successful functional verification.

## Transactional outbox after PR #30 (ADR 0026)

Baseline: merged main `e07133b43df0f1213b2bb47bf697601711cdff04`.
The optional `outbox` / `outbox-postgres` increment adds typed event records,
an explicit storage protocol and a real PostgreSQL adapter. Business changes
and outbox insertion share one SQLx transaction; bounded supervised consumers
use leases and fencing, persisted outcomes/retries and expired-lease recovery.
Existing Event Bus completion, signed webhook acknowledgements, resources and
resilience retain their owners. Build is inert: `RunningApi::start_outbox()`
explicitly activates dispatch, while CLI discovery/status cannot deliver work.

[OUTBOX](OUTBOX.md) defines conditional at-least-once attempts, finite retry
exhaustion, duplicate delivery and uncertain outcomes. Volatile queue admission
never establishes durable delivery. Receiver-side transactional idempotency,
production database/HA acceptance, retention operations and soak remain open;
no exactly-once or numerical product-target claim is made. Current-candidate
execution, including budget-limited unverified checks, is tracked separately
in [VERIFICATION](../VERIFICATION.md). [ADR 0026](adr/0026-transactional-outbox.md).

**Background-job increment (ADR 0024):** the optional `jobs` module adds typed
registration, bounded in-process queues and workers, explicit one-off/delayed/
fixed-delay schedules, job outcomes and cancellation under the existing
application TaskSupervisor. [JOBS.md](JOBS.md) defines the volatile delivery
contract and the separate persistence extension boundary. CLI discovery and
isolated job execution share the application registry and lifecycle. Event Bus
is composed through ADR 0025; separate Transactional Outbox support is described
by ADR 0026 above. Current-head verification
is recorded in [VERIFICATION.md](../VERIFICATION.md); source implementation alone
does not establish productivity, performance or production acceptance.

## Optional events and webhooks after PR #25

Baseline: merged main `b6eeae77c85f192439965b034d48ddf2de820f8a`.
[ADR 0025](adr/0025-events-webhooks.md) defines the first optional event and
webhook slice: typed versioned envelopes, explicit handler/subscription
registration, a bounded local bus, an external-adapter contract and signed
managed-HTTP delivery/verification. Consumers share the existing application
TaskSupervisor; providers, identity, operation budgets, resilience and metrics
retain their current ownership. [Usage and delivery limits](EVENTS-WEBHOOKS.md).

This is capability and technical-quality work. Consumer source reduction,
developer/agent productivity and event/webhook runtime overhead remain
unmeasured; existing product targets and historical measurements are unchanged.
Local admission, handler completion and receiver acknowledgement are distinct
evidence. No durable broker, exactly-once delivery, transactional outbox or
Background Jobs scheduler is supplied by this slice. Current-head execution
belongs in VERIFICATION and the PR; source/test presence is not a passing result.

**Previous #21–#24 candidate:** preserves ADR 0020/0021/0022 in one source tree, including typed fixture dependencies and real-time routes composed with RoutePolicy and typed headers. Reference infrastructure is 1,198 vs 1,440 lines (16.81%); shared business code is unchanged at 628 lines. Product revision `d0d37ec` passed all 72 CI jobs. Its source arithmetic remains below the new 20% applicable minimum and is not a whole-product equivalence or runtime acceptance verdict. The product-targets documentation integration requires its own CI verification.

## Optional gRPC increment after PR #25

Baseline: merged main `b6eeae7`, including the PR #26 product-target decision.
[ADR 0023](adr/0023-grpc-transport.md) and the [gRPC guide](GRPC.md)
describe the default-disabled Tonic/Prost adapter. Native generated services
provide all four RPC forms through the existing application registration,
verified principal/policy, request budgets, resources and task owner. Protobuf
descriptors support static discovery/export; native Rust generation and real
loopback CLI contracts use the same application and fixture lifecycle. The
quote example shares domain behavior between REST and gRPC.

This is a bounded P2 capability increment. Existing phase gates remain open.
The distributed-services acceptance profile is declared in the guide; matched
direct-Tonic productivity/runtime comparisons and production TLS/proxy/load
acceptance remain unverified. Feature-off dependency checks and the existing
enabled-unused feature benchmark are separate evidence. No source-reduction
percentage or literal zero-cost claim follows from adding the transport.
Current-head execution belongs in VERIFICATION and the PR.

## Integration of PRs #21, #22, #23 and #24

The integration candidate is based on main `c59de8c` and retains all four source heads. Independent workflow results below remain historical evidence, not combined verification. The exact product revision `d0d37ec` passed all five workflows (72/72 jobs); see the [verification record](../VERIFICATION.md). The subsequent target-policy integration preserves that product tree and requires verification of its own head.

## Independent increment — developer and agent discovery (ADR 0021)

Base: merged PR #20, `c59de8cda0474919a5ea8191118689716cd62321`.
[ADR 0021](adr/0021-developer-agent-discovery.md) adds static machine discovery
from the existing route/resource/policy/schema/test inventories, safe actionable
check/doctor diagnostics, typed request headers and referenced scalar/enum query
export for the existing SDK adapters. Explicit PostgreSQL fixture ownership
reuses ResourceGraph/SQLx. Watch forwards accumulated content changes to the
existing conservative selector; CLI bench delegates to the existing local
measurement harness. [AGENT-GUIDE](AGENT-GUIDE.md) starts from actual metadata
and executable examples. Current-head CI evidence is recorded in VERIFICATION.

No second registry, runner or SDK compiler; no new dependency/default feature,
package release, merge or production-readiness claim. Public Contract/Endpoint
shapes and CLI report v1 semantics remain compatible. Broader schema shapes,
other SQL fixture backends, service orchestration, compiler-derived change maps,
all production/performance [phase gates](../ROADMAP.md#phase-0-foundation-and-verification-p0) remain open.

## Optional realtime increment after PR #20

Baseline: merged main `c59de8cda0474919a5ea8191118689716cd62321`.
[ADR 0022](adr/0022-realtime-transports.md) adds opt-in typed JSON
WebSocket/SSE through the existing registry, verified principal, resource
lifecycle and TaskSupervisor. HTTP admission/deadline ends at committed
handshake; separate bounded connection/queue/idle/heartbeat/expiry policies
own the session. Existing CLI fixtures test actual loopback exchanges.
[Usage and limits](REALTIME.md); current execution evidence stays in
VERIFICATION. This is the initial P2 slice, not completion of P0/P1/P2,
production readiness or performance acceptance.

## Independent increment — typed infrastructure composition (ADR 0020)

Baseline: `c59de8cda0474919a5ea8191118689716cd62321`, main after merged PR #20.
The objective is less infrastructure code in APIKit consumers, not a smaller
framework implementation. [The composition guide](COMPOSITION.md) and
[ADR 0020](adr/0020-typed-infrastructure-composition.md) describe the additive
general mechanisms used by the SQL/enterprise templates and orders reference.

- `Infrastructure` shares explicit SecretProvider/optional Metrics configuration
  across the existing Api, native adapters, authentication, cache and resilience.
  Typed ResourceKey dependencies are validated before I/O; the existing graph
  remains the only owner. RoutePolicy reuses existing route configuration.
- Native SQL/Redis startup consumes the existing lifecycle operation context.
  Trusted native SQL options remain constrained by verified TLS, statement-log
  redaction and pool budgets; there is no implicit migration or credential rotation.
- Typed transaction/cache errors remove application side channels. Confirmed
  rollback is required before returning a domain error; unknown outcomes and
  strict cache failures preserve their precedence and original deadline.
- Prepared audit records use the existing redaction contract without a staging
  sink; the application still persists them in its business transaction.

Reference findings 1, 3, 5 and 6 have general API solutions. Typed request-header
and referenced-query SDK export work remain open. Fixture ownership and unknown
idempotency cleanup remain explicit application responsibilities. Existing
default/all-feature/MSRV/feature/platform/security/service/CLI/SDK gates provide
candidate evidence in [VERIFICATION](../VERIFICATION.md). Source implementation is
not an executed success. No ORM, DI container, second lifecycle, new dependency,
merge, package publication or production-readiness claim is introduced. The
original >=80% source-reduction hypothesis was not met and is now historical; the strict throughput/P99 targets remain advanced objectives under PRODUCT-TARGETS.

## Historical integration — PRs #17, #18 and #19

Original integration base: `c001c292b458a05eda96ca9e6a4959d29339b39d` (merged PR #16).
The separate `integration/pr-17-18-19` branch preserves source heads
`f56a625` (security), `80f48b9` (runtime costs) and `f90e89a`
(real orders/inventory reference). Their independent green workflows do not
verify the combined revision; [VERIFICATION](../VERIFICATION.md) records that evidence.
GitHub subsequently records maintainer merge of #20 as `c59de8c`; its tree is
identical to measured product `f9a826f`. The final evidence documents are a
separate unmerged Markdown-only follow-up; exact repository state is in VERIFICATION.

APIKit 0.3.0, Rust 1.95.0, SQLx 0.9.1 and the patched SQLite floor apply to the
product, benchmark and reference dependency graphs. The existing request
coordinator, response ownership, offline bounded schema validation, authorization
and tenant-scoped cache/replay contracts remain shared. Local CLI fixture phases
own one loopback address per case, preserving Host in the idempotency fingerprint.
The reference uses upstream SQLx's checked SQL contract for validated schema
identifiers and keeps values bound.

At this integration checkpoint, the original <3% throughput loss, <5% P99
increase and >=80% recurring infrastructure reduction targets were open. The
80% figure is now historical; see the [current product targets](PRODUCT-TARGETS.md). Paired measurements
distinguish actual-main public workloads from an explicitly identified
security-only control for active SQLx workloads; the latter is PR #17's exact
head, not old main. Security-mandated SQLx/SQLite/crypto dependency changes are
reported with provenance. No advanced module, release or production-readiness
claim is introduced.

The composed product revision `f9a826f1b2bbada624464148f6eae1d681f0f933`
passed [real reference acceptance](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550004)
on actual Rust 1.95.0: each Redis/Valkey profile passed 33 scenario groups,
20/20 in-process and 20/20 local fixtures, including 201 replay and one stock
effect. Real Rust/TypeScript SDK consumers and the existing CLI build/dev flow
also passed. Native cache-loader state and coordination expiry-boundary repairs
retain ownership, quotas, deadlines and fail-closed checks; historical failed
runs and the unknown cause of the earlier quota assertion remain recorded.

The integrated application measurement is **1,333 / 1,440** infrastructure lines,
plus **628** shared business lines per application: **7.43%** infrastructure and
**5.17%** total runtime-source reduction. The original >=80% hypothesis was not met and is now historical. Of the
eleven reference findings, the local authority defect is fixed; six general
API/SDK ergonomics gaps remain open. Fixture and disposable namespace ownership
remain explicit application responsibilities, and verified migration TLS remains
required. No additional advanced framework module is introduced.

[Integration decisions and remaining issues](INTEGRATION-PRS-17-18-19.md),
[performance evidence](PERFORMANCE.md), [reference findings](REFERENCE-API.md)
and ADRs [0017](adr/0017-runtime-cost-reduction.md),
[0018](adr/0018-security-release-stability.md),
[0019](adr/0019-orders-inventory-reference.md).

## Source PR #17 — security and release stability (ADR 0018)

Baseline main is `c001c292b458a05eda96ca9e6a4959d29339b39d`, after merged PR #16.
The [threat model](THREAT-MODEL.md) records the defensive owned-source review
of identity/tenant, secrets, reuse, transport and release boundaries. Concrete
fixes cover CLI raw-JSON credential redaction, production live-target HTTPS and
native TLS provider ownership; observed compiler/Clippy warnings are removed.
CI exposed a bundled SQLite advisory with no compatible old-line fix; official
SQLx 0.9.1 plus a direct patched SQLite floor removes it. The unpublished version
is 0.3.0 because native SQLx types cross a public dependency boundary;
[migration notes](MIGRATION-0.3.md) describe it.
Rust 1.95.0 is declared across the workspace. Dependency audit/license/source,
MSRV and Rust public API gates complement existing platform/feature/contract CI.
[Release policy](RELEASE-POLICY.md), [supply-chain policy](SUPPLY-CHAIN.md)
and [ADR 0018](adr/0018-security-release-stability.md) define the supported
slice and exception policy. Current advisory ignore lists are empty. Exact
candidate results remain in VERIFICATION.

The review does not close production TLS/issuer, domain-policy, durable-outcome,
load/soak or publication acceptance. Existing performance implementation and
acceptance targets remain the performance workstream. No merge, license change
or publication is authorized by this increment.

## Source PR #18 — measured runtime cost after PR #16

Baseline: merged `main`, `c001c292b458a05eda96ca9e6a4959d29339b39d`.
The existing DHAT evidence identifies response timer/cancellation boxes,
immutable middleware-state cloning, redundant cancellation descendants and
trace/request-ID formatting as concrete request costs. The private optimizations
retain the existing coordinator, absolute deadline, verified identity, scoped
capacity and response ownership; public context contracts remain compatible.
The final measured product revision `9bb3ef4` passed all 61 CI jobs. Public
resource requests fall from 62 to 52 allocations and 19,220 to 16,922 allocated
bytes, with unchanged zero/32-handle slope. Active authentication falls from
82 to about 65 allocations/request and schema validation from about 100 to 81.
The active application initialization median changes from 2.142 to 1.648 ms on
the same runner. Enabled-unused schema's stripped binary increment falls from
7,167,720 to 528,992 bytes; its dependency count is unchanged. Fresh `check`,
validation bounds and credential expiry checks after awaits remain verified.

The same benchmark workflow now measures active API-key authentication, Moka
data-cache hits, private SQLite queries and bounded request/response schema
validation alongside equivalent native Axum and the immutable previous main.
Balanced repeated trials, paired uncertainty intervals, allocation stacks and
separate instruction profiles support attribution. Compile-only optional costs
and active behavior remain distinct. Exact results and remaining limits belong
in [PERFORMANCE](PERFORMANCE.md), [VERIFICATION](../VERIFICATION.md) and
[ADR 0017](adr/0017-runtime-cost-reduction.md).

The original strict <3% throughput-loss / <5% P99-increase targets remain
open as advanced performance objectives (see PRODUCT-TARGETS). Final head/Axum public plaintext/echo and active auth/cache
are outside those targets; the other comparisons are inconclusive. Shared-runner
observations do not close the dedicated-hardware,
open-loop, production-duration soak or P0/P1 gates. No validation, cancellation,
authorization or resource limit may be removed to meet a target.

## Source PR #19 — reference application after PR #16

The isolated [orders/inventory example](../examples/orders-inventory/README.md)
composes existing PostgreSQL, verified tenant permissions, Redis/Valkey and local
cache, idempotency, audit, typed pagination, metrics/tracing and generated-client
contracts on merged main `c001c292b458a05eda96ca9e6a4959d29339b39d`.
Business state and mandatory audit commit in one transaction; a durable scoped
order key supplements bounded HTTP replay. Real service/CLI/SDK/fault acceptance
lives in the focused reference workflow. Implementation and exact-head execution
remain separate in [VERIFICATION](../VERIFICATION.md).

The raw Axum application calls the same domain functions. Per-file infrastructure
and shared business counts are reproducible, with tooling/lifecycle differences
explicitly disclosed. The original >=80% recurring infrastructure reduction
hypothesis was not met. It is historical; future comparable infrastructure
assessments use the >=20% minimum in PRODUCT-TARGETS.
[ADR 0019](adr/0019-orders-inventory-reference.md) and
[confirmed integration findings](REFERENCE-API.md) record application-facing
contract/ergonomics gaps; this increment makes no core runtime changes.

## Historical integration — PRs #13, #14 and #15

Base main: `6c45df09cc0177f2991fa6bca8173c607a760b07` (merged PR #12). The separate `integration/pr-13-14-15` branch preserves the three source histories and combines CLI development workflows (ADR 0014), contract/SDK evolution (ADR 0015), and measured performance/bounded lifecycle (ADR 0016). The route registry, request OperationContext, Resource lifecycle and TaskSupervisor remain the existing owners; no new product workstream is introduced.

Runtime schema checks and traffic persistence execute inside the original request deadline/cancellation and capacity lease. The outgoing response retains ownership through EOF/error/drop. Cached representations must satisfy the current contract before HEAD/304 transformation; authorization and trusted tenant scope still precede cache/replay. CLI development, fixtures, generated projects and SDK acceptance use the combined lifecycle and report cleanup failures.

The private `Arc<Registry>` optimization is retained. The independent Performance workflow reruns matched raw Axum/base/head fixtures with common dependency pins, recorded active dependency differences, full-body latency/throughput, CPU/RSS, allocation, binary and feature costs. Measurements from source PR #14 are historical evidence and cannot stand in for this combined revision. Shared runners and closed-loop load do not establish the [acceptance targets](PRODUCT-TARGETS.md).

[Integration decisions](INTEGRATION-PRS-13-14-15.md), [verification evidence](../VERIFICATION.md), [contract tooling](CONTRACT-TOOLING.md), [CLI guide](CLI-RUNNER.md), and [performance methodology](PERFORMANCE.md). Source implementation, observed CI results and unmet production acceptance remain separate. P0/P1 and performance targets stay open.

## Historical integration — PRs #9, #10 and #11

The integration branch combines verified authentication (ADR 0011), traffic coordination (ADR 0012) and observability/audit/managed outbound (ADR 0013) on merged PR #8, main `82c80d3`. No new product workstream is introduced. PrincipalContext supplies traffic scope and audit identity; the existing request coordinator owns admission, global quota, verification, authorization, scoped quota, cache/idempotency and response accounting under one OperationContext. Same-request trace context reaches managed HTTP and OIDC without a second lifecycle.

SQL helpers, CacheAside/HttpCache and ResilienceManager now have explicit bindings to the existing finite observation contracts. Traffic bindings reuse `Api::metrics`; successful cache bypasses are not reported as load failures. Source tests and independent source-PR successes are distinct from the combined revision's CI evidence. See [the integration ledger](INTEGRATION-PRS-9-10-11.md) and [VERIFICATION.md](../VERIFICATION.md).

Living implementation contract. `Implemented` describes a bounded capability present in code; `partial` retains the listed gaps; `planned` means no implementation. Finishing this integration does not complete P0/P1 or establish production readiness.

## Historical 0.2 integration checkpoint — PRs #1–#7

The earlier integration combined PRs #5 (data/cache), #6 (configuration/secrets/resilience), and #7 (macros/contracts/CLI) on merged PR #4, `main` at `f2a9be8`. It adds no product workstream. All three source heads passed independent CI; the combined revision has its own checks. [VERIFICATION.md](../VERIFICATION.md) records source evidence, current-head verification and the historical eight-job #1–#3 integration. The committed lockfile, optional features and all validation gates belong to one workspace. See the [integration ledger](INTEGRATION-PRS-5-6-7.md).

| Workstream | Implemented slice | Still partial or pending |
|---|---|---|
| Resource lifecycle | Bounded DAG/startup/rollback/cleanup; current snapshots; explicit recovery plus opt-in supervised polling, finite automatic attempts, capped backoff and hysteresis | Failed-start replacement, transition-event stream, distributed retry coordination and production-scale soak |
| HTTP lifecycle and policy | One coordinator and absolute deadline; scoped permits through response EOF/error/drop; restrictive access/limits; correlated errors; native HEAD; bounded connection capacity and graceful/forced drain | CPU/response-byte budgets, raw-driver propagation, complete policy export and full transport-disconnect guarantees |
| Task supervision | Existing bounded/named owner, stable IDs/outcomes, bounded completion history and absolute shutdown deadlines; facade shares owner with application tasks and health polling before resource cleanup | Arbitrary-task discovery, restart policy, blocking-work isolation and process-memory bounds |
| CLI/test runner | One runner for in-process, owned loopback and named authorized read-only live targets; per-case factory with bounded setup/teardown requests; shared SecretProvider credentials; response assertions; additive v1 reports/stable exits; new/add/generate profiles, build/dev/watch and explicit SQLx migrate | Compiler-derived dependency maps, compiler-derived incremental selection, production TLS/proxy acceptance, fixture backends beyond explicit PostgreSQL scopes/SQLite in-memory, automatic property/fault generation |
| Contract | Optional endpoint/model macros; typed Draft 2020-12 schemas and status/media registry; OpenAPI 3.1 security metadata; CLI registered response checks | Complete stream/binary/query schema enforcement and broader client schema/media coverage; ADR 0015 adds bounded runtime body checks and breaking gates |
| Optional adapters | Integrated PostgreSQL/SQLite/MySQL, SQLx migration/typed transactions, Moka/Redis/Valkey typed cache-aside/L1-L2; explicit provider-backed startup and controlled native options (ADR 0020); legacy reqwest plus managed outbound egress/deadline/resilience | Secret rotation, production TLS/DNS/failure acceptance and HTTP2/live-socket pooling |
| Verification | Linux/Windows/default/all-feature/no-default/Clippy, source/lock, CLI, 34 feature combinations plus CLI migration combinations and generated-project jobs and isolated services; paired measurement workflow and explicitly executed bounded lifecycle soak | Exact head results in VERIFICATION; ADR 0018 adds declared MSRV and dependency/license gates; production-scale performance acceptance and publication decision remain open |

### Historical completed implementation slices

These capabilities are implemented and have upstream regression evidence; their integration results are tracked separately in [VERIFICATION.md](../VERIFICATION.md):

- [x] Combine all three increments and verify cross-crate cancellation/cleanup, protocol/schema inference, locked dependencies and existing regression suites in Linux/Windows CI. This records the earlier #1–#7 integration slice, not the current #13–#15 verification or wider P0 phase.

- Core startup cancellation/result ownership, global deadlines, successful-sibling rollback, shutdown continuation and state/recovery races; bounded task identities, outcomes and shutdown ownership. See [CORE-LIFECYCLE.md](CORE-LIFECYCLE.md) and ADR 0006.
- Restrictive endpoint limits and shared profile capacity; method/HEAD/nested-router policy binding; request cancellation and dependency-future deadlines; safe RFC 9457 normalization. See [V0.2-GUIDE.md](V0.2-GUIDE.md) and ADR 0007.
- Registered fixtures, isolated factory lifecycles, authenticated/negative requests through real middleware, offline response checks, report/exit contracts and fresh-build watch behavior. See [CLI-RUNNER.md](CLI-RUNNER.md) and ADR 0003.

The integration additionally checks the boundaries between these capabilities: facade ownership after core startup, cancellation and cleanup ordering, CLI route/status/schema inference, and shared dependency/CI/documentation consistency. A task is not marked verified solely because a regression source exists.
