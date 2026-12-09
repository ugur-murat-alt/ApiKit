# PRs #1, #2 and #3 integration ledger

This integration preserves the three parallel increments in a separate PR. It does not merge or close the original PRs, publish a package or start a new product workstream. Implementation status is in [ROADMAP.md](../ROADMAP.md) / [FEATURES.md](FEATURES.md); exact CI evidence is in [VERIFICATION.md](../VERIFICATION.md).

## Source provenance

| Input | Reviewed revision | Preserved ownership |
|---|---|---|
| Initial observed `main` | `8e11dc5c940702275e69dc2f01c110b42bc3881a` | Baseline fixes, formatting and historical verification |
| Latest incorporated `main` | `a37c87733f1ce69af5dfbba02bb6fa9781dc33d3` | Existing owner-selected MIT OR Apache-2.0 license and package metadata; integration makes no licensing decision |
| [PR #1](https://github.com/ugur-murat-alt/ApiKit/pull/1) | `4e0e7f416115e257915bee54b0ad7998ebf6a015` | `apikit-core`: startup/rollback/shutdown coordination, global budgets, state/recovery and TaskSupervisor behavior; original core regressions retained |
| [PR #2](https://github.com/ugur-murat-alt/ApiKit/pull/2) | `c955df840580fed5e90a20da02e4a1f1ef0bd329` | `apikit`: central HTTP lifecycle, restrictive limits, fail-closed authorization, cancellation, error normalization and all HTTP regressions |
| [PR #3](https://github.com/ugur-murat-alt/ApiKit/pull/3) | `6824b396d5e3f2ac165b8b99ba9cc325e9049710` | `apikit-cli` and quickstart: fixtures/factory isolation, credentials/assertions, versioned reports, owned loopback, changed/watch and original regression suites |

All three PRs originated from `be21686bed25dd8f0789d61ac8820a19632c25b9`. Their source snapshots were checked against remote blob/tree identities before integration. Later main changes are retained alongside PR functionality; overlapping Markdown is reconciled by contract rather than choosing one whole PR's version.

## Shared-file decisions

| Area | Decision |
|---|---|
| Cargo manifests / lock | Keep all existing dependencies/features. Centralize PR #3's `jsonschema`, `hyper` and `hyper-util` version/features in workspace dependencies; retain core test-only Tokio and CLI process/I/O features. Cargo generates the combined lock solution through CI; checksums/versions are not hand invented. |
| CI | Use one Rust CI workflow with blocking lock/full-workspace-format gates, then independent Linux/Windows core and HTTP jobs, full workspace/CLI smoke jobs and disposable PostgreSQL. The separate HTTP workflow is consolidated without losing its coverage. Failed source checks may emit correction artifacts but stay red until committed inputs pass. |
| ADR numbering | Keep [0006 core lifecycle/supervision](adr/0006-core-lifecycle-supervision.md); rename the HTTP PR's 0006 to [0007 HTTP lifecycle](adr/0007-http-request-lifecycle.md) and fix references. The CLI decision remains [0003](adr/0003-cli-runner.md). |
| Roadmap / features | Record bounded implemented slices while retaining partial and planned gaps. Remove stale source-only/no-lock/sequential-lifecycle/no-fixture claims from current contracts. Keep exact historical validation separately. P0 is not declared complete. |
| Licensing / release | Preserve the latest main license and metadata. No version bump, registry publish, new licensing decision or automatic merge. |

## Proven boundary corrections

### Core handoff and facade cancellation

Raw core startup now transfers successful handles through a cancellation-safe coordinator, but the old facade could drop them after handoff without calling stop. A private facade owner immediately retains the returned resources and invokes the existing core shutdown owner on drop. Explicit shutdown remains observable and exactly-once; a retained completion observer logs late stop failures if the caller disappears, while awaited failures retain typed `AppError::Shutdown`. Unpolled/cancelled facade shutdown cannot discard cleanup ownership. The serving owner remains alive while accepted HTTP requests drain, including cancelled serve callers, before resources stop.

Regressions in `crates/apikit/tests/core_runtime_integration.rs`:

- `cancelled_facade_build_preserves_core_rollback_ownership`
- `dropped_facade_owner_runs_core_cleanup_once`
- `unpolled_facade_shutdown_retains_cleanup_ownership`
- `cancelled_facade_shutdown_keeps_the_single_core_finalizer`
- `explicit_facade_shutdown_preserves_typed_stop_failures`
- `cancelled_serve_keeps_cleanup_owned_before_listener_start`
- `failed_listener_bind_still_waits_for_managed_resource_shutdown`
- `cancelled_serve_drains_active_handler_before_resource_stop`

Raw `RunningResources` direct-drop semantics are unchanged. A live runtime and cooperative code are required; HTTP/server/response-stream drain remains unbounded and does not inherit the resource stop deadline.

### CLI transport lifetime and HTTP contracts

Dropping/aborting a Hyper task requests cancellation but does not synchronously prove its handler/body future has been dropped. The CLI connection now holds an application lease until that work ends; facade cleanup therefore cannot stop managed dependencies underneath an active loopback handler. Ordinary completion still joins transport work and explicitly reports shutdown failure; a retained unexpected owner is not reported as success.

CLI inference also reserves static `/health/live` and `/health/ready` before matching user capture routes. Health requests cannot inherit a parameterized endpoint's success schema or falsely satisfy its positive coverage. Actual responses still come from Axum, and explicit expectations can test health endpoints.

Regressions in `crates/apikit-cli/tests/runtime_contracts.rs`:

- `health_routes_do_not_inherit_capture_schemas_or_satisfy_user_coverage`
- `cli_assertions_observe_normalized_protocol_errors_and_endpoint_limits`
- `cancelled_fixture_drops_handler_before_resource_cleanup`

The protocol test runs both in-process and loopback modes against normalized 404/405/413, extractor/plain-error responses, semantic headers, endpoint limits and HEAD behavior. It preserves the runtime's error contract and the runner's status/schema/exit semantics together.

## Verification checkpoint

Baseline main and individual PR CI results were inspected; PR #1/#2's old workspace failure is the historical CLI Axum-name issue, while their scoped core/HTTP jobs passed. PR #3's workspace run passed. **Integration CI passed** at `b7d1fe4c9ea12884ee54ffd980abdbfc45df25d1` in [run 48322860521](https://github.com/ugur-murat-alt/ApiKit/actions/runs/48322860521): all eight jobs succeeded, including all 11 new integration regressions. Linux workspace default/all-feature totals are 165/167; Windows totals are 164/166 because the pre-existing symlink test is Unix-only. The PostgreSQL smoke passed in its dedicated service job. [VERIFICATION.md](../VERIFICATION.md) records the full evidence, and [PR #4 checks](https://github.com/ugur-murat-alt/ApiKit/pull/4/checks) track subsequent commits. No local Cargo build/check/test loop is claimed and no test is disabled for a green result.
