# Integration of PRs #39, #40 and #41

Date: 2026-12-13. Base: merged PR #38 main,
`88d72022b2ab9764522ee0535f8651936162c27e`.
Branch: `integration/pr-39-40-41`.
The product owner explicitly authorized review, integration/merge and roadmap
revision. Package publication, deployment and a license change are outside this
authorization. Production and numerical product acceptance remain separate.

## Source identities and independent CI

| PR | Reviewed source head | Scope |
| --- | --- | --- |
| [#39](https://github.com/ugur-murat-alt/ApiKit/pull/39) | `2bc72857011b27609a9a5a8410c5ac93996bce20` | Runtime/bookkeeping, body wakeups, worker linkage, PostgreSQL insert/quota and measurement tools; explicit incomplete performance evidence. |
| [#40](https://github.com/ugur-murat-alt/ApiKit/pull/40) | `dfda3d0a0f8dae37e7807e4917cacdf9c873fc4f` | CLI child deadlines, WS terminal backpressure reason and real identity/recovery/TLS/soak acceptance fixtures. |
| [#41](https://github.com/ugur-murat-alt/ApiKit/pull/41) | `72d9981f1bcfaa474b28de5d1d9267c1a53d21b2` | Safe error bridges, contract/dependency composition and independent productivity-experiment infrastructure. |

All five workflows completed successfully on **each exact source head**:
87 jobs per PR, 261 total, no failed/cancelled/skipped jobs. The
[job-level source CI snapshot](verification/integration-pr-39-40-41-source-ci.json)
records every run/job URL, head and outcome. This describes job execution;
ignored test definitions and production exclusions retain their own meaning.

| Workflow | #39 | #40 | #41 |
| --- | --- | --- | --- |
| Rust CI (69 jobs each) | [49111853631](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49111853631) | [49095826914](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49095826914) | [49096097494](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49096097494) |
| Security/compatibility (4) | [49111853636](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49111853636) | [49095826885](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49095826885) | [49096097481](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49096097481) |
| Contract/SDK (1) | [49111853632](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49111853632) | [49095826864](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49095826864) | [49096097497](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49096097497) |
| Orders reference (3) | [49111853627](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49111853627) | [49095826870](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49095826870) | [49096097485](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49096097485) |
| Performance/allocation (10) | [49111853668](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49111853668) | [49095826894](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49095826894) | [49096097493](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49096097493) |

The source discussions/review timelines were empty when reviewed. Source
branches are retained without rebasing or force pushes. Integration uses merge
ancestry for all three source parents, including the focused CLI repair, then
a documentation commit. The uploaded product checkpoint is `b35da3b540abcc5ddf4d7a32e1c35d05f515da80`; its tree
`23920ba5d76caffe772308d196eec3f6875d2af0` exactly matches local tested commit
`8ea5b2a8d0f02bae6d960d5e647a694d74cc4acd`. Every uploaded blob/tree was SHA-verified. GitHub commit metadata differs from local commit metadata.
Current combined checks are recorded separately in [VERIFICATION](../VERIFICATION.md);
old green jobs never authorize an unverified combined source.

## Review and resolution

| Area | Review conclusion / retained invariant |
| --- | --- |
| Ready-operation optimization | The same pinned future and original deadline/cancellation remain. `Poll<T>` drops out of scope before the slow-path await, avoiding output-dependent Send/Sync constraints. Ready/pending, cooperative-budget and single-drop regressions remain. |
| Public/active request path | Optional futures reduce public state while active-path allocation tradeoffs remain disclosed. Body interruption is checked before and after producer polling; Pending registers wakeups. Producer drop still precedes permit release. |
| Application workers | Existing typed builders install the same health/jobs/events entrypoints. Resource/task/cleanup ownership and explicit activation are unchanged. |
| PostgreSQL outbox | New insert/quota CTE remains inside the caller transaction. Namespace serialization and the following duplicate SELECT remain separate, retaining a fresh READ COMMITTED snapshot after lock wait. Both #39 waiter/quota tests and #40 process-death/reconciliation tests are kept. |
| Error and contract composition | Unknown commit/rollback takes precedence over domain mapping; no retry is added. `map_contract` still uses canonical validation. Redis typed dependencies remain existing resource-graph edges. |
| WS terminal reason | Timeout stores `Backpressure` in the existing connection context; explicit cancellation and a shorter expiry remain distinct. No new normal-message owner or permission path. |
| CLI compatibility | Deterministic classification does not replace real native oasdiff/Buf/generated-client gates. Exact failure categories, child-start/completion deadlines and output bounds remain. |
| Productivity experiments | Frozen tasks, independent workspaces/session declarations, complete attempted-run recording and unknown token data remain explicit. Controller tests are not completed agent productivity trials. |

Text conflicts in ROADMAP, VERIFICATION, FEATURES and CHANGELOG preserve both
increments. Current planning is now separated from historical checkpoints in
[ROADMAP-HISTORY](ROADMAP-HISTORY.md). Shared CI changes keep both recovery and
productivity checks; no lock, dependency, feature default or numeric threshold
was changed for integration. No source measurement is relabelled as a new run.

### Additional SDK deadline defect found during review

The native generator's completion check did not cover subsequent manifest and
OpenAPI durable writes or final directory publication. Those synchronous calls
could exceed the original command deadline and still return success. This
existed before #40; it is not a newly introduced source-PR regression.

The private finalizer now checks that same deadline at preparation/write and
publication boundaries. Expired staging never publishes; the existing temporary
owner cleans it. Synchronous writes/fsync/rename cannot be preempted. If rename
completed but is first observed after expiry, exit 3 and the explicit
`sdk_published_after_deadline` category retain the complete published output;
there is no unsafe rollback of a directory another process may use.

Two deterministic regressions exercise the real filesystem with only the clock
injected: expiry before/during metadata writes with cleanup, and normal/late
rename with complete output preservation. Existing native deadline tests remain.
[Contract tooling](CONTRACT-TOOLING.md) documents operator-visible behavior.

### Combined soak workload correction

The first combined head `19fe3c13089b4a6ac42c213dfc8e2a84f45dfd03` exposed a
test-load conflict: the maximum-speed loop consumed its 100,000-request worker
cap before the mandatory 20 seconds (observed failure after 13.40 seconds).
The requested duration was correctly rejected as incomplete. The following
wire soak did not run and its absent artifact was not counted as evidence.

Pace four-path bursts from the beginning at one-millisecond intervals, with
delayed missed ticks and deadline checks. This retains all 16 workers, the
original finite work/time bounds, failure paths, early-cap rejection and
ownership/reclamation assertions. It does not raise the cap, idle after
exhaustion, remove assertions or change a throughput acceptance threshold.
The [correction ledger](verification/integration-pr-39-40-41-soak-correction.json)
retains the failed run and focused correction evidence. The production
implementation and hosted gates are unchanged by this test-schedule repair.

## Product direction and unchanged acceptance gaps

[ADR 0035](adr/0035-product-evolution-and-data-flows.md) records the owner's
permission to replace inadequate unpublished APIs/examples and the boundaries
for complete developer/agent workflows, byte/live-data, compression and optional
payload protection. It changes policy and the plan, not their implementation
status. The request/resource/connection/task owners remain the foundations.

The roadmap keeps performance Q1 and reliability Q2 active alongside new
capabilities. In particular:

- PR #39 public RSS still misses the <=20% primary target; local and hosted
  cohorts are separate. Active allocations, enabled-unused residency/startup
  and the historical +6.19% Outbox regression remain open.
- PR #39's final local raw archive was not delivered. Reconstructed observed
  summaries do not replace original trial arrays. Recover and byte-verify
  those artifacts, or perform a separately labelled new campaign. Integration
  does not retroactively close the historical missing evidence.
- PR #41's >=20% scoped source arithmetic is not measured task time or agent
  token/tool savings; the advanced 40% and real independent trials remain open.
- PR #40's owned TLS relay, 600-second/10-request-per-second soak, single-node
  process recovery and lifecycle rule readback are not native-client TLS/mTLS,
  production capacity, HA/power-loss or actual age-based S3 cleanup acceptance.
- P0–P3 and R1–R8 remain open at their declared scope. This merge is integration
  of reviewed code, not production readiness or a release.

## Combined execution

The final candidate must pass the existing five hosted workflows, including
default/all-feature and Linux/Windows/MSRV, native services, feature isolation,
CLI/generated clients, contracts/protobuf, security and measurement integrity.
See [VERIFICATION](../VERIFICATION.md) for completed local/hosted runs and
remaining scope. Performance workflow success means the measurement machinery
executed; numerical verdicts must be read separately.
