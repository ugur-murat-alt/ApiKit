# Developer and coding-agent cost evidence

The current acceptance contract is [PRODUCT-TARGETS](PRODUCT-TARGETS.md):
recurring consumer infrastructure must be measured against a reasonable
implementation of the same declared task. APIKit source size is not a target.
The primary applicable source reduction remains at least 20%; the advanced
goal remains 40%. Quality, security and native access are not traded for counts.

## Current bounded portfolio

The additional [E1 identity reference](../examples/identity-workflow/README.md)
implements 14 real-provider operations in both consumers. It has its own
predeclared source scope, report and `identity-preferences-summary-v1` maintenance
task. Common session/provider/settings infrastructure is counted on both sides,
including its migrations; only actual business domain SQL is classified as
domain. [E1 execution](E1-IDENTITY-EXECUTION.md) records its applicable target,
real-service results and separate remaining gates. The historical figures in
this document are unchanged. An observational cohort with null unavailable
model/collector metadata is explicitly nonqualifying product evidence.

The [developer-productivity workspace](../examples/developer-productivity/README.md)
adds a service-free minimal reference and a real SQLite CRUD reference alongside
the existing multi-tenant orders/inventory application. Its
[scope manifest](../examples/developer-productivity/comparison.json) was written
before collecting the first source or execution measurement.

The SQL pair shares DTOs, domain validation, parameterized queries and an owned
in-memory schema. Separate APIKit and direct-Axum consumers own their routing,
pool initialization, request policy, safe errors and cleanup. Both execute the
same acceptance binary, including real state readback after writes and failures.
The minimal profile deliberately has no 20% denominator claim: there is little
recurring infrastructure to remove from one public JSON route.

The enterprise pair remains the independent reference for tenant grants,
PostgreSQL transaction correctness, cache/replay/quota/audit and CLI/SDK work.
Its historical 1,198 / 1,440 source-line result (16.81%) retains its original
meaning and capability differences. Current consumer edits are measured in a
new report; they do not replace those historical counts or turn the old result
into a pass.

The current measurement script emits each applicable profile independently.
Its `primary_20_percent_arithmetic` and `advanced_40_percent_arithmetic` fields
describe the actual counts, including misses. `product_verdict` remains distinct
from arithmetic. General ResourceGraph behavior, streamed ownership, generated
contracts and deployment capabilities are not duplicated by the tiny comparator.
Do not promote common-profile acceptance into whole-product equivalence.

## Current post-PR-38 source results (ADR 0033)

Baseline main is `88d72022b2ab9764522ee0535f8651936162c27e`. The new
[portfolio report](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/consumer-cost-adr0033.json)
and [enterprise report](../examples/orders-inventory/measurements/code-volume-adr0033.json)
use the existing runtime classifications and unchanged direct-Axum/domain/config
sources. Each row remains an independent applicable profile.

| Profile | Post-PR-38 APIKit lines | Current APIKit / Axum infrastructure | Reduction against Axum | Combined burden: APIKit / Axum | Combined reduction |
|---|---:|---:|---:|---:|---:|
| Minimal JSON | 11 | 11 / 8 | Not applicable | 71 / 70 | Not applicable |
| SQLite CRUD | 134 | 118 / 161 | 26.71% | 178 / 223 | 20.18% |
| Enterprise orders/inventory | 1,193 | 1,149 / 1,440 | 20.21% | 1,169 / 1,466 | 20.26% |

Both applicable primary **source arithmetic** targets now pass, including the
authored configuration. Both 40% advanced targets remain missed. Relative to
the preceding APIKit main, the applications remove 16 and 44 infrastructure
lines; those are different denominators from the direct-Axum target above.
No code moved into configuration and neither comparator nor shared business
source was edited. Framework additions and regression/experiment sources are
reported as library and verification work, separately from consumer code.

SQLite removes repeated operation-error conversion and a redundant endpoint
body limit identical to its existing global limit. Enterprise extends the
existing endpoint contract instead of reconstructing it, uses a coordination
spec that binds its actual native Redis dependency, and consumes the common
SQL error conversion while retaining native transaction setup and domain
mapping. See [ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md)
and [composition](COMPOSITION.md). The source percentages do not quantify
development time, agent cost, general product equivalence or runtime cost.

Candidate verification compares the existing real common-profile acceptance
and baseline/current canonical enterprise OpenAPI and discovery. Executed and
unexecuted checks are recorded in [VERIFICATION](../VERIFICATION.md); source
arithmetic does not turn an unexecuted check into a pass. Historical reports
below remain immutable and retain their original missed thresholds.

## Independent human/agent maintenance-task experiments

The [experiment protocol](../examples/developer-productivity/experiments/README.md)
adds fixed SQLite and enterprise maintenance briefs, executable acceptance,
independent workspace preparation and explicit attempt/telemetry recording.
The tasks require implementing new behavior; invoking an already complete
reference is not an experiment measuring implementation cost. Cold/warm cache
state and human/agent identity are separate cohort dimensions.

Use the documented controller to prepare a fresh arm, record task start and all
work/tool/configuration events, run the required frozen acceptance checks and
finish with a complete outcome. Preserve failed checks and corrective attempts.
Compare multiple matched attempts with the same model/version/effort, initial
context, tools, permissions and machine conditions. Provider-reported usage
must cover the whole attempt; output bytes, manually guessed tokens and the
controller's own subprocess count are not a substitute.

This increment supplies **no completed matched human or agent cohort**. Task
time, input/output/cache/reasoning tokens, billed cost, tool calls, correction
cycles and configuration-operation savings remain unverified. The controller's
integrity tests and dry runs validate the experiment machinery only. A successful
acceptance command can support scoped functional evidence and a measured CLI
invocation can support feedback latency; neither is task-to-success time.

### Historical recorded source results: 2026-12-12

The [portfolio measurement](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/ergonomics-2026-12-12.json)
records the minimal and SQLite profiles and the current enterprise source
accounting. The enterprise's own unchanged counter also publishes a separate
[current report](../examples/orders-inventory/measurements/code-volume-ergonomics.json).
These are nonblank/noncomment physical source lines; each report retains the
physical counts, classifications and file hashes as well.

| Profile | Infrastructure: APIKit / Axum | Infrastructure reduction | Combined authored burden: APIKit / Axum | Combined reduction |
|---|---:|---:|---:|---:|
| Minimal JSON | 11 / 8 | Not applicable | 71 / 70 | Not applicable |
| SQLite CRUD | 134 / 161 | 16.77% | 194 / 223 | 13.00% |
| Enterprise orders/inventory | 1,193 / 1,440 | 17.15% | 1,213 / 1,466 | 17.26% |

Combined burden includes the declared authored configuration and manual wiring;
shared business logic and verification source remain separately reported. The
minimal profile keeps absolute counts and its predeclared non-applicability.
At that checkpoint both applicable profiles were below the **20% primary minimum**
and **40% advanced goal**, including when configuration is counted. The thresholds
are unchanged. The enterprise improvement from its historical 1,198-line
consumer to 1,193 lines does not establish whole-product equivalence; its product
verdict remains **unverified**. The same boundary applies to the bounded SQLite
comparison despite its successful common acceptance scenarios. No portfolio
average is used to hide either miss.

## Counting rules

`scripts/measure-developer-productivity.py` reads the versioned scope, hashes all
inputs, and fails on unclassified consumer Rust source. It reports:

- APIKit and direct-Axum authored runtime infrastructure, including all wiring.
- Authored Cargo configuration, module registration and shared operational limits.
- Combined infrastructure/configuration burden for each side.
- Identical shared business logic, DTOs and SQL, separately from infrastructure.
- Acceptance, fixture and measurement source, separately from runtime code.
- The existing enterprise report under its unchanged counting rules.

Physical lines and nonblank/noncomment physical lines are both retained; the
measure is not syntax complexity or function points. Rustfmt is used for both
consumers. The counted comparator uses mature libraries directly instead of
hand-building every APIKit capability. Unmodified generated output and upstream
library implementations are excluded on both sides. No required hand-written
source is reclassified as generated to reduce the numerator.

For baseline B greater than zero and candidate C, reduction is
`100 * (B - C) / B`. Zero denominators are never a percentage success. Moving
consumer edits into configuration does not remove them from combined burden.
A failed profile cannot be hidden behind a portfolio average.

## Real command experiments

The same script can run a freshly built quickstart binary and the paired
acceptance binary. It starts no external service and triggers no CI workflow.
Every attempted command records exit status, stdout/report or invalid output,
stderr, elapsed wall time and binary digest. Failed/time-limited attempts remain
in the report. Existing output paths are refused, retaining earlier evidence.
The caller must bind each binary to the source just built; a path alone does
not prove artifact provenance.

The quickstart observations alternate full discovery, selected endpoint/test
discovery, guide/feature discovery, static check and one existing local fixture.
At least five rounds retain the per-attempt results and median/min/max. These
are already-built warm command observations on the current host; they do not
establish dedicated-runner confidence intervals, cold startup or runtime load
performance. The command-to-complete-report time for the service-free fixture
can support only the separately named less-than-one-second local feedback goal.

The byte difference between complete and selected discovery describes actual
public JSON transferred to a caller. It is useful evidence for focused context
selection. It is **not** token consumption, because model tokenization,
prompt/context caching and actual task lookups were not measured. The script's
number of subprocess invocations is harness provenance, not an agent tool-call
savings result. A projection still validates the complete application inventory;
it does not claim less framework runtime work.

### Executed command observations: 2026-12-12

The final report contains one complete paired acceptance execution and five
alternating rounds for each CLI command: **26 successful subprocess invocations**.
Each implementation passed 4 minimal and 161 SQLite acceptance checks, with
owned cleanup. The paired command completed in 756.99 ms; that includes fixture
startup, deadline cases, assertions and cleanup, so it is not a throughput or
application-development benchmark.

| Already-built quickstart command | Successful trials | Median wall time | Observed min–max | Serialized stdout |
|---|---:|---:|---:|---:|
| `discover --json` | 5/5 | 15.70 ms | 12.67–63.51 ms | 28,934 bytes |
| `discover --section endpoints,tests --json` | 5/5 | 15.71 ms | 10.72–21.82 ms | 7,523 bytes |
| `discover --section guides,features --json` | 5/5 | 15.18 ms | 10.23–19.66 ms | 4,600 bytes |
| `check --json` | 5/5 | 16.35 ms | 15.07–53.59 ms | 131 bytes |
| `test --case products.missing --local --json` | 5/5 | 12.61 ms | 12.08–15.87 ms | 1,163–1,175 bytes |

Within the same final CLI binary, endpoint/test selection transfers **74.00%
fewer bytes** than its full inventory; guide/feature selection transfers 84.10%
fewer. Selected results explicitly declare their incompleteness and retain full
static inventory validation. These are payload-size observations, not total
agent context, token or tool savings. The near-equal full/focused medians do not
establish a command-speed improvement. All five simple local cases completed
below one second; the claim is limited to that warm, service-free fixture.

The final CLI binary was built with Rust 1.100.1, while the unchanged paired
acceptance binary was built with Rust 1.95.0. Their SHA-256 identities are retained
in the report. The [initial observation](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/examples/developer-productivity/measurements/ergonomics-2026-12-12-initial.json)
is also retained; it used a Rust 1.95.0 CLI before the final static fixture-check
correction. It is not evidence for that correction or a matched speed baseline.
Compiler/build provenance and other executed gates are in
[VERIFICATION](../VERIFICATION.md). No compiler job from this work ran during
either command experiment; the shared host is not a dedicated benchmark runner.

## Productivity measurements still missing

No matched independent human or model trials with complete telemetry were
performed by this increment. End-to-end development time, agent input/output
tokens, cache/reasoning tokens, tool-call reduction, correction-cycle reduction,
manual configuration operations and billed cost remain unverified. An acceptance
suite's elapsed time cannot substitute for task-to-accepted-result time. A
successful implementation is not evidence that it cost less than another one.

A future controlled trial should freeze a task brief and executable acceptance,
start each implementation from an independent clean workspace, match model,
effort, permissions, available docs and tool budget, and record complete tool
events and model-reported usage. Include documentation searches, failed checks,
debugging and required verification, with machine wait time separate. Publish
all attempts, failures and timeouts, distributions and success rates, and
separate warm/cold conditions. Do not transfer one implementation's answer to
the other or omit failed trials. Existing APIKit and agent correctness gates
remain in force during that experiment.

The concrete changes and compatibility decisions for this increment are in
[ADR 0030](adr/0030-developer-agent-ergonomics.md); exact local/CI verification is
recorded in [VERIFICATION](../VERIFICATION.md). Presence of this harness is not
evidence that every command or measurement ran successfully.
