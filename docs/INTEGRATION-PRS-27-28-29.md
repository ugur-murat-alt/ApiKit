# Integration of PRs #27, #28 and #29

Base: current main `b6eeae77c85f192439965b034d48ddf2de820f8a`.
Integration branch: `integration/pr-27-28-29`. The three source histories are
retained; no source PR or integration PR is merged by this work.

## Source provenance

The current source heads and their complete GitHub Actions job lists were read
on 2026-12-11, rather than inferred from PR descriptions. Every listed run is
`pull_request`, has the exact source head SHA, and completed successfully.

| Source | Exact head | Successful workflows / jobs |
|---|---|---:|
| [#27: jobs](https://github.com/ugur-murat-alt/ApiKit/pull/27) | `435b44cfc231a359c6df80cb87646445f068a945` | 5 / 73 |
| [#28: events/webhooks](https://github.com/ugur-murat-alt/ApiKit/pull/28) | `125ef651a295f84e6f0dd2ca8d60f7cb49e9ce4f` | 5 / 74 |
| [#29: gRPC](https://github.com/ugur-murat-alt/ApiKit/pull/29) | `fd6d139e1eeca2eed83fed4615c07f0e6e623522` | 5 / 75 |

| Workflow | #27 | #28 | #29 |
|---|---|---|---|
| Rust CI | [56/56](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48766340356) | [57/57](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48769813297) | [57/57](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48779267093) |
| Security and compatibility | [4/4](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48766340440) | [4/4](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48769813423) | [4/4](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48779267076) |
| Orders reference API | [3/3](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48766340276) | [3/3](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48769813189) | [3/3](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48779267077) |
| Contract and SDK | [1/1](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48766340322) | [1/1](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48769813310) | [1/1](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48779267035) |
| Performance and allocation baseline | [9/9](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48766340330) | [9/9](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48769813520) | [10/10](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48779267074) |

There were no failed, cancelled or skipped source **jobs**. Conditional steps
inside successful jobs are a different scope. Source success does not establish
combined-head correctness; candidate results belong in [VERIFICATION](../VERIFICATION.md)
and the integration PR.

## Composition and ownership

ADRs [0023](adr/0023-grpc-transport.md),
[0024](adr/0024-supervised-background-jobs.md) and
[0025](adr/0025-events-webhooks.md) keep one Resource Lifecycle, registry,
OperationContext and application TaskSupervisor. The merge retains each module's
configuration, runtime binding, discovery fields, CLI entry points and examples.
No replacement scheduler, event broker, protocol implementation or task owner is
introduced.

The source branches checked `job workers + health worker` and `event consumers +
health worker` independently. Both checks could pass while their combined
reservation exceeded the application supervisor capacity. The integration
preflights the aggregate before resource I/O; existing single-module diagnostics
remain compatible and the mixed case has `AK_BACKGROUND_TASK_CAPACITY`.
Runtime gRPC producers and application tasks still compete for the same
remaining bounded capacity, with visible rejection when it is full.

### Admission, deadlines and shutdown

| Work | Acceptance and completion | Shutdown boundary |
|---|---|---|
| gRPC | Request admission is separate from native successful terminal status; client timeout may only tighten the operation deadline. | Existing server request/connection drain, then cancellation/force; supervised producers stop before resources. |
| Jobs | Submission reserves a bounded volatile slot; result/state is separate from submission. | Close rejects new work and cancels/joins pending and active jobs, as in ADR 0024. It does not promise completion of every accepted job. |
| Local events | Atomic local fan-out admission is separate from handler completion. Accepted work has its own deadline including queue time. | Close rejects publication and drains accepted events under their deadline and the supervisor cutoff, before resources stop. |
| Webhooks | A signed send uses the caller's operation, explicit managed destination and finite retry policy; 2xx is receiver acknowledgement. | In-flight handlers share event/job/request ownership; cancellation after dispatch can leave an unknown remote effect. |

A job must publish before event admission closes for the event to be accepted.
A multi-stage chain is neither a transaction nor durable delivery. No change to
shutdown semantics silently upgrades an accepted job or HTTP acknowledgement
into guaranteed business completion. Process loss, noncooperative work and
escaped native handles retain their documented limits.

### Identity and contracts

The existing verifier establishes PrincipalContext and trusted tenant scope.
gRPC metadata, job payload fields and serialized event attribution cannot create
authenticated identity. Trusted in-process application code owns job submission
authorization and any policy revalidation needed for delayed execution. Events
recheck retained principal validity; webhook verification authenticates exact
raw bytes and does not infer all business permissions.

The source #29 compatibility repair is preserved: legacy constructible
`CaseReport`/`TestReport` and runner return types remain intact, while
`DetailedTestReport` retains native status and payload-assertion evidence for
CLI JSON. Jobs, gRPC and events use the existing discovery/check/doctor paths.
Doctor reports lifecycle/health, not job execution or webhook delivery.
REST, WS/SSE and OpenAPI/SDK keep their existing gates and contract boundaries.

## Target reporting

The target set is `product-targets-2026-12-11-v1`; the additive evaluation schema
is version 1. [PRODUCT-TARGETS](PRODUCT-TARGETS.md) supplies both primary and
advanced thresholds. Existing benchmark `targets` and source-measurement
`arithmetic_80_percent_threshold_met` retain their historical definitions.
Past measurement files are preserved; current reference counts use a separate
`code-volume-pr-27-28-29.json` artifact.

Each new verdict records its comparator, data, applicability, confidence and
exclusions. Missing, failed, incomparable or insufficiently repeated evidence
cannot become a pass. Threshold-overlapping intervals are inconclusive. Previous
APIKit regression and enabled-unused observations are distinct from equivalent
direct-Axum acceptance. Active gRPC/jobs/events/webhooks performance and matched
human/agent productivity remain unmeasured in this integration.

## Validation scope

Existing Linux/Windows, default/all-feature, MSRV 1.95, source/locked resolution,
strict Clippy, audit/license, SemVer, generated Rust/TypeScript SDK, REST,
WS/SSE, PostgreSQL/Redis/Valkey reference and performance gates are retained.
Four independent feature combinations cover `jobs,events`, `jobs,webhooks`,
`grpc,jobs` and `grpc,jobs,webhooks,auth-api-key`. Normal/build dependency checks
also cover optional workers/events/webhooks without introducing codegen or
unrelated transport dependencies into consumer graphs.

Cross-module regressions exercise aggregate startup capacity, actual typed
gRPC-to-job-to-event-to-signed-webhook work against owned loopback resources,
and cancellation/drain before resource cleanup. CLI composition regressions
keep discovery/probes distinct from real isolated job execution. All five new
regressions actually passed on Linux and Windows at combined product
`a3a70ecacd9dd861a54966d7991fc91b50e45ab8`. The separate `grpc,jobs` feature job
passed 9/9 CLI regressions without all-feature unification. All five exact-head
workflows passed **82/82 jobs**, with no failed, cancelled or skipped jobs;
[VERIFICATION](../VERIFICATION.md) records the run links and the earlier failed
formatting checkpoint without rewriting it as success.

The [measured results](PERFORMANCE.md) are narrower than functional acceptance.
Authentication/cache direct-Axum CPU overhead misses both target levels; the
separate cache comparison with main shows a statistically bounded throughput
loss. Other timing results are mixed; allocation confidence, new active-module
performance and matched productivity remain unverified. The source snapshot's
16.81% infrastructure and 16.92% infrastructure/configuration reductions have
unequal capability scope and cannot pass the applicable 20%/40% targets.

Transactional Outbox, Object Storage and Plugin Interface remain next-round
work. There is no package publication, license/MSRV change, production-readiness
claim or inferred product-target success.
