# Developer and coding-agent cost evidence

The current acceptance contract is [PRODUCT-TARGETS](PRODUCT-TARGETS.md):
recurring consumer infrastructure must be measured against a reasonable
implementation of the same declared task. APIKit source size is not a target.
The primary applicable source reduction remains at least 20%; the advanced
goal remains 40%. Quality, security and native access are not traded for counts.

## Current bounded portfolio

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

### Recorded source results: 2026-12-12

The [portfolio measurement](../examples/developer-productivity/measurements/ergonomics-2026-12-12.json)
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
Both applicable profiles remain below the **20% primary minimum** and **40%
advanced goal**, including when configuration is counted. Those targets remain
unchanged and open. The enterprise improvement from its historical 1,198-line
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
in the report. The [initial observation](../examples/developer-productivity/measurements/ergonomics-2026-12-12-initial.json)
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
