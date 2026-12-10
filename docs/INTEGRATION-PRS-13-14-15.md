# Integration of PRs #13, #14 and #15

## Scope and provenance

The branch `integration/pr-13-14-15` integrates the three immutable source heads on
main `6c45df09cc0177f2991fa6bca8173c607a760b07` (merged PR #12). Merge commits preserve
all source histories. The branch is proposed for review; it does not merge itself
into main or publish packages.

| Source | Head | Bounded increment |
|---|---|---|
| [#13](https://github.com/ugur-murat-alt/ApiKit/pull/13) | `a49f32112643e4442eff39215b001f4dcd2fb7fb` | Contract snapshots/diff, generated Rust/TypeScript SDKs, typed pagination, macro hygiene, optional runtime schema validation; ADR 0015 |
| [#14](https://github.com/ugur-murat-alt/ApiKit/pull/14) | `b583bfd115ae3efc5e63345161fef640d78f36fe` | Paired performance/allocation evidence, `Arc<Registry>`, response ownership, bounded server drain, supervised health/recovery; ADR 0016 |
| [#15](https://github.com/ugur-murat-alt/ApiKit/pull/15) | `338374cd6056a22276d18b7e8a6bff0f5b7b67cc` | Existing CLI launcher/runner, generators/templates, development reload, fixture phases, read-only live tests, secrets and migrations; ADR 0014 |

Independent source CI successes are verified separately in [VERIFICATION](../VERIFICATION.md).
They do not prove the combined revision works. The route registry remains the
canonical contract source. Core keeps transport-independent lifecycle and task
ownership; the facade keeps HTTP coordination; the CLI consumes those existing
contracts. No manager, runner, SDK compiler, ORM or product workstream is added.

## Cross-module decisions and fixes

### Schema validation, capacity and response lifetime

Optional schema compilation remains before resource I/O. Runtime request reads
follow admission, authentication, authorization and scoped quota. Schema reads,
traffic calls and handler execution use the same absolute OperationContext;
none obtains a new request deadline or cancellation root.

The request guard encloses validation and persistence and is transferred only to
the final outgoing body. A buffered/reconstructed JSON body is still a response
owned by the client/CLI transport. Its capacity and active-request accounting end
at EOF, error, drop, cancellation or deadline under the existing body contract.
CLI assertions consume the body before app shutdown; status-only regression tests
must also consume or explicitly release it before asserting cleanup.

Origin response validation is installed only when a route can persist a response
through HTTP cache or idempotency. Other schema-enabled routes use final response
validation once, avoiding a second buffer/parse pass. Final response checks remain
in place for all returned representations.

### Cache, conditional responses and idempotency

Authorization and trusted tenant/principal scope remain before traffic lookup.
Current-contract validation must examine a complete cached representation before
HttpCache converts it to an empty HEAD or 304 response. Otherwise an old entry
could receive a successful conditional response without the current schema ever
seeing its body. The integration uses a private bounded validation hook; the
public cache API and cache scope semantics are preserved.

Origin validation still precedes cache storage/idempotency success completion.
Invalid or timed-out writes are not converted into success records. An already
performed application side effect is not rolled back by validation; uncertain
idempotency outcomes keep the existing fail-closed claim/reconciliation semantics.
Returned replay data is validated under the same request owner and deadline.
No automatic replay, credential bypass, claim refund or tenant fallback is added.

### CLI shutdown, fixtures and generated consumers

The launcher retains all source command families, including embedded
`contract snapshot/breaking/sdk` and migration alongside scaffold/build/dev.
Development reload must give the combined lifecycle a bounded opportunity to
drain requests, stop application/health tasks and then stop resources. A timeout,
nonzero process exit or forced cleanup is reported explicitly; it cannot be
silently labelled graceful success. A failed cleanup prevents an unsafe clean
restart claim. Platform-specific forced termination remains an explicit limit.

Fixture setup, the tested request and teardown use the existing runner and app
lifecycle. Regression coverage combines streamed responses, automatic resource
recovery, health polling and application-owned tasks, checking completion before
resource stop. Live targets remain explicit, authorized and read-only; they do
not start local fixtures or claim remote isolation. Migration continues to use
native SQLx helpers and explicit development/test consent; production apply stays
blocked.

Generated minimal, SQL and enterprise projects use an explicit path to this
integration checkout in CI. They exercise the real launcher and app commands.
The independent Contract and SDK job regenerates Rust/TypeScript clients from
the registry, builds their locked harnesses, and tests both against the same
owned combined quickstart server. Server cleanup is part of acceptance.

### Registry sharing, dependencies and performance

`AppState.registry` remains `Arc<Registry>`. The public `resources() -> &Registry`,
core snapshot/dependency scopes and cleanup ownership do not change. Source
benchmark results attributed the per-request deep-clone cost; only the new
combined run is evidence for this revision.

The benchmark facade now forwards every product feature, including
`schema-validation`. A gate rejects missing forwarding rows, preventing an
`all-features` profile from silently omitting a new optional dependency. An
additional enabled-unused schema profile exposes that dependency/binary cost.

The previous main product source stays immutable. The same executable harness is
copied to both revisions. Only a new, unavailable and inactive feature-forwarding
row can be removed from the copied baseline manifest. Common registry
name/version/source/checksum pins must remain identical. Candidate-only inactive
lock entries may be pruned; active graph additions/removals and both manifests
are archived. These rules retain actual product dependency cost rather than
hiding it by changing the old product or silently choosing new common versions.

Workspace lockfiles, optional features and public exports retain the source
union. CI-generated lock/format corrections are reviewed and recorded when
needed, while the original failed source gate remains failed.

## Verification map

| Boundary | Existing/added gate |
|---|---|
| Schema and response ownership | `runtime_schema`, `schema_stream_lifecycle`, `response_streams`, `application_lifecycle` |
| Cache/replay safety and ownership | `schema_traffic`, existing identity/traffic/auth suites |
| Recovery and supervisor | Core `automatic_recovery`, app lifecycle, CLI daily-runner and explicit 20-second lifecycle soak |
| CLI/generation/migrations | Linux/Windows generated-project acceptance, real dev/watch/live/fixture/SQLite flows, three isolated migration driver jobs |
| Macro/public API/feature union | Existing default/all-feature/no-default tests, isolated macros/trybuild/renamed dependency and 34 facade feature configurations |
| Contract/SDK | Snapshot drift, real base oasdiff and negative diff fixtures, generated Rust/TypeScript compile and owned-server tests |
| Performance | Paired raw Axum/previous main/combined head, separate DHAT N/2N profiles, metrics enabled/disabled and six feature profiles |

The retained workflow configuration has **51 Rust CI jobs**, **one Contract and
SDK job**, and **eight Performance jobs**. No original assertion, service job,
source/lock gate or feature row is removed. The measured `bb9274d` revision passed all eight performance jobs and both
generated-template platforms; its workspace verify caught the missing explicit
recovery timeout in the new CLI fixture. The correction preserves the validation
gate and assertions. Exact observed revision/run outcomes and correction history
are maintained in [VERIFICATION](../VERIFICATION.md);
measurement methodology and raw-artifact provenance are in [PERFORMANCE](PERFORMANCE.md).

## Remaining limits

- P0/P1, production readiness, MSRV/release/dependency-audit decisions and roadmap
  performance targets remain open. CI green is not production acceptance.
- Schema mode is bounded JSON/text buffering; stream/binary/compressed/parameter
  semantics and all generated SDK schema shapes are not covered. Validation
  cannot reverse committed business effects. TypeScript number cannot represent
  the complete u64 domain exactly.
- Matched public-router benchmarks use native Axum transport for all candidates;
  they do not establish APIKit listener, active auth/DB/cache/TLS/HTTP2 cost.
  Enabled-unused feature profiles are not active adapter benchmarks. Hosted
  runners and closed-loop clients are not production SLO/overload evidence.
- Allocation bytes, process RSS and hard memory isolation are different measures.
  A 20-second bounded ownership test is not production-duration soak.
- Failed-start handle replacement, arbitrary descendant/task cleanup, automatic
  task restart, blocking/CPU isolation and complete wire-disconnect detection
  remain outside this integration. Forced process termination cannot guarantee
  fixture teardown or native-resource cleanup.
- Live writes, production migration apply, package publishing and merge to main
  are not performed by this integration.
