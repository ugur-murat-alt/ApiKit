# Product targets and acceptance methodology

Status: product-owner-directed target revision, effective for new development
once merged. This is the current product measurement contract, not evidence
that a target is already met and not authorization to publish or declare 1.0.
[ROADMAP](../ROADMAP.md) remains the scope and phase plan; [AGENTS](../AGENTS.md)
defines the implementation contract. Existing ADRs, verification ledgers,
benchmark artifacts and historical results retain their original scope and
thresholds. Where a historical target conflicts with this document, use this
document for future product assessment.

## Purpose and boundaries

The 2026-12-13 product-owner decision permits replacing inadequate unpublished
APIs/examples without backward-compatibility shims (ADR 0035). It changes no
numeric target or historical measurement. Revised consumers need new versioned
tasks, matched native baselines and acceptance; old raw results and report
meanings are retained. The [current roadmap](../ROADMAP.md) adds byte/live-data,
compression and optional payload-protection work within the existing portfolio.

E1 adds the predeclared applicable identity/session profile with a full direct
Axum comparator. Its [scope and source report](../examples/identity-workflow/comparison.json),
[frozen acceptance](E1-IDENTITY-ACCEPTANCE.md) and
[execution ledger](E1-IDENTITY-EXECUTION.md) are new evidence, not replacements
for historical SQLite/enterprise results. Shared authored session/provider glue
counts on both sides. A protocol run, an observational agent cohort with unknown
provider telemetry, or debug-process resource samples do not satisfy the distinct
browser, qualified-productivity or matched-runtime gates below.

APIKit is a comprehensive, modular Rust API development infrastructure for
humans and coding agents. Its job is to remove repeated application-level
infrastructure work, make standard behavior safe and discoverable, and let
developers focus on domain behavior, data and explicit business/security
policies. APIKit's own source-line count is not a minimization target.
A justified addition to APIKit is beneficial if it reduces recurring consumer
effort or provides a useful, verified capability without sacrificing quality.
Unused optional mechanisms should impose no measurable runtime work.
Keep domain decisions with the application and retain controlled access to
native libraries. Continue the full roadmap, including optional advanced
transports and integrations; do not narrow the product around one example,
one benchmark or one language-model workload.

## 1. Developer and coding-agent productivity

Reductions are relative to an independently reasonable implementation of the
same declared task and acceptance profile without APIKit (or a named comparable
tool, clearly identified). All targets are hypotheses to verify.

| Metric | Primary target | Advanced target |
|---|---:|---:|
| Recurring application infrastructure source code | **>=20% reduction (minimum)** | >=40% |
| End-to-end API development time | >=30% reduction | >=50% |
| Agent token consumption | >=25% reduction | >=50% |
| Agent tool calls | >=25% reduction | >=50% |
| Error-correction cycles | >=30% reduction | >=50% |
| Infrastructure configuration operations | >=30% reduction | >=60% |

The 20% minimum applies to relevant application profiles and tasks with
substantial recurring infrastructure that APIKit is intended to manage, not
to domain logic or to every trivial endpoint. Declare applicable profiles,
tasks, acceptance conditions and exclusions before collecting results. Report
each applicable profile independently; do not hide a failing result behind a
portfolio average or retrospectively declare it out of scope. For minimal
profiles with little or no reducible infrastructure, report absolute counts
and mark the reduction target not applicable with a reason.

### Code accounting

- Use the same domain requirements, data model and business semantics. Count
  application-authored infrastructure (routing, policy registration, lifecycle,
  configuration/wiring, validation/error mapping, data and cache integration,
  telemetry, contract and similar code) separately from domain logic.
- Publish physical and nonblank/noncomment source lines, counting rules,
  per-file classifications and hashes, including both implementations'
  application-level wiring. Report authored configuration, manual contracts,
  scripts, fixtures/tests and generated output separately. Also report a
  combined authored-infrastructure burden including configuration and manual
  glue; moving code into configuration, build scripts or generated templates
  that consumers must maintain is not by itself a productivity win.
- For a predeclared metric with baseline B > 0 and candidate C, reduction is
  100 * (B - C) / B. Report increases as negative reductions and report absolute
  values; a zero denominator is not a percentage success.
- Exclude dependency/library implementation source and unmodified generated
  output symmetrically. Count necessary hand-written edits, including generated
  code workarounds. Keep the measured business behavior and quality equal.
  Do not pad the comparator, manipulate formatting, reclassify business code,
  delete requirements, or replace useful explicit policy with unsafe magic to
  achieve a line target.

### Time and agent accounting

Use a fixed written task and executable acceptance suite. For human tasks,
report elapsed task-to-accepted-result time, including debugging, dependency
and configuration setup and required verification; record machine wait time
separately. For agent tasks, use matched model/version, effort, permission and
tool budget, initial context, available documentation, repositories, hardware
and warm/cold cache conditions. Each implementation starts in a clean
independent workspace; avoid transferring the answer from the first variant
into the second. Record all attempted runs and failures or timeouts.

Record wall time, total reported input and output tokens (cache/reasoning and
billed cost separately when available; unavailable data is unknown), actual
tool invocations including failed calls, correction cycles (a failed required
check followed by a corrective attempt), and distinct manual configuration
operations. Count documentation lookup, retries and verification in both
variants. Automation is part of the benefit, but required checks may not be
skipped. Use multiple matched trials, publish distributions and success rates
and separate cold from warm results. Do not claim a productivity win from
fewer tokens or faster failed/incomplete tasks. Report time-to-success on
successful tasks alongside the full attempt count; do not discard failed
tasks silently. Unmeasured metrics remain unmeasured.

### ADR 0030 measurement scope

The post-PR-34 [developer portfolio](DEVELOPER-PRODUCTIVITY.md) predeclares
minimal service-free and disposable SQLite CRUD profiles, and retains the
enterprise reference as a separate comparison. Minimal's little recurring
infrastructure makes its percentage target not applicable; absolute counts
remain visible. SQLite is applicable within its written common acceptance
scope. Extra APIKit capabilities and unmatched general behavior are disclosed,
not counted as whole-product equivalence. Each profile retains its own result;
a portfolio mean cannot hide a missed target.

Physical/nonblank/noncomment source, authored configuration and combined burden
are separate. Actual acceptance and CLI command durations do not measure
task-to-success development time. Selected discovery output bytes do not measure
agent tokens. Human/agent time, tokens, tool calls, correction cycles and manual
configuration operations require the matched evidence above and remain
unverified when absent. Existing target identifiers and historical reports are
unchanged; local executed results are distinct from hosted CI or release approval.

### ADR 0033 consumer-cost follow-up

The post-PR-38 increment retains these same applicable profiles, direct-Axum
comparators, runtime classifications and thresholds. New source reports assess
the updated consumers independently and retain configuration-inclusive burden;
old misses are not overwritten. The separate
[maintenance-task experiments](../examples/developer-productivity/experiments/README.md)
predeclare new SQLite and enterprise changes, executable acceptance and clean
independent arms. They support the human/agent accounting above but do not
substitute controller tests or reference execution for task trials. Unknown
provider usage stays unknown, and incomplete acceptance cannot count as task
success. [ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md)
records the API decisions and evidence limits. Target-set identifiers and
primary/advanced numerical requirements are unchanged.

## 2. Runtime performance and resource efficiency

The post-PR-38 [ADR 0032 evidence](performance/verified-gaps-pr38/README.md)
and [scoped inventory](verification/verified-gaps-pr38-targets.json) assess
confirmed gaps against the same target identifiers and numeric limits below.
Repeated allocations, excluded-module controls and startup/idle observations
have their own scope; an all-feature unused executable is not disabled-module
evidence. The preceding combined report remains historical and is not relabelled
as a result of this candidate.

Compare APIKit with an application using Axum/Tokio and the necessary mature
dependencies directly, under matched **observable behavior and safety
guarantees** for the workload. A separate comparison against the preceding
APIKit main measures regression/improvement, not raw Axum overhead.
Raw Axum is a baseline application without APIKit, not a competing package
that duplicates APIKit's product scope.

The [leadership objectives](../ROADMAP.md#performance-leadership-objectives-2026-12-16) quantify the desired advantages separately from these limits.

**Performance objective (2026-12-16).** Outperform the equivalent direct
Axum implementation on completed work. The following overhead limits remain
regression gates. Passing one is insufficient to claim a win. Report the
bare Axum floor, the incremental cost of matched behavior and the remaining
APIKit delta separately. Aim for higher throughput and lower latency, server
CPU, peak RSS and allocations. Claim an advantage only for a named workload
and metric whose paired 95% interval is entirely favorable, with parity and
error checks intact. Report losses alongside wins. Compare bare Axum directly
as well, identifying any missing behavior. Never pool unlike workloads.

| Metric (relative to equivalent direct Axum application) | Primary maximum overhead | Advanced maximum overhead |
|---|---:|---:|
| Throughput loss (successful complete responses/sec) | <=10% | <=3% |
| P50 latency increase | <=10% | <=3% |
| P99 latency increase | <=15% | <=5% |
| Server CPU per successful completed request increase | <=15% | <=5% |
| Server RAM (sampled peak RSS) increase | <=20% | <=10% |
| Allocation count per successful completed request increase | <=15% | <=5% |
| Disabled optional modules' runtime work | No measurable additional work | No measurable additional work |

For matched load, also report P95, error/timeout counts, total server and load
generator CPU, allocated bytes/request, live allocations, peak and idle memory,
startup, release binary sizes and feature/dependency/build cost. Report
enabled-but-unused features separately from disabled and actively exercised
features. A small observed difference inside measurement uncertainty is not
proof of literal zero cost; use feature graph and code-path evidence as well.

Use the existing [performance harness](PERFORMANCE.md) and provenance rules:
same host, compiler/build profile, equivalent dependency pins or documented
necessary differences, inputs, concurrency, protocol, security policies,
response consumption, error conditions and resource limits. Record exact
revisions, feature flags, hashes, repetitions and raw results. Ensure the
load generator is not the capacity bottleneck for a capacity claim.
Separate instrumentation from timing. Use repeated paired trials with 95%
confidence intervals; where the interval overlaps a threshold, report
inconclusive, not pass. A missing measurement or materially unequal
workload is unverified. Failed/invalid response measurements do not prove
performance acceptance. Preserve separate per-scenario results, including
regressions. Dedicated hardware, independent load generation/open-loop
overload, production-like transport/services and relevant long soaks are
required for production performance claims.

Primary and advanced are two distinct target levels, not automatic CI merge
gates on shared runners. For upper-bounded overhead, a measured confidence
interval entirely at or below the limit supports a pass, entirely beyond it
supports a miss, and otherwise is inconclusive; use corresponding lower-bound
logic for reductions. Metrics without repeated or comparable evidence cannot
be promoted to full acceptance. Existing benchmark reports classify their
legacy strict throughput/P99 thresholds (<3% loss / <5% increase), which
remain useful advanced evidence. Do not relabel old reports as primary passes.
A future measured-reporting change may add both target levels and the missing
metrics additively; no existing CI correctness, security, compatibility or
measurement integrity gate is weakened by this document.

## 3. CLI and agent experience

| Capability | Target / evidence |
|---|---|
| Fast endpoint result | <1 second for a simple, service-free local test on an already built/warm application; measure command invocation to complete report, including startup/cleanup attributable to the command, excluding compilation; report cold/real-service paths separately |
| Project and endpoint creation | One documented command per operation, verified with actual generated projects |
| OpenAPI | Automatic generation from the single authoritative route/schema registry |
| SDK | One documented command per supported target; generated code compiles and talks to the actual API |
| Discoverability | Machine-readable endpoint/resource/policy/feature/schema/test inventory from actual implementation |
| Diagnostics | Stable error code, relevant resource/contract and actionable fix when known; no invented commands |
| Documentation | Executable, CI-verified examples; clear supported feature combinations and migration notes |
| Test selection | Prefer affected tests when completeness is established; conservative broader fallback otherwise |
| Agent workflow | Complete representative tasks using the public documentation, discovery and diagnostics without scanning the entire library source; record actual model/tool evidence |

These are product experience targets, not a claim that every command or
transport already implements them. Retain real runner, registry and report
contracts; failures and skipped required cases remain visible and non-green.

## 4. Comparison lanes and reference portfolio

Keep comparison lanes separate:

| Lane | Comparator | What may be concluded |
|---|---|---|
| Runtime overhead | Behavior-equivalent direct Axum application and separately previous APIKit revision | Per-workload runtime/resource cost and regression |
| Developer productivity | Reasonable independent implementations of the same feature and acceptance brief | Authored burden, task-to-success time and maintenance effort |
| Agent productivity | Matched coding-agent trials on the same task, different implementation approach | Token/tool/correction costs, success rate and time |
| Product capabilities | Version-pinned higher-level alternatives, e.g. Loco and Poem OpenAPI where applicable | Feature coverage, supported behavior, ergonomics and tradeoffs; not blanket framework parity |
| Technical quality | Explicit shared correctness, failure and safety acceptance | Reliability, isolation, compatibility and operability within tested scope |

Select references across the roadmap instead of treating orders/inventory as
the entire product:

| Profile | Coverage focus |
|---|---|
| Minimal REST | Basic routes, validation/errors and core overhead |
| SQL CRUD | Native SQL, migration, transaction, validation and pagination |
| Multi-tenant enterprise | Authentication/authorization, data isolation, cache, idempotency, audit and tooling |
| Financial API | Bounded execution, transactional correctness, concurrent operations, idempotency and latency |
| Realtime | WebSocket/SSE connection lifecycle, message flow, backpressure and cleanup |
| Distributed services | gRPC, resilience, messaging/event delivery and shared ownership |
| Background processing | Jobs, transactional outbox, task supervision, storage/worker failure behavior as applicable |

Existing quickstart and orders/inventory references remain useful; the full
portfolio is planned work, not a list of implemented examples. Each profile
has a versioned capability matrix, comparable behavior/acceptance scenarios,
declared exclusions and provenance. A partial common-profile code comparison
cannot establish whole-product parity. For unequal product scopes, show extra
capabilities separately rather than assigning them zero value or inflating the
comparator with unnecessary hand-built features. Use established tools for
both implementations when reasonable.

The [background-jobs example](../examples/quickstart/examples/jobs.rs) adds an
implemented first background-processing slice (ADR 0024): volatile bounded
immediate/delayed/fixed-delay execution, resource/task ownership and isolated CLI
assertions. Its applicable comparison scope excludes durable restart delivery,
Event Bus and Transactional Outbox. A future baseline must match the supported
queue, overlap, retry, timeout, cleanup and observation guarantees. Consumer-code,
time, agent-cost and runtime target verdicts for this slice remain unverified;
successful capability tests alone do not satisfy a numerical target.

## 5. Non-negotiable quality and prioritization

Security, correctness, explicit access/tenant policy, resource ownership,
bounded queues/tasks/connections/retries, deadline/cancellation, optional
feature isolation, explicit contract evolution, real integration tests, safe native escape
hatches and secret redaction are mandatory. Existing audit, license, MSRV,
SemVer, format, lint, contract and functional gates remain. A missing capability,
failed check, skipped acceptance or unverified claim cannot count as success.
Do not sacrifice a guarantee to improve a metric.

Suggested planning weights (not a composite acceptance score or permission
to trade security for speed): developer/agent productivity 30%, security and
reliability 25%, runtime performance/resource efficiency 20%, capability
coverage 15%, maintainability/evolvability 10%. Keep advancing useful roadmap
capabilities and ergonomic improvements together. The product owner's
acceptance of a scope or release is separate from these measurements.

For the planned data-flow work (ADR 0035), predeclare protocol, direction,
representation/framing, TLS/payload protection, compression and equal safety
policies in each comparator. Add first-byte/event latency, messages and bytes
per second, wire bytes, CPU per byte/message, queued/live allocations and
post-load recovery. Do not label a per-message observation as CPU/request or
apply an unrelated denominator. Existing primary/advanced limits continue for
their applicable matched metrics; new metric thresholds must be declared
before trials. Disabled, enabled-unused and active costs remain separate.

## 6. Target history and reporting transition

The original >=80% infrastructure reduction figure was an unmeasured starting
hypothesis. It is retired as an active acceptance target, not deleted from
history. The new minimum is >=20% in applicable matched infrastructure
comparisons; the advanced goal is >=40%. Earlier 3% throughput and 5% P99
limits survive as advanced objectives; the primary limits are 10% and 15%.
The historical strict classifier is preserved until an explicitly reviewed
reporting change. Existing artifacts and fields such as
`arithmetic_80_percent_threshold_met` retain their original meaning; do not
silently reinterpret them or regenerate past evidence with a new threshold.

At the next relevant integration/measurement task, add explicit target-set
version and applicable primary/advanced verdicts to the existing measurement
tools without replacing historical fields or producing a false pass for
unmatched profiles. Record the data, comparator, applicability, confidence,
known exclusions and status (met / missed / inconclusive / unverified /
not applicable) for each metric. The target revision by itself implements no
new product feature and proves no new acceptance result.

### Implemented reporting transition: PRs #27–#29

The additive target-set identifier is **`product-targets-2026-12-11-v1`**, with
evaluation schema version 1. Existing runtime/allocation and reference-source
measurement tools emit primary and advanced assessments with explicit data,
comparator, applicability, confidence and exclusions. Their legacy `targets`,
`arithmetic_80_percent_threshold_met` and historical results keep their original
meaning; this version does not change a CI gate or retrospectively reclassify
an earlier measurement.

At the #27–#29 checkpoint the reference report was
[`code-volume-pr-27-28-29.json`](../examples/orders-inventory/measurements/code-volume-pr-27-28-29.json).
Both it and the prior `code-volume.json` remain historical. Current scoped
source measurements are linked from [DEVELOPER-PRODUCTIVITY](DEVELOPER-PRODUCTIVITY.md)
under ADR 0033; they do not change these historical observations.
Authored configuration/manual
glue and combined authored burden are reported separately from runtime source.
An unequal comparator cannot receive product acceptance from arithmetic alone.
Unmeasured productivity, insufficient allocation repetitions and unmatched
active gRPC/jobs/events/webhook performance remain unverified. See
[the integration ledger](INTEGRATION-PRS-27-28-29.md) for ownership and evidence
boundaries; complete portfolio acceptance is still open.

## Events and webhooks measurement scope (ADR 0025)

The first [event/webhook slice](EVENTS-WEBHOOKS.md) belongs to the distributed
services capability and technical-quality lanes. Its declared scope is typed
versioned events, process-local bounded subscriptions, external-adapter
contracts and signed webhook delivery/verification over the existing managed
HTTP/resilience/task infrastructure. Broker persistence, transactional outbox,
Background Jobs scheduling and production delivery operations are excluded
from this increment, not removed from the product roadmap.

Functional acceptance must distinguish queue admission, handler result and
receiver HTTP acknowledgement; exercise bounded overload, cancellation/drain,
identity/tenant boundaries, signature failures, replay and transient delivery
failures without contacting production targets. A successful fixture is evidence
only for its asserted outcome and cleanup.

No matched independent consumer implementation or repeated event/webhook load
trial is included in this increment. Infrastructure-source reduction,
developer/agent time/tokens/tool calls and active/disabled-feature runtime
overhead are **unverified** here. Existing orders/inventory counts and earlier
HTTP benchmark results cannot establish those measurements. All primary and
advanced thresholds, uncertainty rules and correctness/security gates above
remain unchanged.

## Transactional outbox measurement scope (ADR 0026)

The [PostgreSQL outbox](OUTBOX.md) extends the background-processing and
distributed-services capability/technical-quality profiles after PR #30.
Declare a matched comparison with business SQL and outbox insertion in the same
transaction, bounded concurrent claim/lease/fencing, persisted attempt/outcome
state, restart recovery, explicit activation/shutdown, scope-aware insertion
deduplication and actual destination acknowledgement. A volatile queue or a
benchmark that omits receiver effects is not an equivalent comparator.

Functional acceptance distinguishes committed business/outbox data, volatile
admission, handler completion, HTTP acknowledgement and persisted settlement.
Exercise rollback, conflicting duplicates, concurrent consumers, lease expiry,
stale completion, process/adapter reconstruction and uncertain effects using
isolated real PostgreSQL resources. Protocol mocks do not establish database
durability. Bounded retry exhaustion, unavailable services and unexecuted checks
remain visible; no exactly-once or unconditional eventual-delivery claim is
part of this acceptance profile.

For future measurements, report consumer-authored transaction wiring, migration
configuration, destination/inbox policy and operational setup separately from
shared domain code. Runtime trials must match database durability/isolation,
payload sizes, retry/acknowledgement semantics, worker/batch bounds and receiver
behavior, and separate disabled, enabled-unused and active costs. The existing
orders reference, job/event results and hosted HTTP measurements cannot stand
in for this new profile.

No matched consumer-source, human/agent productivity or repeated outbox runtime
measurement is supplied by implementation alone. Their primary and advanced
verdicts remain **unverified**. Database HA/failover, retention/reconciliation,
receiver production behavior and sustained operational load are separate
acceptance work. Existing target-set identifiers, historical evidence and all
quality gates remain unchanged.

## Static plugin interface measurement scope (ADR 0028)

The [static plugin interface](PLUGINS.md) is a capability and technical-quality
increment over the post-PR-30 application builder. Its applicable scope is
reusable downstream Rust resource/route/adapter composition with explicit
identity, semantic-version/interface compatibility, declared capabilities,
dependency-first registration and machine-readable discovery. The external
consumer example covers a graph-owned catalog and optional native memory
cache, including real domain responses and lifecycle behavior. Dynamic code
loading, binary ABI, hot replacement, process isolation, remote installation
and a marketplace are excluded from this increment.

Future comparisons should match the same resources, native drivers, access
policies, compatibility checks, diagnostic/discovery information, startup/
rollback/shutdown behavior and required verification. Count the downstream
plugin's manifest, registration code, Cargo feature/dependency declarations,
application wiring and tests as authored consumer work under the existing
accounting rules. Moving application wiring into a plugin crate does not by
itself establish a source reduction or developer/agent productivity gain.

Report feature-disabled, feature-enabled with no registered plugin and
actively registered/exercised plugins separately. Dependency-tree assertions
and absence of registration callbacks on the request path support an
implementation review; they do not substitute for matched runtime CPU/RAM,
allocation, binary-size or latency measurements. No matched independent
consumer implementation, repeated plugin load measurements or human/agent
trial is supplied by this interface increment. Its source-reduction,
productivity and runtime-cost target outcomes remain **unverified**. Existing
thresholds, uncertainty rules and all quality gates are unchanged.
