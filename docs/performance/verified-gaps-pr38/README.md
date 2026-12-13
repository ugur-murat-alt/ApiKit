# Verified performance gaps after PR #38

## Candidate checkpoint

This is the bounded follow-up to merged PR #38,
`88d72022b2ab9764522ee0535f8651936162c27e`, under
[ADR 0032](../../adr/0032-verified-performance-gaps.md).
The product-source SHA-256 frozen for measurement is
`9e13a90855cc4f40a7fa53f2f89e9cbc31b977ae6b54ec91a7f759fde709a4c8`.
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

The preceding `3fb2a45` checkpoint passed all five hosted workflows, including
823 Linux and 818 Windows all-feature test executions, with 32 ignored fixtures
covered by explicit native lanes. A subsequent actual-consumer check nevertheless
found an output-dependent `Send`/`Sync` regression in `OperationContext::run`.
The failed consumer build and the green-but-incomplete checkpoint are retained.
The frozen candidate ends the first `Poll<T>` lifetime before the slow-path await;
actual baseline/fixed consumer checks and a permanent regression test pass.
Its 147 core tests, all-target/all-feature core Clippy and workspace formatting
pass. Final-head platform, full workspace and performance gates are separate
obligations and are not inferred from the superseded checkpoint.

ENOSPC builds, a SIGKILL compiler attempt, initial failed test attempts and the
cancelled premature outbox candidate build are retained. They do not count as
successful binaries or performance observations. Completed exploratory HTTP
binaries are hash-verified in a compressed archive; their original metadata and
diagnostic logs remain available. No target, gate, dependency or fixture safety
guarantee is relaxed.
