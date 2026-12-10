# Integration of PRs #17, #18 and #19

## Revisions and purpose

The integration is based on main `c001c292b458a05eda96ca9e6a4959d29339b39d`,
after PR #16. The integration commit has that main and these three source heads
as parents, preserving their histories on the separate integration branch.
The initial authoring operations did not merge or alter the source branches.

| Source | Exact included head | Contribution |
|---|---|---|
| [#17](https://github.com/ugur-murat-alt/ApiKit/pull/17) | `f56a625a609195d864c7de05d15f1adadcfacfe2` | Security, SQLx/SQLite fix, 0.3.0, MSRV and release gates |
| [#18](https://github.com/ugur-murat-alt/ApiKit/pull/18) | `80f48b94e6d4f35fa45747364d0cb1c6809087fe` | Measured lifecycle/schema allocation reductions and active benchmarks |
| [#19](https://github.com/ugur-murat-alt/ApiKit/pull/19) | `f90e89abd96875cd2fe56a105a71cb5b51c79380` | Real multi-tenant orders/inventory reference and honest source comparison |

Source workflow successes are independently verified. They do not substitute
for the combined PR's results, which are recorded in [VERIFICATION](../VERIFICATION.md).

## Dependency and compiler boundary

The product remains unpublished APIKit **0.3.0**. Its native SQLx consumers use
**0.9.1**; SQLite requires **libsqlite3-sys 0.40** and the linked version floor
introduced by #17. The old SQLite and RSA advisory exceptions remain absent.
No registry checksum, advisory ignore, broad license allowance or quality gate
is invented to make the integration pass.

Rust **1.95.0** is declared across product, benchmark and reference workspace
members. The existing Linux/Windows MSRV jobs compile all three workspaces.
Reference runtime/Clippy/SDK acceptance runs on that floor; the independent
quickstart contract workflow retains its stable-toolchain coverage.
All five committed Cargo locks are audited; the reference's actual dependency
and license inventory is checked with the same policy as the product.

The root lock combines #17's real Cargo-generated graph and #18's existing
pin-project-lite dependency edge. Benchmark and reference resolutions must
pass their unchanged committed-lock checks. If Cargo or rustfmt produces a
correction, the failed run remains failed, the exact generated content is
reviewed and committed, and the next revision must pass unchanged gates.

The SQLx upgrade exposes a real source incompatibility in the reference's
dynamic schema-identifier queries. Only bounded validated identifiers use
upstream `AssertSqlSafe`; request/domain values remain bound. Identifier
validation also protects direct resource construction, cleanup and health
queries. Native transaction rollback, fencing and verified migration TLS remain.

## Runtime and CLI decisions

The request coordinator, resolved private route state, verified principal,
absolute OperationContext, capacity lease and response-body ownership remain
the existing owners. #18's concrete timer/cancellation futures, expiry value,
validator preparation reuse and bounded traversal are retained. Authorization
still precedes cache/replay; schema checks remain inside the original budget
and validate persisted/delivered representations. No second manager or router
is introduced.

For local CLI fixtures, each isolated factory case reserves one real loopback
listener before resource startup. Setup, main request and teardown share its
actual authority. Each phase still owns one bounded HTTP/1 exchange, cancellation
and joined shutdown. The listener stays owned through case cleanup and is then
released. Bind failures remain runtime failures and no resource startup occurs.

The idempotency fingerprint still includes Host; arbitrary Host/proxy overrides
remain forbidden. No fake authority or shared transport configuration changes
the security contract. The reference requires all 20 local fixtures including
the original expected-201 replay, plus a single-stock-effect teardown assertion.
Its old expected-201/actual-409 result remains historical evidence.

Composed MSRV acceptance also exposed a large cache-loader poll stack. The
existing cache owner now lends a pinned loader state through one miss/bypass
load site, without a heap allocation or detached task; a custom !Unpin regression
preserves Drop before storage and admission/stripe release. Both complete local
fixture suites pass after this fix. A separate exact-millisecond native Redis/
Valkey index cutoff is aligned without changing the quota window, retry policy
or fail-closed missing-state checks. Historical failures and the limits of their
causal diagnosis remain in VERIFICATION. Fresh job reports prevent stale cached
success or failure artifacts from being attributed to the new run.

## Eleven reference findings

[REFERENCE-API](REFERENCE-API.md) records a separate disposition for every finding.

| Finding | Combined disposition |
|---|---|
| Transaction body domain errors | Existing bounded bridge retained; generic API ergonomics open |
| Typed Idempotency-Key contract | Runtime rejection and supported generated-client header configuration retained; typed registry/export work open |
| Transactional audit preparation | Redaction and same-business-transaction SQL audit retained; public preparation ergonomics open |
| Fixture schema owner | Existing application resource and cleanup fence retained; generic fixture support open |
| Native pool options | Validated transaction-local schema and verified TLS retained; options ergonomics open |
| Typed cache loader errors | Existing bounded result slot and strict failure semantics retained; API work open |
| Disposable coordination cleanup | Owned-service disposal retained; uncertain production evidence must survive |
| Migration TLS | Verified local certificate acceptance remains mandatory |
| Infrastructure volume | Recomputed per-file evidence; >=80% target remains unmet |
| Local Host/port replay | Direct integration defect fixed; all local cases must pass |
| Referenced query scalar/enum generation | Existing typed field-level schema workaround retained; general shared SDK/export support open |

The SQLx source and dependency compatibility repairs are additional integration
work, not a claim that those broader ergonomic gaps are solved.

## Performance interpretation

Public raw/main/head workloads compare with actual main `c001c29`. Active
raw/control/head workloads use security-only source #17 `f56a625` as their
explicit immutable control for this old main. All active variants therefore
use patched SQLx/SQLite. This measures the combined runtime changes against
the same security dependency basis; it does **not** measure the security
upgrade's effect against the old active graph.

Only the unmeasured raw member is removed from the copied baseline workspace
to avoid the old/new optional SQLite native-link collision. Measured executable
sources are unchanged; native Axum is built from the candidate workspace.
Both manifests, active dependency pins and two-way inactive differences are
archived. Active pin or shared source/checksum drift still fails.

The existing nine paired trials, balanced order, bootstrap intervals, raw
observations and separate DHAT/Callgrind profiles remain. Hosted-runner results
and client saturation limit capacity conclusions. Allocation savings do not
establish throughput/P99 targets. Security-mandated SQLx, SQLite and crypto
changes are disclosed in [PERFORMANCE](PERFORMANCE.md).

The measured product `f9a826f` completed
[all nine performance jobs](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002)
on Rust 1.100.1. Public resources DHAT falls from 62 to 52 allocations/request
and 19,220 to 16,922 bytes/request; separate marginal instructions fall from
48,860.2 to 43,898.8. Against actual main, the zero-resource paired throughput
effect is +4.44% [95% interval +0.19, +8.43], P99 -8.30% [-11.90, -1.67] and CPU
-7.49% [-9.74, -5.77]. These improvements do not close the raw-Axum target:
four of five public head/raw cases are outside targets, echo is inconclusive,
and active SQLite throughput is -7.31% [-10.02, -5.13] against raw. Auth/cache/schema
head/raw conclusions remain inconclusive. The active schema/control P99
improvement of -13.33% [-25.25, -0.80] uses the patched security control only.
The 11 artifact digests and full positive/negative tables are retained in PERFORMANCE.

## Remaining acceptance

P0/P1, production TLS/issuer/proxy, deployment-specific object permissions,
durable distributed outcomes, dedicated-load/soak and publication remain open.
The <3% throughput loss, <5% P99 growth and >=80% infrastructure-code reduction
targets are unchanged. There is no new advanced module or package/tag
publication. The externally recorded repository merge is distinguished below
from the authoring session, which did not issue a merge operation.


## Verified product and documentation follow-up

Product `f9a826f1b2bbada624464148f6eae1d681f0f933` passed the 51-job Rust
workflow, four security/compatibility jobs, the existing Contract/SDK job and
all three reference jobs, plus nine performance/provenance jobs: **68/68**
in total. Measurement job success does not establish performance targets.
Each Redis/Valkey profile passed 33 scenario groups
and 20/20 fixtures in both modes, including 201 replay and one stock effect.
The real generated Rust/TypeScript clients and CLI build/dev lifecycle passed.
Exact runs and the earlier failures remain in [VERIFICATION](../VERIFICATION.md).

The reference source count is 1,333 APIKit / 1,440 raw Axum infrastructure lines,
plus 628 shared business lines per app: 7.43% infrastructure and 5.17% total
runtime-source reduction. The 80% goal remains unmet; full product parity is
not inferred. Performance results identify their measured product revision,
actual compiler, public main and security-only active control separately.

The final report update changes Markdown documents only. Product source,
tests, manifests, locks, workflows, fixtures, SDK consumers and benchmark inputs
remain the measured product's tree; the same required CI gates remain enabled.
During report finalization GitHub recorded PR #20 as merged by
`ugur-murat-alt` at 2026-12-10 19:52:00 UTC, producing main
`c59de8cda0474919a5ea8191118689716cd62321`. Its Git tree is identical to measured
product `f9a826f` (`1070cffe02a31a8ad41a97204e37ffc52af9acde`). The final documents
are submitted separately from that main on `docs/pr-17-18-19-integration-results`.
This follow-up changes only Markdown and is left unmerged; it does not claim
new measurements for the documentation SHA or introduce a package release.
