# Q1 after PR #42 — measured candidate and retained evidence

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

## Current v2 record

The [independent v2 campaign](results-v2.md) records actual local Rust,
PostgreSQL and profiler execution, a fixed native/main/entry/final comparison,
source and binary identities, repeated 95% intervals and full evidence delivery.
The measured product is `df6272d8c067d55b8f639041c73cde991a88ea95`.
Its 87 CI jobs pass; numerical acceptance is separate and **Q1 remains open**.
Read the v2 record for current results and limitations. The text below is the
unchanged historical v1 candidate/formatter record; its statements about no
available toolchain or no executed trials describe that earlier session only.
The v1 campaign reservation is not relabelled as executed v2 evidence.

## Historical v1 candidate and evidence boundary

Date: 2026-12-13. Status: **partial source candidate; numerical acceptance open**.
The actual starting main and merge base are
`b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`, identical to the requested reference.
Branch: `perf/q1-runtime-after-42`.
Product-code checkpoint: `4fdd1b5c784c5513e1c852e92ea1ef4f0141be7f`.
Source blob identities at that checkpoint:

| File | Git blob SHA |
| --- | --- |
| crates/apikit/src/schema_validation.rs | `d02c03791caa03fd3cc72f7ff3bfae8d6da1fa0a` |
| crates/apikit/src/request.rs | `448a03062eb1329ff40237ca18499e50c97170c5` |

These identify the source candidate, not a built binary or a measured run.
No E1/E2 implementation, dependency, benchmark fixture, lockfile, threshold,
workflow or existing test assertion is changed. Shared documents changed:
ROADMAP.md (Q1 status only), docs/PERFORMANCE.md (new record pointer),
docs/FEATURES.md (internal implementation scope).

## Source-attributed candidate

The [historical #39 allocation recovery](../verified-gaps-pr38/allocation-recovery.md)
attributes two schema boxes to selected active requests (728 and 440 bytes in
that measured source). Those sizes and counts are historical, not measurements
of this candidate. The current active benchmark installs schema validation
globally, including `/auth`, `/cache` and `/sql`, which declare no request
schema or success-body schema. The previous coordinator allocates the request
and response validation futures even when the validator immediately returns
the original request/response.

The candidate moves the existing no-op predicates ahead of the allocation.
Request eligibility is shared with the existing validator. Response eligibility
uses the immutable status-only success computed from the prepared response
alternatives, preserving explicit success schemas and the original GET/HEAD
304 rule. Normalize the response before deciding, as in the old path.
Optional missing Content-Type remains absence; present invalid media, malformed
JSON, explicit error/success schemas and unexpected status still enter the
existing validation. Connected handoff, deadline, cancellation, request/body
lease, trace, principal and dispatch owners retain their order. No cache of
credentials, validator results or authorization decision is introduced.
The true typed `/schema` workload retains its asynchronous validation and
must be measured separately. Predicate overhead, executable layout, coordinator
size and process RSS may change; no count/byte/CPU/RSS reduction is asserted.

New tests cover the predicate matrix and the real RequestLayer/ready-service
path (untyped, optional absent, required missing, invalid optional media/JSON,
typed/explicit success mismatch, complete body consumption and permit release).
Existing tests are not edited or weakened. These new tests have **not run** in
the local execution environment.

## Historical evidence recovery attempt

The original #39 delivery catalog is unchanged. GitHub contents lookups on
the reviewed #39 head `2bc72857011b27609a9a5a8410c5ac93996bce20` returned
404 for:

- evidence/final-local-http-summary.json
- evidence/final-allocation-feature-summary.json
- evidence/outbox-gap-all-campaigns.json

The [#39 hosted performance run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49111853668)
artifact listing returned 12 named hosted artifacts. No entry identifies the
missing final local archive; the hosted metadata does not verify the missing
local raw bytes. Archive byte recovery and verification were not completed.
Do not treat the reconstructed historical summaries as recovered raw evidence.

## New campaign boundary (not executed)

Reserved identity: `q1-after-42-2026-12-13-v1`. No trials or raw results
exist for this identity in this increment. Keep the baseline above fixed.
For an actual execution, bind the final candidate source hash, exact fixture
and native baseline source hashes, compiled binaries, toolchain, lockfiles,
host, commands and raw artifact/archive hashes. A changed product/fixture
source or environment requires its own explicitly recorded cohort.

Use the existing measurement tooling and acceptance contract; do not change
its workload, security parity, complete response consumption or numeric gates.

| Lane | Required comparison / attribution | Current status |
| --- | --- | --- |
| Public RSS | Baseline APIKit, candidate APIKit, equivalent native Axum; balanced paired ordinary release runs; map file residency separately from anonymous memory and allocator/live-object diagnostics; never subtract mappings from total RSS acceptance | Open; no new trials |
| Disabled / compiled-unused / active | Separate feature configuration and revision lanes; build provenance, startup, idle CPU/ticks, task/registry and mapping evidence, real active routes | Open; no new trials |
| Active allocations | Separate repeated N/2N DHAT and ordinary release timing; auth/cache/SQL/schema independently; count, bytes, stack and future sizes | Candidate source only |
| Authentication | Paired CPU/request versus native Axum, 15% primary and 5% advanced; previous-revision lane independent; per-request verification and rotation retained | Open; no new trials |
| PostgreSQL Outbox | Historical reproduction, same-binary A/A and matched baseline/candidate; retain lock/snapshot, atomicity, quota, fencing and unknown outcome semantics; retain drift and invalid runs | Open; no new trials or SQL edits |

Use at least the existing contract's independent paired trial requirements and
95% intervals. Report overlapping thresholds as inconclusive. Record all
failed/invalid attempts in new output directories; never fill historical gaps
with this campaign. Instrumented allocation, mapping or instruction runs do
not replace ordinary timings. The prior all-feature fixture also links
dormant active-fixture code; separately label any future linkage diagnostic,
do not silently replace or subtract from the original acceptance lane.

## Execution limitations

This session used connected GitHub for source reads and commits. Local
`command -v cargo` and `command -v rustc` returned no executable; the common
Rust toolchain locations were absent. `git ls-remote
https://github.com/ugur-murat-alt/ApiKit.git HEAD` failed with
`Could not resolve host: github.com`. PostgreSQL client/server and Docker
were not available on PATH. No local checkout, Rust build, profiler, native
service or matched experiment was executed. There are therefore no new
numerical results, no new source/binary/archive measurement hashes, and
no local fmt/check/test/clippy, MSRV, Windows or service pass claims.

The existing CI gates remain unchanged. Check their actual results against
the final PR head; prior source/integration green results are not evidence
for this candidate. This draft is not Q1 closure or a merge recommendation.

## Formatting follow-up (PR #44)

Reviewed head: `f2495714778da5ace2ce81af862b46f5587a6fdc`; base unchanged. The existing
[Rust CI source-checks job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49151133500/job/151198033219)
ran real stable Rust 1.100.1 workspace formatting, including `cargo fmt --all`
followed by `git diff -- crates examples`. Its single request.rs hunk changes
only the layout of the test endpoint builder (old blob
`448a03062eb1329ff40237ca18499e50c97170c5`, formatter output blob `ec18cbc37050f53dcd4133751f7163a8f2e87ef4`).
The same hunk appears in the reference and performance format failures.
The follow-up applies that exact formatter-produced hunk; the resulting Git
blob prefix matches the runner's diff. No assertions, product logic, fixtures,
thresholds or workflows are changed. The CI developer source-accounting
failure also reached the same formatting difference after its source
classification/hash/arithmetic verification passed.

Local environment recheck: Git 2.47.3 is installed, but GitHub DNS and
`git ls-remote` fail; Rust/Cargo/Rustfmt, PostgreSQL, container runtime and
external profilers are unavailable. The change uses the connected GitHub
fast-forward ref update, not a local checkout or local Rustfmt invocation.
The historical #39 hosted artifact listing was rechecked: 12 hosted artifacts,
no identified final local archive. No historical raw bytes were recovered or
new independent trials executed. No new CPU, RSS, allocation or Outbox verdict
is claimed; Q1 remains open. CI on the new head must be assessed separately.
