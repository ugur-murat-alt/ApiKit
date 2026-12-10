# PR #5–#7 integration ledger

## Source and scope

Base: `main` at `f2a9be87e19bfea76768e1636e1e5b45ac4b858b` (merged PR #4). Branch: `integration/pr-5-6-7`. All source heads are retained as Git ancestors; no source PR or main is merged remotely by this task.

| Source | Integrated head | Independent CI |
|---|---|---|
| #5 native SQL/cache | `42c09a556476998f369dc6c149846350d4a7922d` | [48425869991](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425869991), 22/22 jobs succeeded |
| #6 configuration/secrets/resilience | `fbfa09f29ec817b83d12e752bee4775a2bd73ed3` | [48425085407](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425085407), 8/8 succeeded |
| #7 macros/contracts/CLI | `50a3f72dd99d90132a6b8ede3a2eb7247b273f5b` | [48425584013](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48425584013), 8/8 succeeded |

Independent green runs establish their source revisions, not the combined tree. Exact combined-commit checks are reported on the integration PR and [branch Actions](https://github.com/ugur-murat-alt/ApiKit/actions?query=branch%3Aintegration%2Fpr-5-6-7). See [VERIFICATION](../VERIFICATION.md).

## Reconciliation

- Preserve all three increments, the canonical builder/route registry and transport-independent Core. No new product feature, required service, package publication, license/version change or implicit retry/cache/migration.
- Union the source-generated lockfile records and dependency edges: 334 packages, unchanged versions/checksums. Workspace proc-macro/Schemars entries, optional SQL/Redis/Moka features and Core rand/serde_json/zeroize dependencies coexist. CI remains responsible for locked Cargo resolution.
- Keep public facade exports for configuration, secrets, resilience, endpoint/model macros, status/media contracts and optional adapters. Existing OperationBudget constructor signatures and its error type remain compatible; from_context is additive. PR #7's pre-alpha Contract struct-literal compatibility caveat remains documented.
- Keep ADR 0008, 0009 and 0010 as distinct decisions; cross-reference their shared operation boundary. Reconcile ROADMAP, FEATURES, architecture, guides, testing and historical verification without treating completed slices as full P0/P1 completion.

## Behavioral corrections

### One deadline and cancellation primitive

PR #5 adapter budgets duplicated request timing logic using the standard clock and accepted a ready future without rechecking cancellation. PR #6 OperationContext used the Tokio monotonic clock and checked terminal state after completion. Combining them could allow a cancelled cache hit to report success and encouraged fresh standalone budgets between provider and adapter work.

OperationBudget now delegates to OperationContext, and from_context reuses a resilience/secret/supervisor context directly. RequestContext::run uses the same primitive while preserving its existing request error codes/status (503); dependency timeout mapping remains 504. Sub-budgets only tighten, secret resolution consumes the same allowance, and no task or automatic retry is introduced. Commit timeout/cancellation is still conservatively reported as CommitOutcomeUnknown.

### CLI explicit schema and media compatibility

An explicit fixture or --schema override previously forced JSON decoding even when the status declared text/plain. The runner now uses the declared JSON/text decoder for the override. Invalid registered schemas still fail preflight, declared media checks stay active, JSON assertions still require JSON and legacy unregistered schemas retain JSON behavior. Registered 502/503/504 dependency problems and HEAD responses are exercised through both execution transports.

### Transaction and cache composition

The integration deliberately adds no blanket adapter-error-to-retry mapping. A regression runs a successful SQLite transaction followed by unavailable cache invalidation under OperationMode::Once with a policy allowing three attempts: the committed row remains exactly once and the failure stays visible. A held one-connection pool consumes the original request deadline and releases the manager permit. Resource dependencies close/drain the manager before the native pool.

## Preserved and added gates

All pre-existing source/locked/fmt, Linux/Windows core/HTTP/workspace, Clippy, no-default, CLI smoke and isolated PostgreSQL/MySQL/Redis/Valkey jobs remain. The adapter matrix grows from 11 to 14 configurations by adding http-client, macros, and a macros+SQLite+migrations+memory/layered cache combination. Macros-only executes the original seven compile-fail and one pass trybuild fixture plus macro runtime/contracts; the combined row executes data_resilience.

New regression locations: `crates/apikit/tests/data_resilience.rs`, `crates/apikit/tests/resilience_configuration.rs`, `crates/apikit-cli/tests/runtime_contracts.rs`, and CLI validation unit tests. Tokio test-util is a facade dev-dependency, so independent package jobs do not rely on workspace feature unification. No local Cargo build/check/test/clippy cycle was run; formatting/compilation/execution are established by CI, not by source inspection.

## Remaining explicit limits

- Native SQL/Redis resource constructors and CLI credentials remain explicitly env-backed; Settings/SecretRef do not automatically wire arbitrary SecretProvider implementations into them. Shared context compatibility is implemented; provider adoption/rotation is separate work.
- Logical dependency bulkheads, configured pool maxima and Redis socket slots are different limits. The caller must validate and size them; there is no automatic capacity planner or cross-process quota.
- A timeout, cancellation, invalidation failure or unknown commit outcome does not prove rollback. Application code owns safe repeatability and mutation/invalidation ordering.
- L1 invalidation is local to an instance/process; remote replicas may serve TTL-bounded stale values. No distributed coherence, transaction+cache atomicity, Redis cluster/Sentinel, production TLS/failover certification or server-side SQL statement timeout was added.
- Complete runtime schema enforcement, richer macro signatures/renamed-crate hygiene, contract compatibility gates, bounded server/stream drain, MSRV, dependency audits and production stress/performance acceptance remain open.
