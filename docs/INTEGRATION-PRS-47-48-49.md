# E1 / E2 / Q1 integration: PRs #47, #48 and #49

This draft combines reviewed source changes and evaluates their shared runtime
costs. Product targets, correctness gates and publication policy are unchanged.
The source PRs' results below are historical evidence, not measurements of the
combined candidate. Current measurements and acceptance are recorded separately.

## Source boundary

| Input | Exact reviewed commit | Retained change |
| --- | --- | --- |
| Starting main | `048c72eb772340e30ffacb13a93f8cd639ad15c4` | Integrated #43–#45 baseline |
| [#47](https://github.com/ugur-murat-alt/ApiKit/pull/47) | `a77dff42fa0cb9816f744a4930dab171950575e8` | Optional maintained OIDC code client, typed authenticated context, borrowed contract checks and shared immutable error schemas |
| [#48](https://github.com/ugur-murat-alt/ApiKit/pull/48) | `3a91e5ee1840e551e281d04acb13db446bf398f2` | Bounded tenant/buffer reuse, lazy body wake state, persistent WS waiters and matched socket policy |
| [#49](https://github.com/ugur-murat-alt/ApiKit/pull/49) | `63090ec383fe3a42da5401a3af1222a8faf8f412` | One pinned operation slot, explicit Outbox bind reachability and one durable-envelope decode |

The intermediate combined control is `01b7aa5eef2c028e8b3d934cd8aed93037701197`.
Both additions at the sole textual conflict in `docs/FEATURES.md` were retained.
All product changes were inspected, including interactions without a textual
conflict. No source PR or main was merged, rewritten or force-pushed.

## Decisions and shared ownership

- Keep E1's consumer reduction and optional OIDC client. Session SQL, local
  authority, CSRF, refresh fencing and transaction policy remain with the
  application. `ResponseContract.schema: Arc<Value>` is the explicit #47 API
  change documented in [E1 API changes](E1-API-CHANGES.md); copy-on-write preserves
  independent caller mutation. Native compatibility-tool limitations remain.
- Keep E2's bounded buffer/window owners and real producer EOF. A retained slice
  still retains its byte reservation; active tenant scopes cannot be evicted.
  Binary WS keeps fair control/data polling and the existing connection owner.
- Keep Q1's single pinned producer slot and single durable-envelope decode.
  Outbox activation still uses the existing application task/resource owner.
  Unknown side effects, lease/fencing and receiver acknowledgements retain their
  original meanings.
- Evaluate a small core refactor: inline pinned native waiter storage with
  non-generic pending-poll/cleanup functions. This shares type-independent code
  without allocating another box or installing another runtime. First-ready
  work avoids those calls; pending work retains cancellation/deadline priority,
  cooperative polling and producer cleanup before publishing a terminal result.
  Its runtime result must be established by the current paired campaign.
- Match the E1 direct-Axum server's `TCP_NODELAY` option to the accepted APIKit
  socket option from #48. This changes one native infrastructure line; the
  frozen historical denominator remains unchanged. The Q1 fixture deliberately
  uses `axum::serve` on both sides, so #48's listener change does not affect it.

There is one existing resource graph, task supervisor, request lifetime and
operation context. No parallel lifecycle, router, dependency container or
framework-specific driver implementation is introduced.

## E1 consumer burden

The [current source report](../examples/identity-workflow/measurements/source-integration-47-48-49.json)
uses the existing counter and frozen accounting rules. Historical source
reports remain byte-identical, including the hash-pinned native denominator.

| Applicable measure | APIKit | Native denominator | Reduction |
| --- | ---: | ---: | ---: |
| Recurring infrastructure, frozen native | 2,026 | 2,584 | **21.59%** |
| Infrastructure + authored configuration, frozen native | 2,123 | 2,677 | **20.69%** |
| Recurring infrastructure, current native | 2,026 | 2,660 | 23.83% |
| Infrastructure + authored configuration, current native | 2,123 | 2,755 | 22.94% |

The >=20% source target is preserved; the >=40% advanced target remains open.
These counts do not establish development-time, agent-token or task-success
improvements. Functional and runtime acceptance are distinct lanes.

## Measurement controls

The predeclared campaign retains main, each relevant source candidate, the
unchanged combination, the experimental candidate and direct native controls.
Release timings are separate from DHAT instrumentation. The existing harnesses
retain full-response/negative parity, owned process cleanup, dependency pins,
compiler/build inputs and executable hashes. Six repeated pairs and 95% paired
bootstrap intervals govern applicable numerical verdicts. Failed and rejected
attempts remain in external evidence.

The old `all` feature set predates `auth-oidc-client`. The same 32 named optional
features are compared separately from the new complete feature set. Disabled,
enabled-unused and actively exercised configurations are not interchangeable.
The E1 shared-schema heap saving is not assumed to apply to the public Q1
fixture, whose endpoints have empty default contracts. E2 allocation counts are
not assumed to fall merely because core future allocation bytes decrease.

This is a shared-host loopback experiment. Observed closed-loop throughput is
not maximum capacity or production acceptance. A confidence interval crossing
a product threshold is inconclusive; a point estimate is not a pass.

## Historical evidence access

[Evidence organization and restoration](evidence/README.md) describes the
byte-verified archive, immutable GitHub source links, per-file hashes and safe
external restoration. Historical summary/target records and executable parser
fixtures remain in the source tree. New raw logs, profiles and binaries are
kept outside Git. No Git history is rewritten and old measurements are not
reclassified as results of this integration.

## Current verification and remaining targets

The [original candidate](https://github.com/ugur-murat-alt/ApiKit/pull/50)
at `5924e53` passed six hosted workflows. E1 infrastructure fell 21.59%
(20.69% with configuration). Deployment RSS was +19.25% with an interval
crossing 20%, embedded +45.62%. Public RSS exceeded the limit in five cases.
The shared 32-feature idle profile was +5.24% against main. Unknown 1 MiB
download throughput was +481.9% against main, known 64 KiB was −13.3%.
These observations apply to that revision only.

### Follow-up diagnostics, 2026-12-15

Linux x86-64, Rust 1.95.0, release builds. Baseline is 5924e53 unless specified.
Raw profiles and process logs stay outside Git. Shared-host scheduling and
overlapping build work limit timing conclusions. No production acceptance.

* Startup checks borrow static paths, operation IDs and explicit parameters.
  One scheme snapshot serves the validation pass. Conflicting OIDC discovery
  URLs are still rejected without constructing OpenAPI JSON for every route.
  DHAT start/listen/shutdown totals fell from 402 to 390 blocks with zero
  fixture resources and 1,393 to 1,381 with 32, saving 196 bytes in each run.
* Public HTTP, six balanced triples on five workloads, 150 ms warmup and
  450 ms measurement. Peak sampled RSS paired medians were +30.08 to +32.66%
  versus direct Axum. All candidate/baseline intervals included zero.
  These directly built binaries lack the standard build.json provenance.
  This is a diagnostic, not a product gate.
* The shared byte window now owns both direction semaphores. Each retained
  payload holds only its exact local credit plus the shared window. Single
  DHAT slopes (128/256 transfers at 64 KiB) went from 46 to 45.03 blocks
  for unknown downloads and 48.06 to 46.13 for uploads. Native was 25 and
  26.02 respectively. Download bytes increased by about 28 per transfer,
  upload bytes decreased by about 31. WS 4 KiB remained 3 versus native 4.
  The HTTP count target is still missed.
* Known 64 KiB downloads, 12 balanced triples of 2,048 completed transfers
  per variant, concurrency four. Throughput change +6.23% [−27.09,+22.87]
  against 5924e53 and −6.79% [−25.14,+7.40] against native (95% paired
  bootstrap). Neither recovery nor target acceptance is established.
* For module probes, rebuild both revisions with the same build_probe.py.
  Full source hashes remain recorded. When they differ, only identical
  selected module hashes from the same builder and matched Cargo settings
  qualify. The builder validates the forwarding table and compiled feature
  selection. It excludes only exact unselected one-to-one forwarding lines
  from the second hash. Changed Rust, dependencies or active declarations
  remain distinct. Historical builds without this evidence still require
  exact source equality.
* PostgreSQL 17.12 Outbox, main 048c72e versus 5924e53. The runner rejected
  different Cargo job counts before any measurement. With equal settings,
  12 pairs of 200 operations gave +6.51% [−10.85,+65.96] duration. A separate
  CPU-affinity run on cores 0–3 with 12 pairs of 500 gave −0.12%
  [−15.08,+5.98]. Both completed with durable outcomes and schema cleanup.
  The two campaigns are not pooled. Neither establishes a speedup.
