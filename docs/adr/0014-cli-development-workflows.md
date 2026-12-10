# ADR 0014: One CLI for daily development and explicit test targets

Status: implemented development slice; exact revision and CI evidence are recorded in [VERIFICATION.md](../../VERIFICATION.md). Extends ADR 0003 and consumes ADRs 0008 and 0009. The baseline is main `6c45df0`, after PR #12.

## Context

The embedded CLI already executes the application's real router, authorizer,
extractors and resource lifecycle. Its standalone launcher already owns Cargo
builds, validates emitted artifacts and machine reports, and serializes watch
cycles. Daily development needs project creation, repeatable builds and server
reloads, explicit migration operations and authorized live tests without
introducing another application lifecycle or test runner.

## Decisions

1. **Keep the two existing responsibilities.** Project generation, Cargo builds
   and file watching belong to the launcher. Route inventory, requests,
   assertions, fixtures and migrations belong to the embedded CLI. Both use the
   existing version-1 report envelope and exit codes. The PR #13–#15 integration
   composes the existing ADR 0015 contract/SDK commands and ADR 0016 lifecycle
   owners with this launcher; it introduces no second runner or generator.

2. **Generate runnable applications.** `new` supplies minimal, SQL and enterprise
   profiles. `add module` and `generate endpoint` extend the generated module
   registry, so a generated route participates in actual dispatch and inventory.
   Names, route inputs and output paths are validated; existing destinations are
   not silently overwritten. Generation uses trusted bundled templates and no
   shell interpolation or remote template execution. Dependencies use the
   available APIKit source checkout or an explicitly selected immutable official
   Git revision; unpublished registry packages and a floating latest revision are
   not assumed. Enterprise routes use the existing verified API-key adapter and
   SecretProvider, with no development authentication bypass.

3. **Reuse launcher ownership.** `build` selects the exact successful Cargo
   artifact. `dev` reuses bounded source snapshots and debounce behavior, owns
   one server child at a time and stops/reaps it before replacement. A failed
   build never launches a stale artifact. This increment retained full-suite
   `watch`, conservative changed selection and superseded-result handling.
   [ADR 0021](0021-developer-agent-discovery.md) later supersedes the always-full
   rule: watch forwards accumulated changes after initial successful full
   coverage, using that same selector and preserving its fallback rules.
   In the integrated revision, Unix server cleanup has a configurable bounded
   grace (60 seconds by default), covering default server/request drain, task and
   resource budgets. Stdout remains drained while cleanup runs. Forced cutoff,
   failed exit or signal termination is visible and does not authorize a clean
   restart. Windows reload retains forced termination with explicit incomplete
   cleanup evidence; it does not report graceful adapter cleanup. Process
   termination does not prove rollback of application side effects; arbitrary
   descendants and external dependency watching remain out of scope.

4. **Live is an explicit transport of the same runner.** A strict versioned
   configuration names authorized targets and their fixed origins and path
   prefixes. Selection requires both a configuration file and target name.
   Absolute request URLs, cross-target redirects, ambient proxies and automatic
   retries are not accepted. HTTPS uses normal certificate verification; HTTP
   is limited to explicit literal loopback targets. The initial live mode permits
   read-only requests only. Local factory isolation cannot authorize remote
   writes or remote setup/teardown. Live reports identify the transport and do
   not claim local resource startup, remote server health or per-case isolation.
   Target configuration is an operator authorization assertion, not discovery,
   a network sandbox or independent proof of ownership.

5. **Use the shared secret contract.** Runtime CLI credentials and migration
   connection strings resolve through the existing `SecretProvider`,
   `SecretRef`, `SecretValue` and bounded `resolve_secret` operation. The default
   environment provider retains existing environment flags; applications can
   supply a provider explicitly. Reports and errors omit credential values,
   provider diagnostics and DSNs. Static checks and skipped fixtures do not
   resolve credentials. Every selected runnable request and fixture step is
   preflighted before managed resource startup. No general environment expansion,
   secret vault implementation, implicit caching or rotation worker is added.

6. **Keep fixture phases inside the existing case lifecycle.** Optional bounded
   setup and teardown request sequences use the same transport, assertions and
   newly created case resources. They require the factory entry point, an
   isolated-resource attestation and explicit write opt-in. Failed setup prevents
   the main request. Teardown is attempted after setup/request failure and
   resource shutdown follows it. Phase outcomes remain visible alongside main
   assertions and cleanup errors; skipped and empty coverage remain non-green.
   The application must choose disposable resources. These steps neither wrap
   every request in a database transaction nor undo committed effects.

7. **Migrations remain explicit SQLx operations.** The CLI's driver features are
   opt-in and reuse facade SQLx migrators, locks, checksum ledger and operation
   budgets. Default invocation produces an offline plan; status only inspects
   the selected database ledger. Apply requires an authorized development/test
   target, explicit write opt-in and matching target confirmation. Production
   apply is rejected. No down/reset/drop command, resource-startup migration,
   implicit production target or separate migration engine is added. Timeouts
   report uncertainty and require ledger inspection rather than automatic retry.

8. **Verify generated output, not only template text.** CI creates every profile
   from the current checkout on Linux and Windows, builds its actual emitted
   executable and exercises the embedded runner. SQLite migration acceptance,
   endpoint registration, live opt-in, write rejection and build failure behavior
   receive dedicated checks. Existing committed-lock, formatting, core, HTTP,
   workspace, optional-feature, macro and disposable-service gates remain.

## Compatibility and consequences

Existing `run`, `run_from`, `run_with_factory`, `run_suite`, environment flags,
fixture version 1 and report version 1 remain supported. New report fields are
additive. Construct fixtures through their constructors: adding optional public
fixture fields can require source updates for exhaustive struct literals in this
pre-alpha release; the additional HeaderSource variants also require updating
exhaustive enum matches. Existing JSON files omit the new fields and retain their
behavior. The synchronous low-level input preparation API remains a compatibility
surface; the actual asynchronous CLI path uses the shared provider.

The CLI reports the requested evidence and does not establish production
readiness, complete business-rule correctness, transactional rollback, remote
ownership or performance improvements. MSRV/publication, TLS/provider deployment
acceptance, process-tree containment, transactional fixture adapters, remote
mutation policy and broader SDK/contract coverage remain separate acceptance work.

## PR #13–#15 integration evidence

Generated-project acceptance retains all three compiled/running profiles and
adds real registry snapshot/check commands through the combined launcher.
The existing SDK workflow tests generated clients against the combined owned
quickstart server. CLI regressions exercise body completion and timeout together
with fixture teardown, automatic recovery, supervised polling and app-task cleanup
in both transports. Shutdown failure and forced cleanup stay visible in machine
reports. Exact combined commit and CI/benchmark results remain in VERIFICATION.md;
source-PR successes are not substituted for integration evidence.
