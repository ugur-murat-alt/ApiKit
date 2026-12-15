# Historical Outbox evidence audit

This is a read-only recovery and reanalysis of retained historical bytes. It is
not a new runtime campaign, and it does not recover PR #39's missing final raw
archive. Historical files and their numerical outcomes were not modified.

## Recovered artifacts

| Artifact | Bytes | SHA-256 | Verification |
|---|---:|---|---|
| APIKit_PR39_Exploratory_Binaries.tar.gz | 170294548 | `8f0e2ca6e8f9a74ab29c2c8f2c2f2fe3677a42c1ea5c93bf0982b5db86063333` | Matches PR #39 delivery catalog; 16 executable members only; no final raw reports |
| APIKit_Runtime_Cost_Raw_Evidence_2026-12-12.zip | 245812296 | `90f25a3264ef2601819682e62e6f44dba27ddcb47382afa40972b12b84944b76` | All 2620 repository-manifest entries verified by exact size and SHA-256 |
| APIKit_Integration_35_36_37_Evidence_Part_1.zip | 345642584 | `cc9dd893155e7df4007df49a95d772041fb0c9fda8d4b7040177880b628c415a` | Jointly verified with part 2 |
| APIKit_Integration_35_36_37_Evidence_Part_2.zip | 345638622 | `a70f313511a6e3e3d41a9cd1569edf8b4091d3f51ce468594487b208834b3cc0` | All 4708 internal delivery-manifest entries and all 3359 repository performance-manifest entries verified |

The two integration ZIPs share byte-identical `MANIFEST.json` and `README.md`;
all actual data members occur once. Internal manifest SHA-256:
`f5a1e64f0285bb33e1b1a44c28f51ec604c936c50ef85592fcffa6c2c62ba68f`.

The PR #39 exploratory archive has baseline and exploratory v1/v2/v3 binaries.
It has no `final-local-http-summary.json`,
`final-allocation-feature-summary.json`, or `outbox-gap-all-campaigns.json`.
It cannot establish the final measured `302cfb0` product's results.

The earlier PR #37 archive's Outbox estimate is a separate +7.593878646%
[-10.475029876%, +25.772777425%] campaign. It must not be substituted for the
integration campaign's +6.191464206% regression.

## Original +6.19% observation

Recovered original report:
`performance-evidence/outbox-pairs/report.json` (101564 bytes), SHA-256
`396ce052ac3eb43d21d0983130483b900d25b131bb7c3e3d342f75333c897edf`.
All 12 process output files agree with the original report's times and counts.
Each process recorded 100 measured operations, ten warmups, 110 committed
business rows, 110 durable receiver receipts, 110 delivered Outbox rows,
zero failed/nonterminal rows, and owned-schema cleanup.

The original six paired effects are:

`[-1.7567492034159304, 4.624835255523441, 19.140011702508986, 3.599818815178857, 8.344568828016929, 7.758093156917956]`.

Recomputing the existing paired-median bootstrap (10000 resamples, seed 1729)
exactly reproduces +6.191464206220698%, 95% interval
[0.9215348058814632%, 13.742290265262957%]. No trial was removed or replaced.

The original phase arrays additionally yield:

| Client wall-time phase | Median change | 95% interval |
|---|---:|---:|
| Producer transaction and envelope | +7.252716426% | [+0.784272154%, +17.038479482%] |
| Claim and envelope assertions | +7.026353491% | [+1.271976011%, +8.924932142%] |
| Native receiver receipt transaction | +11.383567239% | [+1.028476877%, +24.993710809%] |
| Settlement | +3.407001298% | [-2.723577862%, +13.478745550%] |
| Status readback and assertions | -1.921696420% | [-11.177001511%, +11.077420247%] |

These are new calculations from the original raw arrays, not new runtime
observations. They include SQL execution, loopback round trips and client
assertions; they are not PostgreSQL CPU attribution. The original report's
total statistic is unchanged.

## Source and build comparability

The original baseline records clean revision
`ee4dee40d00299459775b8f365f397d57842059f`; all 223 recorded product files match
that Git object. The original candidate records dirty checkout `58ea4b7...`
with exact per-file hashes. Of its 228 product files, 227 match merged PR #38
`88d72022b2ab9764522ee0535f8651936162c27e`; the only later difference is
`crates/apikit-cli/tests/bench_cli.py`. The compiled runtime sources match.

The Outbox module, SQL integration, OperationContext and root Cargo.lock are
byte-identical between the historical baseline and candidate. The probe's
aggregate path/NUL/bytes source hash is identical:
`25c500a69204e87e29c0b7075479e8dc6cbdaea293b3fda11fe3b6dab3f062af`.
This is an aggregate probe identity, not the single `runtime_cost_probe.rs`
file's SHA-256.

The benchmark-workspace locks are `4abf64c9...` and `3ae579cc...`. Their 388
registry package name/version/source/checksum tuples are identical; the only
path-package delta is removal of the unmeasured `apikit-bench-raw` workspace
package from the baseline. Retained active and minimal lock audits confirm
zero registry pin drift. Rust/Cargo were both 1.100.1, with release opt-level 3,
debug info 1, no LTO or target-cpu override and the same explicit module
features: `jobs,events,plugins,object-storage,webhooks,outbox-postgres`.

PostgreSQL was 16.4, native loopback TCP with SCRAM-SHA-256 and fsync,
synchronous_commit and full_page_writes enabled. The retained controller
record confirms namespace cleanup and normal SIGINT shutdown, exit zero.
Probe process CPU/RSS excludes PostgreSQL server consumption.

## Causal boundary and reproduction plan

The original experiment has no same-binary A/A control. The unchanged native
receiver phase also slowed, so attributing the entire regression to an Outbox
query is unsupported. Host/DB variation, time drift or effects of other linked
code remain possible; the historical arrays do not distinguish them.

PR #39's later long A/A result itself excludes zero (+2.457690%, interval
[+0.097697%, +6.873526%]). Its negative candidate interval therefore does not
close the historical causal question. Its final raw arrays are still missing.

The independent v2 campaign fixes 12 balanced pairs, 1000 operations and ten
warmups, with separate clusters for A/A, rebuilt historical revisions and the
current main/final candidate comparison. Use unchanged current benchmark
source for both historical products, real locked Cargo builds and exact
binary/source/toolchain provenance. Keep product crates byte-exact at their
historical revisions. Complete schema/receipt/Outbox assertions and durability
settings remain required. Preserve every attempt, and do not subtract A/A
drift or pool results with the old host. PostgreSQL 17.12 remeasurement is a
separate environment; it cannot identify the old host's specific cause by
itself.

Audit receipts are [`historical-archive-verification.json`](historical-archive-verification.json),
`integration-archive-verification.json` and `historical-outbox-audit.json`.
Selected unchanged original Outbox JSON is in
[`recovered-historical-outbox/`](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/performance/q1-after-42/recovered-historical-outbox/report.json). Lock audits and the full recovery receipts are retained in the baseline evidence checkpoint. No missing PR #39 data was synthesized.
