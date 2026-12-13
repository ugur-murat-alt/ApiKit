# Verified performance gaps after PR #38

## Candidate checkpoint

This is the bounded follow-up to merged PR #38,
`88d72022b2ab9764522ee0535f8651936162c27e`, under
[ADR 0032](../../adr/0032-verified-performance-gaps.md).
The product-source SHA-256 frozen for measurement is
`26c40f0ffeb02268fc51df5432a091fd9a8faa2e300729b5b52046e79385e7c1`.
The final report must match these actual source bytes; later documentation
commits do not retroactively become the revision used for earlier measurements.

The implementation addresses immediately ready operation bookkeeping, inactive
request-future state, optional worker linking, repeated fallback/cleanup code
and one PostgreSQL producer round trip. The previous
[combined measurement record](../integration-pr-35-36-37/README.md) and its
missed/inconclusive results remain unchanged.

## Measurement collection checkpoint

Definitive paired runtime and repeated allocation collection is in progress at
this draft checkpoint. No numerical target is closed by the implementation or
by preliminary single-process profiles. The [current scoped target inventory](../../verification/verified-gaps-pr38-targets.json)
keeps those results unverified until complete records are added.

The frozen plan keeps nine public/active HTTP scenarios, separate direct-Axum
and previous-main comparisons, enabled-unused startup/idle/load observations,
six independent DHAT N/2N repetitions, disabled-module positive/negative build
controls and separate PostgreSQL historical/CTE-only/candidate/A/A lanes.
Compiler/profile/feature/fixture identities, all successful and failed attempts,
raw measurements and ordinary-versus-instrumented scopes are retained.

Preliminary observations reproduce the baseline 4,552-byte default coordinator
allocation and 38,984-byte all-feature unused coordinator. Loaded executable
pages account for most of the initial public RSS difference. Health-worker link
isolation removes about 97 KiB of unique text in the exploratory v1/v2 binaries;
these are diagnostics, not a repeated RSS or CPU target verdict.

## Functional verification checkpoint

The frozen production implementation passes 448 default workspace test
executions, with one explicitly ignored long lifecycle test still requiring its
separate run. Focused installed Jobs/Events/plugin suites pass 25 tests. Real
PostgreSQL producer/rollback/lock-wait regressions pass in the separate native
lane. All-feature, strict lint, platform and final-head hosted results remain
separate verification obligations at this checkpoint.

ENOSPC builds, a SIGKILL compiler attempt, initial failed test attempts and the
cancelled premature outbox candidate build are retained. They do not count as
successful binaries or performance observations. Completed exploratory HTTP
binaries are hash-verified in a compressed archive; their original metadata and
diagnostic logs remain available. No target, gate, dependency or fixture safety
guarantee is relaxed.
