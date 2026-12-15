# Independent identity maintenance task: observational cohort 01

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../../../docs/evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

All six predeclared attempts finished with the frozen nine-check real-service
acceptance. This is **observational, nonqualifying evidence**, not acceptance of
the product productivity target or of the complete E1 workflow.

The unchanged ADR 0033 controller produced [report.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/identity-workflow/measurements/evidence/agent-cohort-01/report.json) from the
sealed ledgers and verified their retained process output hashes and accepted
source hashes. [plan.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/identity-workflow/measurements/evidence/agent-cohort-01/plan.json) records the task, paired order, actor,
toolchain, cold-cache condition, fixture hashes and unavailable telemetry before
execution. Each participant started in a fresh `fork_turns=none` session with
its own archived source and Cargo home/target. Prompts are retained. The shared
filesystem was not a security sandbox; participants were instructed to read
only their selected consumer, frozen brief and public repository documentation.

## Actual results

Times run from the coordinator's monotonic task start to completion of the last
passing required check, including compilation and disposable provider/database
setup. They exclude the later coordinator delay before sealing the run.

| Paired trial | Native Axum seconds | APIKit seconds | Native required checks | APIKit required checks |
| --- | ---: | ---: | ---: | ---: |
| 1 | 279.901 | 324.281 | 1, passed | 1, passed |
| 2 | 269.611 | 394.427 | 1, passed | 2, first failed and second passed |
| 3 | 258.425 | 330.252 | 1, passed | 1, passed |
| Median time | 269.611 | 330.252 | | |

The median paired time reduction is **-27.79%**. This small observational cohort
does not show a speed improvement. It does not establish a population effect or
a confidence interval. All three pairs and the failed first check in APIKit
trial 2 remain in the report. That participant first ran the unsolved task;
existing authentication, CSRF, tenant isolation and cleanup passed while the
five new summary requirements failed. The subsequent source change passed all
nine checks. No failed attempt was silently replaced.

Only each selected application's source changed. The requested summary route
reuses existing stored preferences and verified identity. Its accepted patch
is preserved per run; it is not added to the product's frozen fourteen-route
reference application.

## What is and is not measured

- The required controller checks record all seven build/service attempts and
  their outcomes. They record one required correction in APIKit trial 2 and none
  in the other runs. Total correction work outside these checks is unknown.
- Exact model revision, inference effort, input/output/cache/reasoning tokens,
  tool counts, configuration work and billed cost are unavailable and remain
  null. The original controller's `failed_tool_calls: 0` counts recorded external
  collector events; with no collector and `tool_calls: null`, it is **not** proof
  that no tool call failed. Total failed tool calls are unknown.
- Cargo home and target were cold for each run. The installed Rust compiler,
  provider archive and operating-system page cache were shared. The coordinator
  avoided other owned compilation/benchmark load during checks; other users of
  the shared host were uncontrolled.
- Every evaluator used real PostgreSQL 17.12, Keycloak 26.8.2 and verified HTTPS
  protocol traffic. This does not establish browser navigation/SameSite, the
  full fourteen-operation workflow, SDK acceptance or runtime performance.
- No human participant or human-productivity result is included.

## Frozen source and retained evidence

Both arms froze local revision `0809dbd3fa5282002c9d3a6785e056c91f1da1da`, whose
exact source tree `e19dc7476abb5412adcbf3405d17baa064d13793` is public commit
`a67dec8822c5781c8f0b103959c9ca0b30597946`. The original commit object and publication
mapping are retained in `../local/github_transfer.json`. This baseline predates
the maintained Huskarl/PrivateJar dependency transition. These task times must
not be presented as current-graph build/runtime costs.

[manifest.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/identity-workflow/measurements/evidence/agent-cohort-01/manifest.json) identifies every copied evidence file, source
patch and original process log. Metadata, ledgers, process records and acceptance
JSON are copied without changing their contents. Raw stdout/stderr and unified
source patches are wrapped in UTF-8 JSON envelopes so whitespace is preserved
without weakening repository whitespace checks: encode `content` as UTF-8 and
compare `raw_sha256` to restore the exact original bytes. Reconstructed per-run
patches apply to the public same-tree baseline.
Replaying a task creates a new plan/ledger; recorded timestamps are not reused.

Build caches, source worktrees, binaries and private service state are excluded.
Public evaluator/controller inputs are identified by the frozen plan and source
tree. Cache cleanup happened only after each successful source/ledger seal.
