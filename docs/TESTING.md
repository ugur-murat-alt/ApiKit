# Testing and benchmarks

## Production acceptance evidence (ADR 0031)

[PRODUCTION-READINESS](PRODUCTION-READINESS.md) maps every P0–P3 criterion to
evidence and remaining acceptance. Protocol doubles, native services, owned
TLS fixtures and production deployment evidence remain separately identified.

- `application_lifecycle`: a real peer disconnects before headers and during a
  streamed body; permits/cooperative work release before resource stop.
- `outbound_http`: a real peer truncates a response, becomes unavailable and
  restarts at the same address; request/connection capacity remains usable.
- `object_storage::tests`: an invalid post-dispatch small-PUT receipt stays
  unknown, lost multipart completion does not imply rollback, and dropping
  a cleanup waiter retains exclusive writer/buffer ownership.
- `outbox_runtime`: destination acknowledgement followed by failed settlement
  does not become delivered state or successful accounting.

```sh
cargo test --locked -p apikit-rs --all-features --test application_lifecycle --test outbound_http
cargo test --locked -p apikit-rs --features object-storage,outbox --lib object_storage::tests
cargo test --locked -p apikit-rs --features outbox --test outbox_runtime
cargo test --locked -p apikit-rs --test lifecycle_soak -- --ignored --nocapture
```

The ignored ownership soak defaults to 20 seconds. Set
`APIKIT_LIFECYCLE_SOAK_SECONDS` explicitly for 20–3600 seconds; shorter/invalid
durations fail. Work remains finite, and exhausting its iteration cap before
the requested duration fails as incomplete acceptance. Output records requested
and actual duration, completed requests, worker count and cap. This is an
ownership/cleanup test, not a process-RSS or production-duration guarantee.

`scripts/run-transport-tests.py --binary target/debug/quickstart` owns the actual
compiled application and a temporary native TLS-terminating proxy. It checks
verified HTTPS JSON exchange, wrong-host/untrusted/expired-certificate refusal,
backend outage/restart and child/listener cleanup. Build quickstart first; a
missing prerequisite is blocked/nonzero. This is HTTP/1 fixture ingress
evidence, not native inbound TLS, private-CA outbound, OIDC/mTLS,
WebSocket/gRPC proxy or production acceptance.

Native PostgreSQL/S3 tests remain distinct requirements: `outbox_postgres`,
`sql_fixtures`, `scripts/verify-outbox.py` and
`scripts/run-object-storage-tests.py --allow-write`. Use only the documented
isolated resources, never production dependencies. Pool reconstruction,
database process restart and cluster failover are different experiments.
For actual single-node PostgreSQL process-crash recovery, the POSIX-only
`scripts/run-postgres-recovery-tests.py --allow-write --pg-bin <directory>`
owns a temporary cluster and requires all 13 outbox tests, five SQL fixture
tests, the existing CLI acceptance, empty fixture inventory and successful
teardown. See [OUTBOX](OUTBOX.md) for prerequisites and the non-HA scope.

Source integrity regressions reuse the existing source CI job:

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts/release -p 'test_*.py' -v
PYTHONDONTWRITEBYTECODE=1 python3 scripts/tests/test_postgres_recovery.py
```

These verify source provenance/reproducibility, refusal of dirty/incomplete
input and recovery-fixture process ownership/failure reporting without running
a database. They do not prove Cargo packaging, binary/SDK reproducibility, signatures
or release authorization. Preserve pre-fix failures and record exact candidate
results in [VERIFICATION](../VERIFICATION.md). Unexecuted platform/service/long
soak gates stay open.

The existing contract job also uses SHA-256-pinned Buf 1.76.0 with native FILE
rules against the actual base descriptor. During first bootstrap the complete
historical proto directory is compiled by Buf; current source/generated registry
equivalence is checked in both directions. `check-protobuf.py` exercises unchanged,
additive, renumbered-field, changed-RPC-streaming, empty and malformed fixtures.
Native exit 100 and the expected rule are required for incompatibility cases;
arbitrary tool failure is not a successful negative test. Generated Rust/TS and
native gRPC runtime acceptance retain their separate roles.

## Combined gRPC, jobs, events and webhooks

The #27–#29 integration keeps all independent module suites. The additional
`background_composition` facade tests exercise aggregate task-capacity preflight
before resource startup and accepted-event drain alongside job cancellation.
The quickstart `capability_composition` tests exercise real generated gRPC,
typed jobs, verified event scope and signed webhook delivery against owned
loopback resources, including capacity/shutdown outcomes. Existing workspace
all-target/all-feature jobs execute these on Linux and Windows.

The CLI's `grpc` suite adds `jobs`-gated composition cases for static discovery,
check/list behavior, actual doctor resource lifecycle without hidden job writes,
and isolated job execution with native registrations still installed. An
independent `grpc,jobs` feature job executes those cases without all-feature
unification. Invalid/failed/skipped results retain existing nonzero exits.

Python measurement tests cover legacy field preservation and the versioned
primary/advanced target logic, including threshold overlap, missing measurements,
non-equivalent comparison lanes and complete provenance. Historical source
snapshots remain unchanged; CI reproduces the new separately named current
snapshot. Source tests are not executed results; see [VERIFICATION](../VERIFICATION.md).

## Background-job verification (ADR 0024)

The optional `jobs` feature retains existing owner/resource gates and adds
behavioral regression coverage for bounded outstanding/worker/history capacity,
typed registration, per-definition overlap, delayed/fixed-delay execution,
explicit retry versus permanent failure, whole/attempt deadlines, cancellation,
panic, retained results and worker-before-resource shutdown. Use deterministic
time and explicit synchronization for concurrency/deadline assertions; a terminal
label alone does not prove side-effect cleanup or worker release.

`crates/apikit/tests/background_jobs.rs` verifies the facade/task/resource
boundaries; the jobs module supplies focused runtime regressions.
`crates/apikit-cli/tests/jobs.rs` and the CLI jobs module cover static discovery,
factory/isolation/write gates, real execution/result assertions, expected domain
failure, observer expiry, explicit cleanup and redacted saved status. Storage
contract tests validate input/batch/lease limits and redacted Debug, not an actual
durable store or crash recovery. No service or production data is required.

The Linux/Windows `verify` jobs build the actual jobs example once and invoke
`scripts/verify-jobs.py` against that binary. It performs metadata discovery,
summary output assertions, wrong-assertion/unknown/malformed/opt-in failures,
saved-report status and a real immediate/delayed/periodic resource-backed demo.
An independent `jobs` feature-matrix entry also executes CLI contracts without
unrelated feature unification. Existing default/all-feature/MSRV/Clippy/security,
contract/SDK/reference and benchmark gates remain. Configured checks are not
passing evidence: [VERIFICATION](../VERIFICATION.md) records the exact revision.
No new productivity, resource-cost or performance acceptance is inferred.

## Optional gRPC verification (ADR 0023)

The existing Rust CI adds independent `grpc` and `grpc,auth-api-key` facade
configurations, an isolated CLI grpc feature test, and the native generated
quote example on Linux/Windows. All-feature/platform/MSRV/security/public-API
gates remain. The example's optional build dependencies supply protoc and
Tonic/Prost generation without a global compiler installation.

`examples/quickstart/tests/grpc.rs` exercises generated clients against owned
HTTP/2 loopback and the same REST/resource domain, including all four RPC forms,
authorization/tenant/domain rejection and bounded lifecycle behavior.
`crates/apikit-cli/tests/grpc.rs` covers the existing runner's native status/typed
message checks and error/isolation/report boundaries. Descriptor discovery and
`contract protobuf --out ... --check` run without starting resources; mismatched
or missing contract output cannot pass. Test source is not execution evidence.

`scripts/check-grpc-feature-isolation.py` rejects Tonic/Prost/codegen packages in
default facade/CLI normal/build graphs while requiring native dependencies for
explicit grpc activation. The benchmark facade forwards the feature and the
existing optional-feature-costs job measures disabled versus enabled-unused
ordinary REST workloads. This is not an active gRPC throughput/latency result or
a direct-Tonic productivity comparison. Current-head CI and measured provenance
belong in VERIFICATION/the PR; all product phase gates remain separate.

## PR #17–#19 combined verification

The combined PR retains every existing locked-source, format, strict Clippy,
feature, MSRV, dependency/license, SemVer and SDK gate. The reference's Redis and
Valkey profiles require the original local setup/main replay fixture to pass;
no supported-subset filter or expected-failure capability flag is accepted.
The CLI regression checks phase authority stability and cleanup using owned
loopback resources, while core idempotency Host/tenant controls remain unchanged.

Benchmark provenance separates public actual-main comparisons and active
security-baseline comparisons. SQLx 0.9.1 / SQLite 0.40 / RSA 0.10 changes are
security requirements and cannot be attributed to runtime optimization.
Historical source-PR evidence remains below; [VERIFICATION](../VERIFICATION.md)
and [the integration ledger](INTEGRATION-PRS-17-18-19.md) identify exact combined
results and unresolved reference ergonomics.

## Security and release-stability verification (ADR 0018)

The security workflow adds declared Rust 1.95.0 checks, cargo-audit/cargo-deny
policy and Rust public API comparisons; exact commands and exceptions are in
[SUPPLY-CHAIN](SUPPLY-CHAIN.md). Existing stable feature/platform/service/SDK
coverage is retained. Facade and workspace Clippy now use `-D warnings`.

CLI unit regressions cover raw-JSON credential redaction without wire changes,
malformed negative-input preservation and production HTTPS versus explicit
local development/test transport. `apikit/tests/redis_tls.rs` owns its loopback
listener and an isolated process: plaintext configuration must not choose the
global TLS provider, native TLS must initialize its provider on use and failed
handshakes must not become plaintext connections. This is not production
certificate-chain/hostname acceptance. No external endpoints are tested.

Exact source and CI evidence is in [VERIFICATION](../VERIFICATION.md); test
source, tool installation or a documented policy is not execution success.

## Orders/inventory reference acceptance

The [reference example](../examples/orders-inventory/README.md) has an isolated
workspace and a dedicated `.github/workflows/reference-api.yml`. Real PostgreSQL
TLS and Redis/Valkey jobs exercise the same domain acceptance against APIKit and
raw Axum: tenant/role denial, scoped cursor order, exact replay and conflict,
concurrent command/stock invariants, and rollback after a real audit INSERT
failure. Existing CLI fixtures, owned loopback, read-only live, migration,
build/dev, snapshot/breaking and actual generated Rust/TypeScript consumers are
used. Owned service outages and SQL-lock-assisted graceful shutdown remain
bounded and report cleanup errors. No remote arbitrary API target is accepted.

Initial lock/format/snapshot adoption fails its gate until genuine tool output is
committed; correction/export artifacts never relabel a failed run as successful.
See [VERIFICATION](../VERIFICATION.md) for exact revision evidence and
[comparison scope](../examples/orders-inventory/COMPARISON.md) for code-volume
interpretation. Existing framework CI gates are unchanged.

## Historical PR #13–#15 integration verification

The integration retains the source branch gates and adds cross-boundary assertions:

| Boundary | Evidence target |
|---|---|
| Schema buffering and outgoing response ownership | `schema_stream_lifecycle`: bounded buffering, scoped capacity until terminal response, deadline/cancellation and resource drain |
| Cache/replay and current contract | `schema_traffic`: origin validation before persistence, cached representation validation before HEAD/304, replay validity, pending/unknown idempotency outcomes and capacity ownership |
| CLI fixture/task/resource lifetime | CLI daily-runner regressions use the real router, owned body completion, opt-in health/recovery, TaskSupervisor and ordered resource cleanup |
| Launcher/template compatibility | Linux/Windows generated-project jobs compile and execute all three profiles, contract snapshot commands, setup/teardown, live tests, dev/watch and SQLite migrations |
| Generated clients | The independent Contract and SDK workflow builds both actual generated SDKs and tests them against one owned combined quickstart server |
| Performance and feature coverage | Raw Axum/previous-main/combined-head pairs, separate DHAT profiles, six feature profiles including schema-validation, identical common pins and recorded active dependency changes |

The Rust workflow has 51 jobs; Contract and SDK has one; Performance has eight.
These are configured gates, not an assertion that an unobserved revision passed.
Exact commits, outcomes, correction artifacts and limitations remain in
[VERIFICATION.md](../VERIFICATION.md) and the [integration ledger](INTEGRATION-PRS-13-14-15.md).

## Verification ownership

Broad workspace/default/all-feature and platform verification belongs in GitHub CI. Use a targeted local check only to answer a concrete remaining question when the toolchain is available; do not repeat build/check/test/clippy loops without new evidence. The integration session does not claim local Rust execution. [VERIFICATION.md](../VERIFICATION.md) records observed runs for the exact source revisions; a test declaration or skipped downstream step is not a passing result.

The combined [.github/workflows/ci.yml](../.github/workflows/ci.yml) preserves the three PRs' validation scopes:

| Job | Gate |
|---|---|
| `source-checks` | Verify the committed dependency solution with `cargo update --workspace --locked` and check formatting with `cargo fmt --all --check`. A failed gate remains failed; generated correction artifacts are review inputs, not validation successes. |
| `core` on Linux/Windows | All core targets and strict Clippy (`-D warnings`), independently of CLI compilation. |
| `http-runtime` on Linux/Windows | Facade default/all-feature tests and strict all-feature Clippy (`-D warnings`), preserving the HTTP PR's independent scope. |
| `verify` on Linux/Windows | Workspace default/all-feature tests, no-default facade check, strict all-feature Clippy (`-D warnings`) and quickstart commands. Tests compile their own targets; redundant full-workspace `check` invocations are not required. |
| `cli-generated-projects` on Linux/Windows | Generate all three profiles from the checkout, compile actual applications and execute loopback tests, registered 501 stubs, SQLite migrations, dev reload/cleanup and the same runner over a named live loopback target. |
| `cli-migration-features` | Independently compile/test each CLI SQL driver without unrelated feature unification. |
| `postgres-integration` | The otherwise ignored `postgres_service_smoke` explicitly runs against a disposable PostgreSQL 16 service. A default-suite ignore is not its verification. |

Test jobs depend on passing committed-source checks. Workspace validation Cargo commands use the committed lockfile; unlocked workspace resolution is permitted only when producing a failed-gate correction artifact for review and a follow-up commit. Fresh generated projects intentionally create their own lockfiles on first build; subsequent locked builds verify that project solution. The independent HTTP workflow was consolidated into the shared workflow without removing its jobs. No failed test is disabled or converted to success.

Quickstart smoke covers static `check`/`routes`, `doctor`, positive and negative tests, loopback HTTP, trace, OpenAPI export, all cases with writes allowed, external fixture registration and listing. `test --all` without `--allow-write` intentionally remains incomplete (exit 2) because the example includes POST cases, including negative requests. All write tests also require application isolation attestation.

## Source coverage

### Core lifecycle and tasks

`crates/apikit-core/src/resource.rs` uses fake adapters, explicit synchronization and paused Tokio time where appropriate. Coverage includes dependency ordering/cycles/missing references, typed handles, required/optional degradation, bounded startup waves and sibling rollback, startup cancellation/undelivered results, global startup/shutdown deadlines, stop failure/panic, dropped shutdown waits, recovery opt-in/gate/deadline/positive post-health proof and terminal-state races. Startup-failure and local-health evidence must survive dependency outages.

`crates/apikit-core/src/tasks.rs` covers capacity/label bounds, owned IDs and outcomes, bounded completion records/eviction, factory/poll panic, timeout/abort accounting, child-token lifetime, close versus cancel, opt-in sibling cancellation, scheduling delay/deadline equality and resumable borrowed shutdown. These tests do not establish process-RSS limits, crash-safe cleanup or behavior of non-yielding application work.

### HTTP lifecycle and policies

Tests use the actual Axum router through Tower `oneshot`; external targets are not involved.

| Source | Behavioral checks |
|---|---|
| `crates/apikit/tests/runtime.rs` | Validation, request IDs, missing/denying authorizer, per-method access, request/profile deadlines, route conflicts, trace, contracts and optional adapters. |
| `crates/apikit/src/policy.rs` | Inheritance, zero/widening rejection, invalid profiles and deterministic deadline attribution. |
| `crates/apikit/tests/policy_budgets.rs` | Restrictive registration, access preserved under overrides, shared-profile/endpoint saturation and release of partially acquired capacity. |
| `crates/apikit/tests/problem_details.rs` | 404/405 with Allow, 413 with/without declared length, raw JSON/query/path failures, safe correlation/header preservation, status agreement, HEAD and readiness compatibility. |
| `crates/apikit/tests/request_lifecycle.rs` | Nested/per-method/HEAD policy, authorization consuming request budget, timeout/drop/parent cancellation, permit recovery, dependency futures and bounded terminal traces. |

Concurrency regressions use explicit notifications/channels with bounded waits. A timeout status alone cannot prove cancellation or cleanup; observe token state, handler non-execution, future drop and permit return. Response-stream lifetime, wire-level disconnect detection, TLS/proxy behavior, CPU isolation and total process memory remain separate acceptance work.

### CLI fixtures, reports and launcher

CLI unit/integration suites exercise fresh resources for repeated writes, isolation rechecks, actual authorization/extractors over both transports, negative statuses and success/error schema selection. They cover status/header/JSON/schema failures together, runtime/cleanup exit precedence, retained assertion evidence, missing-secret preflight, invalid fixture/version/schema input, skipped/empty scope, bounded/redacted capture, route-pattern reports, JSON null/pointers and report-v1 conformance.

The launcher tests exact Cargo artifact selection, build-failure behavior, argument/report validation, process ownership and bounded file fingerprints. Changed selection tests exact maps and conservative full fallback. Watch always checks a fresh Cargo artifact. Its first successful cycle covers the full inventory; later accumulated changes pass through the same conservative selector. Failed or superseded edits remain pending, and deleted/shared/unknown paths retain full fallback. Process timeout or interruption is not transaction rollback. See [CLI-RUNNER.md](CLI-RUNNER.md) for limits and the [report schema](../crates/apikit-cli/schemas/report-v1.schema.json).

### Daily workflow acceptance (ADR 0014)

The new `daily_runner` suite exercises bounded setup/teardown requests through both existing local transports, per-case state reset, setup failure/main suppression, continued teardown after failure, simultaneous assertion/cleanup evidence and complete preflight of step credentials. Custom SecretProvider tests cover safe references, redaction, deadlines and cancelled contexts. Owned loopback live targets verify authorization, fixed path scope, assertions, no local resource startup, no redirects and blocked writes/remote fixture steps.

Launcher regressions cover generator admission/registration and non-overwrite behavior, Cargo flag/artifact selection, build/dev bounds and child stop/reap. Migration regressions prove offline plans do not resolve credentials, read-only status creates neither database nor ledger, apply requires every acknowledgement and native SQLite apply/checksum behavior is preserved.

`crates/apikit-cli/tests/ci_workflows.py` is a CI process/project owner, not a second API test runner: it invokes the emitted app's existing `test` command for every API assertion. It generates and compiles minimal/SQL/enterprise projects on Linux and Windows, checks protected fixtures with a disposable CI-only key, executes generated routes and verifies missing domain code remains a failure, including through the existing one-shot full-suite watch. The same project acceptance calls `watch_cli.py` to exercise actual full-to-partial selection, unchanged saves, retention of failed edits, and deleted/shared-file fallback. It also owns a local dev server, edits its source, verifies the changed response through named live mode, and checks the old server is gone after timeout. SQL migrations use private temporary SQLite files. No third-party target is contacted or production data modified.

Existing 42 baseline jobs remain; two generated-project jobs and three independent CLI migration-driver jobs bring the workflow to 47 jobs. Job declarations are not passing evidence: consult the exact revision/run in VERIFICATION.

## Integration regressions

The integration adds tests at the boundaries between the three workstreams, preserving the original suites:

| Source | Integration risk addressed |
|---|---|
| `crates/apikit/tests/core_runtime_integration.rs` | Core startup rollback remains owned through a cancelled facade build; a dropped app or unpolled/cancelled facade shutdown cleans exactly once; explicit stop failures retain their typed result; cancelled serve, active-handler drain and failed bind retain cleanup ownership. |
| `crates/apikit-cli/tests/runtime_contracts.rs` | Reserved health routes cannot inherit a user capture's success schema or satisfy its coverage; CLI checks see normalized 404/405/413/extractor/plain-error and HEAD behavior through both transports; cancelling a fixture drops its handler before managed resources stop. |

The loopback owner must retain the running application until its Hyper connection/handler/body future ends. Aborting a task is a cancellation request, not proof its future has already been dropped. The case owner and transport lease therefore participate in the same facade lifetime. Normal execution joins transport work and explicitly inspects shutdown errors.

The exact new test names and source PR provenance are recorded in [INTEGRATION-PRS-1-2-3.md](INTEGRATION-PRS-1-2-3.md). Integration-source presence is not execution evidence; consult the current CI run in [VERIFICATION.md](../VERIFICATION.md).

## Remaining acceptance work

Complete combined CI before accepting the integration. Broader P0/P1 work still includes a supported MSRV/individual optional-feature matrix, long-running failure/stress/soak scenarios, response-stream/server-drain bounds, production auth/TLS/proxy verification, dependency audits, automatic property/fault generation and measured performance. None of the existing tests establishes the entire business contract of an application or makes production dependencies safe for fixture writes.

## Benchmark design

### ADR 0016 implementation

The [isolated benchmark workspace](PERFORMANCE.md) now implements paired
raw-Axum/base/head release measurement, exact successful RTT quantiles,
CPU/RSS sampling, separate allocation profiles, binary size and feature/dependency
inventory. Correctness/parity and committed-source gates precede measurement.
Its seven Python regressions cover quantiles/empty samples, HTTP framing, DHAT
aggregation, labels, exact problem parity and bounded worker cleanup. Broad Rust
validation and measurements run in GitHub Actions; failed/skipped jobs remain
visible. Shared-runner numbers do not close the acceptance targets below.

| Added source | Behavioral risk |
|---|---|
| `apikit-core/tests/automatic_recovery.rs` | Pre-I/O validation, explicit opt-in, capped backoff/finite attempts, hysteresis, unsupported hooks, dependencies/failed-start handles, duplicate/failed admission, cancellation/cycle timeout, 512-cycle ownership, incident preservation across resupervision/abort and post-hook dependency failure |
| `apikit/tests/response_streams.rs` | Global/profile/endpoint permits through body lifetime, trailers/size hints, pending-body deadline wake, parent cancellation/error accounting, ready-frame cancellation and native HEAD |
| `apikit/tests/application_lifecycle.rs` | Existing supervisor shared with app/poller, early closed admission, task-before-resource order, failure/force reporting, configuration validation, real loopback connection capacity and forced stream drain |
| `apikit/tests/lifecycle_soak.rs` | Up to 20 seconds/16 workers of consumed/dropped/cancelled/failing bodies, permit reuse, fixed metric cardinality, terminal counters, every producer dropped before one resource stop, no retained fixture handles |

The soak has an explicit ordinary-suite ignore because it is sustained work.
The dedicated `lifecycle-soak` Rust CI job runs it with `--ignored`; a normal
suite's ignored result is not its evidence. Its deadline/iteration caps keep
memory and work bounded. It validates ownership, not a process-RSS ceiling or a
multi-day production soak. Body completion is now required before asserting
terminal metrics or shutdown; existing tests retain prior security assertions.

Compare bare Axum and APIKit with equivalent handlers, payloads, auth, logging, size/concurrency limits and workload. Measure minimal abstraction overhead separately. Use release builds and report rustc/dependency versions, hardware/runtime threads, warm-up, repeated trials, p50/p95/p99, throughput/errors, CPU/RSS/peak, allocation counts where practical, binary size, compile time and dependency graph. Include cache hit/miss, pool pressure and failure behavior; control logging and connection reuse. Publish raw results and uncertainty.

No roadmap performance target is currently measured. CLI `--max-ms` measures dispatch plus bounded body capture, excluding resource startup/shutdown; in-process trace and loopback network overhead differ. It is an assertion threshold, not a production benchmark. Any load test must be opt-in, use authorized test instances and bound concurrency/duration.

## Data/cache increment (ADR 0009)

`data_adapters` tests use private SQLite, native temporary tables on explicitly isolated PostgreSQL/MySQL and Moka. Redis/Valkey service tests are ignored unless explicitly invoked against the disposable CI service; randomized namespaces isolate keys. The adapter-feature matrix checks each feature without defaults. Source-lock and formatting gates are unchanged; source PR #5 passed its dedicated service/feature checks. Combined-revision results are tracked separately in VERIFICATION. Never target production with service tests.

### Configuration, secret provider and dependency resilience

The new core integration suites cover file/profile/environment precedence, strict typed decoding, fail-closed invalid input, bounded configuration documents, secret-reference validation, literal redaction and provider timeout/cancellation. Paused Tokio time and explicit synchronization cover repeatability, retry exhaustion, jitter bounds, absolute deadline vs attempt timeout, cancellation during backoff, non-waiting capacity isolation, open/half-open/closed transitions, abandoned probes, stale completions, parent expiry neutrality, resource stop/drain and supervisor cancellation. Facade tests exercise conversion to existing Config and RequestContext and safe HTTP problem status mapping. Source PR #6 passed its own CI. Combined-revision results remain separate; no production or performance claim is made.

## Macro and typed-contract coverage

`cargo test -p apikit-rs --features macros --test macro_ui --test macro_contracts` runs trybuild pass/fail snapshots, real router/validation/authorization checks and OpenAPI reference checks. The existing quickstart CLI smoke gates exercise macro-registered routes and generated schemas. CLI tests cover status/media selection, explicit overrides and registered problem schemas. No new production service is required.

## PR #5–#7 boundary regressions

`data_resilience` checks common deadline/cancellation, configuration → bounded secret resolution → adapter context reuse, cancelled cache-hit rejection, one-connection SQL acquisition consuming the parent budget, and a committed Once transaction not replaying after cache invalidation failure. `resilience_configuration` also checks a ready request dependency cannot report success after cancellation/expiry. CLI `runtime_contracts` covers dependency 502/503/504 problem schemas, HEAD and explicit text schemas in-process and over owned loopback.

The feature matrix retains the original 11 adapter configurations and adds `http-client`, `macros`, and `macros,sqlite,sql-migrate,cache-memory,cache-layered` (14 total). Macros-only runs `macro_ui` and `macro_contracts`; the combined row executes `data_resilience`. Default/all-feature Linux/Windows jobs, all source/Clippy gates and disposable PostgreSQL/MySQL/Redis/Valkey services are preserved. These are test gates, not substitute success claims; exact commits/results live in VERIFICATION and the integration PR.

## Authentication and authorization increment (ADR 0011)

`apikit-core/tests/identity.rs` covers bounded typed IDs/claims, issuer identity, default denial, expiration and tenant/resource/owner isolation. `authentication_runtime` uses the real router for verified principal installation, spoofed headers/extensions, legacy Authorizer compatibility, central permission/role/tenant rules, 401/403, cancellation/deadline/expiry, HEAD and OpenAPI/macro alignment. `auth_api_key` covers provider-backed mapping/rotation/failure/ambiguous material, deadline/cancellation and safe problems. `auth_jwt` signs disposable local fixtures to cover issuer/audience/alg/type/lifetime/key/claim validation. `auth_oidc` uses an injected local document source for rotation, key removal, hard TTL, cooldown, concurrent refresh, cancellation, bounded documents and origin/issuer mismatch. `auth_cors` covers disabled defaults, exact origin/credential behavior and bounded non-reflected preflights. No tests contact external identity providers.

The feature matrix is extended from 14 to 18 with independent `auth-api-key`, `auth-jwt`, `auth-oidc` and `macros,auth-api-key,auth-jwt,auth-oidc`. These rows execute the authentication suites in addition to compiling all targets. Existing default/all-feature Linux/Windows, lock/fmt, strict core Clippy, macro/trybuild and all disposable service gates are unchanged. Test sources alone are not passing evidence; current revision results are recorded in VERIFICATION. Production TLS/provider behavior, MSRV and load/security acceptance remain separate.
## Observability, audit and managed outbound (ADR 0013)

- Core `metrics` tests cover concurrency/drop accounting, histogram estimates/count/+Inf invariants, finite catalogs, typed dependency samples, unknown measurements and failing sinks. Core `trace_context` tests cover W3C IDs/version/state grammar and bounds; `audit` covers default/explicit redaction, capacity, deadlines, failed/ambiguous persistence, drain/flush and existing TaskSupervisor/ResourceGraph ownership.
- Facade `observability_runtime` exercises the real router: stable route/HEAD/404/405 labels, W3C extensions/response correlation, no identity/query labels, active-drop/rejection correctness, normalized errors and catalog failure before resource I/O. `trace_propagation` covers duplicate/orphan headers, bounded multi-value state and safe replacement.
- `telemetry` checks read-only Prometheus rendering, native OpenTelemetry instrumentation through a recording API-provider test double, and W3C/native context conversion. It does not claim a real SDK exporter or remote collector was tested.
- Managed HTTP regressions use owned ephemeral loopback listeners and fixed pins, not remote services. They cover response/chunk/capacity bounds, deadlines/cancellation, safe redirect/egress/header behavior, explicit retry/Once behavior, trace propagation and shutdown.

The feature matrix adds `prometheus`, `opentelemetry` and `http-client,prometheus,opentelemetry` to the existing fourteen configurations (seventeen total); isolated telemetry rows execute their adapter tests. All prior Linux/Windows/core/HTTP/workspace/CLI/SQL/Redis/Valkey gates remain. Local work is source review/static configuration inspection only; exact CI results belong in VERIFICATION and the PR.
## Traffic increment (ADR 0012)

The current matrix adds eight independent/combined traffic configurations (22
feature jobs, 33 jobs overall). Abstract `traffic`, `rate-limit`, `idempotency` and
`http-cache` compile without a mandatory concrete storage backend. Separate Moka
and Redis combinations check feature isolation. The combined Moka row executes
the traffic suites, and existing Linux/Windows all-feature jobs retain coverage.

| Source | Contract tested |
|---|---|
| `tests/rate_limits.rs` | Atomic concurrent admission, bounded cardinality without live eviction, fixed expiry/Keep, scope separation, cancellation and ambiguous-write non-retry |
| `tests/idempotency.rs` | Concurrent ownership/replay, exact fingerprint collisions, tenant/principal/operation isolation, persistent uncertain outcomes, completed TTL, fenced reconciliation and Once-only mutation behavior |
| `tests/http_cache.rs` and module tests | GET/HEAD/304, ETag/Vary/Date/Age, privacy, strict freshness, only-if-cached, byte/capacity bounds, same-instance singleflight/invalidation and explicit cache failure policy |
| `tests/traffic_runtime.rs` | Actual router ordering, 429/Retry-After/correlation, trusted extension versus headers, reauthorization of replay/cache/304, timeout after side effect, handles/invalidation/reconciliation and post-start binding cleanup |
| `integrations/redis_coordination.rs` ignored service tests | Two client owners sharing namespace CAS/quota/idempotency, TTL/capacity/config mismatch, namespace-marker loss and lost completion acknowledgement |

Redis/Valkey jobs explicitly enable all traffic features and execute these
`redis_service_` tests against disposable service containers. Other suites keep
their service ignores visible. Native Moka expiration uses real monotonic time,
not paused Tokio time; synchronization/positive timing margins are used where
native expiration is the behavior under test. Test declarations are not execution
evidence; consult the exact head/run record before treating them as verified.

## Combined PR #9–#11 verification

The PR #9–#11 union was **31 feature configurations and 42 jobs**. ADR 0016 retains every row/job and adds explicit lifecycle soak, giving **43 Rust CI jobs**, plus the independent seven-job performance workflow. Combined identity/traffic rows, SQLite/data observation, Linux/Windows all-feature, core, real-service, macro/trybuild and CLI gates remain intact. Earlier per-PR counts above are historical.

`integration_identity_traffic` has twelve real-router cases for principal/tenant/issuer isolation, typed authorization before cache/replay/304/HEAD, concurrent duplicate ownership, delayed expiry, global auth/quota rejection metrics, parent deadline/cancellation, pre-I/O metric registration and verified audit trace/redaction. `identity_audit_bridge`, `operation_trace`, `resilience_observability`, `data_observability`, and additions to OIDC/outbound suites complete thirty new integration cases. See the [ledger](INTEGRATION-PRS-9-10-11.md) for the mapping and VERIFICATION for execution evidence. Tests use owned local fixtures and disposable services only; passing status is never inferred from source declarations.

## Contract/SDK increment after PR #12

- `contract_lifecycle`: URL-major/path consistency, deprecation headers/metadata,
  named path mapping, structural schema bounds and stable query component names.
- `runtime_schema`: opt-in body checks, auth-before-extraction, redaction, body
  ceilings, existing deadline, optional JSON, HEAD and text/problem media.
- `schema_traffic`: response validation before persistence, actual cache/replay,
  new-schema checks over stored data, auth and invalid-request claim boundaries.
- `pagination`: bounded typed inputs, strict stable order and continuation,
  context mismatch and actual router traversal.
- `macro_contracts`, `macro_ui`, `renamed-macro-fixture`: supported extractor/
  response forms, diagnostics and a Cargo-renamed facade dependency.
- Contract and SDK workflow: actual registry snapshot/base compatibility via
  pinned oasdiff, generated Rust and TypeScript compilation and owned loopback
  quickstart GET/list/create/read-back plus structured negative responses.

Authored test source and prior PR results are not execution evidence. Current
head, failures and verified artifacts are tracked in `VERIFICATION.md`.

## Realtime first slice (ADR 0022)

Facade `realtime.rs` verifies short HTTP versus session deadlines, HTTP
admission release, GET-only/Origin behavior, connection slots/body drop,
verified tenant and credential expiry, idle and native WS exchanges. The
`realtime_resources.rs` tests prove callback drop before Resource.stop,
existing-supervisor saturation recovery and panic cancellation of escaped
handles. CLI `realtime.rs` verifies real exchanges and assertions in the same
fixture/phase/cleanup runner, strict preflight, isolated writes, replacement
fixture documents and no payload leakage. The executable quickstart realtime
example is also exercised by the existing verification job. Independent
WS-only, SSE-only and combined feature checks complement Linux/Windows all
features. These sources are not execution evidence; see VERIFICATION.
