# CLI and API test runner

The CLI executes the application's real Axum router, middleware and selected resources.
It reports evidence about the requested cases; an HTTP 200 alone does not prove business correctness.
The runner consumes the integrated Core and HTTP contracts through the same public facade.
Individual PR CI and combined-branch CI are recorded separately in [VERIFICATION.md](../VERIFICATION.md); local Cargo execution is not claimed by the integration session.

## Fast endpoint feedback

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
| `check --json` | Static application and registered response-check/schema validation; no secret resolution or resource startup |
| `call METHOD PATH` | Actual status, request ID, duration and bounded/redacted response body; non-2xx exits 1 |
| `test METHOD PATH` | Inferred success status or explicit `--expect`, plus response assertions; expected 4xx/5xx may pass |
| `trace METHOD PATH` | Actual in-process capture stages; no response body or invented database timings |
| `doctor --json`, `health --json` | Start, probe once, shut down; unprobed resources are incomplete, not verified healthy |
| `test --list --json` | Fixture inventory with `executed: false`; listing successfully is not a passing test run |

`call` and `test` accept `--local`: real HTTP/1 over a newly bound `127.0.0.1` port.
The CLI owns one connection and its handler/body future, disables redirects/proxies/keep-alive, and joins cleanup before normal return.
The connection retains an application lease until its handler/body future is dropped, including asynchronous abort, so resource shutdown cannot race active loopback work. Explicit normal cleanup still reports failures. These guarantees need a live Tokio runtime and cooperative async code.
In-process mode needs no listening socket. `trace --local` is rejected because remote stage capture is not implemented.
Absolute URLs and external live targets are unsupported.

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
There is no file interpolation, shell evaluation, recursive environment expansion or remote secret lookup.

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

Registered `Contract.response_schema` retains legacy success-only behavior. New status/media alternatives are selected by expected status and the actual response Content-Type (without parameters); JSON and UTF-8 text/plain are decoded and validated. Unrecognized media decoders fail explicitly. HEAD omits automatic body checks. Negative statuses never inherit a success schema.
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
It always reruns the full suite, builds first and launches only the exact successful Cargo artifact.
One child runs at a time. Source changes during a cycle discard its buffered result before a debounced rerun; obsolete green results are not published.
Continuous JSON output is NDJSON: a non-success pending event and completed application reports carrying `watch.cycle` and the full-suite fallback reason.
`--once` produces one report and returns its exit code; a superseded cycle exits 2. This includes the first creation of `Cargo.lock`; rerun to obtain a current result.
Build failure reports 3 without running a stale binary; continuous watch waits for a new change, while `--once` exits 3.
Timing flags are `--poll-ms` (500; 50..60000), `--debounce-ms` (250; 0..60000), `--build-timeout-ms` (600000) and `--run-timeout-ms` (120000); the last two accept 1..3600000.
Timeout/interruption stops watch with exit 3; forced process termination is not resource rollback.
On interruption the direct child has a five-second grace period for its own signal cleanup, followed by kill/reap if needed; arbitrary descendant processes are not contained.
Polling hashes regular files under the current directory, ignores `.git`, `target`, `node_modules`, `.venv` and explicit `CARGO_TARGET_DIR`, and rejects unsupported/symlinked paths.
Limits are 20000 entries, 4 MiB/file, 64 MiB/scan and depth 32; scan failures are errors, never partial-success watches.
Redirect watch reports outside the watched directory to avoid output-triggered reruns. Custom Cargo target directories configured only in Cargo configuration are not automatically excluded.
Native file events, dependency-aware watch narrowing, outside-workspace dependencies and arbitrary process-tree cleanup remain future work.

## Integrated and remaining public contracts

Core global startup/cleanup deadlines and cancellation-safe ownership now apply through the facade. The following boundaries remain explicit:

| Owner | Needed public contract | Current CLI boundary |
|---|---|---|
| HTTP routing | Shared canonical method/path resolver remains planned | CLI uses static precedence/HEAD fallback and reserves built-in health paths before user capture inference; schema/status inference must remain aligned with Axum |
| Contract registry | Response schemas indexed by status and media type | One success schema exists; error fixtures provide their own schema explicitly |
| Core/facade lifecycle | Core global budgets and cleanup owner are integrated; public facade budget/recovery controls remain absent | CLI explicitly awaits shutdown; cancelled callers retain cleanup ownership. Loopback handler drop precedes resource stop. There is no total-suite/server-drain deadline or rollback of committed effects |
| Shared configuration | Typed secret references/resolver with redacted Debug/error contracts | CLI currently resolves only named environment variables and redacts its own output |

Async setup/teardown beyond managed resources, transactional fixture adapters, property/fault generation, external live testing and a stable remote-trace protocol are not implemented.
