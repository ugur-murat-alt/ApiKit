# APIKit 0.2 verification

## Current traffic increment — post PR #8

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
- Factories must choose disposable dependencies; shared external stores are not reset automatically. Remote live/TLS/proxy tests, automatic property/fault generation, shared typed secret provider and complete contract generation/compatibility remain pending.
- MIT OR Apache-2.0 is inherited from main. Publication/package-name decisions and a stable release remain outside this integration; all packages remain unpublished.

## ADR 0009 data/cache adapter increment

Source and tests subsequently passed at PR #5 head `42c09a5`, run [48425869991](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425869991). The authoring environment lacks Cargo/rustfmt and cannot access crate registries. Initial run 48424636762 failed the locked-source and formatting gate; downstream jobs were skipped. Cargo and rustfmt produced correction artifact 16342348948. The corrected lockfile and changed Rust sources were reconstructed byte-for-byte and Git blob SHAs matched the artifact. That correction artifact was not passing evidence; the subsequent 22-job run above established the corrected source, feature and service checks. A later combined revision still requires its own CI.

## Subsequent configuration/resilience source increment (ADR 0008)

This change is based on the merged integration commit `f2a9be87e19bfea76768e1636e1e5b45ac4b858b`. The preceding CI evidence applies to the integration revision only. New regression sources are present for the bounded configuration, secret and resilience contracts; this revision requires its own source-format/lock, core/strict-Clippy, facade, workspace and PostgreSQL CI results. No local Cargo build/check/test/clippy execution is claimed. Existing locked package versions are reused; the added direct dependency edges must pass Cargo's locked source gate. The broader P0/P1 and release gates remain open.

Initial source gate [run 48424943221](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48424943221) passed locked dependency resolution (0 packages changed), failed formatting only, and skipped dependent jobs. Applied exactly the rustfmt diff printed by that job; no CI gate or assertion was relaxed. Follow-up [48425085407](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425085407) passed all eight jobs at `fbfa09f`; combined-revision checks remain separate evidence.

## Endpoint macro branch verification

Source changes target integrated main `f2a9be87e19bfea76768e1636e1e5b45ac4b858b`. No local Cargo build/check/test/clippy was run for this slice. Rust/Cargo/rustfmt are unavailable in the authoring environment. Initial [CI run 48425079258](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425079258) failed the lock and formatting gates; downstream tests were skipped. The correction artifact SHA-256 `de7dddfd15d5a9b867618651b97259c478d68bb4ce232774e3c0912ba2503812` matched GitHub's reported digest. Cargo-generated lockfile and all eight formatted files were committed with exact artifact Git blob SHA matches. No source gate was weakened. Follow-up [48425584013](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425584013) verified the corrected `50a3f72` source and passed all eight jobs. A combined revision still requires independent execution.
