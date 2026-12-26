# CLI and API test runner

The CLI executes the application's real Axum router, middleware and selected resources.
It reports evidence about the requested cases; an HTTP 200 alone does not prove business correctness.
The runner consumes the integrated Core and HTTP contracts through the same public facade.
Examples using `apikit` and `apikit_cli` assume Cargo aliases
`apikit = { package = "apikit-rs", version = "1.0.0-beta" }` and
`apikit-cli = { package = "apikit-rs-cli", version = "1.0.0-beta" }`.
Individual PR CI and combined-branch CI are recorded separately in [VERIFICATION.md](../VERIFICATION.md); local Cargo execution is not claimed by the integration session.

## Fast endpoint feedback

Managed HTTP byte fixtures and binary WebSocket exchanges reuse this runner's
case isolation, explicit write gate, deadlines, assertions and cleanup. The
[E2 tooling guide](E2-BYTE-TOOLING.md) describes native chunked requests,
byte/length/SHA-256 checks, binary-message fixtures and explicit unsupported
generated-streaming-client diagnostics.

Optional gRPC exchanges reuse this runner through `RunnerServices` and typed
`GrpcExchange` bindings. They require `--local`, `--allow-write` and an isolated
application factory, and execute native Tonic HTTP/2 calls. The additive `grpc`
report contains the observed native code; `actual` HTTP status remains absent
when the Tonic client does not expose it. See [GRPC](GRPC.md) for all four RPC
forms, descriptor export and the shared REST/gRPC example. Existing HTTP fixture
and report meanings are unchanged.

Build the application once, then invoke its binary directly for repeated checks.
The installed `apikit --bin quickstart ...` launcher also works, but performs an incremental Cargo build first.

```sh
./target/debug/quickstart routes --json
./target/debug/quickstart check --json
./target/debug/quickstart call GET /v1/products/1 --header accept=application/json --json
./target/debug/quickstart test GET /v1/products/1 --assert-json /id=1 --max-ms 100 --json
./target/debug/quickstart test GET /v1/products/999 --expect 404 --assert-json '/code="product_not_found"' --json
./target/debug/quickstart trace GET /v1/products/1 --json
./target/debug/quickstart test GET /v1/products/1 --local --json
```

On Windows, use the corresponding `target\debug\quickstart.exe` path and shell quoting.

| Command | Evidence / behavior |
|---|---|
| `routes --json` | Managed route/access/operation metadata, existing contract schemas and fixture coverage; no resource startup or fixture request payloads |
| `discover --json` | Versioned endpoint/resource/feature/resolved-policy/schema/test inventory from the existing owners, no startup or requests |
| `check --json` | Static application and registered response-check/schema validation; no secret resolution or resource startup |
| `call METHOD PATH` | Actual status, request ID, duration and bounded/redacted response body; non-2xx exits 1 |
| `test METHOD PATH` | Inferred success status or explicit `--expect`, plus response assertions; expected 4xx/5xx may pass |
| `call OPERATION`, `test OPERATION` | The same for a typed operation by name, in process or with `--local` over a real WebSocket; see [OPERATIONS](OPERATIONS.md#test-by-name) |
| `preflight --json` | Every release check with one verdict; see [below](#before-a-release-preflight) |
| `trace METHOD PATH` | Actual in-process capture stages; no response body or invented database timings |
| `doctor --json`, `health --json` | Start, probe once, shut down; unprobed resources are incomplete, not verified healthy |
| `test --list --json` | Fixture inventory with `executed: false`; listing successfully is not a passing test run |
| `jobs list --json` (feature `jobs`) | Actual registered typed job contracts and policies; no resource/worker start |
| `jobs test NAME --input FILE --allow-write --json` (feature `jobs`) | One real isolated job, terminal-state/result assertions and explicit application shutdown |
| `jobs status --report FILE --json` (feature `jobs`) | Redacted saved job-test snapshot with `live: false`; no cross-process query |
| `outbox list --json` (feature `outbox`) | Static installed storage/destination policy; no resource I/O or dispatch |
| `outbox status --limit 50 --json` (feature `outbox`) | Bounded current persisted metadata from the registered store; resource startup/shutdown, no claims or dispatch |

`call` and `test` accept `--local`: real HTTP/1 over a newly bound `127.0.0.1` port.
The CLI owns one connection and its handler/body future, disables redirects/proxies/keep-alive, and joins cleanup before normal return.
The connection retains an application lease until its handler/body future is dropped, including asynchronous abort, so resource shutdown cannot race active loopback work. Explicit normal cleanup still reports failures. These guarantees need a live Tokio runtime and cooperative async code.
In-process mode needs no listening socket. `trace --local` is rejected because remote stage capture is not implemented.
Absolute request URLs are unsupported. Explicit named live targets are a separate
transport of the same `test` runner, described below; `call` and `trace` stay local.

## Before a release: preflight

```sh
app preflight --allow-write           # check everything, change nothing
app preflight --allow-write --fix     # write the differences shown, check again
```

`preflight` runs the checks of the other commands, does not stop at the first
failure and ends with one verdict ([ADR 0037](adr/0037-release-preflight.md)).

| Verdict | Exit | Meaning |
|-|-|-|
| `ready` | 0 | Every configured check ran and passed |
| `not_ready` | 1, or 3 after a process or resource failure | At least one check failed |
| `partially_verified` | 2 | Nothing failed, but something could not run |

| Check | Uses | Repaired by `--fix` |
|-|-|-|
| `source` | Git: the commit and uncommitted changes | no |
| `application` | `check` | no |
| `resources` | `doctor` | no |
| `tests` | `test --all --local` | a case nobody wrote gets an empty one to fill in |
| `contract` | `contract snapshot --check`, `contract breaking` | the snapshot, unless clients may break |
| `typescript` | `contract typescript --check` | the generated file |
| `migrations` | `migrate --status` | no, never applied |

Each problem has `what`, `where`, `fix`, `retry` (arguments for the same program
that check only this problem) and, when repairable, `diff`.

`apikit.preflight.json` names what belongs to the release. Paths are relative to
the file; every member except the version is optional:

```json
{
  "preflight_version": 1,
  "fixtures": "tests/cases.json",
  "contract": {"snapshot": "contracts/api.json", "released": {"tags": "v*"}},
  "typescript": {"output": "web/src/api.ts", "types_only": false},
  "migrations": {"config": "apikit.migrations.json", "targets": ["staging"]},
  "waived": {"source": "the build image has no Git"}
}
```

`released` says which contract clients were given last. The snapshot cannot say
it, because anybody can write a new one:

| `released` | Compared with |
|-|-|
| `{"tags": "v*"}` | the snapshot in the newest matching Git tag before the checked commit |
| `{"file": PATH}` | a copy of the released contract, renewed by you at each release |
| `{"first": "v*"}` | nothing, while no matching tag precedes the commit: there are no clients yet |
| absent | the committed snapshot, but the verdict is at best `partially_verified` |

Tags need no upkeep and cannot be refreshed together with the snapshot. A CI
checkout must fetch them with the history.

`first` is for the first release only. Once a matching tag precedes the checked
commit, that release is compared and `first_release_over` asks for `tags`; until
then the verdict is not `ready`. Tags that do not match, such as those of another
program in the repository, do not matter. A shallow checkout is reported as
`history_shallow`. A full checkout without its tags looks exactly like one
before the first release, and so does a pattern that never matched: neither can
be noticed. With `tags` both are `release_not_found`.

A breaking change stops the verdict and prints a digest. When clients are ready
for it, `--accept-breaking DIGEST` accepts exactly that change; any further
change needs a new decision. Only `contract` and `source` can be waived, each
with a reason that every report repeats.

An unexpected 401 is reported as `credential_refused` or `credential_missing`
and names the header, because the function never ran. `doctor` finds a
configured key that no request can succeed with before any case does.

Compatibility needs oasdiff (`--oasdiff PROGRAM` when it is not on `PATH`).
Without it the contract is `incomplete` and an outdated snapshot is not
rewritten.

## Register fixtures and own isolation

Keep existing `run(api)` applications working. Their legacy `test --all` cases share one application/resource lifecycle and report `isolation: "shared"`.
Use `run_with_factory(factory, suite)` for case-by-case startup and shutdown:

```rust
use apikit::prelude::*;
use apikit_cli::{RequestSpec, TestFixture, TestSuite};
use serde_json::json;

fn application() -> Api {
    // This example has no persistent state or external connections.
    Api::new("Example")
        .isolated_test_environment(true)
        .route(Endpoint::new(HttpMethod::Get, "/hello", Access::Public, 200),
            || async { Json(json!({"message": "hello"})) })
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut case = TestFixture::new("hello.read", RequestSpec::new("GET", "/hello"), 200);
    case.checks.json.insert("/message".into(), json!("hello"));
    let suite = TestSuite::new().case(case);
    std::process::ExitCode::from(apikit_cli::run_with_factory(application, suite).await)
}
```

The factory constructs metadata without I/O and must return identical route contracts each time.
Allocate fresh state in `Resource::start`; release it in `Resource::stop`.
The inventory instance is never started. Each runnable case gets a new instance and explicit cleanup, including after assertion/transport failures.
Independent cases run sequentially. State created in one case is not a fixture for the next case.
For assertions inside Rust tests, `run_suite(factory, suite, RunOptions)` returns a typed `TestReport` without printing it.
`run_from` and `run_with_factory_from` accept explicit arguments including `argv[0]` for embedded CLI testing.

Fresh application construction does not reset a shared external database by itself.
The application must select disposable memory stores, databases/namespaces or other isolated resources.
Write methods always require both `--allow-write` and `.isolated_test_environment(true)`, even when expecting 400/401/403/404.
The runner rechecks that attestation on every factory-produced write instance.
This is an application contract, not a sandbox or rollback guarantee; GET side effects remain the application's responsibility.
Do not register production-mutating automatic tests.

## Versioned fixture files

`--fixtures FILE` adds cases to the Rust registry and requires the factory entry point.
Unknown fields, duplicate IDs and unsupported versions are errors.
Bodies and headers live under `request`; response assertions live under `checks`:

```json
{
  "fixture_version": 1,
  "dependency_map_complete": false,
  "cases": [
    {
      "id": "products.create-isolated",
      "request": {
        "method": "POST", "path": "/v1/products",
        "body": {"id": 2, "name": "Fixture product"}
      },
      "expected": 201,
      "checks": {"json": {"/id": 2}, "max_ms": 1000},
      "depends_on": ["examples/quickstart/src/main.rs"]
    },
    {
      "id": "products.malformed-json",
      "request": {"method": "POST", "path": "/v1/products", "raw_body": "{invalid"},
      "expected": 400,
      "checks": {"headers": {"content-type": "application/problem+json"}}
    }
  ]
}
```

The repository provides an executable [quickstart registry](../examples/quickstart/fixtures/test-suite.json), including two independent creates with the same product ID.

```sh
./target/debug/quickstart test --list --fixtures examples/quickstart/fixtures/test-suite.json --json
./target/debug/quickstart test --all --fixtures examples/quickstart/fixtures/test-suite.json --allow-write --json
./target/debug/quickstart test --case products.missing --json
./target/debug/quickstart test --case products.create-isolated --fixtures examples/quickstart/fixtures/test-suite.json --allow-write --json
```

Repeat `--case ID` to choose explicit cases. Unknown IDs fail; selection does not silently match nothing.
`test --all` supplements registered positive cases with compatible legacy `Endpoint::smoke` entries.
Negative-only or HEAD-only cases do not satisfy GET positive coverage.
Missing concrete paths, unregistered authenticated positive fixtures and blocked write cases stay visible as skipped.
An explicit `"skip": "reason"` also remains skipped. Skips and empty runs cannot return success.
Suite selectors cannot be mixed with one-off method/path/body/header/assertion arguments.

## Headers and secrets

```sh
./target/debug/quickstart call GET /v1/products/1 -H accept=application/json --json
./target/debug/quickstart test GET /v1/products/1 --bearer-env APIKIT_TEST_TOKEN --json
./target/debug/quickstart test GET /v1/products/1 --header-env X-API-Key=APIKIT_TEST_KEY --json
```

The application's real authorizer decides whether credentials are valid; the runner adds no authentication bypass.
Environment variables must already be provided by the test environment or CI secret facility.
`--bearer-env NAME` adds the Bearer scheme; `--header-env Authorization=NAME` uses the complete stored header value.
A fixture uses `"headers": {"accept": "application/json", "x-api-key": {"env": "APIKIT_TEST_KEY"}}` or `"bearer_env": "APIKIT_TEST_TOKEN"` under `request`.
Sensitive authorization/cookie/API-key/token headers require environment references; ambiguous or duplicate header names are rejected case-insensitively.
Host, content-length, connection and other transport-control headers are rejected.
References for runnable cases resolve during preflight, before any selected test starts resources; missing secrets prevent earlier writes in that run.
Skipped cases still receive structural validation, but their credentials are not resolved.
The asynchronous CLI resolves these references through the existing
`EnvironmentSecretProvider` and `resolve_secret`, under one bounded credential
preflight context. Shared `SecretRef` environment names are uppercase identifiers.
There is no file interpolation, shell evaluation, recursive environment expansion
or implicit remote secret lookup. Applications may explicitly install their own
existing `SecretProvider` through `RunnerServices`.

Test reports omit request bodies, header values, query strings and captured path values.
Assertions and runtime diagnostics omit actual/expected payload values.
`call` redacts resolved secrets and common credential keys from its output; this cannot identify every application-specific or transformed secret.
The application and adapters must keep their own logs/responses safe and send logs to stderr.

## Response checks and negative inputs

```sh
./target/debug/quickstart test GET /v1/products/1 --assert-header content-type=application/json --assert-json /id=1 --json
./target/debug/quickstart test GET /v1/products/1 --schema response.schema.json --json
./target/debug/quickstart test POST /v1/products --raw-body malformed.json --expect 400 --allow-write --json
```

`--body FILE` requires valid JSON. `--raw-body FILE` sends UTF-8 bytes unchanged, including malformed JSON.
Fixtures use either `request.body` or `request.raw_body`; explicit JSON `null` is a real body.
Request schemas are not used to reject a negative input before it reaches the router/extractor/middleware.
Use explicit expected statuses and semantic response checks to prove the application's error behavior.

JSON pointers support the empty root and valid `~0`/`~1` escapes; absent fields differ from `null`.
Header names are case-insensitive; values match exactly against at least one value under that name.
Checks evaluate independently, so wrong status does not hide header/body/schema failures.
`--max-ms` measures dispatch plus body capture, excluding resource startup and shutdown; it is not a performance benchmark.
`--timeout-ms` bounds request/body execution separately (default 15000, range 1..3600000).

Registered `Contract.response_schema` retains legacy success-only behavior. New status/media alternatives are selected by expected status and the actual response Content-Type (without parameters); JSON and UTF-8 text/plain, text/html and XML are decoded and validated. Unrecognized media decoders fail explicitly. HEAD omits automatic body checks. Negative statuses never inherit a success schema.
Built-in `/health/live` and `/health/ready` require explicit expected status for single-request tests; they never inherit a user capture route's schema or satisfy that route's positive fixture coverage. CLI assertions see the same runtime-normalized problem bodies and endpoint limits as served requests.
An explicit `checks.schema` or `--schema` overrides the automatic body schema, including for an error response, but retains declared status/media selection when alternatives exist.
JSON checks require a JSON Content-Type (`application/json` or `application/*+json`) and valid JSON.

The mature [`jsonschema` dependency](https://docs.rs/jsonschema/0.65.0/jsonschema/struct.ValidationOptions.html) runs offline with default features disabled, Draft 2020-12 and known `format` checks enabled.
Only local JSON-pointer `$ref`s are supported. External refs, `$id`/legacy `id`, dynamic/recursive refs, custom vocabularies, fragment anchors and percent-encoded references are rejected explicitly.
Unknown dialects/formats and invalid/unresolved schemas are configuration errors, not successful checks.
Bounds include 2 MiB input files/bodies, 1 MiB response capture, 128 combined JSON/header checks, and 1 MiB/16384-node/64-depth assertion documents.
These are CLI capture limits; runtime body/concurrency/deadline policies still apply independently.

## Machine reports and exit codes

Normal `--json` commands emit one object with `report_version: 1`, `command`, `ok` and `exit_code`.
Parser/configuration/launcher errors also use version 1. OpenAPI export and help output are separate document formats.
The launcher validates the application's JSON envelope against its actual exit status and rejects polluted/invalid stdout.
The committed [report v1 schema](../crates/apikit-cli/schemas/report-v1.schema.json) describes the envelope and test cases; additive fields are allowed.

The Rust `CaseReport` and `TestReport` structures keep their original fields and
remain constructible by downstream struct literals. `run_suite` and
`run_suite_with_services` still return `TestReport`. The additive
`run_suite_detailed` / `run_suite_with_services_detailed` APIs return an owned
`DetailedTestReport`; serialize it for the CLI representation, including
`cases[].grpc` native diagnostics when a typed gRPC exchange is bound. Its
`grpc(case_id)` accessor is available with the `grpc` feature. The ordinary
report is available through `report()` / `into_report()`; assertion and error
outcomes are identical in both views.

| Exit | Meaning |
|---|---|
| 0 | Requested operation succeeded; a test run has at least one pass and no failures/skips |
| 1 | Failed assertion/static application check, degraded probe, or non-2xx `call`/`trace` |
| 2 | Invalid usage/fixture/schema, skipped or empty test scope, or unprobed health evidence |
| 3 | Startup, dispatch, cleanup, build, launcher or interruption failure |

Test precedence is runtime error, assertion failure, incomplete coverage, success.
`passed`, `failed`, `runtime_errors`, `skipped` are disjoint case counts and sum to `total`.
`assertion_failed` counts cases containing failed assertions even if cleanup also failed; it may overlap `runtime_errors` and is not another summand.
Per-case `failures` and `lifecycle_errors` preserve both kinds of evidence.
`inventory_total`, `filtered`, `selection` and `isolation` expose the tested scope; filtered cases are not mislabeled as skipped tests.
Paths use route patterns or `<unmatched>` rather than concrete identifiers.
`doctor` retains resource evidence if shutdown fails, exits 3, and reports `shutdown_failed`.

## Changed selection and watch

```sh
./target/debug/quickstart test --all --changed examples/quickstart/src/main.rs --json
apikit --bin quickstart watch --once -- test --all --allow-write --json
apikit --bin quickstart watch --poll-ms 500 --debounce-ms 250 -- test --all --allow-write --json
```

Narrowing requires `dependency_map_complete: true`, nonempty exact workspace-relative dependencies for every case, and every changed path matching the map.
This is an explicit application attestation, not a Rust dependency graph.
Missing/deleted/ambiguous/unmapped paths, incomplete/generated mappings and shared code changes fall back to the full inventory.
Shared changes include Cargo/build/module roots, APIKit crates, auth/middleware/resources/config/policy code.
The report names the decision and reason. `--case` and `--changed` cannot be combined.

Watch is a launcher command; run it from the workspace root. It requires `test --all` and rejects `--case`/`--changed` narrowing and application `--list`/help/version flags.
Omitting the application arguments defaults to `test --all`.
The first cycle runs the full suite. Later accumulated content changes go to the same `--changed` selector; narrowing still needs a complete map, otherwise all cases run. Every cycle builds first and launches only the exact successful Cargo artifact.
One child runs at a time. Source changes during a cycle discard its buffered result before a debounced rerun; obsolete green results are not published.
Continuous JSON output is NDJSON: a non-success pending event and completed application reports carrying `watch.cycle` and the actual selection/fallback reason. Failed or superseded cycles retain their pending changed paths until a successful current cycle covers them.
`--once` produces one report and returns its exit code; a superseded cycle exits 2. This includes the first creation of `Cargo.lock`; rerun to obtain a current result.
Build failure reports 3 without running a stale binary; continuous watch waits for a new change, while `--once` exits 3.
Timing flags are `--poll-ms` (500; 50..60000), `--debounce-ms` (250; 0..60000), `--build-timeout-ms` (600000) and `--run-timeout-ms` (120000); the last two accept 1..3600000.
Timeout/interruption stops watch with exit 3; forced process termination is not resource rollback.
On application interruption or deadline expiry the launcher requests owned shutdown and allows 60 seconds for the combined default drain/task/resource budgets, while Cargo retains its five-second process grace. Timeout or failed cleanup remains exit 3; arbitrary descendant processes are not contained.
Unchanged-content saves do not rerun tests. Polling hashes regular files under the current directory, ignores `.git`, `target`, `node_modules`, `.venv` and explicit `CARGO_TARGET_DIR`, and rejects unsupported/symlinked paths.
Limits are 20000 entries, 4 MiB/file, 64 MiB/scan and depth 32; scan failures are errors, never partial-success watches.
Redirect watch reports outside the watched directory to avoid output-triggered reruns. Custom Cargo target directories configured only in Cargo configuration are not automatically excluded.
Native file events, compiler-derived dependency maps, outside-workspace dependencies and arbitrary process-tree cleanup remain future work.

## Integrated and remaining public contracts

Core global startup/cleanup deadlines and cancellation-safe ownership now apply through the facade. The following boundaries remain explicit:

| Owner | Needed public contract | Current CLI boundary |
|---|---|---|
| HTTP routing | Shared canonical method/path resolver remains planned | CLI uses static precedence/HEAD fallback and reserves built-in health paths before user capture inference; schema/status inference must remain aligned with Axum |
| Contract registry | Response schemas indexed by status and media type | Existing status/media contracts are reused by every test transport; explicit fixture schemas can override body checks |
| Core/facade lifecycle | `LifecycleConfig`, opt-in supervised health polling/recovery and body ownership share the application owner (ADR 0016) | CLI consumes or drops each body before teardown, then awaits task/poller and resource shutdown. Factory cases receive separate owners; no total-suite deadline or rollback of committed effects is implied |
| Shared configuration | Typed SecretRef/SecretProvider with redacted values and shared OperationContext | Runtime CLI credentials and migration DSNs consume this contract through RunnerServices; native resource adoption remains explicit |

Transactional fixture adapters, arbitrary async hooks, property/fault generation
and a stable remote-trace protocol are not implemented. The bounded setup/teardown
request sequences and read-only live transport below reuse the existing runner.

## Project creation and code generation

The launcher owns file generation; the generated application embeds the same
router and runner. It does not require a second project runtime or published
APIKit crates.

```sh
apikit new catalog --template minimal --apikit-path /path/to/ApiKit --json
cd catalog
apikit add module products --json
apikit generate endpoint list --module products --method GET --route /v1/products --access public --json
```

`new` accepts `--template minimal|sql|enterprise` (default minimal) and `--path`
for the destination. Without `--apikit-path`, it uses the source checkout owning
the compiled launcher when available. Alternatively, `--apikit-rev` selects an
explicit 40-digit Git commit in the official repository. Both APIKit dependencies
use the same source; no floating branch or unpublished registry version is
silently selected. `--dry-run` validates inputs and reports planned files without
writing. After the first build, commit the generated `Cargo.lock`.

| Profile | Emitted working behavior |
|---|---|
| `minimal` | Public `/v1/hello`, real response assertion and factory-based runner; no persistent dependency or write-isolation attestation |
| `sql` | Minimal profile plus a case-owned in-memory SQLite pool, bounded `SELECT 1` endpoint and explicit file-based migration example; no startup migration |
| `enterprise` | SQL profile plus the existing API-key authenticator, shared environment SecretProvider, declared authenticated policy, operator-assigned service identity/tenant, positive and negative auth fixtures |

Enterprise requires `APIKIT_API_KEY` from the operator's secret facility, with at
least 32 printable characters and adequate entropy. No default key or test-auth
bypass is generated. Missing credentials fail closed. In-memory SQLite proves
the generated lifecycle; it is not an enterprise deployment configuration.

`add module` and `generate endpoint` operate on generated projects identified by
`.apikit-project.json`. They validate identifiers, method/route collisions,
registered modules and unique source markers before modification. Generation
rejects traversal, symlinks, unsupported paths and existing new-file destinations;
concurrent generators are serialized. Existing hand edits outside registration
markers are preserved. `--path` selects a project explicitly.

A newly generated endpoint returns **501 `not_implemented`** until domain code is
written, while its declared success remains 200. The normal test therefore fails
visibly; scaffolding cannot manufacture a passing business operation. Implement
the handler and positive/negative fixtures, then run the existing tests. Public
versus authenticated access must be supplied explicitly. SDK generation and
contract compatibility are separate commands/workstreams, not aliases for this
source generator.

## Build and development server

```sh
apikit build --json
apikit build --locked --release --json
apikit --bin catalog dev -- --addr 127.0.0.1:8080
apikit dev --once --run-timeout-ms 15000 --json -- --addr 127.0.0.1:8080
```

Both commands use the existing bounded Cargo artifact parser. `build` emits the
exact `executable`, Cargo `profile` (`dev` or `release`) and `executed: false`.
No binary executes on build failure. Shared Cargo flags are `--locked`,
`--offline`, `--release`, repeatable `--features CSV` and `--no-default-features`.
Run from the project/workspace root; use the launcher's existing `--bin APP`
selection when more than one binary exists.

`dev` builds and runs only embedded `serve`; the supported passthrough is
`-- --addr IP:PORT`. It uses the same bounded content snapshots and debounce
mechanism as `watch`, with defaults of 500/250 ms. It stops and reaps the old
direct server child before replacement, discards builds superseded by edits and
never serves a stale artifact after a failed build. Continuous mode waits for a
new edit after compilation failure. `--once` serves one build without reload;
it does not turn a server spawn into a test result.

Machine output is NDJSON. `building`, `started`, `restarting` and `superseded`
are non-success events; `started` explicitly says `readiness: "not_probed"`.
Application stdout is forwarded to stderr so it cannot pollute this channel.
`--build-timeout-ms` bounds compilation; optional `--run-timeout-ms` bounds each
server session and exits 3 after owned cleanup. `--shutdown-timeout-ms` supplies
1..3600000 ms of shutdown grace, default 60000 ms. The default covers the combined
server/request drain, task and resource budgets in `LifecycleConfig`; select a
larger explicit value for longer application budgets. Unix requests SIGTERM and
keeps stdout draining during cleanup. Exceeding this grace forces and reaps the
child, reports `dev_cleanup_deadline_exceeded` (3), and prevents replacement;
a nonzero or signal exit also fails cleanup instead of authorizing a restart.
A successful Unix restart reports `cleanup: "graceful"`.

Windows retains portable forced termination and reap, reports `cleanup: "forced"`
on restart, and cannot certify graceful adapter cleanup. Requested shutdown after
forced cleanup exits 2 rather than claiming clean success; a session deadline
still exits 3. Normal requested graceful shutdown can complete with 0. Neither
path provides transaction rollback or containment of arbitrary descendant
processes. Watch reuses the existing conservative selector and retains report v1; full-suite fallback still applies to shared, deleted or uncertain changes.

## Named read-only live targets

Create an operator-reviewed configuration such as `apikit.targets.json`:

```json
{
  "target_version": 1,
  "targets": {
    "local": {
      "base_url": "http://127.0.0.1:8080/",
      "authorized": true,
      "environment": "development"
    }
  }
}
```

```sh
apikit test GET /v1/hello --live local --targets apikit.targets.json --json
apikit test --case hello.read --live local --targets apikit.targets.json --json
apikit test GET /v1/private --live local --targets apikit.targets.json --header-secret x-api-key=env:APIKIT_API_KEY --json
```

Only `test` accepts `--live NAME --targets FILE`. The target must exist, have
`authorized: true` and explicitly name `development`, `test` or `production`.
Configuration is an operator assertion, not independent ownership verification.
At most 64 targets are accepted in the bounded, strict version-1 document.
HTTPS uses normal certificate verification and is required for `production`.
Plain HTTP is limited to literal loopback addresses in explicit `development` or
`test` targets, not arbitrary hostnames. URLs cannot contain credentials,
query strings or fragments. A base path such as `/api/` is a fixed prefix;
request `/items` is sent to `/api/items`. Origin/prefix escapes and ambiguous
path separators/traversal are rejected.

GET, HEAD and OPTIONS are the only permitted live methods. `--allow-write` never
unlocks remote writes. Fixture setup/teardown and `--local` cannot combine with
live mode. There are no redirects, ambient proxies, automatic retries or target
discovery. Request/body work uses the existing timeout; response capture is at
most 1 MiB, with at most 128 headers and 64 KiB total header bytes. GET side
effects in an application remain its responsibility.

The same fixture selection, status/header/JSON/schema assertions, redaction and
exit precedence apply. Local application metadata supplies expected contracts;
local resources are never started for a live test. Reports use `mode:
"live_http"`, `isolation: "remote_unverified"` and the target alias, omitting the
raw URL. Live results do not prove that the remote deployment matches every
local contract or that it has isolated resources. Use the real remote credentials;
the runner provides no authentication bypass or remote trace mechanism.

## Shared credential providers

```sh
apikit test GET /private --bearer-secret env:APIKIT_TEST_TOKEN --json
apikit test GET /private --header-secret x-api-key=env:APIKIT_TEST_KEY --json
```

`--header-env` and `--bearer-env` remain compatible aliases through the default
environment provider. A fixture can use `{"secret":"env:APIKIT_TEST_KEY"}` as a
header source, or `{"bearer_secret":"env:APIKIT_TEST_TOKEN"}` specifically for
Authorization. Sensitive literals remain rejected. `SecretRef` identifiers,
provider errors and resolved values are excluded from Debug and diagnostics;
known plaintext credentials are redacted from captured output.

Applications can call `run_with_factory_services(factory, suite, services)` or
the explicit-arguments `_from` variant, with
`RunnerServices::new().with_secret_provider(Arc::new(provider))`. Rust callers use
`run_suite_with_services(factory, suite, options, services)` for typed reports.
The original entry points still install the shared environment provider. This
does not automatically configure native SQL/Redis resource constructors or add a
vault, secret cache or rotation worker. The synchronous low-level
`RequestSpec::prepare` remains a compatibility API; actual CLI execution uses
the bounded asynchronous provider path.

## Fixture setup and teardown phases

Optional `setup` and `teardown` arrays add request phases inside one existing
factory-owned case:

```json
{
  "id": "items.read-seeded",
  "setup": [{"request": {"method": "POST", "path": "/items", "body": {"id": 7}}, "expected": 201}],
  "request": {"method": "GET", "path": "/items/7"},
  "expected": 200,
  "checks": {"json": {"/id": 7}},
  "teardown": [{"request": {"method": "DELETE", "path": "/items/7"}, "expected": 204}]
}
```

Each phase accepts at most 16 steps, using `request`, `expected` and optional
`checks`. Rust registration uses `FixtureStep::new`. The selected runnable suite
is fully preflighted, including all step schemas and secrets, before any
resources or requests start. Prepared bodies and headers are capped at 16 MiB
for the selected suite. Narrow the selected cases when this bound is exceeded.
Credential resolution shares one absolute `--timeout-ms` preflight budget;
each request/step then has its own bounded transport operation.

Steps require a per-case factory, isolated-resource attestation and
`--allow-write`, even when their methods are read-only. Shared `run(Api)` and
live mode reject phases. After startup, setup runs in order; a failure marks
later setup steps skipped and prevents the main request. Every teardown step is
still attempted after setup/main failure, and managed-resource shutdown follows.
Resource startup failure cannot execute HTTP teardown because no router exists.
Cancellation/process loss relies on disposable Resource cleanup, not guaranteed
execution of HTTP teardown steps or rollback of committed effects.

Reports add per-phase `setup`/`teardown` results, stable `error_code` and an
actionable `hint`. Setup/teardown failures are lifecycle errors (exit 3), while
their assertion evidence remains visible in `assertion_failed`. Main assertion
and resource-shutdown errors are retained together. Human summaries include
failed phase details. Fixture/report version 1 and existing JSON remain valid;
exhaustive Rust literals for the public fixture/report structs may need the new
fields in this pre-alpha release, so prefer constructors.

## Explicit SQLx migration commands

Enable `migrate-sqlite`, `migrate-postgres` or `migrate-mysql` on the application's
`apikit-cli` dependency. These only enable the existing facade driver and
`sql-migrate` features. The standalone launcher delegates to that embedded app;
enabling a driver on the launcher alone cannot configure another executable.

```json
{
  "migration_version": 1,
  "targets": {
    "local": {
      "driver": "sqlite",
      "database": "env:DATABASE_URL",
      "migrations": "migrations",
      "environment": "development",
      "authorized": true,
      "allow_write": true
    }
  }
}
```

```sh
apikit migrate --config apikit.migrations.json --target local --json
apikit migrate --target local --status --json
apikit migrate --target local --apply --allow-write --confirm-target local --json
```

The default is an offline native SQLx plan: no secret resolution, connection,
ledger creation or applied-state claim. `--status` connects only to inspect the
existing ledger/checksums; it does not create a missing SQLite file or ledger.
`--apply` requires matching target confirmation, explicit CLI/config write
permissions, authorization and a `development` or `test` environment. Production
apply is rejected even when all other acknowledgements are supplied. The target
must be chosen explicitly and DSNs must use SecretProvider references.

Migration paths are relative to the configuration directory. The source is
bounded to 256 regular files, 4 MiB per file and 16 MiB total; symlinks and
out-of-directory components are rejected. SQLx owns migration parsing, checksums,
locking and its ledger. PostgreSQL/MySQL use verified TLS and the facade's
session cleanup; native statement logging is disabled. No down/reset/drop
operation, automatic repair or automatic retry is supplied.

`--timeout-ms` defaults to 60000 and bounds secret resolution, migration loading,
connection and native work under the existing operation budget. Pool cleanup
has a separate five-second grace. A failed/interrupted apply reports an
unconfirmed outcome: inspect the native ledger before deciding what to do next.
This command is not a production deploy coordinator or rollback guarantee.

## Integration with contracts and lifecycle (PRs #13–#15)

The launcher preserves `contract snapshot`, `contract breaking` and `contract sdk`
alongside generation/build/dev/migration commands. Generated minimal, SQL and
enterprise projects execute the same current checkout's embedded contract
command; CI snapshots their actual route registries through the launcher and
checks them again through the emitted application. The independent Contract and
SDK workflow compiles generated Rust/TypeScript clients and exercises the owned
quickstart API from the combined revision.

`tests/lifecycle_integration.rs` checks both in-process and loopback fixtures with
a pending response body, automatic resource repair, a supervised health poller
and an application task. EOF or body timeout precedes fixture teardown; task and
poller shutdown precede resource stop. A body timeout remains a runtime failure
even when teardown succeeds. Named live mode still starts no local resources,
and migrations keep their separate explicit operation budget and write gates.

## Discovery and actionable diagnostics (ADR 0021)

```sh
target/debug/quickstart discover --json
target/debug/quickstart discover --fixtures examples/quickstart/fixtures/test-suite.json --json
target/debug/quickstart check --fixtures examples/quickstart/fixtures/test-suite.json --json
```

`inventory_version: 1` describes endpoint contracts/header declarations, resource
DAG/budgets, actual compiled facade/CLI features, resolved request/traffic policies,
OpenAPI schema locations and the existing runner's complete case inventory.
Runtime feature installation is separate from compilation. `executed: false`
never claims test success. No resources are started or secrets resolved; factory
construction must itself remain free of I/O. Request/fixture values are omitted.
The inventory includes registered cases and the same smoke gap filling as `test`.

`check` and `doctor` add `diagnostics` entries with stable `AK_*` codes, a safe
message, contract path and remediation. Known route/resource/fixture subjects
are included without raw backend error strings. Existing v1 `error_code`, `hint`,
exit precedence and resource evidence keep their meaning; compound cleanup
failures retain their evidence. `check` also validates typed header schemas
through the same offline schema compiler. See [AGENT-GUIDE](AGENT-GUIDE.md).

The [PostgreSQL fixture helper](SQL-FIXTURES.md) supplies owner/setup resources
for the existing factory runner. Caller ownership attestation, loopback pool,
new scopes, native transaction and commit-fenced cleanup are explicit. Existing
SQLite in-memory factories remain available; external service disposal and
uncertain production idempotency evidence are never automatically cleared.

`apikit bench` runs the existing Linux harness with prebuilt owned fixtures;
`apikit bench --help` and [PERFORMANCE](PERFORMANCE.md) describe actual flags,
new-output ownership, plan mode and deadline behavior. It does not introduce a
second test runner or execute against remote production targets.

## Optional realtime exchanges (ADR 0022)

Enable CLI `websocket` and/or `sse` to bind typed RealtimeExchange assertions
through RunnerServices or the optional fixture-document `exchanges` map.
The existing runner owns setup/main/teardown, credentials, per-case resources,
reports and cleanup. Exchanges require --local and a per-case factory; all WS
exchanges additionally require --allow-write and genuine application isolation.
Live and in-process modes reject exchanges before setup. Actual native handshake
and bounded messages are checked without payloads in reports. Existing public
fixture structs and report v1 remain compatible. See [the complete example and
JSON shape](REALTIME.md#executable-example-and-cli-tests).

A successful realtime route fixture (including generated smoke) without an explicit exchange is reported as skipped with `realtime_exchange_required`, an actionable hint, and incomplete exit code 2 before credentials or resources start. Negative handshake HTTP fixtures still exercise the normal middleware path.

## Optional background jobs (ADR 0024)

Enable CLI `jobs` to discover and test jobs from the same application registry.
`jobs list` is static; top-level `discover` includes the same contracts. `jobs
test NAME --input FILE` selects one actual registered handler and submits it
through the existing supervised runtime. The factory entry point, an application
choosing disposable resources before `.isolated_test_environment(true)`, and
`--allow-write` are all required, including for expected failures. Every command
owns its resource startup and shutdown; a job status alone is not a result
assertion.

`--expect-state` defaults to `succeeded`; explicit `failed`, `timed-out`,
`cancelled` and `panicked` support negative cases. `--assert-json POINTER=JSON`
compares the successful typed result through the existing JSON assertion parser.
`--timeout-ms` bounds observation to 1..=60,000 ms, requests cancellation on
expiry and still awaits application cleanup. Assertion failures exit 1;
missing authorization/isolation, unknown definition or invalid bounded input
exit 2; runtime/result/startup/cleanup failures exit 3. A cleanup failure retains
prior assertion evidence. Reports contain safe metadata and assertion outcomes,
never the job input or result payload.

`jobs status --report FILE` decodes a saved version-1 `jobs.test` report and
emits `source: "saved_report"`, `live: false`, `executed: false`. Arbitrary extra
saved payload fields are not forwarded. Without `--report`, it exits 2 instead
of inventing a live queue for a new process. The owner can inspect current state
through `RunningApi::jobs()`; cross-process administration is outside this
volatile first version. The [complete example and commands](JOBS.md) exercise
both typed direct submission and the embedded CLI.

## Events and webhook integration (ADR 0025)

`discover --json` adds `events` and `webhooks` to the same inventory v1. Events
come from the bus actually attached by `Api::events`; webhook declarations come
from `Api::webhook` with a sender/verifier contract or an explicitly prepared
outbound declaration. Registration is static: no consumer starts, secret
resolves, message publishes or HTTP request runs during discovery/check.
Webhook declarations omit paths, origins, tenant values and key references.
`doctor` keeps its existing resource-health meaning; it is not a delivery test.

The [events example](../examples/quickstart/examples/events_webhooks.rs) runs
through the existing `run_with_factory` fixture path. A fresh bus and resource
set are created per case. `orders.admitted` checks acceptance; `orders.handled`
publishes in setup and separately observes the real consumer result. The latter
is the processing assertion. Invalid domain input is exercised through the
ordinary extractor and managed error response.

```sh
cargo build --locked -p quickstart --features events-webhooks --examples
target/debug/examples/events_webhooks discover --json
target/debug/examples/events_webhooks check --json
target/debug/examples/events_webhooks test --case orders.handled --allow-write --json
target/debug/examples/events_webhooks test --all --local --allow-write --json
target/debug/examples/webhook_delivery
```

The standalone `webhook_delivery` example contacts only its owned loopback
receiver and uses the real managed HTTP client, signature verifier and bounded
deduplication state. It complements the CLI fixture test; it does not add a
runner, a remote delivery command or permission to send to production endpoints.

Existing write opt-in, true factory isolation, bounded setup/main/teardown,
report v1, nonzero failure/skip exits and cleanup evidence remain authoritative.
`AK_EVENT_CONFIGURATION`, `AK_EVENT_TASK_CAPACITY` and `AK_WEBHOOK_CONTRACT`
provide corrective configuration guidance. Event workers share the configured
application TaskSupervisor capacity with polling and other tasks. Details,
outcome definitions and retry/replay limits are in [EVENTS-WEBHOOKS](EVENTS-WEBHOOKS.md).

## Transactional outbox (ADR 0026)

Enable CLI `outbox` alongside the facade's storage feature. `outbox list` and
`discover` report static configuration; registration does not read storage.
`outbox status --limit N --timeout-ms M --json` builds the registered resources,
reads a bounded metadata snapshot and always awaits application shutdown.
Build creates an inert outbox handle, so this command, `doctor` and health
checks do not claim or deliver existing records. Only explicit application
activation through `RunningApi::start_outbox` or `AppState::start_outbox` starts
workers.

Status accepts a limit of 1..=256 and an observation timeout of 1..=60,000 ms;
existing resource startup/shutdown deadlines remain separate. No free DSN,
automatic migration, event payload, tenant identity or raw backend error is
accepted/emitted. The v1 report carries `source: "registered_store"`,
`snapshot: true`, `live: true`, `complete_inventory: false`, `executed: false`
and `delivery_started: false`. `live` describes the storage read during this
invocation, not a continuous monitor. Failed reads and cleanup exit 3; missing
configuration or invalid bounds exit 2; invalid static application contract
exits 1. A cleanup failure preserves a successfully observed snapshot.

The existing fixture runner remains the test mechanism for real PostgreSQL
transactions and destination acknowledgement. Disposable-resource selection,
factory isolation and `--allow-write` remain required for writes. Assertions
must distinguish committed row state, local queue admission, actual handler
completion and receiver acknowledgement. A status-only query does not establish
business correctness or crash recovery. [Usage and delivery contract](OUTBOX.md).
