# APIKit verification

Current E1/Q1/E2 integration: [PRs #43–#45](docs/INTEGRATION-PRS-43-44-45.md).
Its combined-source evidence is separate from the historical records below.

## PR #39–#41 integration and roadmap revision — 2026-12-13

Base main: `88d72022b2ab9764522ee0535f8651936162c27e`. The
[integration record](docs/INTEGRATION-PRS-39-40-41.md) lists all three exact
source heads and preserves their own evidence. Each source head passed five
hosted workflows / 87 jobs (261 total); these are **independent source results**,
not acceptance of the combined candidate. Current integration runs must be
checked on the selected head in the integration PR's Checks and recorded PR
description. A green earlier source or a documentation statement never replaces
that requirement.

The combined product checkpoint is
`b35da3b540abcc5ddf4d7a32e1c35d05f515da80`, including the reviewed SDK
finalization deadline repair. Its tree `23920ba5d76caffe772308d196eec3f6875d2af0` is byte-identical to the locally tested
commit `8ea5b2a8d0f02bae6d960d5e647a694d74cc4acd`; connected GitHub upload changes commit metadata, not file bytes. The roadmap/policy/evidence candidate
`19fe3c13089b4a6ac42c213dfc8e2a84f45dfd03` retained that product implementation.
The subsequent lifecycle-soak correction below changes the test load schedule,
not production runtime code, locks, workflow gates or feature defaults.
[ADR 0035](docs/adr/0035-product-evolution-and-data-flows.md)
records planned capabilities and owner-authorized unpublished API evolution;
it does not implement binary/compression/payload-encryption support.

### Local combined-source checks

Linux x86-64, actual Rust/Cargo **1.95.0** with explicit toolchain selection,
three build workers, debug information and incremental compilation disabled.
Commands, logs/hashes and limits are in the
[local ledger](docs/verification/integration-pr-39-40-41-local.json) and
[raw local logs](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/integration-pr-39-40-41-local-evidence.zip).

| Executed check | Observed result |
| --- | --- |
| Core operation-completion regressions | 9 passed, 0 failed: ready/pending, cancellation, pinned future, Send/Sync and completion deadline. |
| CLI contract unit selection | 10 passed, 0 failed, including both new real-filesystem SDK finalization/publication regressions. |
| Locked workspace default/all-target tests | 458 passed, 0 failed, 1 explicitly ignored lifecycle soak, 99 harness results. Ignored is not passed. |
| Workspace all-feature/all-target attempt | Compilation/linking failed with temporary-filesystem ENOSPC; no completed all-feature test run is claimed locally. The hosted matrix must establish this result. |
| Benchmark/measurement harness integrity | 84 passed after reclaiming only this task's build output. |
| Recovery/identity/storage/transport controller integrity | 23 passed. These controller tests are not new native-service execution. |
| Independent-productivity controller | 25 passed. These are not completed human/agent trials. |
| Developer source-measurement integrity | 5 passed; current SQLite and enterprise source-accounting checks also passed unchanged. |
| Workspace formatting and whitespace | Actual Rustfmt 1.95 and `git diff --check` passed. |

The failed all-feature log and four Python attempts that exited 120 while the
temporary filesystem was full are retained. A filesystem-full log may end
mid-diagnostic; absent output is not a successful test. All four Python suites
were subsequently rerun with separate successful logs. Only this task's Cargo
target was reclaimed; no repository source, user data, test assertion or gate
was removed. Windows, native services, full feature/runtime/Clippy, security,
SDK/protobuf and performance campaign evidence comes from the actual combined
hosted candidate, not an inferred local pass.

The source PR #39 final local raw archive remains unavailable. These new local
logs do not recover or replace it. Public RSS, unused-feature costs, active
allocation tradeoffs, Outbox causality, real productivity trials and R1–R8
production/release acceptance remain open. Integration is not a package release.

### First combined hosted failure and soak correction

Candidate `19fe3c13089b4a6ac42c213dfc8e2a84f45dfd03` failed the owned lifecycle
fixture in [Rust CI run 49119925346](https://github.com/ugur-murat-alt/ApiKit/actions/runs/49119925346/job/151098772150).
Worker 2 consumed its 100,000-request cap before the requested 20 seconds;
the fixture failed after 13.40 seconds. The subsequent 600-second wire soak
was skipped, and its missing report made artifact upload fail too. Neither
stage is a pass. This demonstrates a conflict between an unpaced maximum-speed
loop, finite work cap and required duration; it is not evidence of a body leak.

The correction schedules four-request bursts at a one-millisecond cadence
from the start, covering all four paths in each burst. Missed ticks delay
rather than create an unbounded catch-up burst. The original 16 workers,
20–3,600-second duration range, scaled 100,000-request cap, early-cap failure,
deadline, capacity/cancellation/drop/metric/shutdown assertions remain. The
fixture continues work throughout its duration; exhausting the cap early does
not turn into an idle wait or success. This is ownership endurance evidence,
not a throughput or capacity benchmark. Workflow gates are unchanged.

Actual Linux/Rust 1.95.0 correction checks passed: five deterministic pacing/
counter tests and, separately, the real 16-worker fixture for **20.000 seconds,
732,726 completed requests**, with all ownership/reclamation assertions intact.
Rustfmt and whitespace checks passed. The test file blob is
`54d74a6bf60d700c4bcda8bcb62abb602d2ec4c0`; local test commit
`bb0aed1c2b53c2796ed3bf5eee5e10b4d888fd0f` is based on the failed candidate.
Commands and captured failure/correction logs are in the
[soak correction ledger](docs/verification/integration-pr-39-40-41-soak-correction.json)
and [archive](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/integration-pr-39-40-41-soak-correction.zip).
Only final-head hosted checks recorded on the integration PR establish the
combined result; the failed first candidate is retained.

## Verified performance gaps after PR #38 — ADR 0032

Measured source: `302cfb063aa7a09c63cb8f5f836a00b42d31b2e4`, product digest
`9e13a90855cc4f40a7fa53f2f89e9cbc31b977ae6b54ec91a7f759fde709a4c8`.
The [record](docs/performance/verified-gaps-pr38/README.md) and
[inventory](docs/verification/verified-gaps-pr38-targets.json) retain all scoped
passes, misses and uncertainty; the historical 106-objective inventory below is
not overwritten.

All five workflows for that measured source succeeded. Hosted Linux executed
449 default/824 all-feature tests and Windows 444/819, with zero failures.
The visible 1/32 ignored defaults/all-feature tests were covered separately by
32 distinct Linux native-service/soak definitions; this is not native Windows
service coverage. MSRV 1.95, SemVer, supply-chain, strict Clippy, CLI and contract
checks have separate actual runs. [Hosted recovery](docs/performance/verified-gaps-pr38/hosted-recovery.json)
records run links and the source distinction. Later documentation commits
must report their own CI state rather than inherit these run identities.

Local final-source checks included 147 core tests, strict core all-feature
Clippy/formatting, real old/fixed consumer future-trait checks, 15 native Outbox
tests and 72 measurement-harness integrity cases. Final ordinary local collection
had 277 observations with zero response failures; DHAT 348 processes, idle 32,
disabled 30 sentinel diagnostics, RSS diagnostic 36 and Outbox 192 completed.
This does not claim a final local broad workspace run that was not performed.

The prior 3fb checkpoint's output-dependent Send/Sync regression, ENOSPC and
SIGKILL attempts, failed native run/unchanged retry, unchanged-file default-only
Clippy failure, superseded diagnostics and uncertain numerical results remain
in the [failure/delivery catalog](docs/performance/verified-gaps-pr38/evidence-recovery.json).
The execution environment disconnected during final evidence packaging. These
are explicitly reconstructed observed summaries; original final raw reports,
complete archives and the originally prepared 21-file docs update were not
confirmed delivered. No full raw replay or new validation of inaccessible
files is claimed, and no phase, production gate or release is accepted.

## Production reliability after PR #38 — ADR 0034 (2026-12-13)

Baseline is merged PR #38 main, `88d72022b2ab9764522ee0535f8651936162c27e`.
The implementation/CI checkpoint is
`74970d8eec3fe02a9753e0cd492a1ca8cd0e369b`, tree
`2c0aa90adc615f3cf482cbd5199dac8a08c6e90a`, on
`fix/production-acceptance-r1-r8`. The connected repository tree was compared
with the exact local index before advancing the branch. Subsequent acceptance
documentation does not change that implementation. The
[candidate ledger](docs/verification/production-2026-12-13.json) retains exact
commands, source/binary/log hashes, failed attempts and narrower checkpoints.
Hosted CI must separately verify the final PR head; the local results below
are not a Windows, MSRV, complete service matrix or production acceptance.

The environment was Linux x86-64, Rust/Cargo **1.100.1**, Python **3.12.16**,
Python TLS OpenSSL **3.5.9** and certificate-tool OpenSSL **3.5.10**, with owned
PostgreSQL **16.4** and Garage **2.6.0** fixtures.
Dependencies remained locked. Builds initially used four workers and later
two, with dev/test debug information disabled; incremental compilation was
disabled after shared-host disk exhaustion. Only this task's disposable build
outputs were reclaimed, including already completed test executables; the
cleanup manifest retains their hashes. No test assertion, feature or quality
gate was removed to fit the host.

### Executed local gates

| Gate | Observed result and scope |
| --- | --- |
| `cargo test --locked --workspace --all-targets --all-features` | **818 passed, 0 failed, 41 ignored**, across 104 harnesses. Ignores require their explicit native/lifecycle runners and are not successful executions. |
| `cargo test --locked --workspace --all-targets` | **441 passed, 0 failed, 1 ignored**, across 96 harnesses. The existing lifecycle soak is explicitly executed in its dedicated CI lane. |
| Strict all-feature workspace Clippy | **PASS**, `--all-targets -- -D warnings`. No lint exemption added. |
| Default workspace/all-target check; facade no-default-features check | Both **PASS** on Rust 1.100.1. Actual MSRV and Windows verification remain separate hosted gates. |
| CLI contract classification/deadline selection | **11/11 PASS**, including existing real-child deadline/output-cap checks. Expired-before-spawn and late-ready-output regressions were each executed red before their guard, then green. |
| Real pinned oasdiff **1.42.0** | Current export/drift and actual-base comparison passed. **3 real compatibility cases + 4 exact CLI failure cases** passed using the rebuilt final CLI binary. Failure shims prove actual argument/file inspection before emitting their outcome. |
| Real pinned Buf **1.76.0** | Native descriptor export/drift, exact-base FILE comparison, bidirectional source/generated checks and **6 positive/negative fixtures PASS**. The descriptor matches the committed base; documentation was still dirty, so the report honestly retains `candidate_source_state: working-tree`. |
| Owned HTTPS identity/secret acceptance | **28/28 checks**, comprising 25 required Rust observations and 3 fixture checks. Actual verified HTTPS discovery/JWKS A → A+B → B, entitlement revocation/restoration, tenant denial, secret rotation, provider failure/recovery and native CA/hostname/expiry negatives. Existing OIDC **14/14** and API-key **5/5** regressions also passed. |
| Owned PostgreSQL recovery | **16/16 outbox + 5/5 SQL fixture cases**, plus existing outbox CLI acceptance. Database immediate stop/restart and four killed application/worker boundary executions retain authoritative business/outbox/inbox state. Zero fixture schemas remain; cluster and temporary data are removed. |
| Native S3/Garage | **3/3 native tests + 8/8 file API cases**. Killed uploader exit **-9**; incomplete uploads **1 after death → 1 after reopening an empty local journal → 0 after exact-key native abort**. Committed sentinel bytes preserved; lifecycle rule read back; graceful service exit **0**; zero object/upload residue. |
| Final native TLS relay transport tests | WS/SSE **3/3** and generated gRPC **3/3 PASS**, zero ignored in these executions. The final SSE event assertion handles bounded HTTP chunk fragmentation. Three new deterministic WS timeout/cancellation tests are included in the broad suite; surrounding realtime unit selection passed **9/9**. |
| Independent-process network soak | **600.007 s**, fixed **10 arrivals/s**, in-flight bound **16**; **6,000/6,000 full valid responses**, zero failed/late/capacity-rejected arrivals. Post-idle **10.008 s**: application FD **10 → 10**, threads **10 → 10**; re-admission and graceful cleanup pass. **48/48 fixture checks**. |
| Source and acceptance integrity | Format/diff/locked resolution pass; **23** fixture-controller and **10** source-candidate integrity tests pass; **23** optional dependency graphs and existing developer-measurement integrity/current accounting pass. Dependency exception-policy consistency passes; this is not a native advisory/license audit. |

### Counterexamples and evidence limits

The original one-second CLI semantic test passed locally before the fix; its
historical hosted delay is not claimed to have been reproduced or attributed
to a measured filesystem operation. Its unmeasured I/O/process timing
dependency and broad exit-3 assertion were removed. Production deadlines,
durable writes, output bounds and real-tool checks remain. A separate native
WS slow-reader test exposed a real disagreement between the recorded
`Backpressure` outcome and the escaped context's `Cancelled` reason. That
same assertion passes after storing the existing terminal reason; explicit
cancel and tighter connection expiry retain their categories. The repair does
not claim to change every ready-first completion boundary in realtime I/O.

Two S3 controller regressions first failed: a valid multipart rule could hide
an additional committed-object expiration rule, and a nonzero graceful service
exit could be reported as successful cleanup. Both are now rejected. Earlier
native lifecycle canonicalization and exact-key mc invocation errors, a
malformed initial protobuf revision, an initial negative-test data typo, an
incorrect historical policy-script path and disk-full build attempts remain
failed/blocked evidence. Successful retries have separate logs and do not
erase those attempts.

The soak executable was built before the WS-only runtime repair and serves no
WS route; its hash and that narrower source checkpoint are explicit. Final CI
runs the same 600-second profile against its selected head. Generator, TLS
proxy and sampler share one process on the application's host; measured CPU
and RSS are descriptive, not independent-host capacity, hard memory bounds,
allocator improvement or performance-target acceptance. Application CPU was
8.8 seconds and generator/proxy/sampler CPU 30.37 seconds in this run.

The HTTPS fixture uses an application-supplied private-CA document source;
production issuers, default public-DNS interoperability, open-stream revocation
and automatic existing-pool credential replacement remain unverified. The
process-death POST runs through the real router inside the killed process,
and the receiver inbox/effect transaction shares the owned PostgreSQL server.
This does not establish network response delivery, an external receiver,
host/power loss or HA/failover. S3 automatic age-based lifecycle execution
remains **unverified** despite rule readback and native explicit cleanup.
TLS stream clients reach an explicit verified loopback bridge; native client
TLS/mTLS settings and actual deployment ingress remain separate.

No public API shape, default feature, dependency, lockfile, persisted format,
package version or license changes. [ADR 0034](docs/adr/0034-production-acceptance-recovery.md),
the migration notes and [R1–R8 matrix](docs/PRODUCTION-READINESS.md) keep all
remaining acceptance conditions visible. No P0–P3 parent, production
deployment or release is accepted; merge and publication are not performed.

## Consumer cost and experiment integrity — ADR 0033 (2026-12-13)

Baseline is `88d72022b2ab9764522ee0535f8651936162c27e`, main after PR #38.
Branch: `feat/consumer-productivity-adr0033`. These are candidate-local Linux
results, not inherited integration results or a completed hosted CI matrix.
The [verification ledger](docs/verification/consumer-cost-adr0033.json) records
the tested source hashes, exact commands, binary identities, failed attempts,
remaining gates and the compressed raw evidence archive. Final commit identity
belongs to the PR; source hashes bind pre-publication execution without a
self-referential commit field.

| Executed local gate | Observed result |
|---|---|
| Rust 1.95.0, locked workspace default/all-target tests | 444 passed, 0 failed, 1 explicitly ignored |
| Rust 1.95.0, locked workspace all-feature/all-target tests | 824 passed, 0 failed, 30 explicitly ignored service/soak definitions |
| New consumer composition/error regressions with no default features | 5 passed; the full all-feature run also covers SQL and Redis variants |
| Workspace all-feature strict Clippy; separate portfolio and enterprise strict Clippy | All passed with `-D warnings` |
| Existing paired portfolio acceptance, unchanged common evaluator | Minimal: 4 cases per consumer; SQLite: 161 per consumer, all passed with native pool cleanup |
| Independently compiled base and candidate with real owned PostgreSQL 17.12 TLS / Redis 8.0.2 | Same 29 existing enterprise scenario groups passed on both; CLI in-process and loopback fixtures each passed 20/20 with no skips/runtime errors |
| Native Redis coordination atomic claim/capacity/expiry test, explicitly selected from ignored tests | 1 passed; the new typed resource specification was used for both stores |
| Base/candidate enterprise OpenAPI and full discovery output | Both byte-identical; exact hashes in the ledger |
| Source accounting, measurement-integrity regressions, formatting and diff checks | Passed; source classifications, domain/comparator code and consumer configuration retained |
| Frozen-task controller integrity | 25 tests passed; includes actual timeout/process/import checks, retained failure evidence, Git ancestry, coverage, unknown fingerprints and interrupted-check regressions |
| Frozen SQLite/enterprise task evaluators, actual negative and positive controls | Unimplemented routes rejected; temporary SQLite solution passed existing 161 plus 20 new cases; temporary enterprise solution passed all 6 required groups including 10 existing domain scenarios, with owned cleanup |
| Existing CLI feedback observations | Five attempts each for full/focused/guide discovery, check and a local case; all passed. These are command observations, not task-development trials |

The [portfolio](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/consumer-cost-adr0033.json)
and [enterprise](examples/orders-inventory/measurements/code-volume-adr0033.json)
reports record SQLite 118/161 infrastructure lines (26.71%) and enterprise
1,149/1,440 (20.21%). With authored configuration included, the independent
ratios are 178/223 (20.18%) and 1,169/1,466 (20.26%). Both primary source
arithmetic thresholds pass; both 40% advanced thresholds remain missed.
The corresponding changes from the previous APIKit main are only 16 and 44
removed consumer infrastructure lines, a different denominator. Neither
source arithmetic nor bounded common acceptance establishes whole-product
equivalence, runtime savings or improved development speed.

The first candidate all-feature build ran out of shared disk and did not
complete testing. Only this task's rebuildable artifacts were cleaned; the
successful rerun disabled debug information and incremental compilation,
without removing tests or assertions. A first native fixture attempt failed
before application execution because its Redis configuration referenced an
obsolete setup directory; fresh per-run configuration corrected it. A real
frozen SQLite evaluator build exposed an inner-doc/import ordering error;
the projection was fixed and a regression added. The failed build and a
subsequent rejected stale-binary control remain failed evidence. Controller
review also corrected Python bytecode mutation, parent Git-history discovery,
missing failure retention, detached-child cleanup and incomplete telemetry
accounting. Corrected attempts do not erase their earlier failures.
The initial command/source observation is retained as
`candidate-source-command-initial.json` inside the
[raw evidence archive](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/consumer-cost-adr0033-local-evidence.zip);
it preceded the final experiment-counter correction.
The current report hashes the corrected experiment inputs. The tested Rust
consumer/framework source and preserved measurement binaries did not change
between these two observations.

Native enterprise checks used fresh task-owned services and schemas, with
verified PostgreSQL TLS, explicit write opt-in and confirmed cleanup. They
reuse the original business/CLI acceptance, not a permissive replacement.
The Docker-owned outage/recovery matrix, Valkey lane, generated SDK/contract
toolchain, Windows, native SemVer/advisory/license checks and the remaining
ignored service/soak tests were not executed locally for this candidate.
Their permanent gates remain enabled. The paired baseline/current contract
comparison supports this refactor's scope; it does not replace those gates.

The [maintenance experiment protocol](examples/developer-productivity/experiments/README.md)
has frozen SQLite/enterprise tasks, independent source/build directories,
all-attempt recording and real-collector telemetry inputs. Evaluator
negative/positive controls are separately labelled `harness_control` in the
ledger. **No completed matched human/agent cohort is claimed.** Development
time, tokens, tool-call savings, correction-cycle savings, configuration-cost
savings and billed-cost savings remain unverified. No phase, release or
production-readiness decision follows, and no merge is performed.

## Combined PR #35 / #36 / #37 candidate

The [integration record](docs/INTEGRATION-PRS-35-36-37.md) preserves the earlier
candidate assessment based on main `ee4dee40d00299459775b8f365f397d57842059f`.
All three source heads remain in its ancestry. The [local gate ledger](docs/verification/integration-pr-35-36-37.json)
retains exact commands, outcomes and log hashes, including corrected failures;
the [target inventory](docs/verification/integration-pr-35-36-37-targets.json)
classifies every PRODUCT-TARGETS objective. [New runtime evidence](docs/performance/integration-pr-35-36-37/README.md)
measures the combined source separately from the historical increments below.

Final local Linux broad tests passed with 813 all-feature and 439 default
test executions. All 30 distinct ignored test definitions ran explicitly in
native service or lifecycle-soak lanes. The 51 isolated facade configurations
and three CLI migration configurations required 84 successful commands.
Actual MSRV, native SemVer, audit/license, generated-project and contract checks
have their own records. These results do not substitute for current-head hosted
CI, Windows, the Docker-owned enterprise outage matrix or deployment acceptance.
No phase, package publication or 1.0 decision follows from this integration.

## Developer and coding-agent ergonomics — ADR 0030 (2026-12-12)

Base main is merged PR #34, `ee4dee40d00299459775b8f365f397d57842059f`.
Candidate branch: `feat/developer-agent-ergonomics-20261212`. The following
evidence is local Linux x86-64 evidence for this increment; older sections
and earlier PR checks are not substituted for candidate checks.

Actual Rust 1.95.0 was used for the workspace test/check lane, focused public
API regressions, generated applications, enterprise/minimal compilation and
the paired reference acceptance binary. Actual Rust 1.100.1 was used for
strict workspace Clippy, the final CLI test/build lane and native
cargo-semver-checks 0.52.0. Builds used
locked dependencies, two or four jobs, disabled incremental/debug information
and, for later builds, stripped debug artifacts to fit the shared host. Test
assertions, features and quality gates were not disabled to reduce disk use.

| Executed local gate | Observed result |
|---|---|
| Rust 1.95.0 `cargo check --locked --workspace --all-targets --all-features` | PASS |
| Rust 1.95.0 initial `cargo test --locked --workspace --all-targets --all-features --no-fail-fast` | 798 passed, 0 failed, 30 explicitly ignored service/soak tests; this broad run preceded the final macro-hygiene and static fixture-check corrections |
| Final public API regression selection: `macro_policy`, `advanced_composition`, `infrastructure_composition`, all facade features | 14 passed, including caller-name hygiene, single evaluation, policy/header/tenant behavior and typed dependencies |
| Final renamed-facade macro routing regression | 1 passed |
| Minimal facade, `--no-default-features --test infrastructure_composition` | 4 passed |
| Rust 1.95.0 enterprise workspace, all targets/features; minimal facade check | PASS; enterprise retains the same two existing traffic `CacheBackend` dead-code warnings recorded by PR #34 |
| Final stable `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | PASS |
| Final stable `cargo test --locked -p apikit-cli --all-features --all-targets` | 177 passed, 0 failed/ignored; includes malformed assertion rejection by full/focused discovery, check and runner before any resource startup |
| Final default `apikit`/`quickstart` binary build and `scripts/verify-discovery.py` | PASS; full/focused inventories, guide/feature paths, complete schema roots, check and discovered test execution |
| `python3 scripts/check-grpc-feature-isolation.py` | All optional dependency-graph checks passed |
| Generated-project acceptance, `crates/apikit-cli/tests/ci_workflows.py` | Minimal, SQL and enterprise compiled; 1/2/4 registered local cases passed respectively; generated routes, contract snapshots, owned development/watch and guarded migration flows passed |
| Native SemVer against exact base, all features, patch policy: `apikit`, `apikit-cli`, `apikit-core` | All three passed; each reported 235 passed applicable checks and 44 skipped inapplicable checks, with no required SemVer update |
| Separate paired-reference workspace, Rust 1.95.0 build and strict all-target Clippy | PASS |
| Final root/reference formatting, `git diff --check`, and locked workspace resolution for the root/paired portfolio | PASS; both lock resolutions changed zero packages |
| Python measurement-integrity regressions | 5 passed; malformed/partial reports, missing declared inputs and rounded threshold false positives are rejected |
| `python3 security/check-policy.py` | PASS for policy consistency; this is not a native advisory/license audit |

The generated-project attempt initially failed because the watch regression
used a stale literal source anchor after templates switched to fluent fixtures.
Its correction locates the unique fixture function and retains real narrowing,
unchanged-save, failure-retention, deleted-source and shared-source fallback
assertions. The complete generated-project script then passed. This failure
is not counted as a successful run. Review also found a macro variable capture
case and a discrepancy between discovery and `check` for malformed main fixture
assertions. Both received regressions; no negative case or quality gate was
removed. Discovery and `check` now share the same offline assertion validator;
the runner still prepares and reuses its selected endpoint-bound checks.
The CLI SemVer check was repeated after that final private implementation
correction and again passed all 235 applicable checks. The other two public
surfaces were unchanged after their passing SemVer runs.

The current [source and command report](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/ergonomics-2026-12-12.json)
retains individual attempts, full command reports, exit status, binary hashes
and source hashes. The paired reference uses a fresh private SQLite database
and an explicit write opt-in; it starts no remote service. Its identical
acceptance checks passed for both implementations: 4 minimal and 161 SQLite
checks per implementation. These are bounded common-profile checks, not a
whole-product equivalence or runtime performance result. The first command
observation is retained separately as
[initial evidence](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/ergonomics-2026-12-12-initial.json);
it predates the final static fixture assertion correction and does not verify
that correction. The initial CLI binary used Rust 1.95.0; the final CLI binary
uses Rust 1.100.1. The unchanged paired acceptance binary uses Rust 1.95.0.
These records are not a before/after command-speed comparison. See
[DEVELOPER-PRODUCTIVITY](docs/DEVELOPER-PRODUCTIVITY.md) for
source counts, current timing scope and the explicit missing productivity data.

Both applicable source comparisons still fall below the unchanged 20% minimum
and 40% advanced target: SQLite infrastructure is 134/161 lines (16.77%);
enterprise is 1,193/1,440 (17.15%). Authored configuration remains separately
counted. The earlier 1,198/1,440 enterprise report is unchanged. No human/agent
development-time, token, tool-call, correction-cycle or billed-cost saving is
claimed. Root dependency locks and default features are unchanged; every
registry package/version in the new reference lockfile is already in the root
lockfile.

Windows, real PostgreSQL/Redis/MySQL/S3 service execution for this candidate,
the ignored soak cases, complete enterprise runtime/SDK acceptance, native
cargo-audit/cargo-deny and matched runtime/productivity trials remain
**unverified**. Client construction and dependency graph checks do not prove
backend behavior. No runtime speed, production-readiness or release claim is
made. The draft publication uses `[skip ci]` to conserve the owner's CI budget;
permanent audit, test, compatibility and platform gates remain enabled. Hosted
checks are not presented as passing, and no merge is requested or performed.

## Production acceptance preparation — ADR 0031 (2026-12-12)

Baseline: merged PR #34 main
`ee4dee40d00299459775b8f365f397d57842059f`. Branch:
`hardening/production-readiness-20261212`. These are local Linux results for
the candidate working tree, **not** inherited PR #34 results or a successful
remote candidate matrix. [The evidence ledger](docs/verification/production-2026-12-12.json)
binds the tested changes and unchanged lockfiles to SHA-256, records tool
versions, commands/results and retained raw-log hashes. The final PR records
its commit and the clean-commit source archive/protobuf checks. No P0–P3 parent
criterion or release exit gate is closed; see
[PRODUCTION-READINESS](docs/PRODUCTION-READINESS.md) and
[ADR 0031](docs/adr/0031-production-readiness.md).

Environment: Linux x86_64/glibc 2.41; Rust/Cargo **1.95.0** for workspace tests,
default/minimal checks and generated Rust SDK; **1.100.1** for formatting,
strict Clippy and cargo-semver-checks 0.52.0. Cargo commands use `--locked`
where supported, 3–4 build workers, disabled dev/test debug information and
incremental compilation. Python 3.12.16, Python SSL OpenSSL 3.5.9,
PostgreSQL 16.4 and Garage 2.6.0 own disposable loopback resources. No
production endpoint or package registry is mutated.

### Executed local gates

| Command / gate | Observed result and scope |
| --- | --- |
| `cargo test --locked --workspace --all-targets --all-features` | **790 passed, 0 failed, 30 ignored**, across 97 test harnesses, including zero-test targets. Includes existing tenant/auth/authorization, report compatibility, macro UI, native codegen and composition regressions. |
| `cargo check --locked --workspace --all-targets`; `cargo check --locked -p apikit --no-default-features` | Both passed on Rust 1.95.0. The full all-feature test above also compiled all workspace targets on that compiler. This does not cover the separate reference/benchmark MSRV jobs. |
| `cargo fmt --all --check`; `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | Both passed on Rust 1.100.1; no lint exemption added. |
| `python3 scripts/check-grpc-feature-isolation.py` | All **23** resolved dependency graphs passed. This is not execution of the full independent feature-test matrix. |
| Focused storage unit suite with `--features object-storage,outbox`; outbox runtime suite with `--features outbox` | **18/18** storage and **13/13** outbox runtime tests passed. These overlap the whole-workspace run and are not additional unique tests. |
| `cargo test --locked -p apikit --all-features --test application_lifecycle --test outbound_http` | **9 + 13** passed, including actual peer disconnect, truncated response, outage/restart and permit/resource cleanup. |
| `APIKIT_LIFECYCLE_SOAK_SECONDS=120 cargo test --locked -p apikit --test lifecycle_soak -- --ignored --nocapture` | **1/1** passed; requested 120 s, actual **120.004 s**, **1,417,072** request/error/cancellation cycles, 16 workers, cap 600,000 iterations/worker. Tracked work/capacity returned and resource stop occurred once. In-process ownership evidence, not RSS, real network load or production-duration acceptance. |
| `python3 scripts/run-transport-tests.py --binary target/debug/quickstart --output <report>` | **47/47** owned HTTP/1 TLS/proxy checks passed, including 32 complete JSON exchanges, invalid certificate/hostname refusal, backend/proxy outage/restart and cleanup. Missing prerequisites and optimized Python return blocked/nonzero. This exercises Python/OpenSSL ingress around the real app, not APIKit outbound trust stores or deployment TLS. |
| `python3 scripts/run-postgres-recovery-tests.py --allow-write --pg-bin <native-bin> --output <new-report-dir>` | **13/13 outbox + 5/5 SQL fixture tests**, existing outbox CLI acceptance and cleanup passed. PostgreSQL was stopped with `-m immediate` and restarted; native start time/PID changed, committed business/event data survived, the new fence increased and stale settlement failed. All three durability settings were on; **0 fixture schemas**, cluster stopped and data removed. Final helper run: 17.321 s including warm builds/setup. |
| `python3 scripts/run-object-storage-tests.py --allow-write --tools-dir <pinned-tools>` | Final full run: **3/3 native S3 tests + 8/8 file API cases** passed, with **0 incomplete multipart uploads and 0 remaining objects** after cleanup. Garage stopped. Does not certify another provider, IAM/TLS or crash-time bucket lifecycle. |
| Existing `verify-discovery.py`, `verify-jobs.py`, real CLI examples | Discovery/jobs scripts passed; gRPC **8/8**, realtime **5/5**, events **3/3** cases passed with zero skips/runtime errors. Actual signed webhook delivery passed. |
| Existing actual-base OpenAPI and SDK tooling | oasdiff **1.42.0** found no incompatible delta; unchanged/additive/breaking controls passed. Generated Rust and TypeScript clients compiled and passed GET/list/create/read-back/404/409/422 against the **same owned API** via `verify-clients.py --allow-write`. OpenAPI and consumer locks remained unchanged. |
| `scripts/contract-tools/check-protobuf.py` with native Buf **1.76.0** | Actual generated descriptor versus exact-base proto-built descriptor passed; source/registry equivalence passed in both directions; **six** native positive/negative controls passed, with exit 100 plus the expected rule required for incompatible changes. Detached baseline checkout produced the same descriptor bytes as the initially tested baseline. |
| `scripts/security/check-policy.py`; cargo-audit **0.23.0** on every committed lock | Policy passed; all **five** lockfiles passed with **0 advisories and 0 audit warnings**, fresh RustSec database `9af89d8dc6de67777f9d58b78106c8add835ea2b` (1,641 advisories, last update 2026-12-11). No ignore added. |
| cargo-deny **0.22.3**, all features, workspace and orders reference | Advisories/licenses/bans/sources passed for both manifests. Existing duplicate-version warnings remain (24 workspace, 13 reference), plus one unused exact tiny-keccak license exception warning in the reference graph. The owner's existing tiny-keccak 2.0.2 CC0 permission is unchanged; distribution notices remain required. |
| cargo-semver-checks **0.52.0**, `--baseline-rev ee4dee40d00299459775b8f365f397d57842059f --all-features --release-type patch` | Each of **apikit, apikit-cli, apikit-core** completed: **235 checks passed, 44 tool checks skipped**, no SemVer update required. CLI/core completed in separate retries after the disk failure recorded below. No version bump, ignore or gate relaxation. |
| `python3 -m unittest discover -s scripts/release -p 'test_*.py' -v` | **10/10** source integrity/determinism/refusal controls passed. Python/zlib 3.12.16/1.3.2 and Git 2.56.1; actual clean-commit archive digests belong to the final PR. No Cargo registry package or binary/signature claim. |
| `python3 scripts/tests/test_postgres_recovery.py` | **4/4** passed: TERM-ignoring grandchild removal after leader exit, failed graceful stop retained after force cleanup, test-cleanup exception still tears down DB/preserves original exit, and optimized-Python refusal/child assertions. No database is started by these controls. |

The **30 ignored Rust tests are not counted as passing** by the broad run.
Separate opt-in runs above executed **22 of those 30**: 13 outbox, five SQL
fixture, three S3 and one soak test. The remaining **eight** were not run in
this session: five Redis/Valkey service tests, the separate PostgreSQL smoke
and transaction tests, and the MySQL transaction test. The eight file API
cases and Python/CLI controls are separate from that Rust ignored-test count.

The local generated-client lane used OpenAPI Generator 7.20.0, Java
21.0.13.1, Node 24.24.0 and TypeScript 5.9.3. CI's Java 17/Node 22 combination
remains unverified for this candidate. The generator JAR was checked against
the official Maven SHA-1 and its exact SHA-256 is now pinned in the workflow;
that repository content pin is not an upstream signature claim. Buf and
oasdiff native assets were checked against their official release digests.

### Failures retained and resolved

- **Runtime defect:** before the small-PUT receipt fix, the storage suite had
  **17 passed / 1 failed**: the committed-object fake returned invalid metadata,
  but the result was `Integrity` rather than `OutcomeUnknown`. The same
  regression passed after using the existing post-dispatch mutation mapping;
  the final suite passed all 18. No new write retry or success accounting.
- **Real PostgreSQL test race:** the first native outbox suite had **12 passed /
  1 failed** when the expiry test immediately reused a row after transaction
  drop. SQLx queues rollback asynchronously, so `SKIP LOCKED` could correctly
  return no row. Independent variants now use separate fixtures; lease expiry,
  row-lock wait and stale-fence assertions remain. The final 13-test suite,
  real process restart and all cleanup passed. An intermediate Rust borrow
  scope compile error was corrected before the final workspace run.
- **Fixture setup failures:** initial PostgreSQL Unix-socket creation was denied
  by the environment, so the owned cluster explicitly uses numeric loopback
  TCP. Initial expired-certificate generation was rejected by native OpenSSL;
  the fixture now uses explicit past dates with `openssl ca`. These failed
  attempts are not successful transport/database checks.
- **Storage/compatibility environment failures:** the first full S3 attempt
  passed native tests but its API example build ran out of disk; no successful
  full cleanup was asserted for that attempt. The initial SemVer run completed
  apikit, then CLI baseline/core builds failed with `No space left on device`.
  Only this task's completed reproducible build caches were removed. The full
  S3 run and separate CLI/core SemVer retries then passed with unchanged gates.

### Explicitly unverified / release-blocking

Candidate remote CI is intentionally budget-skipped; Linux default/stable
independent feature tests, Windows, separate benchmark/reference MSRV/runtime
acceptance and CI's pinned Java/Node combination remain required. The passing
local all-feature/MSRV lane cannot silently replace them. Existing CI jobs and
quality thresholds are retained; fast source/process controls, the Linux TLS
fixture and native Buf steps reuse existing jobs. No recurring load job or
new matrix is added.

Real production ingress/proxy/TLS/mTLS/HTTP2, issuer/JWKS/secret rotation,
permissions/IAM, application/outbox-worker process death, HA/failover/host or
power loss, native provider orphan cleanup and representative long-duration
load with process resource accounting remain open. PostgreSQL process-crash
recovery and Garage fixture cleanup above do not prove those wider claims.

Native Cargo package/dependency-resolution rehearsal, independently reproducible
distribution artifacts, notices, signing/provenance, package/version/support
decisions and explicit owner approval remain open. All 14 tracked Cargo
packages keep `publish = false`; package versions, dependency/consumer locks,
MSRV and product licenses are unchanged. No tag, release, publication,
deployment or merge is authorized by these results.

## Runtime cost follow-up after PR #34 (ADR 0029)

Baseline: `ee4dee40d00299459775b8f365f397d57842059f`; branch:
`perf/runtime-cost-20261212`. This increment reconstructs interrupted,
unpublished work from the available repository. Previous-session success
claims are not reused as candidate evidence. Actual product bytes, command
logs, binary identities and measurements are retained in the
[measurement record](docs/performance/runtime-cost-2026-12-12/README.md).

Local execution uses Linux x86_64 and Rust/Cargo 1.100.1. The MSRV commands
separately select **Rust 1.95.0**, overriding the repository's `stable` file.
All Cargo verification/build commands use locked dependencies. Product package
versions, licenses, root lockfile and feature defaults are unchanged; the
benchmark manifest adds one direct edge to the already locked `futures-util`.

| Executed local check | Observed result and scope |
|---|---|
| Default workspace tests, all targets | 423 passed, 0 failed, 1 ignored lifecycle soak |
| All-feature workspace tests, all targets | 788 passed, 0 failed, 30 explicitly ignored service/soak cases |
| Final trace-encoding regression suite | 7 passed after the iterator-only strict-Clippy correction; overlaps the broad suite |
| Explicit ignored lifecycle soak | 1 passed in 20.01 seconds; completed/dropped bodies returned capacity before resource stop; not a long-duration RSS acceptance test |
| Workspace all-target/all-feature strict Clippy | Passed with warnings denied |
| Benchmark workspace all-target/all-feature strict Clippy | Passed after replacing the probe's large const byte array with a static array |
| Benchmark Python integrity/controller tests | 58 passed; includes provenance drift, malformed/partial measurements, process cleanup, and output-collision rejection |
| Feature/dependency isolation | All 23 graph checks passed |
| Native CLI `check`, `discover`, `doctor`, and local `test --all --allow-write` | All completed successfully on the owned quickstart; static doctor is not evidence of external service health |
| Rust 1.95 minimal facade | Passed |
| Rust 1.95 all workspace targets/features | Passed |
| Rust 1.95 orders/inventory and benchmark workspaces, all targets/features | Both passed; the reference graph retains two existing dead-code warnings in the traffic cache adapter |
| Native cargo-semver-checks 0.52.0, actual base revision, all features, assumed patch | `apikit`, `apikit-cli`, and `apikit-core` each reported 235 passing checks and 44 skipped checks; no version update required; no gate exception or version change |
| Dependency-exception policy consistency | Passed; no new exception added |
| Final workspace and benchmark formatting; whitespace review | Both cargo fmt checks and git diff --check passed |

The broad Rust test runs preceded the equivalent fixed-array iterator change
required by Rust 1.100 Clippy. The focused seven-test trace run, strict Clippy,
final MSRV checks and actual-base SemVer cover the resulting source. The new
standalone probes also have their own final builds, functional outcome checks
and recorded source/binary identities. Counts above describe separate lanes
and must not be added as unique tests.

The initial native PostgreSQL outbox smoke executed real business/outbox commit,
durable receiver receipt and fenced delivered-state readback: four rows of each
kind including warmup, zero nonterminal/failed rows, schema absence independently
confirmed, and normal PostgreSQL exit 0. `fsync`, `synchronous_commit` and
`full_page_writes` were on. Subsequent paired operation results and cleanup
checks belong to the measurement record. This smoke does not replace the full
PostgreSQL fault/restart/concurrency suite or production durability acceptance.

The final normal measurements completed **234 HTTP/configuration observations**
with **56,015,107 successful measured responses and zero failed measured
responses**, plus **192 module/gRPC invocations** and **12 real PostgreSQL
outbox invocations**. The outbox lane validated 1,200 measured and 120 warmup
operations, independent schema cleanup after each invocation and normal final
server exit 0. All eight storage DHAT processes completed their full operation
and cleanup checks. These counts describe bounded measurements, not production
or target acceptance. Final product-source hashes match the measured bytes.

### Failed attempts and evidence integrity

Initial strict Clippy findings were corrected in the trace hex iterator and
the benchmark-only constant array; their original failure logs remain visible.
The first native PostgreSQL setup attempts encountered this executor's Unix
socket/background-session boundaries. The owned single-controller TCP fixture
resolved them. A controller address-format check was corrected to normalize
PostgreSQL's `inet` host text; the failed setup and successful cleanup were kept.

Pre-measurement artifact review found an identical baseline executable under
the candidate gRPC metadata. DWARF compilation-unit paths confirmed the wrong
source origin. Those artifacts were excluded. The probe builder now isolates
both final and intermediate directories by repository and probe kind, validates
exact Cargo artifact identity/profile, and checks the copied executable hash.
Independent DWARF review passed for all four corrected probe binaries and for
the six original public/active/module artifacts inspected. No timing win is
derived from the invalid copies. This is an observed artifact-reuse failure,
not an asserted diagnosis of a specific upstream Cargo defect.

The initial orchestration also reused one directory name for an unused HTTP
fixture and an active gRPC probe, overwriting its metadata. The unchanged HTTP
fixture was rebuilt into a distinct directory and its binary hash matched the
original saved server. Builders now reject existing generated outputs. Original
records are retained as superseded evidence. A separate reconciliation proves
that the only post-build change in the HTTP harness digest was an auxiliary
probe declaration that the explicit HTTP binary does not compile; actual HTTP
main/common/product bytes stayed unchanged. Metadata hashes are not silently
rewritten to hide that distinction.

The first optional-feature invocation specified nine variants and was rejected
by the existing eight-variant limit before any server or timing observation.
The failure was retained. Before collecting this lane, it was split into four
separate three-variant groups, each with the same six paired trials and a
minimal reference. Each group completes two full order rotations; no bound was
relaxed and no timing result was discarded or rerun to obtain a better score.

### Open checks and acceptance boundaries

Current-candidate Windows execution, native cargo-audit/cargo-deny, generated
Rust/TypeScript SDK end-to-end acceptance, full reference deployment and the
remaining real Redis/MySQL/S3/PostgreSQL failure scenarios were not executed
in this follow-up. Existing locks, prior CI and successful Linux tests do not
replace them. The ignored-case counts remain visible even when a narrower
owned probe exercises one of those modules.

No remote workflow pass, production readiness, whole-product performance or
developer/agent productivity acceptance is claimed. Existing CI gates and
PRODUCT-TARGETS thresholds remain unchanged. This budget-conscious delivery
does not dispatch or retry remote workflows and does not merge or publish a
package. Matched timings, allocation/instruction instrumentation, optional
features and active module probes retain their distinct comparison scopes.

## Integrated ADRs 0026–0028 (2026-12-12)

The integration joins main `e07133b`, #31 `84b8867`, #32 `8f31d5e` and
#33 `6118745`. The first two source heads each passed five PR workflows.
The third had no PR runs. Use the integration PR for exact-head remote
results across all five workflows, including Windows, audit and real-base
SemVer. The source sections below are historical evidence.

Local Linux checks during integration:

- Locked workspace resolution changed zero packages. All 23 normal/build
  graph checks passed, including plugins with provider-neutral and native
  storage/outbox combinations. Version-aware transport checks are preserved.
- Native cargo-deny 0.22.3 passed advisories, licenses, bans and sources for
  both locked all-feature manifests (workspace and orders reference). The
  policy check passed. Only tiny-keccak 2.0.2 has the approved CC0 exception.
- Rust 1.95.0 checked minimal facade, all workspace targets/features,
  benchmark and reference workspaces. The reference graph reported two
  dead-code warnings for the existing traffic CacheBackend. Stable 1.100.1
  initially rejected two deprecated storage atomic calls. After replacing
  fetch_update with try_update, workspace all-target all-feature Clippy
  with warnings denied and workspace formatting passed.
- The outbox runtime suite passed 15 tests including two integrated plugin
  cases. They exercise S3 client startup with synthetic secrets and a test
  outbox store, explicit activation, shutdown and duplicate rejection.
  This suite does not establish database durability or S3 service behavior.
- Separately, disposable PostgreSQL 16.4 passed 13 outbox integration tests
  and verify-outbox.py. Pinned Garage passed three native S3 tests and eight
  loopback file API cases. Both object and pending-upload inventories were
  empty after cleanup. The external plugin cache example passed
  verify-plugins.py including discovery, check, health and fixture execution.

These checks do not establish atomicity across PostgreSQL and S3, production
acceptance, or matched performance and productivity targets.

## Transactional Outbox — candidate after PR #30

Local verification date: 2026-12-11. Base main:
`e07133b43df0f1213b2bb47bf697601711cdff04`; branch:
`feat/transactional-outbox-20261211`. This section records the implementation
before its single publication commit; it does not reuse the prior integration's
CI results as evidence for the new source.

Environment: Linux x86_64, Rust/Cargo 1.100.1, PostgreSQL 17.12 on a disposable
loopback service with `fsync` and `synchronous_commit` enabled. Compilation used
`CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0`; all Cargo commands used the
committed lockfile. PostgreSQL fixtures created isolated schemas and removed
them through the existing fixture lifecycle.

| Executed local gate | Observed result |
|---|---|
| `cargo test --locked -p apikit -p apikit-cli --no-default-features --all-targets` | 255 passed; 1 explicitly ignored soak test |
| `cargo test --locked -p apikit --no-default-features --features outbox --test outbox_runtime` | 12 passed |
| `cargo test --locked --workspace --all-targets --all-features --no-fail-fast` | 734 passed; 27 explicitly ignored service/soak tests |
| Real PostgreSQL tests from that final all-feature build: `postgres_service_smoke`, `postgres_service_transaction`, `sql_fixtures`, `outbox_postgres`, explicitly selecting `--ignored` | 20 passed, including all 13 new outbox tests |
| Isolated CLI `outbox` library and integration test run | 58 library + 4 integration tests passed; these overlap the whole-workspace lane |
| Built `quickstart --example transactional_outbox --features outbox-postgres`; `python3 scripts/verify-outbox.py --binary target/debug/examples/transactional_outbox` | Passed static commands, write opt-in rejection, 2 real CLI fixtures and end-to-end durable delivery/demo |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | Passed |
| `cargo fmt --all --check`, `git diff --check`, `cargo update --workspace --locked` | Passed; no lockfile change |
| `python3 scripts/check-grpc-feature-isolation.py` | 16 dependency graphs passed; default and protocol-only outbox do not pull SQLx |

The new PostgreSQL cases execute actual business/outbox commit and rollback,
pre-commit invisibility, immutable deduplication, concurrent capacity and claims,
lease renewal/expiry, stale fencing, cross-namespace/schema lease rejection,
unknown/retry/exhaustion state, fresh-connection restart recovery, bounded
retention, cancellation and existing typed transaction error precedence. The
expiry regression waits on a real row lock before checking database time.
Runtime tests distinguish volatile admission from completed handlers, exercise
lost webhook responses, partial failures, panic/cancellation, partial task
admission, aggregate jobs/events/outbox capacity, inert build/status and resource
shutdown ordering. The example proves a receiver-side durable deduplication row
and business effect before asserting persisted outbox acknowledgement.

Development failures were fixed before the passing final runs: an initial
PostgreSQL invocation could not reach a service started in a different execution
session; the corrected gate owns service startup/tests/shutdown in one session.
The first example smoke exposed a missing direct `fixture-database` dependency
in its scoped resource; it was declared explicitly and the real smoke rerun.
An intermediate all-feature capacity test used an invalid empty jobs definition;
the fixture now registers an actual job. Strict Clippy rejected a manual
divisibility expression; its standard-library equivalent was applied and both
Clippy and whole-workspace tests rerun. None of these failed attempts is counted
as a pass, and no assertion, quality gate or required service test was removed.

The all-feature lane's 27 ignored cases include the 20 PostgreSQL cases executed
separately above. The remaining 5 Redis/Valkey cases, 1 MySQL case and 1 lifecycle
soak were not executed locally. Windows, actual Rust 1.95 MSRV, cargo-audit,
cargo-deny/license checks, cargo-semver-checks, generated Rust/TypeScript SDK
acceptance, the full orders reference deployment and performance/productivity
benchmarks are also **unverified for this candidate**. Source inspection,
unchanged dependency locks and passing Linux tests do not replace those gates.
No performance, HA/failover or production acceptance claim is made.

The existing PostgreSQL CI job now runs the real outbox tests and example;
isolated feature coverage adds `outbox` and `outbox-postgres`. Existing gates
remain enabled and unchanged in meaning. Remote exact-head CI results must be
observed on the PR; this pre-publication record claims no remote pass and no
budget-blocked job as successful. No intermediate publication or CI rerun was
used for the local implementation work.

## Object storage license decision — 2026-12-12

The product owner explicitly approved the exact package
`tiny-keccak@2.0.2` for its CC0-1.0 license. `deny.toml` now contains that
narrow license exception only; the general allow list and all existing
advisory, source, ban, security, compatibility and test gates remain intact.
APIKit's own license and the provider implementation/dependency locks are
unchanged. The prior root cargo-deny failure below remains historical
evidence, not a success. This policy/documentation commit has no new native
cargo-deny or remote CI result. To conserve the limited CI budget, the draft
source PR does not request a separate CI cycle; the integrated PR must
execute the full existing gates, including the native license check and
real S3 fixture, without skipping CI. Do not treat this approval as a test
pass or merge authorization.

## Bounded optional object storage — ADR 0027 (2026-12-11)

Base main: merged PR #30,
`e07133b43df0f1213b2bb47bf697601711cdff04`.
Branch: `feat/object-storage-20261211`. This candidate adds the provider-neutral
managed storage contract, optional Apache OpenDAL 0.59.5 S3 integration,
tenant-scoped streaming file API, existing-resource lifecycle integration and
an owned real-service acceptance fixture. Earlier sections remain historical;
their CI results are not evidence for this candidate.

### Local source and real-service verification

The actual compiler is **Rust 1.95.0** (`59807616e`, 2026-04-14), with
`RUSTUP_TOOLCHAIN=1.95.0` explicitly selected, on Linux x86-64. The final
workspace checks use `CARGO_PROFILE_DEV_DEBUG=0`, `CARGO_PROFILE_TEST_DEBUG=0`,
`CARGO_PROFILE_DEV_STRIP=symbols`, `CARGO_PROFILE_TEST_STRIP=symbols`,
`CARGO_INCREMENTAL=0` and `CARGO_BUILD_JOBS=4` to fit the host's finite disk.
These change generated debug artifacts; they do not disable assertions, alter
feature coverage or change test expectations.

| Executed check | Observed result |
|---|---|
| `cargo fmt --all --check`; `git diff --check` | PASS |
| `cargo test --locked --workspace --all-targets` | PASS: 400 passed, 0 failed, 1 ignored |
| `cargo test --locked --workspace --all-targets --all-features` | PASS: 741 passed, 0 failed, 17 ignored |
| `cargo clippy --locked --workspace --all-targets --all-features -- -D warnings` | PASS on actual Rust 1.95.0 |
| `cargo test --locked -p quickstart --example object_storage --features object-storage`; matching strict example Clippy | PASS: 2 passed, 0 failed; strict Clippy passed with only the example feature |
| Neutral storage `cargo test --locked -p apikit --no-default-features --features object-storage --lib` | 24 passed, 0 failed, including 15 storage contracts |
| `python3 scripts/check-grpc-feature-isolation.py` | PASS: 15 normal/build feature graphs; default/neutral exclude the S3/reqsign/reqwest 0.13 graph |
| `python3 scripts/run-object-storage-tests.py --allow-write --service garage` | PASS: 3/3 real S3 tests; check/discover valid JSON; CLI 8/8, 0 skipped/runtime errors; native mc found 0 objects and 0 incomplete uploads |
| CI YAML / tracked Cargo files | Duplicate-key-rejecting YAML parse passed; all 21 tracked manifests/locks parsed as TOML |

The normal all-feature suite visibly ignores external-service and soak tests.
The three S3 tests are executed separately by the real-service runner; other
ignored PostgreSQL/MySQL/Redis/Valkey and load-soak tests are not reported as
passing. The new storage cases cover permission/tenant/key/cursor boundaries,
exact upload length, chunk and shared-buffer admission, bounded part/receipt
state, caller-future drop, cleanup retention/recovery, download body ownership,
deadline/shutdown, mutation uncertainty, explicit read retry and capability TTL.
The S3 unit tests also check native writer-table bounds, receipt/key integrity,
endpoint configuration and credential/provider diagnostic redaction. Discovery
does not resolve credentials or expose the endpoint, bucket or secret references.
The CLI masks native signature-bearing URLs in successful reports and failures.

The committed fixture uses **Garage 2.6.0**, a real upstream S3 service, with a
new loopback-only process, temporary data, random credentials and an owned
bucket. Its binary SHA-256 is pinned in the runner after an official HTTPS
download; no separately published vendor checksum/signature verification is
claimed. Pinned native `mc` independently checks objects and incomplete uploads
after the Rust and API suites. No external or production bucket is used. The
tests include an 11 MiB + 13 byte multipart transfer, actual presigned GET,
stream-content validation, tenant/pagination isolation and abort after multiple
native parts. The API suite includes an authenticated positive PUT with actual
GET readback and DELETE cleanup, plus negative length/authentication cases.

### Dependency review and unresolved license gate

The [dependency evidence summary](docs/evidence/object-storage-dependencies.json)
records current lockfile hashes, tool provenance, package/MSRV inventory and
the actual failed gate. Root and benchmark locks include the isolated optional
graph: **48 new package/version entries**, 405 to 453 in the root lock, with no
change to the project's Rust 1.95.0 or MIT OR Apache-2.0 contracts. The highest
declared MSRV among the new packages is 1.91; actual compilation above is the
stronger Linux product check. Existing public reqwest 0.12 types are unchanged.

Pinned cargo-audit **0.23.0** and cargo-deny **0.22.3** were obtained from official
release assets with their release SHA-256 digests verified. Audit used RustSec
database commit `9af89d8dc6de67777f9d58b78106c8add835ea2b`, updated on
2026-12-11, containing 1,641 advisories.

| Dependency check | Observed result |
|---|---|
| All five tracked Cargo lockfiles, `cargo audit --json` with warnings denied | PASS: 0 vulnerabilities, 0 warnings in each |
| Root `cargo deny --locked --all-features check advisories licenses bans sources` | **FAIL, exit 4: license gate rejects `tiny-keccak 2.0.2`, `CC0-1.0`** |
| Root deny advisories / bans / sources | PASS; existing allowed duplicate-version warnings remain visible |
| Reference workspace deny, same four gates and root policy | PASS |
| `scripts/security/check-policy.py`; product/reference dependency and license exports | PASS; no exception or policy change |

The mandatory parent chain is OpenDAL S3 → reqsign-aws-v4 → reqsign-aws-core →
rust-ini → ordered-multimap → dlv-list → const-random → const-random-macro →
tiny-keccak. Disabling default features does not remove that chain. No broad
CC0 allowance, per-crate exception, dependency fork or alternative signer was
added. **The candidate remains blocked for merge pending the product owner's
license decision under AGENTS.md and the existing deny.toml policy.** A clean
advisory audit is not a clean license gate.

### Failures and correction history

- The initial `object_store 0.14.2` candidate was rejected by the existing audit
  policy for mandatory chrono/humantime advisories RUSTSEC-2026-0543 and
  RUSTSEC-2026-0542. It was replaced with OpenDAL; its earlier tests are not
  carried forward as replacement-provider evidence.
- Earlier full-workspace attempts exhausted this host's disk while linking;
  one low-debug attempt still retained the old generated artifacts. These
  exited unsuccessfully before a complete test result. Only this checkout's
  generated `target/debug` was removed; source and failure/audit evidence were
  retained. The clean artifact profile above then completed the suite.
- A later post-lint workspace verification session was interrupted after
  compilation began. Its exit code and test result were unavailable, so that
  attempt is recorded as interrupted/unknown, not passing. Its partial log was
  retained separately before the complete final run in the table above.
- The neutral test's invalid tenant fixture was corrected to a structurally
  valid tenant. The public tenant validation rule was retained. Multipart
  memory/counter/cleanup-order corrections have dedicated regressions.
- The first API suite correctly returned exit 2 for a missing positive PUT
  test (7 passed, 1 skipped). A real PUT/readback/cleanup fixture was added;
  no runner skip rule or exit contract was relaxed.
- Final source review found that one valid native HTTP frame could exceed the
  storage chunk limit. The example now lazily slices that frame without copying
  or polling ahead. Its two scoped regressions verify native oversized-frame
  input, exact bytes/order/EOF, shared backing pointers and error termination;
  the generic storage limit remains unchanged. The final full workspace run
  includes these tests, followed by the isolated example checks and final real
  service fixture; earlier example evidence is not used as a substitute.
- This host could not start MinIO because its native netlink call is denied;
  an exploratory SeaweedFS fixture likewise required a denied Unix socket.
  Neither is passing evidence. The committed Garage fixture uses the host's
  available TCP facilities and passes without relaxing host restrictions.
- Rustfmt differences and a YAML plain-scalar error ending in
  `object_storage::` were corrected before the final checks. The YAML command
  now uses a block scalar; assertions and command selection are unchanged.
- Strict Rust 1.95 Clippy found six existing `nonminimal_bool` expressions in
  managed HTTP and CLI validation/authorization code. Equivalent De Morgan and
  `is_none_or` forms preserve the same rejection conditions. No lint allow or
  security-policy relaxation was introduced; final workspace tests include
  these corrections.
- `crates/apikit-cli/tests/ci_workflows.py` stopped at its missing built-launcher
  prerequisite before assertions. That separate generated-project/launcher
  workflow suite was not rerun or counted as passing.

### Remaining verification and operating boundaries

The initial draft commit explicitly uses `[skip ci]` to conserve the owner's
limited CI budget while the known license decision blocks merge. Remote GitHub
Actions are therefore **unverified**, not green; existing required gates and
assertions are unchanged. In particular, Windows, latest-stable execution,
Rust 1.100.1/cargo-semver-checks 0.52.0 against the actual PR base, complete
benchmark/reference/SDK jobs, production TLS/IAM and other S3 vendors remain
unverified on this candidate. The new CI configuration adds two isolated
feature lanes and one real Garage job; configuration alone is not execution.

Presigned S3 **GET only** is supported. Presigned PUT fails closed because a
native exact-size capability has not been verified; bounded managed upload is
available. A pending native writer keeps its shared buffer reservation until
confirmed cleanup. Unknown remote IDs and process death require provider-side
incomplete-multipart lifecycle cleanup. Retained unpolled download streams can
make shutdown return its deadline error. Buffer admission is not a process-RSS,
native HTTP/TLS/control-plane-buffer or distributed bandwidth guarantee.
No production readiness, durable cleanup, matched performance/productivity
target or literal zero-cost claim is made. No merge or release is performed.

## Static plugin interface candidate — ADR 0028

Base: merged PR #30, main `e07133b43df0f1213b2bb47bf697601711cdff04`.
Branch: `feat/static-plugin-interface-20261211`. Historical verification below
is retained and is not evidence for this new candidate.

The optional static plugin interface composes the existing resource, policy,
transport, authentication and worker mechanisms. Added tests cover metadata
preflight, version/prerelease and capability compatibility, bounded registration,
ignored/failed callbacks, existing typed resource dependencies, denied request
dispatch and singleton conflicts. The downstream example exercises real
catalogue/cache responses, native handle cleanup and rollback. Plugin-based
jobs/events tests exercise aggregate supervisor capacity and accepted-event
drain before resource stop. CLI tests keep discovery/check free of resource
I/O and preserve healthy/incomplete/failed-start/failed-cleanup outcomes.
These are test sources, not a claim that the Rust tests executed locally.

### Local evidence and toolchain limitation

The editing environment has no `cargo`, `rustc` or `rustfmt`. An HTTPS request
to the official Rust distribution host timed out. No local Rust build, test,
formatter, Clippy, actual CLI binary, MSRV, audit/deny or public-API check is
reported as passed. No unsupported compiler or weakened assertion substitutes
for those checks.

Executed local checks:

- Existing Python measurement tests: **40/40 passed**.
- `scripts/security/check-policy.py`: exception policies agree and are unexpired;
  this is not a dependency vulnerability or license audit.
- The plugin CLI smoke and dependency-graph scripts parse as Python. Actual
  execution requires their missing Rust binary/Cargo prerequisites.
- Product/benchmark manifests and lockfiles parse, package identities are
  unique and lockfile dependency references resolve. All seven product members
  inherit the unchanged MSRV, license and publication settings. The benchmark
  facade forwards the new optional feature alongside all existing features.
- Source whitespace, workflow YAML and local documentation link checks are
  recorded with the PR's local evidence. These are not compiler/type checks.

The existing locked `semver 1.0.28` package and checksum are reused. Only its
facade dependency edges and the new downstream workspace package are added to
the product/benchmark locks; no third-party version is updated. Because Cargo
is unavailable locally, these lock edits were **not locally regenerated or
confirmed**. The first CI results below separately confirm unchanged locked
resolution; subsequent commits still require their own unchanged gates.

### Required candidate execution

Existing CI jobs retain all format, committed-lock, default/all-feature,
Linux/Windows, service, MSRV, warning, advisory/license, real-base SemVer,
contract/SDK and measurement gates. The existing HTTP job gains the isolated
`plugins` test configuration; the existing workspace verification job builds
the downstream cache example once and runs its real CLI smoke script. No new
workflow or matrix job, manual dispatch, retry or threshold exception is added.
The dependency-isolation script checks that enabling only `plugins` adds no
normal/build package beyond the optional semantic-version parser.

The cache example's `doctor` deliberately expects exit **2** with two
`AK_HEALTH_UNPROBED` diagnostics from existing native resources. This incomplete
result remains visible; it is not relabelled as a healthy probe. Functional
fixtures separately require actual payload assertions and zero failed/skipped
cases. Current-head CI results are reported in the PR; pending, blocked or
unrun gates are not passes. Runtime overhead, feature cost, productivity and
production readiness remain unverified under the unchanged product targets.

### First plugin candidate `797ac58`

Exact head: `797ac58abf1de39bf2447c2b8953b71c04ed1ae8`.
The [root source check](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48849907717),
[reference source check](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48849907633)
and [benchmark source check](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48849907593)
passed committed-lock verification without regeneration, but failed formatting.
The actual plugins-only dependency-isolation check, reference acceptance-source
and reproducible-measurement checks, and 40 Python measurement tests passed.
Downstream jobs blocked by those failed source gates are not passing evidence.

The generated source artifact `16557710617` belongs to this head (the artifact
name uses its PR merge ref). Its ZIP SHA-256 was independently checked before
import: `95ab3fd5170b92bfc1d1ee468b6a07eb6ac8acdad558b0695d4d66a10575a775`.
It changes only formatting in eight reviewed Rust files; both lockfiles and
all unrelated sources match the candidate. Applying the correction preserves
the original failed results; the corrected head needs its own format/test CI.

All **4/4** jobs passed in the [security run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48849907561):
native audit/license checks, Linux/Windows MSRV compilation and public API
compatibility against the actual PR base.
Both MSRV jobs compiled the minimal facade plus every product, reference and
benchmark target/feature; their explicit compiler selection remains **1.95.0**.
The [Contract/SDK run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48849907642)
also passed. Compiler/contract success does not establish plugin runtime tests
that were blocked by the source gate. Corrected-head checks are recorded in
the PR without another documentation-only CI cycle.

## Integration candidate — PRs #27, #28 and #29

Base main: `b6eeae77c85f192439965b034d48ddf2de820f8a`.
Branch: `integration/pr-27-28-29`. All three source histories and historical
verification sections below are retained. On 2026-12-11, current source heads
#27 `435b44c`, #28 `125ef65` and #29 `fd6d139` respectively passed 73/73,
74/74 and 75/75 GitHub Actions jobs across five workflows each; exact SHA/run
links are in [the integration ledger](docs/INTEGRATION-PRS-27-28-29.md).
No failed, cancelled or skipped source jobs were observed. These independent
results do not verify the combined candidate.

The integration fixes aggregate job/event/health supervisor-capacity preflight,
retains CLI/gRPC report compatibility, adds real combined lifecycle/transport
and CLI regressions, expands isolated Cargo feature/dependency checks and adds
versioned primary/advanced measurement verdicts without changing historical
fields or results. Transactional Outbox, Object Storage and Plugin Interface
remain out of scope.

Local Rust/Cargo/rustfmt is unavailable. No local Rust build, test, lint or
benchmark pass is claimed; existing GitHub CI is the execution authority.
The Python measurement suite passed **40/40** tests (23 existing and 17 new
target-assessment regressions); the new current source snapshot reproduced
exactly. All workflow YAML parsed with duplicate-key rejection, all tracked
Cargo manifests/locks parsed without duplicate package identities, and
`git diff --check` was clean. These local checks are not Rust compilation,
runtime performance or a dependency audit.
Combined candidate results and any correction evidence are recorded below when
observed. Source presence, a correction artifact or a successful measurement
workflow alone cannot establish product-target or production acceptance.

### Initial combined candidate `77f1ee6`

The [Rust source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800472009),
[reference source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800471953)
and [benchmark source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800472063)
all rejected the same unformatted composition changes; their path-dependency
formatting scopes include the product sources. Root, reference and benchmark
locked resolution passed unchanged. The benchmark gate also executed all
**40/40 Python measurement tests** successfully, and the reference source
snapshot check passed. Dependency/security checks passed separately in
[the security run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800471962);
other pending or skipped jobs are not passing evidence.

The actual CI rustfmt artifact was imported only after verifying its archive
SHA-256 `196defa029c52a5fd0b5db269bfa58cca47c6b3df78ad34835e44f0b3e1709b5`.
It changes four Rust files' formatting, with no lockfile change. A correction
artifact does not turn any of the failed gates green; the corrected revision
requires a fresh complete CI run.

### Corrected combined product `a3a70ec`

Exact revision: `a3a70ecacd9dd861a54966d7991fc91b50e45ab8`.
All five exact-head workflows completed on attempt 1: **82/82 jobs passed**,
with no failed, cancelled or skipped jobs. Conditional steps and service tests
that execute in dedicated jobs are not counted as extra passes.

| Workflow | Observed result |
|---|---:|
| [Rust CI](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973746) | 64/64 |
| [Security and compatibility](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973846) | 4/4 |
| [Orders reference API](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973670) | 3/3 |
| [Contract and SDK](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800974223) | 1/1 |
| [Performance and allocation baseline](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973691) | 10/10 |

The [Rust CI run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973746)
passed **64/64 jobs**, including 47 independent facade feature configurations,
Linux/Windows default and all-feature tests, strict Clippy, existing service
gates and the separate `grpc,jobs` CLI composition job. Committed root,
benchmark and reference lockfiles resolved without regeneration.
The [security/compatibility run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973846)
passed all four jobs, including actual Rust 1.95.0 on Linux/Windows, dependency
audit/license and the unchanged real-base public API check. The
[Contract/SDK run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800974223)
passed its generated Rust and TypeScript client acceptance.

The [Orders reference run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973670)
passed **3/3 jobs**. Both Redis and Valkey executed **33 scenario groups** and
**20/20 in-process + 20/20 local CLI fixtures**, with zero skipped, failed or
runtime-error cases, HTTP 201 replay and a single stock effect. The Redis lane
also verified the existing build/dev launcher and generated Rust/TypeScript
clients against the actual PostgreSQL-backed API.

The [Linux all-feature job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973746/job/150038740380)
and [Windows all-feature job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973746/job/150038740320)
executed all five new composition regressions successfully: aggregate static
capacity, job cancellation versus accepted-event drain, the actual generated
gRPC/job/event/signed-webhook chain and both combined CLI cases. Legacy external
Rust report compatibility tests passed. Actual CLI smoke also passed **5/5
WS/SSE**, **3/3 event** and **8/8 mixed native gRPC/REST** cases on both platforms
with zero skips. The real resource-backed jobs example, schedules and isolated
job CLI contracts also completed on both platforms.
The independent
[`grpc,jobs` job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48800973746/job/150038741222)
passed **9/9 CLI regressions** without all-feature unification. No test-source
or zero-test feature group is substituted for these executions.

The measurement workflow executed **40/40 Python regressions**, including the
17 new additive target-assessment cases. Successful measurement execution does
not imply target acceptance: direct-Axum authentication and cache CPU/request
exceeded both primary and advanced limits, while other metric intervals are
mixed. The separate cache comparison with previous main observed a throughput
loss of **8.91% [4.01%, 12.71%]**. Allocation observations lack repeated
independent confidence; new active transport/worker performance and matched
human/agent productivity remain unverified. Exact artifact provenance,
per-metric verdicts and enabled-unused costs are recorded in
[PERFORMANCE](docs/PERFORMANCE.md).

The reference snapshot retains **1,198 / 1,440 infrastructure lines (16.81%)**,
**628 shared business lines**, and **1,218 / 1,466 authored infrastructure plus
configuration lines (16.92%)**. The unequal capability scopes make primary and
advanced acceptance unverified; the arithmetic also falls below 20% and 40%.
Historical snapshots and their original 80% field are preserved.

The final evidence commit changes only documentation relative to this tested
product. Its own current-head checks remain visible on
[PR #30](https://github.com/ugur-murat-alt/ApiKit/pull/30/checks); a later revision
does not inherit a success merely from these recorded runs. No PR is merged.

## Supervised background jobs — ADR 0024

Base main: merged PR #25, `b6eeae77c85f192439965b034d48ddf2de820f8a`.
Branch: `feat/supervised-background-jobs`. This increment adds optional typed,
bounded, volatile jobs under the existing application TaskSupervisor, explicit
delayed/fixed-delay submission, CLI execution assertions and a documented
persistence extension contract. Event Bus and Transactional Outbox are excluded.

The local environment has no Rust compiler/Cargo/rustfmt. No local Rust test,
format, compiler or lint pass is claimed. Existing GitHub workflows remain the
validation authority: default/all-feature Linux/Windows, independent jobs feature,
MSRV, public API, dependency, reference/SDK and performance regression gates.
The real resource-backed jobs example is built once and exercised by the new
CI smoke script. Queue bounds, overlap, retries, cancellation, timeout, panic,
retention, resource cleanup and CLI isolation have dedicated regressions.
Candidate results will be recorded separately from historical evidence below.
No durability, exactly-once, production-readiness or productivity/performance
target acceptance follows merely from adding this capability. No merge/release.

### Initial candidate 91423a6

[PR #27](https://github.com/ugur-murat-alt/ApiKit/pull/27) initial source/format
gate failed in [Rust CI](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48765430913)
and the [reference source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48765430856).
The actual runner formatting artifact was imported after verifying SHA-256
`8567ce3e91f451896a61b793ef0023c759b0dbc53d8660a21454fb6bac1400ab`.
The Linux [MSRV job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48765430989/job/149915805359)
found E0373 in a new test closure; its future must own the captured input.
The [performance source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48765430930)
also correctly rejected the missing `jobs` feature forwarding in the benchmark
consumer. These are corrected without weakening assertions or feature gates.
The initial dependency audit/license and real-base public API jobs passed. The
[contract/SDK run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48765430920)
stopped before SDK validation because Maven returned HTTP 429 while downloading
the pinned OpenAPI Generator. Other skipped or incomplete jobs are not passing
evidence; the corrected exact revision requires fresh CI. After restoring
benchmark feature forwarding, its 23 Python measurement tests also passed
locally; this is not a Rust or runtime measurement result.

## ADR 0025 — typed events and signed webhooks

Base: merged PR #25, `b6eeae77c85f192439965b034d48ddf2de820f8a`.
Branch: `feat/events-webhooks`. Exact current-candidate workflow results are
recorded in [PR #28](https://github.com/ugur-murat-alt/ApiKit/pull/28); historical
results below do not verify a later revision. Each correction must pass the
existing GitHub CI gates on its own commit.

The existing CI now covers independent `events`/`webhooks` feature builds and
regressions, application task-capacity/ownership/drain behavior, the actual CLI
event fixture and a signed loopback webhook exchange. All previous default,
all-feature, Linux/Windows, MSRV, lint, audit/license, SemVer, reference,
contract/SDK and performance gates remain enabled.

Local work used source review, rustfmt and Cargo's `update --workspace` to
generate the lockfile. No local Cargo compile/check/test/Clippy or benchmark
execution is claimed. Root resolution adds the official Standard Webhooks
library and its dependencies. Benchmark feature forwarding adds the same
dependency slice; the reference resolution retains its selected packages.
Exact workflow results belong to the candidate
commit and PR evidence, not to source inspection or lock generation.

This is a bounded, optional capability slice. It makes no production-readiness,
durable-delivery, exactly-once, benchmark-target or productivity acceptance
claim. Transactional Outbox and Background Jobs remain separate workstreams.

### Initial candidate `3a21592`

The initial [benchmark source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48767161376)
rejected missing forwarding for the new product features in the existing
benchmark facade. Its tests correctly require an exact feature mapping; the
assertion remains unchanged. Add `events`/`webhooks` forwarding and regenerate
the benchmark lock through Cargo. Root source/format, reference source, Linux
MSRV and dependency gates passed in this run; remaining checks were still
running when this correction was prepared. This failed run is not current-head
verification.

### Follow-up candidate `033b3b4`

The [Linux HTTP runtime job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48767766720/job/149924052186)
passed its default and all-feature tests, including the event/webhook lifecycle
regressions, then failed strict Clippy because Rust 1.100 deprecates
`AtomicU64::fetch_update`. Replace it with `try_update`, already used by the
existing metrics implementation and available at the supported Rust 1.95
minimum. Saturating accounting and relaxed memory ordering remain unchanged;
no lint is suppressed. Security/MSRV, contract/SDK and reference workflows
passed on this revision. These results do not substitute for final-head CI.

## Optional gRPC increment (ADR 0023)

Baseline: merged PR #25 main `b6eeae7`; branch `feat/grpc-transport-20261211`.
The candidate adds native Tonic/Prost registration, all four RPC forms, shared
request/resource/task ownership, typed CLI exchanges, protobuf export and a
shared-domain REST/gRPC example. Existing historical evidence below is unchanged.

Local checks used Rust 1.95.0 and the committed Cargo resolution (Tonic 0.14.10,
Prost 0.14.6). The scoped example/test-target compile passed. The seven CLI gRPC
preflight/selection tests passed. Nineteen quickstart native/CLI acceptance tests
passed together; the additional shared-profile/discovery regression passed in
an isolated rerun after correcting its fixture permission spelling. Thus all
27 targeted integration cases have passing local evidence, without claiming a
full workspace, supported-platform or production run. Formatting, whitespace
and the default/explicit-gRPC dependency graph isolation checks also passed.
Root and benchmark lock changes were generated by Cargo; reference resolution
required no lock change.

The first targeted run exposed a test assumption: native Tonic's client timeout
maps TimeoutExpired to Cancelled and races an equal server timeout. The revised
client test uses Endpoint::timeout without sending grpc-timeout and requires
Cancelled plus released capacity. Separate server and streaming tests still
require exact DeadlineExceeded. A later static profile test initially used a
different permission spelling and correctly failed the existing access-match
gate; its fixture was corrected and the isolated test passed. Neither failure
was hidden by relaxing the underlying runtime policy.

GitHub CI must verify the exact PR head: existing default/all-feature,
Linux/Windows/MSRV, strict Clippy, dependency/license, public-API, REST/SDK,
reference and performance jobs remain. New protobuf-export/timeout parser unit
checks and the build-once example CLI acceptance are included there. The new
optional-feature measurement compares an enabled-unused feature only; active
gRPC runtime/productivity/production targets remain unverified. See
[GRPC](docs/GRPC.md) and [PRODUCT-TARGETS](docs/PRODUCT-TARGETS.md).

Candidate CI status at source submission: pending. No merge or publication.

### PR #29 public-report compatibility correction

The initial head `d2bd4f5f727c034753357dbb42cf292e54308c3f` subsequently completed
**74/75 CI jobs successfully**. The remaining
[`public-api` job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48767937981/job/149924347692)
failed `constructible_struct_adds_field` for `CaseReport.grpc`: adding a public
field breaks existing downstream struct literals. This was a real Rust source
compatibility failure, despite the additive JSON representation.

The correction restores the original `CaseReport`, `TestReport` and existing
runner return types. A new opaque `DetailedTestReport` owns native diagnostics
per execution, and the embedded CLI retains the same `cases[].grpc` wire fields
and human output. The same runner still performs typed payload/native-code
assertions and records skipped, runtime and cleanup outcomes. No version,
SemVer exception, baseline or CI gate was changed.

The external-consumer regression constructs and exhaustively destructures the
original public report types and fixes the original runner future output to
`Result<TestReport, RunnerError>`. It has no feature-specific escape hatch.
Native reporting regressions cover all four RPC forms, expected authentication
failure, wrong payload/code, skipped and pre-dispatch runtime errors, mixed
REST/gRPC JSON, redaction and two independently owned reports with the same
fixture ID. Removing only `cases[].grpc` from detailed JSON must reproduce the
legacy report exactly.

Focused local evidence (Rust 1.95.0):
`cargo test --locked -p apikit-cli -p quickstart --features grpc --test report_compatibility --test grpc`
passed all **30 tests** (3 external-consumer compatibility, 7 CLI gRPC and 20
native/example acceptance). Formatting and whitespace checks passed. Broad
workspace, platform, dependency and SemVer validation remains in GitHub CI.

The correction's exact-head comprehensive results belong to the existing
[PR #29 checks](https://github.com/ugur-murat-alt/ApiKit/pull/29/checks); the
initial failure above remains part of the verification record.

## Product candidate verification and target-policy integration (#25 / #26)

Product revision `d0d37ec118f3ecc47df6006ee3395431c89763b8` passed all five workflows, **72/72 jobs**, with no failed, cancelled or skipped jobs in the final job results:

| Workflow | Jobs | Evidence |
|---|---:|---|
| Rust CI | 55/55 | [48686131492](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686131492) |
| Security and compatibility | 4/4 | [48686131486](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686131486) |
| Contract and SDK | 1/1 | [48686131552](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686131552) |
| Orders reference API | 3/3 | [48686131534](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686131534) |
| Performance and allocation baseline | 9/9 | [48686131519](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686131519) |

The product candidate's recorded source measurement is 1,198 / 1,440 infrastructure lines (16.81%), with 628 shared business lines and 11.70% total runtime-source reduction. Workflow/job success is verified independently of any detailed benchmark-artifact interpretation. It does not establish either level of the new performance targets.

The documentation head `ab23b15599a203b368f9a1782117a023f0202a82` (#26) independently passed 68/68 jobs. [Rust CI](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686155013), [security](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686155002), [contracts](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686154994), [reference](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686154988), [performance](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48686155016).

The integration preserves both parents and changes only Markdown relative to the tested product candidate. [PRODUCT-TARGETS](docs/PRODUCT-TARGETS.md) replaces the historical 80% hypothesis with the applicable 20% minimum / 40% advanced objective. Existing reports, numerical observations, product source, manifests, locks, fixtures, benchmark tools and workflow gates are preserved. Earlier pending/failed statements below are historical checkpoint evidence. The merged documentation candidate must pass its own CI before main merge; the independent 140/140 jobs are not a substitute for that check.

The first combined candidate `c3d8f2c` failed the existing formatting gates in [Rust CI](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48685881166), [reference](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48685881150) and [performance](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48685881149). Imported the actual runner rustfmt diffs and reference correction bytes with SHA-256 verification; the regenerated reference measurement is 1,198 / 1,440 infrastructure lines (16.81%), 628 shared business lines and 11.70% total runtime-source reduction. The failed runs remain failed; the new exact revision needs full CI.

**Combined revision status:** pending CI. Source heads: #21 e72e07e, #22 8e752e8, #23 b32c9d2, #24 c631a3e. All five workflows on each independent head succeeded; none proves the combined revision. Reference provisional measurement: 1,199 infrastructure lines vs 1,440 raw Axum, 628 shared business lines, 16.74% infrastructure and 11.65% total source reduction. Existing lock, format, MSRV, security, contract/SDK, reference Redis/Valkey, realtime loopback, template and performance gates are retained. CI must validate the measurement and source formatting. No combined throughput, P99 or production-readiness claim is made.

## Integration of PRs #21, #22, #23 and #24

The integration candidate is based on main `c59de8c` and retains all four source heads. Independent workflow results below remain historical evidence, not combined verification. Combined CI, actual message exchanges, reference acceptance, SDK, templates and performance gates remain pending until the exact integration revision is tested.

## Independent increment — developer and agent discovery

Base main: merged PR #20, `c59de8cda0474919a5ea8191118689716cd62321`.
Branch: `feat/agent-discovery-tooling`. ADR 0021 describes implemented scope.
Current source adds discovery/diagnostic, typed header/query SDK, SQL fixture,
watch and bench tests to the existing GitHub workflows. The local environment
has no Cargo/rustfmt; no local Rust compile, service, SDK or performance run is
claimed. Exact CI results and genuine formatting/snapshot corrections will be
recorded below after execution. Prior PR #20 results are historical evidence.
No merge, release, performance-target or production-readiness claim is made.

### Initial candidate 841ba09

[PR #22](https://github.com/ugur-murat-alt/ApiKit/pull/22) starts from the merged
PR #20 tree. The initial [Rust source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636100685)
and [reference source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636100696)
passed locked resolution and failed formatting. Dependent tests were skipped,
not passed. Genuine formatting artifacts were reviewed and imported; their ZIP
SHA-256 values are `00e1b060c3618ba18deb62469e9f76e701f2727e1eb83d59c4dc7ddcb00ccb1b`
and `9b625320785d6eb7da8b3bff4af51273b8b9c275d3e2ae3745268c2878f47e95`.

The [Contract/SDK run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636101379)
compiled the registry app, generated and compiled both actual SDKs, and passed
real quickstart calls including typed required/optional headers and referenced
query scalars/enums. Its only failing step was the committed snapshot drift.
The exact exported snapshot is adopted with SHA-256
`99b2c6c71cc93b8d72895e4ed9ab104eabf76073304647badcf9081fc052d558`.
This is partial workflow evidence, not a green final workflow or orders acceptance.
The performance source job passed its 23 Python regressions and locked dependency
check, then stopped on formatting; no measurement is claimed for that run.

### Composed acceptance and corrections — 61c6617

[Contract/SDK 48636741775](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636741775)
and [Security/compatibility 48636741909](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636741909)
completed successfully. The latter includes actual Rust 1.95 Linux/Windows,
locked dependency/license checks and public Rust API compatibility.
[Linux verify 149476985894](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636741688/job/149476985894)
passed default/all-feature workspace tests, strict Clippy and the discovery-driven
CLI smoke. [PostgreSQL 149476986081](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636741688/job/149476986081)
passed all five real disposable-fixture isolation/setup/cancellation/cleanup tests.

Both [reference profiles](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636742169)
passed the 33 business/failure/drain checks and all **20/20 in-process plus
20/20 local** fixtures without skips or filtered failures. Redis also passed
real Rust/TypeScript SDK generation, consumer compilation and owned SQL API
calls. Its genuine evidence ZIP SHA-256 is
`3199c8150b85c6a6e8c88e84545beaef53962905840eb74486102bae862d7e56`.
The workflow remained failed: the orders snapshot drifted and oasdiff reported
the newly documented required header plus an unintended `min_price` nullability
narrowing. The exporter now preserves already-inline nullable schemas. The
header correction is explicitly reviewed in ADR 0021; the raw incompatible
oasdiff report stays visible and extra findings remain fatal. The existing
missing-key fixture additionally checks the unchanged error code.

Generated-project acceptance failed on both platforms before watch execution:
the test assumed `hello.rs` but the actual scaffold emits `hello/mod.rs`. The
test now uses a genuine temporary leaf module while preserving shared-module
full fallback and every incremental/failure-retention assertion. Windows verify
also exposed a test-only CRLF assumption in the Cargo feature inventory check;
the test now normalizes checkout line endings. These are observed failures,
not successful watch/Windows evidence. The next committed candidate must pass.

Local verification used the seven bounded metadata-review negative/positive Python
tests and the unchanged source measurement script, not a Rust/service substitute.
Measured reference infrastructure is **1,272 / 1,440** lines (**11.67%** reduction),
with **628** shared business lines each and **8.12%** total-runtime reduction.
The original comparison categories and >=80% target remain unchanged and unmet.

The new CLI's full 135-run public measurement and its real plan/no-execution,
stale-output rejection and deadline/descendant cleanup checks passed in
[paired job 149476471558](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636741764/job/149476471558).
That superseded workflow is not counted as a complete final performance pass.

Candidate `2191be9` passed the seven reference review tests and locked source
measurement, but the workspace/reference source gates found one test assertion
chain requiring rustfmt line wrapping. The exact emitted layout is adopted.
Dependent runtime jobs were skipped, not passed. See
[Rust 48642113339](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48642113339)
and [Reference 48642112878](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48642112878).

### Genuine orders export and SDK acceptance — d1c7453

[Contract/SDK 48642541375](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48642541375)
and [Security/compatibility 48642541197](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48642541197)
completed successfully. Both [reference profiles](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48642541168)
passed 33 real business/failure/drain checks, all 20 in-process plus 20 local
fixtures, and the existing dev lifecycle. Redis passed both unmodified SDK
generators, both typed consumer compilations and actual SQL application calls.
Its compatibility gate passed with the explicitly reviewed existing-header
correction; the raw oasdiff report remains `compatible: false`, with exactly one
finding. The previously unintended nullable-query finding is absent.

The only failing reference step was the still-old committed snapshot. The exact
CI export is now adopted, not reconstructed: artifact ZIP SHA-256
`c309defbf7e74b0c1da7cbb25f01ab74c7391a04b7ca6966e23c78dd653cfdf0`,
orders snapshot SHA-256
`cb06102296c863a26086d136851e5e48b297b7e40fba80cc4e968495e409baab`.
The exported `min_price` parameter was independently compared with the actual
base snapshot and is identical, including nullable metadata. Generic breaking
rules, raw reports, base provenance and unrelated-finding rejection are retained.

[Linux generated projects 149496067952](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48642541177/job/149496067952)
and [Windows 149496068010](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48642541177/job/149496068010)
passed the three actual templates and all seven corrected watch cycles. Full to
partial selection, unchanged-content saves, failure retention and deletion/shared
fallback used the original embedded test runner. Final candidate outcomes after
the snapshot import are recorded in [PR #22](https://github.com/ugur-murat-alt/ApiKit/pull/22).

## Realtime increment after PR #20

Baseline: `c59de8cda0474919a5ea8191118689716cd62321`.
The optional WS/SSE source, lifecycle/tenant/queue tests, real local CLI exchanges,
example and ADR 0022 are implemented on `feat/realtime-websocket-sse`.
[PR #23](https://github.com/ugur-murat-alt/ApiKit/pull/23) records the current
candidate and executed workflow outcomes; historical results below must not be
treated as evidence for a later commit.

The local execution environment failed before any terminal command ran.
No local Cargo/fmt/test success is claimed. Existing GitHub source correction,
Rust, security/MSRV/API, contract, reference and performance workflows provide
candidate evidence. Generated corrections are reviewed and committed; their
presence in an artifact never turns a failed gate green.

### Reviewed source corrections

Initial head `4a7630b` failed committed root-lock and formatting gates
([Rust source](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636291552/job/149473437576)).
The benchmark parser also correctly rejected missing forwarding for the newly
declared product features
([benchmark source](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636291754/job/149473437944)).
The generated root lock and rustfmt output were applied together with the
benchmark feature forwarding. Dependent skipped jobs did not count as passes.

Head `02e52e7` passed the committed root-lock gate but exposed two remaining
layouts in newly added CLI regression tests
([source correction](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48637520542/job/149477819114)).
Benchmark measurement regressions passed; its separate lockfile then correctly
required the native WebSocket dependency graph
([generated benchmark lock](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48637520360/job/149477817904)).
The exact Cargo-produced benchmark lock and remaining rustfmt layouts were
reviewed for the next candidate. The existing public API compatibility check
passed on this head
([compatibility job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48637520565/job/149477818486));
that result alone does not establish runtime or feature-combination correctness.

The Windows Rust 1.95 MSRV job on `02e52e7` compiled the minimal facade, all
workspace targets/features and the reference workspace; its final benchmark
check stopped at the separate lock drift above
([MSRV job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48637520565/job/149477819382)).
Compilation is not a substitute for executed behavioral tests.

### Executed realtime behavior — `9f87233`

The committed source/lock gate and security/compatibility workflow passed,
including both Rust 1.95 platforms, advisory/license policy and public API
compatibility. Contract/SDK also completed successfully:
[security](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48638225463),
[contract/SDK](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48638225586).

[Linux facade job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48638225409/job/149480615430)
passed both default and all-feature test commands, including **20 new realtime
behavior tests** (six unit, ten route/wire, one busy-queue fairness and three
resource/supervisor tests). The job then failed its strict Clippy step solely on
`field_reassign_with_default` in the negative-policy unit-test setup.
The setup is rewritten with struct initializers; assertions and production
behavior are unchanged, and no lint allowance is added.

[SSE-only CLI job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48638225409/job/149480616867)
also passed its independent facade check and CLI unit/real-exchange tests.
The [WS-only CLI job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48638225409/job/149480616912)
passed as well. The [Linux workspace job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48638225409/job/149480615494)
passed default and all-feature tests, including ten realtime CLI integration
tests and both exchange parser/decoder unit tests. Its Clippy step reported the
same test-initializer lint; the subsequent example acceptance step was skipped,
not counted as passed. The [reference workflow](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48638225504)
completed successfully for both Redis and Valkey.

Remaining/current candidate outcomes are attached to PR #23 by exact head.

### Windows SSE example cleanup — `0f78240`

On `0f78240`, 54 of the 55 Rust jobs passed. Linux workspace/facade and
Windows facade test/Clippy jobs passed, as did every independent transport
feature job. The Linux example accepted all three cases (echo, notifications,
unauthorized) with no skips/runtime errors.

The [Windows workspace job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48641152758/job/149491213172)
also passed its default/all-feature workspace tests and strict Clippy, then
failed the standalone example: echo/unauthorized passed, while notifications
reported `loopback HTTP connection failed` during owned-server completion
(exit 3, two passed and one runtime error). This failure is not waived.

The example receives two of four SSE notifications. The CLI dropped its native
response before signalling its directly owned Hyper server to stop; Windows
could observe that early connection reset before the deliberate stop. The
client's successful parsed prefix was then correctly overridden by the server
error. The source correction retains native response/client ownership through
server stop and join, then drops the client. Genuine server/task/timeout errors
remain errors; there is no platform-specific error suppression or assertion
relaxation. Two new native loopback regressions verify that a completed prefix
can still read a further 16 KiB event before server stop, that the server body is
dropped while the client is retained, and that an injected native body failure
still overrides successful prefix assertions. The existing four-produced/
two-expected example is unchanged. Exact corrected-head outcomes are recorded
with PR #23.

### Bounded fairness fixture — `6db690f`

The corrected SSE ownership tests passed in the standalone SSE and combined CLI
jobs. Linux facade/workspace and all independent feature jobs passed.
A [Windows facade run](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48645426582/job/149506525348)
passed all ten route/wire tests, then its busy-output fairness test observed a
Close after 1.20 seconds. That assertion did not print the Close category, so
the log cannot establish whether send backpressure or heartbeat expiry caused
it. The [Windows workspace job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48645426582/job/149506525282)
reported the same fairness failure after 1.29 seconds, so its later example
acceptance step was skipped. The same production driver had passed the
preceding Windows candidate.

The fixture produced unlimited total TCP traffic despite a four-message
application queue. Its claim of no early Close therefore also depended on host
throughput and slow-consumer policy. The revised fixture bounds outstanding
traffic to 16 messages and returns eight credits per eight received messages.
Concurrent writer/reader work, queue capacity four, 20 ms heartbeat, one-second
heartbeat/send limits and four-second overall deadline are unchanged.
It still requires two native Pings, eight data messages and inbound value seven;
every premature Close still fails, now including its code/reason and progress
counts. Production transport code and backpressure limits are unchanged.
This is isolation of protocol progress from an unlimited throughput workload,
not proof of the earlier unknown Close category.

The acceptance surface includes owned native WS/SSE message exchange,
HTTP/session deadline separation, verified tenant scope, credential expiry,
queue backpressure, fair heartbeat/input scheduling, HEAD/Origin handling,
supervisor capacity, body-drop/panic cancellation and resource shutdown order.
The existing feature matrix also runs the CLI with WS-only, SSE-only and both
transports so workspace feature unification cannot hide missing dependencies.
Production TLS/proxy acceptance, online revocation, distributed delivery,
message schema/SDK export and production-duration performance/soak remain open.

## Independent increment — infrastructure ergonomics after PR #20

Base main: `c59de8cda0474919a5ea8191118689716cd62321`.
Branch: `feat/typed-infrastructure-composition`.
Decision: [ADR 0020](docs/adr/0020-typed-infrastructure-composition.md).

Source adds typed resource composition, context-aware adapter startup/recovery,
shared provider/metrics construction, typed transaction/cache errors and audit
preparation. The reference and SQL/enterprise templates adopt these public APIs.
Focused regressions extend the existing suites and real-service tests; no
assertion, security check, test inventory or production restriction is relaxed.

The editing environment has no installed Cargo toolchain. A standalone official
rustfmt component and matching compiler runtime are used only for formatting;
no local Cargo build, service/SDK acceptance or benchmark success is claimed.
The existing PR CI remains the execution gate for locks, default/all features,
MSRV/Linux/Windows, Clippy, dependency/license/API, native services and the complete
reference/SDK/CLI fixtures. Pending gates are not passes. Their actual commit/run
results will be reported on the PR and in the task completion record.

Source measurement is regenerated with the unchanged committed comparison
method after formatting. It does not establish whole-product equivalence or the
>=80% recurring infrastructure reduction target. Runtime acceptance targets and
production readiness remain open. No package publication or merge is performed.

Local source checks: standalone rustfmt 1.11.0 (stable Rust 1.100.1 component),
`git diff --check`, and the existing `measure_code.py` calculation. The reference
now contains **1,252 APIKit / 1,440 raw Axum** infrastructure lines: **13.06%**
reduction, or **9.09%** including 628 shared business lines each. Compared with
the post-#20 APIKit baseline, 81 infrastructure lines are removed (**6.08%**).
Per-file hashes and unchanged scope are in the committed measurement. This
source-only observation is not service acceptance or a runtime performance win.

### Initial ergonomics candidate — d4b0d96

[PR #24](https://github.com/ugur-murat-alt/ApiKit/pull/24) initially contained
`d4b0d966e5780c15f2bd3ea6752190d6e1d33f5f`. Rust, reference and benchmark source
gates passed their committed lock/format checks. The dependency/security gate
[149474199311](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636500650/job/149474199311)
passed all committed-lock audits, license/source policy and inventory export.
[Contract/SDK 149474199408](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636500498/job/149474199408)
passed generated Rust/TypeScript client acceptance. The Valkey reference profile
[149474359399](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636500837/job/149474359399)
passed 33 scenario groups and 20/20 in-process plus 20/20 local cases, including
replay 201 and a single stock effect. These are initial-revision results only.

MSRV jobs failed to compile two new test assertions because SQLx's native TLS
enums do not implement PartialEq. Exact variant matches preserve the assertions.
The public API gate
[149474199808](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48636500650/job/149474199808)
also correctly rejected loss of UnwindSafe/RefUnwindSafe on three environment-only
resource types after adding arbitrary provider/callback fields. The correction
retains the original concrete types and uses additive configured resource types;
no auto-trait suppression, release-type relaxation or version bump is used.
The same correction allows SQLite's explicitly customized native max_lifetime
for ordinary pools while preserving keep_alive's required no-eviction override.
The corrected head must pass the unchanged gates; failed initial checks remain
failed evidence and are not relabeled as successes.

## Historical integration — PRs #17, #18 and #19

Integration branch: `integration/pr-17-18-19`; base main:
`c001c292b458a05eda96ca9e6a4959d29339b39d`.

| Source | Preserved exact head | Independent workflow result observed |
|---|---|---|
| #17 security/release stability | `f56a625a609195d864c7de05d15f1adadcfacfe2` | Rust, security/compatibility, contract/SDK and performance all completed successfully |
| #18 runtime costs | `80f48b94e6d4f35fa45747364d0cb1c6809087fe` | Rust, contract/SDK and performance all completed successfully |
| #19 reference application | `f90e89abd96875cd2fe56a105a71cb5b51c79380` | Rust, reference, contract/SDK and performance all completed successfully |

Those source results are not combined-head evidence. The verified combined
product revision is `f9a826f1b2bbada624464148f6eae1d681f0f933`. Its exact
correctness and acceptance outcomes appear below; paired performance results
are recorded separately in PERFORMANCE. Failed gates and corrections remain
in the history; pending, skipped or historical results never count as passed.

The execution environment could not start its terminal service. File integration
uses reviewed source blobs and Git history; no local Cargo, rustfmt, service,
SDK or benchmark execution is claimed. CI-produced corrections are reviewed and
committed before unchanged locked gates can pass.

The previous reference's expected-201/actual-409 local replay failure is preserved
in its historical record below. The integrated reference requires all 20 local
fixtures, including replay, with no known-limitation filtering. New results are
recorded only after execution. Performance and >=80% infrastructure-reduction
targets stay open.

### Repository state during report finalization

After the measured product completed CI, GitHub recorded
[PR #20](https://github.com/ugur-murat-alt/ApiKit/pull/20) as merged by
`ugur-murat-alt` at **2026-12-10 19:52:00 UTC** into
`c59de8cda0474919a5ea8191118689716cd62321`. This authoring session did not
issue a merge operation. The merge commit and measured product `f9a826f`
have the exact same Git tree,
`1070cffe02a31a8ad41a97204e37ffc52af9acde`.

The final evidence update is therefore a separate Markdown-only follow-up from
that current main, on `docs/pr-17-18-19-integration-results`. The recorded
68-job results and measurements refer to `f9a826f`; they are not relabeled as
a test run of the later documentation commit. Product source, tests, manifests,
locks, workflows, fixtures, SDK consumers and benchmark inputs remain identical.
The documentation follow-up is left unmerged.

### Verified combined product — f9a826f

Exact product revision:
[`f9a826f1b2bbada624464148f6eae1d681f0f933`](https://github.com/ugur-murat-alt/ApiKit/commit/f9a826f1b2bbada624464148f6eae1d681f0f933).
All **68/68 jobs passed**: 59 correctness, compatibility and acceptance jobs,
plus nine performance measurement/provenance jobs. Passing the measurement
workflow does **not** mean the throughput/P99 targets are met.

| Workflow | Completed jobs | Scope |
|---|---:|---|
| [Rust CI 48627550117](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550117) | 51/51 | Linux/Windows workspace and independent crates, strict Clippy, feature combinations, native services, CLI drivers/generated projects and bounded lifecycle soak |
| [Security/compatibility 48627550116](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550116) | 4/4 | Five tracked lock audits, product/reference license and source policies, actual Rust 1.95 on both platforms and three-crate Rust API comparison |
| [Contract/SDK 48627550025](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550025) | 1/1 | Existing quickstart registry, compatibility and actual generated Rust/TypeScript clients |
| [Orders reference 48627550004](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550004) | 3/3 | Source/lock/measurement gate plus complete Redis and Valkey application profiles |
| [Performance 48627550002](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002) | 9/9 | Public main/head pairs, active security-control/head pairs, six optional-feature jobs, separate allocation/instruction profiles and 11 uploaded evidence artifacts |

Each reference backend reported **20/20 in-process and 20/20 local fixtures**,
zero fixture skips/failures/runtime errors, actual local replay **201** and one
stock effect. Each passed **33 explicit scenario groups** for the same bounded
APIKit/raw-Axum business profile; these are not 66 distinct scenarios.
The existing tenant/role, transactional audit/rollback, concurrency, dependency
failure/recovery, process restart, quota and in-flight SQL graceful-drain gates
remained enabled. The Redis job also passed real Rust/TypeScript SDK consumers,
registry/snapshot/compatibility checks and actual CLI build/dev readiness/cleanup.
Both reference profiles logged Rust 1.95.0. Exact reference and SDK job links
are in [ADR 0019](docs/adr/0019-orders-inventory-reference.md).

The new native authority/cleanup and cache-loader ownership regressions passed
within the platform/feature suites. The existing explicitly provisioned
coordination test, including the deterministic index-cutoff assertion, passed
with [Redis 7.4](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550117/job/149442410534)
and [Valkey 8](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550117/job/149442410631).
Ordinary-suite service-test ignores are not successes; the dedicated jobs
actually executed their provisioned cases.

Actual Linux/Windows MSRV covers minimal facade, all product targets/features,
reference and benchmark workspaces. Rust API tooling uses its separately pinned
1.100.1 compiler: each of three crates reports 235 applicable checks passed and
44 tool checks skipped. This does not erase the intentional native SQLx migration
or prove behavioral compatibility. Duplicate-version and inherited GitHub action
runtime deprecation warnings remain visible under existing policies; no
warning-free dependency/tooling claim is made. See [ADR 0018](docs/adr/0018-security-release-stability.md)
for exact compiler, audit and API evidence.

| Application source | Infrastructure lines | Shared business lines | Total runtime-source lines |
|---|---:|---:|---:|
| APIKit reference | 1,333 | 628 | 1,961 |
| Raw Axum reference | 1,440 | 628 | 2,068 |

The arithmetic reductions are **7.43% infrastructure** and **5.17% total**.
The **>=80% target is not met**; the comparison's explicit capability differences
also prevent treating the ratio as full product equivalence. All eleven
[ergonomics dispositions](docs/REFERENCE-API.md) remain explicit. Six general
API/SDK gaps stay open, fixture/coordination cleanup remains application-owned,
and VerifyFull migration TLS remains required.

The earlier native stack aborts and Redis quota assertion failure are preserved
below. Both current full profiles pass after the narrow fixes; the old quota
log omitted status and implementation, so its exact causal attribution remains
unknown. No failure is retrospectively rewritten as a passing run.

### Combined performance evidence — f9a826f

[Run 48627550002](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48627550002)
completed all nine jobs with **Rust 1.100.1** on the exact product revision
above. This is distinct from actual Rust 1.95 compatibility/acceptance evidence.
The existing nine paired trials, balanced execution order, two-second warmup,
five-second measured intervals and bootstrap effect intervals were retained.
Full latency, CPU/RSS, allocation, instruction, binary/dependency, provenance
and artifact-digest tables are in [PERFORMANCE](docs/PERFORMANCE.md).

| Selected paired result | Throughput change, 95% interval | P99 change, 95% interval | Interpretation |
|---|---:|---:|---|
| Public resources, zero resources: head / actual main | +4.44% [+0.19, +8.43] | -8.30% [-11.90, -1.67] | Improvement against prior APIKit; does not establish raw-Axum target |
| Public resources, zero resources: head / raw Axum | -11.61% [-15.51, -9.79] | +11.68% [+9.70, +17.75] | Outside targets |
| Active SQLite: head / raw Axum | -7.31% [-10.02, -5.13] | +3.96% [-22.98, +22.66] | Outside targets on throughput |
| Active schema: head / security-only control | +2.08% [-0.92, +10.86] | -13.33% [-25.25, -0.80] | Within targets relative to control only |

Four of five public head/raw scenarios are outside targets; echo is
inconclusive. Active SQLite is outside targets, while active auth, cache and
schema head/raw comparisons remain inconclusive. **The <3% throughput-loss and
<5% P99-growth goals are not closed.** Closed-loop client saturation and hosted
runner variance limit throughput/capacity conclusions.

Public DHAT resources allocations fall from **62 to 52/request**, and allocated
bytes from **19,220 to 16,922/request**, at both zero and 32 resources. Separate
Callgrind marginal instructions fall from **48,860.2 to 43,898.8/request**; these
are simulated instructions, not release cycles or latency. Active control/head
allocations fall from 81.992 to 65.000 for auth and 100.000 to 80.992 for schema.
Unused schema feature cost remains **528,328 stripped bytes** (2,821,976 to
3,350,304) and 40 normal/build dependency packages (82 to 122).

Public comparisons use main `c001c292b458a05eda96ca9e6a4959d29339b39d`.
Active comparisons use security-only #17
`f56a625a609195d864c7de05d15f1adadcfacfe2` so raw/control/head share the patched
SQLx 0.9.1 / libsqlite3-sys 0.40 graph. The security migration changes SQLx
0.8.6 to 0.9.1, libsqlite3-sys 0.30.1 to 0.40.0 and optional MySQL RSA 0.9.10
to 0.10.0. Active results **do not isolate the cost of that migration against
old main**. Provenance records the baseline harness adaptation and inactive
dependency differences; active pin drift still fails. Remote PostgreSQL,
Redis/Valkey, JWT/OIDC and production-duration load are not covered by these
microbenchmarks; their functional reference/service checks remain separate.

### Initial combined source gates — f908677

Initial head `f908677f318456cb6c151b0df80fee45b6c8f178` opened
[PR #20](https://github.com/ugur-murat-alt/ApiKit/pull/20).
[Rust source job 149402653956](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616476252/job/149402653956)
passed the committed root lock (zero package changes), then failed one rustfmt
method-chain layout in the new CLI regression. The exact emitted layout is
applied in the next candidate. Dependent Rust jobs were skipped, not successful.

[Performance source 149402654178](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616476335/job/149402654178)
passed all **23** measurement regressions and the committed benchmark lock
(zero package changes), then encountered the same formatting difference through
its local dependency graph. No performance results were produced in this run.

[Reference source 149402654940](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616476317/job/149402654940)
rejected the old standalone dependency solution and encountered that same
workspace formatting difference. Cargo produced the actual corrected reference
lock; no reference Rust formatting change was needed. The correction is adopted
byte-for-byte after independently checking its SHA-256
`19848daa91a818089faf75ce1760606742e548386d2a9659a0d60318357ba21a`
(Git blob `0a857feef3061d9e45f08dc32095f681d23c9c3f`).
It resolves APIKit 0.3.0, SQLx 0.9.1 and libsqlite3-sys 0.40.0; the old RSA
0.9.10 package is absent. Reference acceptance jobs were skipped, not passed.

The genuine CI code-volume output has SHA-256
`1061a8408c5e1c927aacf812ee79a24be14bae035dce0b105866d514055da5c2`.
It agrees with the source-side recomputation: **1,333 / 1,440** infrastructure
lines, **628** shared business lines each, **7.43%** infrastructure reduction
and **5.17%** total-runtime reduction. The SQLx identifier guards add 12 counted
infrastructure lines. The >=80% target remains unmet. The unchanged per-file
classification and denominators remain in the reference comparison manifest.

These source failures and correction artifacts are not runtime/acceptance
success. The next committed candidate must pass all required gates unchanged.

### Toolchain selection correction

After source corrections at `c9a1630`, review of the pinned toolchain action and
the repository's `rust-toolchain.toml` found that installing/defaulting a compiler
does not override the repository's `stable` selection. A job name or successful
tool installation therefore did not prove the claimed compiler was used.
Historical source-PR MSRV successes are retained as job outcomes, but are not
treated as reliable Rust 1.95 execution evidence.

The combined MSRV and reference jobs now explicitly set
`RUSTUP_TOOLCHAIN=1.95.0`; the rustdoc/SemVer job sets `1.100.1`.
They log the actual `rustc --version --verbose` and `cargo --version`.
The quickstart stable workflow remains separately described. This correction
strengthens actual execution of the existing declared gates and changes neither
the declared support floor nor dependency, source or compatibility assertions.
The superseded intermediate candidate is not complete combined acceptance.

### First composed runtime acceptance — 143d7f3

Head `143d7f3ab033e7912f72c7fc1506ae050badcc24` passed
[Security/compatibility 48616962724](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616962724)
**4/4**: all five lock audits and both product/reference license/source graphs,
actual Rust 1.95.0 on Linux and Windows for product/reference/benchmark targets,
and the three-crate patch-level API comparison using Rust 1.100.1.
[Contract/SDK 48616962370](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616962370)
also passed. This is the first verified actual 1.95 combined execution; it does
not retroactively prove earlier MSRV-labelled jobs selected that compiler.

The [reference source gate](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616962699/job/149404643893)
passed, and both reference profiles built and passed unit/strict-Clippy checks
on 1.95.0. **Real acceptance failed** in
[Valkey 149404768135](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616962699/job/149404768135)
and [Redis 149404768159](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616962699/job/149404768159):
after the in-process suite, the full local CLI subprocess emitted no valid JSON.
Its exit/stderr evidence was lost by the original harness, and the finally
cleanup assertion reported remaining disposable fixture schemas. No 20/20
local, cleanup or complete reference success is claimed for this attempt.

The next candidate records only a bounded allowlist of process failure details:
exit code, byte counts, panic source basenames/locations and known failure
markers. Native stderr, DSNs and SQL are not dumped. Primary failure and cleanup
failure are retained separately; either still fails acceptance. A source review
of the actual ring-only SQLx/reqwest/Rustls graph did not support adding a global
crypto-provider selection, so no speculative provider change was made.

The new CLI authority/cleanup regression and existing Host-denial/cancellation
tests passed in the Linux default/all-feature workspace suites. The same
[verify job](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48616963029/job/149404737714)
then failed a new stable-Clippy `chunks_exact_to_as_chunks` warning in that
test. The follow-up uses the MSRV-compatible `as_chunks` API without a lint
allowance. Complete Rust workflow success is not claimed for the failed head.

### Observed local stack abort and generated-output collision — d8cad92

Head `d8cad9213e8cd61edd5e0d0e854e74098f3ab8f7` retained successful
[Security/compatibility 48618532761](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48618532761)
**4/4** and the independent Contract/SDK workflow. The Linux workspace tests and
strict Clippy passed after the lint correction. Real reference acceptance still
failed; it is not represented by those independent successes.

The bounded [Valkey diagnostic](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48618532532/job/149410266750)
reported exit **-6**, zero stdout bytes, 104 stderr bytes and the allowlisted
`stack_overflow` marker. Redis job `149410266884` observed the same failure.
Cleanup leakage is recorded separately rather than replacing the primary abort.
No crypto-provider failure marker was observed; no provider initialization or
thread-stack increase was added.

The next candidate pins only the native local HTTP connection future at its
existing owner, preserving timeout/cancellation, handler/body drop and joined
resource shutdown. The authority/isolation regression runs on a normal
two-worker Tokio runtime. This is a candidate fix until complete reference
acceptance passes. If the same abort remains, a failure-only, bounded debugger
step uses the already built binary and exact isolated local fixture command;
only sanitized symbol/source frames are retained, never arguments, environment,
native diagnostic text or database contents. The original acceptance failure
remains blocking and no Cargo build is added by that diagnostic.

A separate real integration error prevented the reference's generated SDK
acceptance: cached `target/orders-reference/sdk` output caused the generator's
correct `sdk_output_already_exists` rejection. Only the two job-owned generated
language directories are now cleaned before regeneration, with symlink refusal.
The general CLI no-overwrite guard, committed SDK locks and actual Rust/TypeScript
client acceptance remain required. Dev readiness/shutdown success is not domain
handler or SDK acceptance.

### Connection candidate disproved; real SDK acceptance — 13c3284

Head `13c3284dcf454b85387afca5c805fbe84e0f86bb` again passed
[Security/compatibility 48620397731](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48620397731)
**4/4** and [Contract/SDK 48620397689](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48620397689).
Both reference acceptance jobs still aborted in the full local fixture process
with the same `stack_overflow` marker. Pinning the native connection did not
resolve the failure and is reverted to avoid retaining an unhelpful allocation.
The worker-runtime authority/cleanup regression remains.

The failure-only diagnostic reported `gdb_unavailable`; this is absence of
stack evidence, not a successful diagnosis. The next diagnostic installs the
debugger only after the observed stack marker, with bounded setup and execution
using the same existing debug binary. No new Cargo build, larger thread stack,
fixture filter or weakened acceptance assertion is introduced.

After the owned-output cleanup, the
[Redis reference job 149416942717](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48620397688/job/149416942717)
generated and compiled both SDKs and **passed both real Rust and TypeScript
clients against the owned PostgreSQL-backed application**. This establishes
ordinary server domain-handler/SDK acceptance on this revision, separately from
the still-failed local fixture job. Complete combined reference success remains
unestablished.

### Actual stack boundary — 9b5e11a

The [Valkey diagnostic 149420936571](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48621524032/job/149420936571)
on `9b5e11a531b68e4a3e4ca9b6dc6b331cc5b293a0` installed GDB successfully
and captured the original full local fixture command using the existing binary.
The first frames are `CacheAside::get_or_load_optional` (inner operation and
wrapper), `CacheAside::get_or_load`, and the reference `catalog` handler.
The subsequent frames are the normal Axum/Tower, traffic and request coordinator
poll chain. The passing SDK clients cover product/order, replay and access paths,
not this catalog endpoint. This establishes the failing cache-loader path; it does not identify
a fixture name from a separate per-case report, and it is not a successful
acceptance run.

The narrow correction unifies the existing miss/bypass load site and pins its
owned generic loader in a lexical scope, passing a pinned borrow into the budgeted
load. That scope ends before cache storage and before stripe/admission release. It adds no heap allocation,
loader task, retry or new manager. Hit loaders remain unpolled; scope, budgets,
admission, stripe ownership, failure policy, metrics and cancellation/drop
semantics stay in their original order. The focused two-worker regression uses a custom !Unpin loader that retains
its resource after Ready; miss, bypass and cancellation must drop it before
storage and while admission/stripe ownership is retained. A subsequent same-key
invalidation proves release. No larger thread stack or fixed future-size
threshold is introduced. Full reference acceptance remains mandatory before
claiming the native stack failure is resolved.

Cached build directories previously could retain old success/failure reports.
The reference job now resets only its owned reports directory immediately after
cache restore, refusing symlinked paths. Each harness CLI invocation also clears
its own prior result and process-failure marker. This prevents old successful
capabilities or old stack diagnostics from being published as current evidence;
it does not change any acceptance assertion.

### Native fixture success and a separate quota boundary — 33bfcbe

On `33bfcbe9b749512a8da9b9f7280c42f3751f5d9e`,
[Valkey 149429345021](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48623877227/job/149429345021)
passed **33 explicit scenario groups**. Both this job and
[Redis 149429344846](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48623877227/job/149429344846)
passed the strict **20/20 in-process and 20/20 local** fixture assertions,
including 201 replay, a single stock effect and cleanup. The cache loader fix
therefore resolves the observed native fixture abort in both service profiles.
Actual Rust/TypeScript SDK consumers passed again in the Redis job.

[Rust CI 48623876827](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48623876827)
passed **51/51** jobs; [Security/compatibility 48623876793](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48623876793)
passed **4/4**, and [Contract/SDK 48623876842](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48623876842)
passed. These successes do not override the Redis reference failure below.

The Redis job still **failed** the subsequent quota-window recovery assertion.
It had already passed the initial 200/200/200/429 sequence, Retry-After/no-store
checks and the independent principal request. The old assertion recorded neither
implementation kind nor actual status/elapsed time; it does not establish which
side of that assertion failed. This incomplete historical diagnosis is retained,
not rewritten as a fully passing reference run. New diagnostics preserve the
same four-second polling cutoff, 150-ms polling and expected HTTP statuses.

Source inspection identified a distinct exact-millisecond inconsistency:
the coordination sorted-set cleanup removed scores **less than or equal to**
the current clock, while the supported native Redis/Valkey implementations
consider a value expired only when the clock is **greater than** its expiry.
See immutable [Redis source](https://github.com/redis/redis/blob/b1f779618beaead299b90b0b6fde7ae2f8f5a805/src/db.c#L1928-L1941)
and [Valkey source](https://github.com/valkey-io/valkey/blob/608375385d9c92fc46ceee88ed0c0ed9127aa777/src/db.c#L1804-L1818).
TIME and relative PX use the same execution-unit clock. The narrow correction
makes the index upper bound exclusive; it adds no server-version requirement,
changes no TTL/window/limit and retains every missing-index/configuration
fail-closed check. The deterministic assertion runs inside the existing Redis/Valkey service test.
One EVAL places a live fixture value at the equal index cutoff, invokes the
unchanged coordination script, and removes only its own temporary member/value.
It tests index pruning without racing native TTL passage; the existing real
expiry/KEEP and missing-state assertions remain. This source-level defect is
established independently; the old log alone cannot prove it caused that
specific Redis acceptance failure.

The temporary GDB installation/capture step is removed after both native suites
pass. Its actual stack evidence remains linked above. Bounded failure diagnostics,
fresh reports and all original acceptance gates remain.

## Source PR #17 evidence — security and release stability

Baseline: main `c001c292b458a05eda96ca9e6a4959d29339b39d` after merged PR #16;
branch `security/release-stability`. Source review, targeted fixes and CI policy
are described in [THREAT-MODEL](docs/THREAT-MODEL.md),
[SUPPLY-CHAIN](docs/SUPPLY-CHAIN.md) and [ADR 0018](docs/adr/0018-security-release-stability.md).

Local work is source review, static policy/format/diff validation. No local Cargo
build/check/test/Clippy execution is claimed. The successful #16 log
[job 149184520347](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48555754260/job/149184520347)
identified the deprecated ring-provider call and facade/test Clippy warnings;
the current source addresses them and makes facade/workspace warnings fatal.
That prior success is baseline evidence only. Current candidate run results are
recorded on the PR; immutable intermediate evidence is recorded below. Configured
gates are not passing results. Existing integration/performance evidence below
remains historical.

### Initial candidate and CI-driven corrections

Initial head `c7f395a3333bddfa142c5cf1a2995be18c05d057` opened
[PR #17](https://github.com/ugur-murat-alt/ApiKit/pull/17).
[Rust 48564022023](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564022023)
and [Performance 48564022045](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564022045)
passed their locked gates and rejected two rustfmt differences; dependent jobs
were skipped, not successful. The exact reported formatting was applied.
[Contract/SDK 48564022164](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564022164)
passed. [Security 48564022056](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564022056)
passed Linux/Windows MSRV and the three-crate public API comparison; its dependency
job rejected missing cargo-audit output configuration, an unlisted MIT-0 package,
and the newly observed RUSTSEC-2026-0459 bundled SQLite vulnerability.

The audit required field and exact MIT-0 package exception were corrected. The
SQLite finding has no published SQLx 0.8/libsqlite3-sys 0.30 compatible fix, so
the candidate moves to official SQLx 0.9.1 with a direct patched SQLite 0.40
requirement. That native public dependency change requires the unpublished
APIKit 0.3.0 boundary; see [migration notes](docs/MIGRATION-0.3.md). Actual Cargo
resolution and the complete changed dependency graph must be verified anew in
CI. Initial-candidate success does not verify this remediation.

### Resolved security graph and focused CI follow-up

The root and benchmark locks were generated by Cargo in
[source job 149223898183](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48566860185/job/149223898183).
Their exact logged diffs were applied and their Git blob hashes matched
`54dfe85f4ea2568c9590e1f951fa102562e7ab33` and
`a59ad0dd979c6676bb1df3107ff9b07bcc8f6608` respectively. Both resolve SQLx 0.9.1,
libsqlite3-sys 0.40.0 and RSA 0.10.0; the old RSA advisory ignore is removed.
No lock entries or checksums were synthesized by hand.

At head `c825215b7c2f9d592d00343f1fde4cbec556b939`,
[Security 48567532712](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48567532712)
passed **4/4 jobs**: all three lockfile audits, product dependency/license/source
policy and inventory, Linux/Windows MSRV-labelled minimal/all-target/all-feature
jobs (subject to the compiler-selection limitation recorded above), and the
three-crate public API comparison against actual base `c001c29`. These historical
job labels do not establish actual Rust 1.95 execution; the verified compiler-floor
evidence is the combined `f9a826f` run above.
[Contract/SDK 48567532827](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48567532827)
passed **1/1**, including actual base compatibility and generated-client acceptance.

[Rust 48567532810](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48567532810)
exposed missing test-only Tokio `io-util` in isolated Redis/Valkey feature jobs.
The follow-up enables that feature on the existing dev dependency; production
feature declarations and native test I/O are preserved.
[Performance 48567532718](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48567532718)
accepted the committed benchmark lock and stopped the paired comparison because
the unchanged base requires old optional SQLx versions, inactive in both measured
default graphs. The follow-up only reconciles these inactive pins: a changed pin
active on either side, or a shared-release source/checksum mismatch, still fails.
Schema-3 evidence records both directions of inactive changes and distinguishes
whole-lock equality, active pin integrity and active graph equality. All **12**
local Python measurement/audit regressions pass, including active pin rejection
and inactive release-integrity checks; no local Cargo operation was run.

These failed/partial Rust and performance runs are not whole-candidate success.
The follow-up keeps the benchmark workloads, measurements and acceptance targets
unchanged; its full CI result belongs to its own head in
[PR #17 checks](https://github.com/ugur-murat-alt/ApiKit/pull/17/checks).

## Source PR #18 evidence — runtime cost after PR #16

Base: `c001c292b458a05eda96ca9e6a4959d29339b39d`; branch:
`perf/runtime-cost-20261210`. Its tree equals PR #16's measured `d4188c0`
(`8015fe796b6af307a4579371a2bbc29444af217b`). The historical evidence supplies
the pre-change allocation attribution, not a claim that the new code passed.
[ADR 0017](docs/adr/0017-runtime-cost-reduction.md) records the decisions.

Before product edits, the [PR #16 allocation artifact](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48555753983/artifacts/16409429690)
was downloaded and its ZIP SHA-256 verified:
`d1c8b56803d36ce0136bd6f54d7462b141e83fddf52f18d155a4432b44e2f68f`.
The paired release/raw series artifact `16411180154` matched
`e77e9dd34dfb2f7b07df1452643f9de006a6ef3224e21e01f436fff5d00b9f06`.
N/2N stack differences identify the boxed native waiters and correlation
formatting described in PERFORMANCE. No instrumented timing is a latency claim.

Local verification consists of source/lifetime review, deterministic Python
measurement regressions, manifest/lock pin checks and whitespace validation.
Cargo, rustc and rustfmt are unavailable in this workspace; Rust compilation,
formatting, tests, Clippy, platform/SDK acceptance and raw/base/head profiling
are assigned to the existing CI workflows. Exact new run evidence is recorded
here as it completes; prior-head success never verifies a new revision.

### Initial PR #18 source gates

Head `5f391e09ceacf49620597e9e40191c5bc84257a8` opened
[PR #18](https://github.com/ugur-murat-alt/ApiKit/pull/18).
[Rust 48564070502](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564070502)
passed the locked dependency gate and failed only rustfmt; dependent Rust jobs
were skipped. [Performance 48564070531](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564070531)
passed all 19 Python measurement tests and the unchanged benchmark lock gate,
then failed only rustfmt; no timing or allocation result was produced.

The exact generated formatting was reviewed and applied to eight Rust files.
Source artifact `16412009953` matched SHA-256
`2900d57aeb639ebe5ec2e11874797127f02073c95fce101f748e5fc2de7fbf26`;
benchmark artifact `16414156124` matched
`1994eb522cb9ca86068ee3e3358908851fd411ea402c06a6aa06be3a83d0a5b1`.
Both lockfiles were already correct. No assertion or gate was relaxed. The
follow-up also removes the separately measured 55-byte trace-header copy using
the native checked String-to-HeaderValue conversion. Current-head runtime
verification remains distinct from this source-only failed attempt.

### First measured runtime candidate — 6e2c7b9

Head `6e2c7b9c2d07f1293d570e76906a5c4027096c50` passed
[Rust CI 48564648101](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648101):
**51/51 jobs successful**, including both operating systems, all 34 facade
feature combinations, service integrations and the 20-second lifecycle soak.
[Contract/SDK 48564648321](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648321)
also passed. In both Linux and Windows HTTP lanes, default and all-feature
`response_streams` runs passed all seven tests. The new parked-producer test
exercises both parent cancellation and forced drain, including exactly-once
settlement and upstream-token isolation. Existing deadline wakeup, ready-poll
cancellation, HEAD/trailer, producer-before-resource-drop and schema buffering
ownership regressions remain passing.

[Performance 48564648058](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48564648058)
uses the identical harness against immutable main `c001c292` and native Axum.
All **9/9 performance jobs succeeded**, making 61 successful jobs across the
three workflows for this head. The source gate passed all 19 measurement
regressions, locked dependency audit and rustfmt. Both public and active
raw/main/head runtime, DHAT and Callgrind experiments completed. Before the
optional compiler reachability change, schema-enabled-unused stripped bytes
were 9,993,272 versus 2,825,552 default, still +7,167,720. This result motivates
the separately measured schema work; it does not prove that later code passes.

The `all` benchmark binary now contains the opt-in active-fixture branch even
when launched without `--active`. Its size must not be compared with the earlier
public-only harness as a pure library-size change. Schema-only feature jobs
exclude that branch and retain an isolated enabled-unused comparison.

The active runtime ZIP `16415477907` verified as
`f2c456cc9d847ea08ec89365e8ac7b5a0fefef3b239ce0639f0ec9764f536f82`;
active profile ZIP `16417710174` verified as
`e6e00ae7d12465282fe93e715722f3804fb264e8e768666e404b635c6e7207bd`.
Before the follow-up edits, N/2N allocation stacks independently attribute
9 allocations / 464 bytes per schema request to media conversion, response-key
cloning and document traversal, and 4 / 328 to the authentication coordinator's
otherwise-unused complete principal copy. These measurements precede the
corresponding schema/identity optimizations. Their new behavior is verified
on the next candidate, not by reusing the 61 passing jobs above.

### Schema/identity follow-up source gate — 332d223

Head `332d223257141f343ec5c8fb78298650fdf87969` contains the measured follow-up.
[Rust 48571112712](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571112712)
and [Performance 48571112758](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571112758)
both passed their unchanged locked dependency gates and failed rustfmt only.
The performance source gate passed all 20 measurement regressions; dependent
Rust tests and all performance measurements were skipped. No benchmark result
or product test success is claimed for this attempt.

Workspace correction artifact `16417452595` matched ZIP SHA-256
`e4c870dc77f3072dafd12fa4726693b3bfefdcb0d75bd89251fe0f6ae31ed222`.
Its exact line-layout changes were reviewed and applied to `contract.rs`,
`schema_validation.rs` and `authentication_runtime.rs`. No assertion,
configuration, dependency or runtime behavior changed. Benchmark formatting
also includes these local path dependencies; its separate correction archive
contains no different benchmark source to apply.

### Measured product follow-up — 9bb3ef4

Head `9bb3ef4ac1071cfce33ff582c7285d3fcb7a40d6` passed
[Rust CI 48571747781](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747781):
**51/51 jobs successful**, and
[Contract/SDK 48571747796](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747796).
The complete default/all-feature/workspace/no-default, Clippy, CLI, generated
project, adapter/service and lifecycle-soak gates pass on their supported lanes.

Linux and Windows HTTP logs independently confirm the new schema/identity
regressions: expiry during input/output schema body reads, media case and
duplicate headers, shared fallback versus explicit route/status constraints,
inclusive byte/node/depth budgets, fresh `check` after adding a route, no I/O
after invalid preparation, and mixed text/typed JSON/error route alignment.
The existing cancellation/deadline/ownership, HEAD/trailer, capacity and
producer-before-resource-stop tests pass in default and all-feature runs.

[Performance 48571747822](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822)
passed **9/9 jobs**, including all 20 measurement regressions, locked dependency
and formatting gates. The measured product revision therefore passes **61/61**
checks across the three workflows. Its six optional-feature jobs pass.
Schema-only artifact `16418496871` matched
SHA-256 `5ea32f8cba441f1ff549c0e0db7298cdea0d5931656be67c5741d93e09fccab2`:
the enabled-unused stripped increment is 528,992 bytes instead of 7,167,720
in the first candidate. Independent symbol inspection confirms compiler/meta
validator code is no longer linked when validation is not installed; runtime
validation symbols and all supported checks remain. Both feature graphs retain
the same 82/122 package counts; no cold compile-time gain is claimed.

Same-job public raw/main/head allocations are 46 / 62 / 52 and allocated bytes
13,096 / 19,220 / 16,922 at both zero and 32 handles. Active auth falls from
82 to 64.990 allocations/request and schema from 99.992 to 81. Recorded-stack
inspection independently confirms the coordinator-only principal clone and
targeted media/key/document allocation removal. Actual buffered JSON checks,
verified principal ownership and response ownership remain exercised.
Application initialization medians are 1.3624 / 2.1419 / 1.6481 ms in the active
job. Full paired runtime intervals and their limits are in
[PERFORMANCE](docs/PERFORMANCE.md#measured-follow-up--9bb3ef4).

Every measured response passes validation. The final Axum comparisons are
outside targets for public plaintext/echo and active auth/cache; remaining
workloads are inconclusive. Allocation savings and successful CI do not close
the roadmap performance gate. Runtime inference uses same-job comparisons;
no cross-run CPU difference is presented as a product speedup.

All eleven final artifact ZIPs were downloaded and their SHA-256 values matched
the metadata. Their internal product provenance identifies `9bb3ef4` even where
artifact names include the workflow's synthetic merge revision.

| Final artifact | Verified ZIP SHA-256 |
|---|---|
| [active-profiles — 16420200449](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16420200449) | `36e517c771d1637ac446d2634108120e4c5e8f47a300b670ee12b42e655e1b1d` |
| [active-runtime — 16419630738](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16419630738) | `989b051b192dba884859f9dbc6e0b69e20b00d70cbc9296a012c6636b561bb10` |
| [feature-all — 16419115092](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16419115092) | `77c7f567da22290ae2cc3fb711e5d2a2ebbdaafaf73d7f1de71a774a9a15616f` |
| [feature-auth-jwt — 16418920052](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16418920052) | `135fefc8f99be1e37672a353eece275232d7785f49eddc2bedc02e93b4f5b5ff` |
| [feature-cache-memory — 16417092985](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16417092985) | `6d44bb841a3ce7ab8fd0b5e688a93c76c5cefa2c1b03b8e799c54013cfb97f89` |
| [feature-http-client — 16416294269](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16416294269) | `494ecb385bf1245115dda36acad825f5fd1da15535b5cf3430a0c4740633c9ce` |
| [feature-prometheus — 16417926102](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16417926102) | `50c7221e72df77d360c6aa68d3682eb253aac4f4028b5d86556a5f0aa2246d78` |
| [feature-schema-validation — 16418496871](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16418496871) | `5ea32f8cba441f1ff549c0e0db7298cdea0d5931656be67c5741d93e09fccab2` |
| [public-allocations — 16419961504](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16419961504) | `51bb43e50b6d9ce7aed0e107aedae342d989dfce6a574ef046156e927e925e46` |
| [public-instructions — 16420227188](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16420227188) | `67dd78ba54635f78e83a5ae98da6b309c9dc7ca9511cc4f00bf7be141509aa5f` |
| [public-runtime — 16418809537](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48571747822/artifacts/16418809537) | `60c083a91d6ec6ddda2d4b84f3291f1ad7e716ee8232a91bb0550e235471d921` |

The subsequent evidence commit changes Markdown only. Product, tests, benchmark
harnesses, locks and workflows are byte-identical to measured `9bb3ef4`.
The 61/61 result belongs to that exact measured revision. Any automatically
triggered documentation-head CI has its own status and is not reported as
passed in advance.

## Source PR #19 evidence — orders/inventory reference

Base: merged PR #16, `c001c292b458a05eda96ca9e6a4959d29339b39d`.
Branch: `feat/orders-inventory-reference`. Scope is the isolated
`examples/orders-inventory` workspace, its dedicated CI and related documents;
core/runtime and existing workflow gates are unchanged. No merge or publication.

### Observed reference acceptance

At source commit `9d255ebd6e355d37277de65c2c9cea12747d482b`,
[run 48570746945](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48570746945)
passed all application/runtime/SDK execution steps below. Valkey's job passed;
Redis's job had exactly one failure: the actual new OpenAPI snapshot was not yet
committed. This revision adopts that exported snapshot and generated Rust SDK
lockfile byte-for-byte. The final committed drift/locked gates are visible in
[PR #19 checks](https://github.com/ugur-murat-alt/ApiKit/pull/19/checks); the older
run is not retrospectively described as an entirely green workflow.

| Gate | Observed result |
|---|---|
| Source/build/unit/strict Clippy | Passed; both reference binaries, Redis and Valkey jobs |
| Shared owned-server acceptance | 33 explicit groups per cache profile: APIKit 15, Axum 15, CLI 3 |
| In-process CLI factory fixtures | 20/20, no failure/runtime error/skip; successful 201 replay included |
| Supported local CLI fixtures | 19/19, no failure/runtime error/skip; one separately reported capability limitation |
| Local setup/main replay | **Unavailable**: unchanged expected 201, actual 409; failed CLI report retained and `all_cli_capabilities_passed=false` |
| Business failure/concurrency | Tenant/grants, canonical same-key replay/conflict, concurrent single effect, no oversell, and rollback after mandatory audit persistence fails |
| Dependencies and ownership | Verified PostgreSQL TLS migrations, L1/L2 metadata cache, real SQL/cache outages, recovery, 429 window recovery, durable ledger after restart, accepted-write drain |
| CLI build/dev/live | Real build and owned child readiness/shutdown passed in Redis profile; named authorized live read and write rejection passed |
| Contract tooling | Actual route-registry export, explicit new-app adoption, unchanged/additive/breaking gate fixtures passed |
| Generated SDK consumers | Unmodified Rust and TypeScript clients compiled and passed real SQL-backed create/read/replay/access tests in Redis profile |

Verified Redis artifact `16417872039` has archive SHA-256
`9c8da248fbd2497990e877c045cd1c8302dc356286c8f86975a439cf596d1e22`.
Valkey artifact `16417850538` has SHA-256
`f81af94c401f7cfbc464174d5540aaa0339342f4968fee14824a1053f770728a`.
The adopted OpenAPI file has SHA-256
`183a9d7218f4120ee0863cabf23985b93f63e00bcb36283c507a19360d0cbd2b`;
the adopted SDK lock has SHA-256
`7c6a3bc49a03e0ba8871fdb6dd032cdbc95c51483b809926267ff11c42c3b17e`.
The artifact's per-file code measurement exactly matches the committed sources:
**1,321 APIKit infrastructure lines versus 1,440 raw Axum lines**, with **628
shared business lines** counted for each. Infrastructure reduction is **8.26%**;
total runtime reduction is **5.75%**. The 80% target is not met, and unequal
framework/tooling/lifecycle scope prevents a whole-product equivalence claim.

### Method and initial failures

The new real PostgreSQL/Redis/Valkey application and raw Axum consumer share the
same business crate. The dedicated workflow owns wide compilation/lint/domain,
CLI fixture/migration/dev/live, transactional failure/concurrency, service
recovery/drain and generated Rust/TypeScript client acceptance. Its source gate
requires the actual standalone lock and common formatting; source corrections,
registry exports and generated-client lock output are review artifacts, not
substitutes for passing the committed revision.

Local work consists of source/ownership review, Python/JSON/TOML validation and
git whitespace checks. Rust/Cargo/rustfmt are unavailable in this execution
environment; no local Rust build/test/clippy is claimed.

Initial reference run [48565245430](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48565245430)
on `b9355bd` failed the standalone lock/format gates, before application jobs.
The actual Cargo/rustfmt output was downloaded from artifact `16413719814` and
its SHA-256 verified as
`11a48e3e1e01f81c98e566d2e9447ab697a5cdd407ee3fb4e0a5a25412d758b5`.
The independent workspace prunes unused root-only feature packages and includes
its actual three members and the raw Redis script dependency. The root lockfile
is unchanged. Source corrections are applied and the classified measurement is
regenerated after the same rustfmt, while compilation and behavior evidence
remain pending the subsequent committed revision. Skipped reference jobs in
that initial run are not successful tests.

Reference run [48565782159](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48565782159)
on `b042068` passed the standalone source gates. Both service jobs stopped at
compilation: SQLx 0.8.6's opaque `RawSql` future could not satisfy the fixture
resource's `async-trait` Send/Executor lifetime bounds. The example now invokes
the driver's boxed `Executor::execute` for the identical migration and seed SQL
inside the same transaction. No core lifetime, locking or cleanup contract was
relaxed. Runtime/SDK reference evidence is still pending a subsequent revision.
The independent existing [Contract and SDK run 48565782269](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48565782269)
succeeded on this head; that quickstart evidence does not replace acceptance of
the new reference application.

Reference run [48567713500](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48567713500)
on `226ec08` passed source, both binary builds, unit/strict-Clippy checks and
the source measurement. Its actual registry export, compatibility-gate fixtures
and TypeScript SDK compilation succeeded. The fixture startup guard rejected
literal loopback addresses because `url` classifies numeric hosts of non-special
PostgreSQL/Redis schemes as opaque domains. Independently, the disposable TLS
fixture used a CA certificate as its server leaf; Rust's TLS client rejected the
explicit CLI migration connection. The Rust generator also emitted invalid
model-qualified types for referenced scalar/enum query parameters. These are
failed checks, not passing end-to-end evidence.
Artifact `16415978928` was SHA-256 verified as
`5c397ea66a0b829a98785e12832fa45282fdee19d74693df17374344db0c08cd`;
its failure reports and generated sources identify the corrections. Both
applications now parse opaque domain literals as IP addresses before checking
loopback; arbitrary names or remote IPs remain rejected. A separate CA/server
certificate and application-owned inline query schemas preserve TLS verification
and typed runtime validation. Final registry/SDK lock artifacts must be generated
again after those source changes.

The 80% reduction target, full product parity and production readiness remain
open. [Reference composition/findings](docs/REFERENCE-API.md),
[comparison](examples/orders-inventory/COMPARISON.md) and
[ADR](docs/adr/0019-orders-inventory-reference.md) explain the bounded claims.

## Historical integration — PRs #13, #14 and #15

Base: `6c45df09cc0177f2991fa6bca8173c607a760b07`; branch: `integration/pr-13-14-15`. All source histories are preserved. No merge to main or package publication is performed. [Integration decisions and regression map](docs/INTEGRATION-PRS-13-14-15.md).

| Source | Immutable head | Independently successful workflows |
|---|---|---|
| #13 — contract/SDK/schema | `a49f32112643e4442eff39215b001f4dcd2fb7fb` | [Rust 48545374138](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48545374138), [Contract/SDK 48545374249](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48545374249) |
| #14 — performance/lifecycle | `b583bfd115ae3efc5e63345161fef640d78f36fe` | [Rust 48545011613](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48545011613), [Performance 48545011624](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48545011624) |
| #15 — CLI workflows | `338374cd6056a22276d18b7e8a6bff0f5b7b67cc` | [Rust 48544568008](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48544568008) |

The combined Rust workflow retains every source job, feature-matrix row and command: **51 jobs**, including 34 facade feature combinations, three independent CLI migration-driver jobs, generated-project acceptance on Linux/Windows, the explicit bounded lifecycle soak, and four database/cache service jobs. Contract and SDK and Performance remain independent workflows. The gate inventory is compared to all three source refs; no source gate is removed or weakened.

Local validation is source/ownership review, TOML/JSON/YAML parsing, workflow union, Python harness regressions and `git diff --check`. Cargo, rustc and rustfmt are unavailable locally; no local Rust build/check/test/clippy is claimed. Broad checks and raw Axum/base/head benchmarks belong to the integration PR's GitHub CI. Exact combined revisions, failed attempts and correction artifacts are recorded below; final workflow and measurement outcomes are also maintained on [PR #16](https://github.com/ugur-murat-alt/ApiKit/pull/16). The source successes above do not verify the combined revision.

### Initial source gates and reviewed corrections

Initial combined head `856127f7119bb750eb12d66fe7a5e779afa087a7` opened
[integration PR #16](https://github.com/ugur-murat-alt/ApiKit/pull/16).
[Rust run 48552861503](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48552861503)
accepted the workspace lock, failed formatting and skipped downstream Rust jobs.
Source correction artifact `16409600268` was verified against SHA-256
`d54c1c28262840e0f948c2d5d384b22312bea1b8d245c2a27cbafd737429bafb` before applying
its exact formatting to six Rust files. No assertion or runtime logic changed.

[Performance run 48552862371](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48552862371)
passed the ten Python measurement/audit regressions and failed the committed
benchmark lock and formatting gates. Dependent measurements were skipped.
Artifact `16409051668` matched SHA-256
`74bb4bc626fd8ce71dd76dc5424d247324fea1060a9466d2bd5259b000da3dea`; its generated
benchmark lock preserves all old registry pins and adds 35 registry packages
for the combined optional contract/schema feature graph. These source-only runs
are not passing Rust or benchmark evidence. The one newly resolved optional
`ahash 0.8.17` record was reconciled to the exact workspace `ahash 0.8.16`
record (same dependency list); every benchmark registry pin now matches the
root lock. The next unchanged locked gate must validate this reconciliation.

At the initial head, [Contract and SDK run 48552861801](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48552861801)
passed all steps, including actual base compatibility, committed snapshot,
real unchanged/additive/breaking fixtures, both locked generated-client builds,
owned quickstart acceptance and cleanup. This is SDK evidence for `856127f`,
not a whole-workflow pass for a later head. Current revision results remain
visible in [PR #16 checks](https://github.com/ugur-murat-alt/ApiKit/pull/16/checks).

### Combined revision bb9274d — measurements and fixture correction

[Performance 48553403893](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403893)
passed **8/8 jobs** on `bb9274d07e4fab7c7066e28b2c1b25de05a54287`.
The reviewed benchmark lock passed unchanged. All eight downloaded artifact ZIPs
matched their GitHub SHA-256 digests. The paired metadata verifies actual main
`6c45df09`, actual candidate `bb9274d`, identical executable managed harness,
unchanged common dependency pins and the explicit new default base64 dependency.
Detailed raw/base/head, zero/32-resource, DHAT, binary/dependency and six feature
profile tables are committed in [PERFORMANCE](docs/PERFORMANCE.md). The measured
registry-clone slope is zero on the candidate. The zero-resource cost remains
four allocations and 1,920 allocated bytes per request above main; the optional
schema feature adds 7,167,720 stripped bytes in its own job. Performance targets
remain open; measurements do not imply a universal throughput improvement.

[Contract and SDK 48553403115](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403115)
passed **1/1** on the same head. The actual 12,537-byte committed registry snapshot
is unchanged; base compatibility, real negative diff fixtures, both locked SDK
builds, shared owned quickstart acceptance and server cleanup passed.
[SDK artifact 16409431309](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403115/artifacts/16409431309)
retains the emitted clients and contract evidence.

[Rust 48553403129](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48553403129)
finished with **49 successful jobs and two failed workspace verify jobs**.
It passed source/locked gates, both core jobs, all three isolated schema rows and
Linux/Windows HTTP default/all-features/Clippy. Core reports 124 tests including 13 recovery
cases per platform. Both HTTP all-features logs report application lifecycle 7/7,
response streams 6/6, runtime schema 9/9, schema-stream integration 4/4 and
schema-traffic 8/8; the isolated traffic row has seven tests because its feature
set deliberately excludes rate limiting. The bounded soak and disposable service
jobs also passed.

Generated minimal/SQL/enterprise projects passed real acceptance on both Linux
(job `149176250664`) and Windows (`149176250761`), including launcher snapshot/app
snapshot-check, emitted-route execution, fixtures, development reload/live tests,
watch, write denial and SQLite migration checks.

Both workspace verify jobs correctly failed the new CLI `lifecycle_integration`
fixture before resource I/O: it configured automatic recovery without the
required explicit recovery timeout. The follow-up adds
`recovery_timeout(Duration::from_millis(500))` inside the 1-second polling cycle.
The existing fail-closed graph validation and all assertions remain unchanged.
Runtime/product implementation is unchanged from the measured candidate; this
is a fixture configuration correction, not a reason to waive either test.
**This revision is not a whole Rust CI pass.** The follow-up has its own complete
Rust, Contract/SDK and Performance runs; final immutable run links and exact head
are maintained in [PR #16](https://github.com/ugur-murat-alt/ApiKit/pull/16) and
[its checks](https://github.com/ugur-murat-alt/ApiKit/pull/16/checks), without
promoting a skipped or failed job to success.

## Historical source increment — contract evolution, PR #13

Base main: `6c45df09cc0177f2991fa6bca8173c607a760b07`; branch `feat/contract-sdk-pagination`. ADR 0015 covers the implemented source. Previous integration successes are not verification of this revision.

Authored regressions cover contract lifecycle, named/optional/renamed macro expansion, typed pagination, bounded runtime schema checks and real cache/replay cross-module behavior. New isolated schema feature rows and a separate Contract and SDK workflow preserve existing gates and add actual oasdiff, generated Rust/TypeScript compilation and loopback acceptance. No failing assertion is weakened.

Cargo/rustfmt are unavailable in the authoring environment. Local work consists of source review, Python/TOML/JSON consistency and `git diff --check`; no local build/check/test/clippy execution is claimed. Exact current CI results and downloaded artifact digests will be recorded below after execution. The committed snapshot is taken only from the actual application's export artifact. A missing snapshot is a failed gate, not passing evidence.

Initial head `05c08af` reached [Rust CI 48541970970](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48541970970). The lock/format gate failed and downstream Rust jobs were skipped. Source correction artifact `16404350428` matched SHA-256 `5955ce3144914e19c2d4b185f58d5341fa3dd10855180fd0aaf5657556b86a03`; its Cargo lock and unchanged-file formatting were applied. The lock adds proc-macro-crate 3.5.0, toml_edit 0.25.21+spec-1.1.0 and the actual renamed workspace fixture, retaining previous package versions/checksums. [Contract/SDK run 48541970935](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48541970935) installed the pinned tools, but its locked build correctly failed before export; no SDK acceptance is claimed for that attempt.

The follow-up also hoists reachable OpenAPI local references into stable direct components, keeps raw standalone schemas untouched and preserves scoped quota admission before optional schema reads. Existing runtime instance limits remain independent of schema-registration document limits.

At `6593ab2`, [Rust CI 48542675859](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542675859) accepted the committed lock and stopped only on remaining formatting. Artifact `16403523022` matched SHA-256 `c74ebcddbc27a8023898cb0b14faacb958c5d403ed6069eca9cece0e9b36a6b2`; exact formatting output was applied without changing assertions.

[Contract/SDK job 149138575389](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542675869/job/149138575389) built the candidate and actual base application, exported both specs, passed oasdiff compatibility and unchanged/additive/breaking fixtures, generated both clients, compiled both typed harnesses and passed live quickstart tests. Rust: 1 passed/0 failed/0 ignored; TypeScript and owned-server cleanup passed. The only failed gate was the not-yet-committed snapshot. Artifact `16403611850` matched SHA-256 `fba89a2a9e48399374ec004156fc2b1e9d9922e943d2f3031f0342c3091ab77b`. Its exact 12,537-byte registry export is committed at `contracts/quickstart.openapi.json` (SHA-256 `4d7d753bb6c214355f114d503af950e1374c4f2a1613e130d8e2e443e3717761`). Cargo/npm acceptance-tool lockfiles from the same artifact are retained to prevent fresh dependency selection on each CI run. Current-head whole-workflow success remains separate from this partial run.

At `5cf9339`, the complete [Contract and SDK workflow 48543827318](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48543827318) passed, including committed snapshot drift, actual base comparison, real diff fixtures, both locked generated-client builds, live API acceptance and artifact upload. The [Rust workflow 48543827319](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48543827319) passed source/lock formatting, core gates, the isolated macro/trybuild/renamed-dependency gate and default pagination tests. It exposed two defects: scoped quota retained a non-Sync request reference across await, and a tiny schema byte limit rewrote a framework 413 problem as 500. The follow-up passes only an owned trusted-scope snapshot across quota awaits and gives validated error problems a bounded 4 KiB minimum allowance, retaining request/success limits and malformed/oversized response rejection. Assertions are preserved; dedicated problem-limit regressions are added. This partial Rust run is not whole-head success; final combined results and tested commit are tracked in [PR #13 checks](https://github.com/ugur-murat-alt/ApiKit/pull/13/checks).

## Historical source increment — performance and bounded lifecycle, PR #14

Base: merged PR #12, main `6c45df09cc0177f2991fa6bca8173c607a760b07`.
Branch: `perf/benchmarks-lifecycle`, [PR #14](https://github.com/ugur-murat-alt/ApiKit/pull/14).
Measurement infrastructure is the first commit; lifecycle changes follow.
The subsequent private `Arc<Registry>` change is based on executed DHAT evidence,
not an assumed speedup. This increment does not inherit PR #12's green status.

Local checks are source/contract review, whitespace/TOML/YAML inspection and the
benchmark's seven Python measurement regressions. Cargo/rustfmt are unavailable
in this authoring environment; no local Rust build/check/test/clippy is claimed.
The first CI source gates generate the reviewed lock/format corrections while
remaining failed. Generated corrections are not passing test results.

Correctness gates retain all existing 42 Rust CI jobs and add one explicitly
executed 20-second bounded lifecycle soak (43 jobs). A separate performance
workflow has one source gate, one paired Axum/base/head measurement/allocation
job and five optional-feature jobs. The exact candidate's execution evidence and
raw artifacts are tracked on [PR #14 checks](https://github.com/ugur-murat-alt/ApiKit/pull/14/checks).
The baseline measurements below do not verify a later source revision.

New behavior coverage: 13 automatic recovery cases, six response-body cases,
seven application task/server ownership cases and the explicit sustained-load
fixture. Existing tests consume/drop response bodies before asserting terminal
accounting or shutdown, retaining their authentication/traffic/cleanup assertions.
Recovery tests include finite backoff, flapping, failed admission, resupervision,
cancelled attempts, post-hook dependency failure and 512 polling cycles; these are bounded regressions, not
production-duration operational acceptance.

[PERFORMANCE](docs/PERFORMANCE.md) records methodology, initial measurements and
artifact provenance. At `fc88f7c`, 32 registered resources added 259 allocations
and 19,096 allocated bytes per request, exactly attributed to registry clone
stacks. The lifecycle changes themselves cost four allocations and 880 bytes
per request in the same experiment. Sharing only the facade's immutable registry
addresses that measured clone cost; its post-change measurements belong to the
exact candidate's performance run and PR report. No throughput target, RSS
ceiling or production-readiness claim is made. No merge or publication is performed.

The complete pre-optimization [performance run 48542710878](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542710878)
at `fc88f7c855ef8281163e70221141c0cd52d3fe3b` passed **7/7 jobs**: matched raw/base/head
runtime, separate allocation instrumentation, exercised in-process metrics and
five enabled-unused feature profiles. The main and candidate harness digests
matched and the registry dependency/checksum audit passed. Downloaded paired
artifact `16405560007` and allocation artifact `16403554751` matched their
published SHA-256 digests; detailed tables and attribution reproduction are in
PERFORMANCE. Whole-PR baseline/main and subsequent optimization results must
remain distinct.

At the same pre-optimization revision, [Rust run 48542710802](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542710802)
passed **43/43 jobs**: Linux/Windows core, HTTP and workspace/CLI, all 31 feature
configurations, four real-service jobs and the explicit 20-second soak. The
independent core suites passed 123 tests per platform, including all 12 recovery
cases then present. This is baseline evidence, not validation of later changes.

A final source audit identified one additional recovery-budget case: the same
`DependencyUnavailable` result can mean either pre-hook rejection or a dependency
degrading during post-hook verification. Refunding every such result could erase
a consumed attempt. The follow-up conservatively retains reserved attempts for
that ambiguous status, preserves dependency skipping before scheduling, and adds
a paused regression proving repeated post-hook dependency failures exhaust the
configured budget. This thirteenth recovery case requires the follow-up CI; the
earlier 43/43 result does not cover it.

Initial `c9552a4` source gates: [Rust run 48542339055](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542339055)
and [performance run 48542339226](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542339226)
failed the expected committed-lock/format checks; dependent jobs were skipped.
The benchmark Python suite passed 7/7. Generated correction artifacts
`16403437892` (`22e2cbb640dfe2f35b4a6e0c29df5db57ca095e5e7df8361db9fba7a779b1920`)
and `16404890319` (`19f7f4f3b68e0f20d738453b318131a9c0ea334019ced1c72fa0112a70405270`)
were SHA-256 verified before applying Cargo/rustfmt output. Main retains every
package version/checksum, adding only the direct existing `http-body` edge;
the isolated benchmark lock removes unrelated CLI/dev packages and adds its two
local fixtures. Its registry solution remains a subset of main's. No assertion
or quality gate was relaxed; these failed runs are not Rust-test evidence.

## Historical source increment — CLI development workflow, PR #15

Base main: `6c45df09cc0177f2991fa6bca8173c607a760b07` (merged PR #12). Branch: `feat/cli-daily-workflow`. This increment stays in apikit-cli, bundled templates, CI and related documents; SDK generation, contract compatibility and core performance are not changed. See [ADR 0014](docs/adr/0014-cli-development-workflows.md) and [CLI-RUNNER](docs/CLI-RUNNER.md).

Source implements new/add/generate, minimal/SQL/enterprise applications, exact-artifact build/dev, named authorized read-only live tests, shared SecretProvider credentials, bounded isolated fixture setup/teardown, additive machine reports and optional SQLx migration drivers. The existing 42 baseline quality gates are retained; generated-project Linux/Windows and three independent CLI driver checks add five jobs (47 total).

Authoring checks: source/API review, preserved workflow gates, TOML/JSON/YAML parsing, Python syntax and git diff inspection. Cargo/rustfmt are unavailable locally, so no local Rust compile/test/clippy result is claimed. Comprehensive compilation, execution, formatting and locked resolution belong to the PR's GitHub CI. Initial [run 48542651635](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48542651635) at `b7e4359` passed committed-lock validation but failed formatting; downstream jobs were skipped, not passed. Artifact `16404382163` matched SHA-256 `030024dd1ec85ee6fd6dcea76fcc7cd4e32715ef89b6fbf751d10e351a6359cb` before importing its exact rustfmt output for eleven CLI Rust files. No dependency version or quality gate changed. The same follow-up improves the invalid migration-source regression to call the real offline execute path. Subsequent exact-head compile/runtime outcomes are tracked on [PR #15](https://github.com/ugur-murat-alt/ApiKit/pull/15/checks); the correction artifact itself is not passing test evidence. No merge or package publication is performed.

At `81c4207`, [run 48543109194](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48543109194) passed the source gate, Linux workspace/default/all-feature/Clippy/CLI checks, all three isolated CLI migration-driver jobs and Linux generated-project acceptance. The Linux all-feature CLI suites reported 49 library, 20 launcher, 8 daily-runner, 18 existing runner and 4 runtime-contract tests passing. Both generated-project logs show all three profiles compiled and their requested API checks completed, but the Windows job correctly failed during temporary directory cleanup: the Python ledger inspection used sqlite3's transaction context without explicitly closing its connection. This is not whole-run success.

The follow-up closes both CI inspection connections explicitly without ignoring cleanup errors, boxes the private large CLI argument variant as recommended by Clippy, and exercises existing `watch --once` against a generated application's intentionally failing unimplemented endpoint. Assertions and all quality gates remain intact. Final exact-head results are published in the PR description and linked checks, rather than inferred from earlier runs.

## Historical integration — PRs #9, #10 and #11

Base main: `82c80d3b99e07bc6f110a76e2e79f4282f157c5d`. Branch: `integration/pr-9-10-11`. Source histories are preserved; no merge to main or package publication is performed. [Integration decisions and regression mapping](docs/INTEGRATION-PRS-9-10-11.md).

| Source head | PR | Independently successful run |
|---|---|---|
| `fa3354f567c0f75cd0ef19cc20e347569ff07f29` | #9 | [48441535028](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48441535028) |
| `9e7f4fe9a45ff48378eb02b1e171508d2d8478b3` | #10 | [48442427442](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48442427442) |
| `c0aa290335a48509632d8962b77ef3bc971d340e` | #11 | [48443324905](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48443324905) |

The combined revision is verified by its own [integration PR #12 checks](https://github.com/ugur-murat-alt/ApiKit/pull/12/checks), not inherited green status. The source union retains all 18 authentication, 17 observability and 22 traffic feature configurations (shared rows counted once), and adds two cross-module rows: **31 feature configurations, 42 jobs overall**. Existing Linux/Windows default/all-feature/no-default, strict core Clippy, trybuild, CLI and four disposable real-service gates remain.

Thirty new targeted regression cases cover identity/audit/trace, data/resilience observations and twelve real-router cross-module invariants. All original test sources are retained. Cargo/rustfmt are unavailable in the authoring environment; local work is source review, TOML/YAML/lock consistency and whitespace/history inspection, not a build/test claim. CI-generated source corrections, failed runs and skipped jobs are reported separately and do not relax any gate. Final integration PR checks identify the exact tested head and job outcomes.

Initial combined head `8782358` reached [run 48448038210](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48448038210). Committed locked resolution passed; rustfmt failed, so downstream jobs were skipped. Artifact `16355144005` was verified against SHA-256 `547f8ed4d316c135aa729c1e795a6eaff13ce28a001aea2ab4614880f55854a6` before applying its exact formatting output. No dependency correction, test assertion change or quality-gate relaxation was made. This source-only run does not verify the new regression behavior.

Combined `c46b598` reached [run 48448277233](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48448277233). The source gate, all 31 feature combinations, all four real services and both Linux/Windows HTTP jobs passed. The 12 cross-module cases, 6 data-observation cases, new identity/audit/trace/resilience tests, 14-case OIDC suite and 12-case outbound suite were observed passing in the corresponding logs. Both core test suites passed, but strict core Clippy failed the same redundant test closure; the follow-up passes the existing function directly and removes redundant IntoIterator/Copy conversions without changing assertions. Whole-run success is not claimed for this revision; final-head results remain in PR #12 checks. Inherited rustls ring-provider, cache test-layout and pre-existing cache/coordination style warnings are not suppressed or used to weaken the existing gates.

## Source-PR evidence and historical correction records

The sections below describe the independent source branches and earlier integrations, not the current combined head.

### Authentication source PR — ADR 0011

Base: merged PR #8, main `82c80d3b99e07bc6f110a76e2e79f4282f157c5d`. Branch: `feat/verified-principal-auth`. Principal/tenant contracts, optional verifiers, runtime/OpenAPI alignment and CORS source/regressions are implemented. Current revision status and the exact head/run are tracked on [PR #9](https://github.com/ugur-murat-alt/ApiKit/pull/9); earlier integration results do not verify these changes. Initial [source run48440057476](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48440057476) at `954bdc9` failed the committed lockfile and formatting gates; downstream tests were skipped. Artifact `16352195441` matched SHA-256 `230d4aab5113156f79355d0bad00c6411a8e6efdf09cfcf38ea40cc842a5dd09`; its exact Cargo-generated lockfile and 17 rustfmt outputs were applied. No gate was relaxed. The solution retains all 334 prior package versions/checksums and adds 41 required records (375 total). The correction artifact is not passing test evidence. The workflow now has 29 jobs (18 feature rows, six platform jobs, four services and one source gate).

No local Cargo build/check/test/clippy loop was run. Cargo and rustfmt are unavailable in the authoring environment. Local review is source/diff/TOML/YAML consistency only. Current code coverage and remaining production integration/audit/MSRV limitations are documented in [AUTHENTICATION](docs/AUTHENTICATION.md) and [ADR 0011](docs/adr/0011-authentication-authorization.md). Exact final head and workflow evidence are maintained on PR #9.

Follow-up [run48440315538](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48440315538) at `38606e3` passed source checks and 20 jobs; nine jobs failed on three new regression cases: an out-of-range OIDC metadata port, insufficient eager RSA-parameter validation, and a one-nanosecond SystemTime test instant not representable on Windows. The corrective commit preserves rejection assertions, checks raw authority ports, adds structural RSA and mature-library EC/Ed public-key validation before publishing a key snapshot, and uses a portable pre-expiry instant while retaining exact-boundary denial. Optional direct dependency edges reuse the three already Cargo-locked crypto packages; no version/checksum was invented. Later full-head CI remains separate evidence on PR #9.

The correction commit `3e0c685` passed locked resolution (including the direct crypto dependency edges) in [run48441376613](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48441376613); formatting alone stopped downstream tests. Artifact `16351133070`, SHA-256 `9bc9c2a9f97d46825826a5f9e7d4244a3efef2b021e80c685c8ddff987ef53f8`, supplied exact final rustfmt corrections. The follow-up full test run is recorded on PR #9; this formatting run is not test-pass evidence.
### Observability source PR — ADR 0013

Base main after merged PR #8: `82c80d3b99e07bc6f110a76e2e79f4282f157c5d`. Branch: `feat/observability-outbound-operations`. This slice adds ADR 0013 and the [operational guide](docs/OBSERVABILITY-OUTBOUND.md); it does not inherit green status from earlier integration runs.

Exact-head results are tracked on [PR #10 checks](https://github.com/ugur-murat-alt/ApiKit/pull/10/checks); earlier integration results are not verification of this increment. The expanded workflow contains 28 jobs: one source gate, six Linux/Windows core/HTTP/workspace jobs, seventeen feature configurations and four PostgreSQL/MySQL/Redis/Valkey service jobs. Isolated telemetry rows execute native instrument/exposition tests; existing assertions and gates remain intact.

Initial commit `4cba697` reached [run 48441072111](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48441072111). Its source gate correctly failed the new optional dependency lock and rustfmt checks; downstream jobs were skipped, not passed. CI-generated artifact `16352732056` was verified against SHA-256 `e29b389689d0cb1a37bdcf44b8e2d5eb43bc5dd5dc9da57aab55cfd950df2199` before applying its exact Cargo.lock/format corrections. The lock adds only `opentelemetry 0.31.0`; all 334 previous package versions/checksums remain, with no unrelated package changes.

Intermediate `161c6ce` reached [run 48441295490](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48441295490): the source gate, all seventeen feature configurations, four service jobs and both Linux/Windows HTTP jobs succeeded. Core tests passed on both platforms, but strict Core Clippy rejected two deprecated atomic updates and the constant-size chunk API under the current stable toolchain. The follow-up adopts the compiler-recommended APIs and removes two new facade style warnings without changing assertions or weakening gates. Inherited rustls provider/cache-test-layout warnings remain outside this workstream. Partial runs are not whole-workflow success; use the PR checks for the latest exact head.

Local Cargo/rustfmt are unavailable, and no local build/check/test/clippy execution is claimed. Local work is source review, TOML/YAML and diff inspection, plus digest verification of CI-generated corrections. Tests/source presence, skipped jobs and the failed source gate are not passing evidence. No merge or package publication is performed; broader production/SDK/network/stress acceptance remains open.
### Traffic source PR — ADR 0012

Base main: `82c80d3b99e07bc6f110a76e2e79f4282f157c5d` (merged PR #8).
Branch: `feat/traffic-idempotency-http-cache`. Scope: ADR 0012 and
[TRAFFIC](docs/TRAFFIC.md). Exact latest-head results are published in [PR #11 checks](https://github.com/ugur-murat-alt/ApiKit/pull/11/checks) and the PR verification table. Historical revision evidence below remains separate; source presence is not passing evidence.

Local work: source/contract review, targeted static TOML/YAML/lock/diff checks.
Cargo/rustfmt are unavailable here; no local build/check/test/clippy execution is
claimed. The optional SHA-256 and HTTP-date dependencies reuse versions/checksums
already present in the lockfile; no package upgrade is requested. CI verifies the
actual locked solution and supplies format corrections if needed.

Initial [run 48441472257](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48441472257) at `a05616e` passed locked resolution and failed only source formatting; downstream jobs were skipped. The CI rustfmt correction artifact `16352431298` was SHA-256 verified (`a9b96e2a90876651f3f7c1e7fb19138115ef4f8c653301b7f0bc963736894086`) and its 14 formatted source/test files applied. No lockfile correction or gate relaxation was needed. This run is not test-pass evidence.

[Run 48441681591](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48441681591) at `993a35c` passed source, all 22 feature jobs, both core jobs, PostgreSQL/MySQL/Redis/Valkey service jobs and Linux HTTP/workspace checks (31 completed successful jobs observed before the next revision). Windows HTTP/workspace all-feature stages were still running when the follow-up was prepared; this is not a 33-job success claim. The isolated Moka traffic row passed 44 integration tests (rate 9, idempotency 11, HTTP cache 11, runtime 13). Each Redis/Valkey service ran 5 tests, including the new shared coordination/quota/idempotency cases. The pre-existing rustls ring-provider deprecation warning appeared in all-feature trybuild output; it was not suppressed.

The follow-up additionally rejects a missing Redis value while a live admission record survives, with an exact-key isolated service regression. A final HTTP regression also forces Set-Cookie responses to private/no-store downstream, even if the origin declared public caching. These are separate source changes requiring their own final-head CI. The latest PR checks are authoritative; the earlier service pass alone does not verify this follow-up.

Follow-up [run 48442715145](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48442715145) at `01673d6` passed locked resolution and stopped at one newly added test-chain formatting difference. Its artifact `16353535474` was SHA-256 verified (`b5fb3a90fbcbf1f493ef1aca96d5b2c863ce3b2b32dbd216073fbf2b74987778`); the exact three-line rustfmt change was applied. Downstream jobs were skipped, so this is not hardening-test evidence.

The workflow preserves existing gates and expands the independent feature matrix
from 14 to 22 (33 total jobs). The combined local-backend traffic row runs new
rate/idempotency/HTTP-cache/router regressions. Redis and Valkey service jobs also
execute shared quota/claim/replay/uncertain-outcome and namespace-loss tests.
Tests use disposable, randomized namespaces, not production services. Broader
P0/P1, production persistence/TLS/failover, audit/MSRV and stress/performance
acceptance remain open. No merge or package publication is authorized by this PR.

## Historical integration — PRs #5, #6 and #7

Base main: `f2a9be87e19bfea76768e1636e1e5b45ac4b858b`. Integration branch: `integration/pr-5-6-7`. The ledger records exact source heads, behavioral fixes, preserved gates and limits: [INTEGRATION-PRS-5-6-7](docs/INTEGRATION-PRS-5-6-7.md).

| Source head | Observed CI | Result |
|---|---|---|
| #5 `42c09a556476998f369dc6c149846350d4a7922d` | [48425869991](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425869991) | 22/22 jobs succeeded, including PostgreSQL/MySQL/Redis/Valkey and 11 adapter features |
| #6 `fbfa09f29ec817b83d12e752bee4775a2bd73ed3` | [48425085407](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425085407) | 8/8 jobs succeeded |
| #7 `50a3f72dd99d90132a6b8ede3a2eb7247b273f5b` | [48425584013](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425584013) | 8/8 jobs succeeded, including all-feature macro/trybuild and CLI suites |

Initial combined [run 48432568315](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48432568315) at `835d889` passed locked resolution (0 package changes) and failed formatting in three files; downstream jobs were skipped. The rustfmt correction artifact `16348600194` matched SHA-256 `d61d5fe5d4771b425fe1e30ab02be2675c54dd0c081ba91d2920425c2a618730`; its exact three formatted files were applied without changing gates. This failed run/artifact is not test-pass evidence.

**Combined-head verification is separate.** Exact commit/run results are published on the integration PR and [branch Actions](https://github.com/ugur-murat-alt/ApiKit/actions?query=branch%3Aintegration%2Fpr-5-6-7); upstream green results are not a claim that a later combined revision passed. The integrated workflow has 25 jobs: one source gate, six Linux/Windows core/HTTP/workspace jobs, fourteen feature configurations, and four service jobs (PostgreSQL, MySQL, Redis, Valkey). Existing assertions and source gates are preserved.

Local work is limited to source review, conflict reconciliation, static lockfile/TOML/YAML and diff checks. Cargo/rustfmt are unavailable in this authoring environment; no local Cargo build/check/test/clippy execution is claimed. The lockfile preserves all 334 upstream package records/dependency edges and checksums without a version update; CI checks the actual locked solution. Tests and declarations alone are not passing evidence. P0/P1, production TLS/coherence, provider adoption, audits/MSRV and performance acceptance remain open. No merge or package publication is performed.

## Historical integration — PRs #1, #2 and #3

The following report and counts apply to the earlier integration, not to the expanded #5–#7 tree.

Status: **pre-alpha; combined code verified by GitHub CI**. Integration commit `b7d1fe4c9ea12884ee54ffd980abdbfc45df25d1` passed all eight jobs in [run 48322860521](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48322860521). This report distinguishes observed integration CI, historical evidence and remaining gates. P0, production readiness and performance acceptance remain open. Subsequent commits use the same gates; [PR #4 checks](https://github.com/ugur-murat-alt/ApiKit/pull/4/checks) show the current head result.

## Integration revision and CI

| Item | Current evidence |
|---|---|
| Initial observed main | `8e11dc5c940702275e69dc2f01c110b42bc3881a` |
| Latest main incorporated | `a37c87733f1ce69af5dfbba02bb6fa9781dc33d3`; includes the existing owner-selected MIT OR Apache-2.0 license/package metadata |
| Source PR heads | #1 `4e0e7f416115e257915bee54b0ad7998ebf6a015`; #2 `c955df840580fed5e90a20da02e4a1f1ef0bd329`; #3 `6824b396d5e3f2ac165b8b99ba9cc325e9049710` |
| Integrated code | Original core/HTTP/CLI capabilities retained; resource-owner, loopback-lifetime and health-route inference regressions added. See [integration ledger](docs/INTEGRATION-PRS-1-2-3.md). |
| Dependency/source checks | Initial integration run [48322478755](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48322478755) correctly failed the stale-lock and workspace-format gates; downstream tests were skipped. Its Cargo/rustfmt correction artifact was digest-verified and applied before the full test run. The failed run remains visible. |
| Integrated execution | **Passed** on `b7d1fe4c9ea12884ee54ffd980abdbfc45df25d1`, [run 48322860521](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48322860521): all eight jobs succeeded. Exact platform/suite counts appear below. |
| Local integration work | Source/contracts, remote PR trees and CI evidence reviewed; no local Cargo build/check/test/clippy run or local Rust execution is claimed. |
| Publication/merge | Integration is a separate reviewable change; original PRs and main are not merged by this task. No package publication or new license decision. |

The combined [Rust CI workflow](.github/workflows/ci.yml) retains Linux/Windows core tests + strict Clippy, independent HTTP default/all-feature tests + Clippy, full-workspace default/all-feature/no-default/Clippy gates, CLI smoke/fixture/listing checks and the explicit disposable PostgreSQL service test. Source failures remain red and downstream skips are not successes. Full-workspace formatting replaces the earlier core-only format scope. No failing test is ignored or disabled to make CI pass.

### Observed combined results

| Gate | Linux | Windows |
|---|---|---|
| Full workspace, default features | 165 passed; 0 failed/ignored | 164 passed; 0 failed/ignored |
| Full workspace, all features | 167 passed; 0 failed; 1 service test ignored here | 166 passed; 0 failed; 1 service test ignored here |
| Independent core | 51 tests + strict Clippy passed | 51 tests + strict Clippy passed |
| Independent HTTP | 45 default / 47 all-feature tests + Clippy passed | 45 default / 47 all-feature tests + Clippy passed |
| CLI tests within workspace | 69 passed | 68 passed |
| CLI smoke/fixture/list/routes and no-default facade | Passed | Passed |
| PostgreSQL service smoke | 1 passed in the dedicated disposable-service job | Not a Windows service job |
| Source gates | Locked resolution and full-workspace formatting passed | Shared source gate |

The one-test platform difference is the existing Unix-only launcher symlink test. The PostgreSQL test is the existing explicitly provisioned service test: its ordinary-suite `ignore` remains visible, and the dedicated job executed it successfully. All 11 new integration regressions passed. Workspace Clippy completed with one CLI initializer-style warning; the final follow-up replaces default-then-field assignments with an equivalent initializer without changing assertion behavior. No warning suppression or test relaxation was added; subsequent commit checks remain mandatory.

## Observed upstream and baseline CI

| Source revision | Observed run | Scope and result |
|---|---|---|
| Initial import `be21686bed25dd8f0789d61ac8820a19632c25b9` | [48293480828](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48293480828) | Ubuntu/Windows workspace compile failed with CLI `axum::serve` E0433; later steps skipped. PostgreSQL service job passed. Historical blocker, not an unresolved combined-CLI claim. |
| Main `8e11dc5c940702275e69dc2f01c110b42bc3881a` | [48313631227](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48313631227) | Ubuntu/Windows `verify` and PostgreSQL service jobs succeeded. Main already corrected the original CLI Axum reference and carried a generated lockfile. |
| PR #1 head `4e0e7f416115e257915bee54b0ad7998ebf6a015` | [48312125367](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48312125367) | Core formatting and Linux/Windows core tests + strict Clippy passed; 51 core tests per platform, none failed/ignored. PostgreSQL service job passed. Workspace jobs still failed at the old branch's CLI E0433; downstream workspace/CLI checks were not established by that run. |
| PR #2 head `c955df840580fed5e90a20da02e4a1f1ef0bd329` | [HTTP 48312593080](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48312593080), [workspace 48312593058](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48312593058) | Independent HTTP default/all-feature/Clippy jobs succeeded on Linux/Windows. Workspace jobs failed at the old branch's same CLI E0433; PostgreSQL service job passed. |
| PR #3 head `6824b396d5e3f2ac165b8b99ba9cc325e9049710` | [48312071572](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48312071572) | Ubuntu/Windows default/all-feature/check/test/Clippy and existing quickstart smoke steps succeeded; PostgreSQL service job succeeded. This is CLI-branch evidence before the integrated core/HTTP behavior. |

The HTTP implementation was also verified at code commit `0ca63c72fc84a7d2d51b12623765f6698cae8c66` by [48311467300](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48311467300): 37 default tests and 39 all-feature tests passed per platform, with one PostgreSQL smoke ignored in the ordinary suite and explicitly passed in [48311467047](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48311467047). PR #2's later head changed verification documentation, not that HTTP implementation.

## Dependency provenance

Main's pre-integration lockfile and PR #1's lockfile were compared and match. PR #1's original generated solution came from [bootstrap CI 48309001662](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48309001662), with artifact `16286937288` and verified archive SHA-256 `10fda8345a3915ea33e39195d8f171a301d17fa07daafcf79145e941ad87abd6`. That temporary bootstrap workflow was removed.

PR #3 adds offline `jsonschema` and the owned `hyper`/`hyper-util` transport. The integration centralizes their existing versions/features in workspace dependencies and reconciles the lockfile using Cargo through CI. Core Tokio `test-util` remains dev-only; CLI process/I/O features remain scoped to the CLI. No dependency version/checksum is fabricated, and optional facade adapters remain optional. The toolchain selector remains `stable`; a supported MSRV is not yet established.

The combined solution was generated by `cargo update --workspace` in integration run [48322478755](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48322478755), artifact `16294063590`, archive SHA-256 `0bbd91903a3584a480629f4d3aca0f32f28603bde9dd1e21b3161e4eee82729f`. The verified archive supplied Cargo.lock and standard workspace rustfmt output. It adds 31 required packages (264 to 295 total), removes no existing package, and changes no previously locked package version. Existing workspace dependency lists and ambiguous same-name dependency references are updated by Cargo. This source-correction run is not test-pass evidence.

## Historical main local-verification record

The report committed on the earlier main revision recorded local Linux verification on 2026-12-09 with Cargo/rustc 1.100.1 and a disposable PostgreSQL 16 container. It reported formatting, default/all-feature/no-default checks, Clippy and quickstart smoke success; 24 default tests and 26 all-feature tests passed, with the PostgreSQL smoke explicitly run separately. It also recorded the minimal facade feature graph without SQLx/Moka/reqwest and a Cargo-generated lockfile.

This is retained historical evidence from [that main report](https://github.com/ugur-murat-alt/ApiKit/blob/8e11dc5c940702275e69dc2f01c110b42bc3881a/VERIFICATION.md), not an integration-session rerun and not a test count for the expanded code. The original source-only delivery and its old inventory/limitations are available in [the import report](https://github.com/ugur-murat-alt/ApiKit/blob/be21686bed25dd8f0789d61ac8820a19632c25b9/VERIFICATION.md); obsolete absence-of-lock/fixture/cancellation statements are not current contracts.

## New integration regression scope

`crates/apikit/tests/core_runtime_integration.rs` tests startup handoff cancellation, dropped facade owner, unpolled and cancelled shutdown, typed stop failures, cancelled serve before binding, failed bind cleanup and active-handler drain before resource stop. `crates/apikit-cli/tests/runtime_contracts.rs` tests static health-route inference/coverage, normalized HTTP errors/limits/HEAD in both transports and cancelled fixture handler-drop ordering. See [TESTING.md](docs/TESTING.md) for all original suites and [integration ledger](docs/INTEGRATION-PRS-1-2-3.md) for exact names.

## Remaining verification and behavior limits

- Combined CI passed on the recorded integration commit; the current PR head remains subject to the same mandatory checks. MSRV, individual optional-feature matrix, dependency/security audit, stress/soak, benchmarks and memory measurements remain open.
- Async cleanup needs a live Tokio runtime and cooperative adapters. Raw `RunningResources` drop is not explicit shutdown. The facade retains ownership, but callers should await shutdown to inspect errors; runtime/process exit and non-yielding/blocking work cannot receive a cleanup guarantee.
- The resource cleanup budget starts when cleanup begins. Total graceful HTTP/server/response-stream drain and total CLI suite duration remain separate, unimplemented bounds. Cancellation cannot undo committed external effects.
- Recovery is explicit/in-place and probes the whole graph; it cannot recover a failed-start handle, replace registry handles, retry writes or create a monitor/backoff policy. TaskSupervisor does not discover arbitrary detached tasks or establish a process-memory limit.
- Factories must choose disposable dependencies; shared external stores are not reset automatically. Named authorized read-only live tests and shared CLI SecretProvider integration are implemented in ADR 0014. Production TLS/proxy acceptance, automatic property/fault generation, transactional fixture adapters and complete contract generation/compatibility remain pending.
- MIT OR Apache-2.0 is inherited from main. Publication/package-name decisions and a stable release remain outside this integration; all packages remain unpublished.

## ADR 0009 data/cache adapter increment

Source and tests subsequently passed at PR #5 head `42c09a5`, run [48425869991](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425869991). The authoring environment lacks Cargo/rustfmt and cannot access crate registries. Initial run 48424636762 failed the locked-source and formatting gate; downstream jobs were skipped. Cargo and rustfmt produced correction artifact 16342348948. The corrected lockfile and changed Rust sources were reconstructed byte-for-byte and Git blob SHAs matched the artifact. That correction artifact was not passing evidence; the subsequent 22-job run above established the corrected source, feature and service checks. A later combined revision still requires its own CI.

## Subsequent configuration/resilience source increment (ADR 0008)

This change is based on the merged integration commit `f2a9be87e19bfea76768e1636e1e5b45ac4b858b`. The preceding CI evidence applies to the integration revision only. New regression sources are present for the bounded configuration, secret and resilience contracts; this revision requires its own source-format/lock, core/strict-Clippy, facade, workspace and PostgreSQL CI results. No local Cargo build/check/test/clippy execution is claimed. Existing locked package versions are reused; the added direct dependency edges must pass Cargo's locked source gate. The broader P0/P1 and release gates remain open.

Initial source gate [run 48424943221](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48424943221) passed locked dependency resolution (0 packages changed), failed formatting only, and skipped dependent jobs. Applied exactly the rustfmt diff printed by that job; no CI gate or assertion was relaxed. Follow-up [48425085407](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425085407) passed all eight jobs at `fbfa09f`; combined-revision checks remain separate evidence.

## Endpoint macro branch verification

Source changes target integrated main `f2a9be87e19bfea76768e1636e1e5b45ac4b858b`. No local Cargo build/check/test/clippy was run for this slice. Rust/Cargo/rustfmt are unavailable in the authoring environment. Initial [CI run 48425079258](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425079258) failed the lock and formatting gates; downstream tests were skipped. The correction artifact SHA-256 `de7dddfd15d5a9b867618651b97259c478d68bb4ce232774e3c0912ba2503812` matched GitHub's reported digest. Cargo-generated lockfile and all eight formatted files were committed with exact artifact Git blob SHA matches. No source gate was weakened. Follow-up [48425584013](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425584013) verified the corrected `50a3f72` source and passed all eight jobs. A combined revision still requires independent execution.

## E1 draft context increment (base b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163)

Candidate source adds managed request-context extraction, macro recognition
and the enterprise reference adoption. Added/extended real API-key adapter
regressions check the original operation deadline and trace, missing/invalid
credentials, public-route fail-closed behavior, and macro/builder parity.
They are not executed evidence. The current work environment lacks Cargo,
Rust, container services and direct GitHub clone DNS access. Repository reads
and writes use the connected GitHub API. No fmt/check/test/clippy, service,
MSRV, platform, contract/SDK, runtime or independent task cohort success is
claimed here. The prior verification history is unchanged. Full E1
acceptance remains open; see docs/E1-IDENTITY-ACCEPTANCE.md.

### E1 context source accounting (partial, not E1 acceptance)

The unchanged enterprise comparator has 1440 infrastructure lines; the APIKit application has 1120 (previously 1149), following the shared extractor change. The new source-only snapshots `code-volume-e1-context.json` and `consumer-cost-e1-context.json` retain the original classification. The changed file's SHA-256 and counts were recomputed against the exact source at `749478810ceeb53da807c7b614db50d153643bdc`; unchanged inventory entries are inherited, and CI must independently reproduce the full snapshots. Historical ADR 0033 reports are unchanged. The active source-integrity checks reference the new snapshots without changing thresholds or test conditions. These numbers are not a matched identity-workflow measurement; no Rust, provider, performance or independent agent execution was performed here.

## E2 continuation: managed HTTP bytes and binary WebSocket

PR #45 continues from `225f1c6c70c892e710e4d3bef80ecc4bd883c720` against actual
base `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`. This continuation has real
Git/Cargo, stable 1.100.1 and MSRV1.95.0 execution; the earlier environment
blocker is retained as historical context, not the state of this run.

The dedicated [E2 verification record](docs/verification/e2/README.md) links
native build/lock/feature tests, final HTTP/realtime lifecycle acceptance,
real authorized HTTP/1.1/HTTP2/WS reference and CLI results, retained failed
attempts, exact actual-base API incompatibility disposition, and matched
performance/idle observations. Local Linux evidence and hosted Windows/final
commit CI are distinguished. Online revocation, generated streaming SDKs,
content transforms and deployment performance/reliability acceptance are not
claimed. No merge, release or licensing decision follows from these results.
