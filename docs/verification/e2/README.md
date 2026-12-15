# E2 acceptance and measurement record

This record is for the continuation of PR #45 on
`feat/e2-managed-byte-streams`, from source head
`225f1c6c70c892e710e4d3bef80ecc4bd883c720`, with actual main/base
`b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`. The earlier inspected head was
`a13488edfcdface0c55e77f5bf61f69ea8e46f85`. No merge, rebase, force push,
release or license change is part of this work.

## Evidence boundaries

Real Git clone/fetch and Cargo resolution were available in this continuation.
Rust/Cargo 1.100.1, rustfmt, Clippy and Rust 1.95.0/MSRV were installed and used.
This supersedes the earlier environment blocker for this run only; it does not
retroactively turn its unexecuted tests into passes. Native measurements use
release builds. Local execution is Linux x86_64; the existing supported Windows
platform remains a separate hosted CI requirement.

The code was built and tested in a dirty continuation of the named source head.
Build/measurement records retain source and binary hashes. Tests whose logs
precede the last private ownership corrections are identified as such; exact
final-commit hosted CI must be read independently. A future green run does not
erase failed local attempts.

## Build, feature and reference evidence

[build-and-tests](https://github.com/ugur-murat-alt/ApiKit/tree/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/build-and-tests) contains actual Cargo resolution and lock
verification, initial rustfmt/developer-lock results, default/all-feature,
Clippy, MSRV, isolated-feature and benchmark-tool checks. Four workspace graphs
(root, orders-inventory, developer-productivity and benchmarks) were resolved
by Cargo and checked with committed locks. No dependency version was invented
or manually substituted. The benchmark facade already forwarded `byte-streams`
at the continuation head; isolation/CI now covers standalone bytes and composed
binary WebSocket explicitly.

[reference-client](https://github.com/ugur-murat-alt/ApiKit/tree/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client) retains the actual authorized reference
results and earlier failed attempts. Acceptance uses per-run random environment
credentials through the real authenticator, then runs six in-process HTTP
fixtures, eight native-loopback HTTP/WS fixtures, six native HTTP/1.1 cases,
six HTTP/2 cases and four WebSocket cases. This exercises transfer/digest/echo/
feed integrity and tenant authorization, not a durable file store or a provider
session/login implementation. No production credentials or third-party service
are involved.

The native controller uncovered an in-process CLI ownership bug: collecting all
managed frame owners until EOF filled the declared 8 KiB working window during
a 64 KiB response. The collector now copies into its own bounded response
buffer and releases each frame before the next poll. The fixed regression uses
the original small limits. Root's schema regression uses the same correct
consumer behavior, rather than increasing limits to hide retention.

## Executed local gates

| Gate | Observed result | Scope |
| --- | --- | --- |
| Default workspace/all targets | 466 passed, 0 failed, 1 explicitly ignored | Native Linux, 106 test-binary reports; initial disk-pressure interruption is retained separately. |
| All features/workspace/all targets | 888 passed, 0 failed, 43 explicitly ignored | Native Linux, 117 reports; external-service/platform gates remain separate. |
| Final combined HTTP/realtime ownership | 46 passed, 0 failed, 0 ignored | Nine integration binaries; [full source hashes and raw results](lifecycle-and-realtime/README.md). |
| CLI library / HTTP bytes / realtime | 74 / 5 / 13 passed | Bounded CLI binary fixtures and existing JSON/SSE behavior. |
| Rust 1.95.0 | Standalone facade bytes, binary WS+real API-key and standalone CLI bytes passed | Frozen-source native checks; full workspace/MSRV and Windows remain hosted matrix gates. |
| Feature isolation / benchmark tools | 27 dependency graphs and 84 source tests passed | No default feature activation; actual Cargo-generated graphs. |
| Final rustfmt / all-feature Clippy | Passed, `-D warnings` | Repeated after the last private body correction; frozen-source logs retained. |
| Native API disposition parser | 14 passed | Native compatibility still fails as explained below. |

Frozen product source fingerprint:
`1f449f295c09e7910ce30b9c411e5a8474ba29bfdf782ed6a09d822cc8dcc652`.
Optional/example binary and harness identities are recorded separately in their
measurement records. An ignored test is not an executed external-adapter check.

## Matched native measurements

[Active byte/WS cost evidence](performance/README.md) completed **48 scenarios,
24,576 checked operations, zero failures**, with three paired trials/four
clients/512 operations per scenario. Twelve separate DHAT profiles provide
native/APIKit N/2N allocation slopes. Server affinity was verified and this
work's compilation/test processes were stopped before timing. Other shared-host
activity remains outside the experiment's control.

| Representative task | Native / APIKit MiB/s | Native / APIKit P99 ms | Observed open cost |
| --- | ---: | ---: | --- |
| Known 1 MiB download | 1303.77 / 793.51 | 8.724 / 15.080 | Throughput -39.14%; server CPU/byte +44.83%. |
| Unknown 1 MiB download | 734.11 / 188.74 | 19.896 / 59.122 | Throughput -74.29%; server CPU/byte +58.06%. |
| Chunked 1 MiB upload | 567.17 / 298.74 | 23.489 / 62.976 | Throughput -47.33%; server CPU/byte +3.75%. |
| Binary echo 64 KiB | 214.96 / 253.38 | 7.036 / 4.046 | Server CPU/byte +25%; throughput/tail vary by trial. |

HTTP 64 KiB unknown download allocation count is **26.0 native vs 51.09375
APIKit**; chunked upload **29.15625 vs 57.0**. These are material efficiency
issues. The 4 KiB binary echo count is 4.0 vs 3.0. Allocation bytes, peaks,
exit-live memory, all latency samples and profiler originals remain in the
complete report. The active sampled peak RSS difference ranges +5.15% to
+15.54% across scenarios; all post-load snapshots have three kernel threads
and ten descriptors. Short cleanup observations do not establish leak freedom.

[Separate disabled/enabled-unused observations](feature-idle/README.md) record
three trials per variant: median idle peak RSS 3,543,040 vs 3,596,288 bytes
(**+52 KiB**), stripped binary +69,584 bytes (+2.54%), no new kernel threads or
FDs, and zero observed idle CPU ticks in both profiles. Zero 100 Hz ticks is
not literal zero CPU; startup is noisy and disabled-runtime acceptance stays
`unverified`. No performance threshold, confidence bound or production pass
is inferred from these shared-host observations. Existing Q1 targets are unchanged.

## Public API decision

The actual-base native comparison is **incompatible: exit 100**.
[api-disposition](api-disposition/README.md) preserves native stdout/stderr,
checksums and the full separate disposition. Exactly 19 public-path findings
are the authorized unpublished E2 metadata/fixture redesign. The gate accepts
only that enumerated set at the actual historical base, with the same native
selected-rule set, all three completed crates and no lint overrides. New,
missing or different findings, tool/build failure or incomplete output fail.
It is not a claim of native SemVer compatibility or publication readiness.

## Declared implementation boundaries

- HTTP known/unknown opaque input/output, explicit binary WS, finite directional,
  connection, global and issuer-qualified tenant capacities are implemented.
- Existing OperationContext and ManagedBody/connection owners remain authoritative;
  JSON WebSocket, textual SSE and native gRPC retain their native representations.
- Cache/idempotency and conflicting schema contracts fail at configuration time.
  Schema validation does not collect a declared valid byte success response.
- Credential expiry is implemented; **online revocation is not**. E1 was reviewed
  at `c947fa4094b58e4ee1238bb7c8a4d44fad4207ce`; no unmerged API is assumed.
- Generated Rust/TypeScript streaming SDK support, compression and content
  encryption remain explicitly unsupported. Versioned framing/representation
  metadata prepares the future boundary without nonworking feature flags.
- HTTP deadline enforcement depends on body polling. A native socket stalled
  after a frame was returned has no independent per-request write watchdog.
  Bounded server forced drain drops the source and reports `DrainTimeout`.
- Shared-host loopback cost observations are not dedicated-runner performance
  target, deployment TLS/proxy or production-duration soak acceptance. Q1/Q2
  and existing PRODUCT-TARGETS limits remain unchanged.

See [the full E2 contract](../../E2-BYTE-STREAMS.md),
[tooling](../../E2-BYTE-TOOLING.md), [realtime](../../REALTIME.md) and the
[predeclared byte measurement protocol](../../../benchmarks/E2-BYTE-PROTOCOL.md).
