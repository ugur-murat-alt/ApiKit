# APIKit application development for people and agents

Start with the compiled application's inventory. APIKit's own source does not
need to be indexed before adding an endpoint. APIKit supplies shared API
infrastructure; domain rules and business verification belong to the application.
This guide describes implemented commands in the first-release candidate.
The approved release version is 1.0.0-beta; wider roadmap targets remain open.
Code examples use the Cargo aliases `apikit = { package = "apikit-rs", version = "1.0.0-beta" }`
and `apikit-cli = { package = "apikit-rs-cli", version = "1.0.0-beta" }`.

## Start with the context needed for this task

On an already built application, request the relevant inventory sections:

```sh
target/debug/quickstart discover --section endpoints,policies,tests --json
target/debug/quickstart discover --section resources,features --json
target/debug/quickstart discover --section guides --json
target/debug/quickstart check --json
target/debug/quickstart test --case products.missing --json
```

`--section` accepts comma-separated values and can be repeated. Omit it for the
complete compatible inventory. Selected JSON includes `selection`, with
`complete_inventory: false`; omission of a field is not evidence that a feature
is absent. The entire application and fixture suite are still validated before
projection. Selecting `schemas` includes its exact `openapi` document, so schema
pointers and references keep their original meaning. No section starts resources
or resolves credentials. This reduces returned context, not validation coverage.

Use `guides` for the public-document path and related facade/CLI feature names.
These are capability references, not enabled defaults: choose only the needed
features and inspect their actual compiled/registered state. Read the indicated
guide and the application's own route/resource code; a whole-framework scan is
not a prerequisite. Add a fixture with a domain assertion, run `check`, then the
selected case and any affected contract/negative cases. A 200 response alone
does not prove the domain behavior. The [module audit](ERGONOMICS-AUDIT.md)
records the remaining explicit responsibilities across all current modules.

Generated minimal, SQL and enterprise projects include a local `AGENTS.md`
with this workflow, their own build commands and profile-specific boundaries.
`new` still selects exactly one explicit profile; optional jobs, transports,
outbox, storage and plugins are not activated by choosing an unrelated profile.

For actions that answer on a WebSocket or on more than one transport, define
[typed operations](OPERATIONS.md) and call or test them by name. To push events to
many connections, follow a feed from such an operation ([live streams](LIVE.md))
instead of writing a queue per connection. When names are not known in advance or
replies and events must keep one order, use a
[relay](OPERATIONS.md#answer-calls-yourself-in-one-order), and a
[log](LIVE.md#events-you-distribute-yourself) instead of a ring buffer of your own for
clients that return. A browser proves who it is in its
[first message](OPERATIONS.md#sign-in-with-the-first-message). An authenticator
can limit attempts by [address](AUTHENTICATION.md#where-a-caller-comes-from) and
tell a caller [how long to wait](AUTHENTICATION.md#turn-a-caller-away-with-a-reason);
never read forwarding headers yourself. A server on `127.0.0.1` or a private
address lists its [names](AUTHENTICATION.md#which-names-a-server-answers-for), or
any web page can reach it. A program with pages or a server of its own accepts
through [`running.listener(..)`](OPERATIONS.md#inside-another-program). A handler that
gives out a file returns a [`FileReply`](FILES.md); do not read it into memory or
parse `Range` yourself. The same guide has web interfaces (`Api::folder`) and
addresses for `<img>` (`Api::read_links`); large files come in with
[`Api::uploads`](UPLOADS.md). Where others decided the form of errors, such as OAuth or
S3, use [`OwnError` and `ErrorFormat`](ERRORS.md). When access is
taken away, `state.connections().end_where(..)` ends what is
[open](REALTIME.md#verified-identity-and-message-authorization); an operation that
ends its own caller's connection, such as a sign-out, uses
[`call.end_connection(..)`](OPERATIONS.md#end-the-callers-own-connection). Before a
release run `preflight --json`: it combines every check and names a remedy and a
retry for each problem ([guide](CLI-RUNNER.md#before-a-release-preflight)).

Code outside a handler, such as a socket of your own, a timer or a command, gets the
`AppState` from `running.state()`. With it a program also
[begins and lists uploads](UPLOADS.md#from-the-program-itself) itself.

## Managed request data

For a handler or endpoint macro, import `apikit::FromScope` (also in the
prelude). A dependency call normally needs just this argument:

```rust
FromScope(operation): FromScope<apikit::core::OperationContext>
```

The same parts extractor projects `RequestContext`, `RequestCancellation`
and `TraceContext`. A raw handler can call
`FromScope::<RequestContext>::from_extensions(request.extensions())`.
A missing scope returns `None` there and rejects typed extraction. Never create
a fresh deadline as a fallback. Keep using `axum::Extension` for verified
`PrincipalContext` and application extensions.

Pre-alpha migration from #52: replace both occurrences of `Extension` in
each managed parameter pattern and type with `FromScope`. Old Axum extractor
signatures may compile but will reject requests at runtime. Trusted middleware
can still provide an incoming parent deadline or cancellation extension.
A nested dispatch inherits the earlier deadline and links a new cancellation
child to the existing scope. The parent never becomes the outgoing request ID.

## Reuse typed registration and fixtures

Typed endpoint macros can now keep their inferred contracts and headers while
sharing the existing policy:

```rust
let policy = RoutePolicy::new().limits(RequestLimits::new().concurrency(8));
let api = routes_with_policy!(Api::new("Catalog"), &policy, list, get);
```

Each endpoint still declares its own access and named profile. The same
authorization, restrictive-limit and header validation runs; `routes!`,
`endpoint_module::register(api)` and the manual builder remain available.
See [typed endpoints](ENDPOINT-MACROS.md) and [composition](COMPOSITION.md).

The existing fixture structs also support fluent construction without mutable
maps or intermediate fixture variables:

```rust
use apikit_cli::{RequestSpec, TestFixture, TestSuite};
use serde_json::json;

let suite = TestSuite::new().case(
    TestFixture::new("products.missing", RequestSpec::new("GET", "/v1/products/0"), 404)
        .assert_json("/status", json!(404))
        .depends_on("src/products.rs"),
);
```

`RequestSpec::json_body`, `raw_body`, `header` and `bearer_env` describe inputs;
`ResponseChecks` provides `json`, `header`, `schema` and `max_ms` assertions.
`TestFixture::setup`/`teardown` accept ordinary `FixtureStep` values and keep the
same bounded phase owner. Methods do not resolve secrets or attest isolation.
Conflicting JSON/raw bodies, literal sensitive headers and invalid assertions
are still rejected. `.checks(...)` replaces checks; `.assert_json(...)` and
`.assert_header(...)` add to them. Repeating an exact map key replaces its value,
as with the original public maps. Dependency hints do not by themselves declare
a complete change map. Write cases still require disposable resources and
`--allow-write`; skipped/failed cases and cleanup failures remain non-green.

For a reusable downstream integration, enable `plugins` and follow the
[static plugin guide](PLUGINS.md). Implement `Plugin`, declare compatibility
and capabilities, register dependencies first and contribute through typed
`PluginRegistrar` methods. The [external consumer](../examples/external-plugins/README.md)
packages a real resource-backed catalog and optional native cache; its CLI
uses the same commands below. Plugin manifests are public metadata, not
permissions or health evidence.

For a protobuf service, enable the optional `grpc` feature and start with the
[gRPC guide](GRPC.md) and [shared REST/gRPC example](../examples/quickstart/examples/grpc.rs).
`discover --json` includes registered protobuf service/method contracts;
`contract protobuf --out FILE --json` exports their descriptor set without
resource I/O. Native `tonic-prost-build` supplies Rust client/server generation.
Real gRPC fixture calls use the existing `test --local --allow-write` flow.
All RPC methods require the write/isolation acknowledgements because HTTP POST
does not declare domain repeatability or safety.

For tenant file management, enable `object-storage-s3` and use the
[object-storage guide](OBJECT-STORAGE.md) and
[streaming file API](../examples/quickstart/examples/object_storage.rs).
`discover --json` reports the compiled storage features, resource DAG and
protected route/fixture contracts without resolving storage credentials.
Use the existing typed ResourceKey and request OperationContext; callers must
pass a verified tenant principal. S3 presigned access is GET-only. The dedicated
disposable-service runner owns its loopback server and requires write opt-in;
static discovery and unprobed startup are not backend verification.

## Post-PR-38 public APIs for repeated consumer work

The [ADR 0033](adr/0033-consumer-cost-and-productivity-experiments.md) additions build on main
`88d72022b2ab9764522ee0535f8651936162c27e`. Existing macro, builder and native
entry points remain supported. Choose the relevant helper before creating an
application-owned duplicate:

| Repeated work | Public API | Boundary to keep explicit |
|---|---|---|
| Recreating a contract to add a query/body schema | `endpoint.map_contract(|contract| contract.query(schema))` or `.request_json(schema)` within that closure | Extend the supplied contract to retain its metadata; handler behavior, access, policy and typed headers stay explicit. No optional feature is needed for manual JSON schemas; typed schema generation uses `macros`. |
| Mapping the installed operation's cancellation/deadline in each HTTP handler | `operation.run(future).await?` with `ApiResult` | `core::OperationError` maps to the existing safe request categories. Map the future's inner domain error separately; retain the original context and do not create a new standalone budget. |
| Repeating SQL infrastructure/unknown-outcome matches | `error.into_api_error(map_domain)` on `TransactionError<E>` | Requires an enabled SQL driver. Only a confirmed `Body(E)` invokes the domain callback; SQL failures and unknown commit/rollback remain separate. Native matches and custom mappings remain available. |
| Supplying the same Redis name in a constructor and dependency edge | `RedisCoordinationResource::new(...).acknowledge_noeviction().into_spec(&key)` | Requires `cache-redis` and `traffic`; register the native Redis resource separately. Review the noeviction deployment explicitly. Spec construction starts no I/O. |

The [composition guide](COMPOSITION.md#post-pr-38-consumer-composition-adr-0033)
contains self-contained builder examples. [Data/cache](DATA-CACHE.md#http-error-bridges-after-pr-38-adr-0033)
lists the exact SQL categories, including the separate migration-uncertainty
response. The SQLite reference drops its local `operation_unavailable` mapper
in favor of the existing runtime request categories; that adoption does not
change the error policy of other existing applications.

These HTTP mappings do not replace native Tonic statuses, job retry decisions,
event delivery results or outbox acknowledgements. Follow each module's guide
and keep its existing task/resource owner. A shorter source file or smaller
discovery response does not measure development time or model token consumption;
use the independent trial requirements in [DEVELOPER-PRODUCTIVITY](DEVELOPER-PRODUCTIVITY.md).

## Discover, check, change, verify

Build once with the existing launcher or Cargo, then reuse the emitted binary:

```sh
cargo build --locked -p quickstart
target/debug/quickstart discover --json
target/debug/quickstart check --json
target/debug/quickstart test --list --json
target/debug/quickstart test --case products.missing --json
target/debug/quickstart test --all --allow-write --json
```

For another application, use its binary; the installed launcher forwards
`apikit --bin APP discover --json` through the exact Cargo-built artifact. Launching
through Cargo on every small test is unnecessary. The discovery command performs
static metadata validation, never resource startup, secret resolution or requests.
The app factory must itself remain free of I/O, as for all existing static commands.

| Inventory field | What to use it for |
|---|---|
| `inventory_version` | Discovery schema version, currently 1; distinct from CLI `report_version: 1` |
| `endpoints` | Registered methods, route patterns, access, operation IDs, contracts and typed request-header declarations |
| `resources`, `resource_start_order` | Names, dependency DAG, required/optional state and lifecycle budgets; no adapter settings/DSNs |
| `jobs` | Typed registered job definitions and explicit policies when installed; no payloads, results or execution evidence |
| `events` | Installed local bus and its actual registered event names/versions, handlers and bounded delivery policies; null when absent |
| `webhooks` | Explicit static sender/verifier declarations, format and limits; no destination URL/path, tenant, keys or delivery probe |
| `outbox` | Installed storage resource, named destinations, bounded dispatch policy and explicit activation contract; null when absent, no payloads or delivery evidence |
| `plugins`, `plugin_interface_version` | When `plugins` is compiled: successfully registered static plugin manifests and interface version 1; identity, versions, capabilities and prerequisites, never runtime configuration or health proof |
| `features` | All actual facade Cargo features and their `compiled` state; compilation alone does not mean runtime activation |
| `runtime_configuration` | Installed authentication, CORS, metrics, schema validation, polling and isolation attestation |
| `policies` | Application/profile/endpoint limits resolved by the real policy resolver; all applicable capacity scopes remain active; traffic rules when compiled |
| `schemas`, `openapi` | Schemas with JSON Pointers into this exact OpenAPI document, including header/query/body/response definitions and components |
| `tests` | The existing runner's full fixture/smoke inventory, expected statuses, disabled cases, dependencies, setup/teardown counts, write requirement and isolation mode |
| `cli` | Embedded commands from the actual Clap parser, CLI driver features and report version |
| `guides` | Public-document paths and related facade/CLI feature names for currently implemented capabilities; not activation or health evidence |

Runtime credentials, header values, fixture bodies, concrete request identifiers,
query values and assertion payloads are excluded. Schemas are declared public
contract metadata: do not put secrets into their examples/defaults. `executed:
false` means no test or dependency health was verified. `discover --fixtures
FILE --json` includes a versioned fixture file through the same inventory merge
rules as `test`; duplicate/invalid cases fail instead of being silently ignored.

To add functionality, first find a route with the required access, resources and
feature usage. Follow its public builder or macro pattern. Use
`apikit generate endpoint ...` for scaffold support, then implement the generated
501 handler and add domain assertions. Do not invent an API from a roadmap item.
Search a focused guide only when inventory metadata does not explain the needed
behavior.

## Fix diagnostics without weakening contracts

`check --json` and `doctor --json` add `diagnostics` while retaining existing v1
fields and exit semantics. Each entry has `code`, `message`, `contract` and
`remediation`; `subject` identifies a registered route/resource/fixture when
available. Arbitrary driver/configuration error strings are not reflected.
The legacy top-level `error_code` and `hint` keep their meanings.

| Code family / example | Required action |
|---|---|
| `AK_POLICY_MISSING`, `AK_POLICY_ACCESS`, `AK_POLICY_LIMIT` | Correct registration/access or tighten invalid budgets; preserve authorization |
| `AK_AUTH_PROVIDER`, `AK_AUTH_CONTRACT` | Install the correct verifier and align runtime security declarations |
| `AK_CREDENTIAL_UNUSABLE`, `AK_CREDENTIAL_UNAVAILABLE` | Correct or provide the configured secret; the code is not the cause |
| `AK_RESOURCE_DUPLICATE`, `AK_RESOURCE_DEPENDENCY`, `AK_RESOURCE_CYCLE` | Correct the existing resource DAG |
| `AK_HEADER_CONTRACT`, `AK_CONTRACT_INVALID`, `AK_SCHEMA_UNSUPPORTED` | Correct the declared contract or unsupported schema shape |
| `AK_FIXTURE_INVALID`, `AK_FIXTURE_ROUTE` | Correct fixture version/IDs/checks or the concrete route selection |
| `AK_EVENT_CONFIGURATION`, `AK_EVENT_TASK_CAPACITY` | Use a fresh valid bus for each app instance, correct typed handler registration and fit workers plus health polling into the shared task budget |
| `AK_WEBHOOK_CONTRACT` | Correct invalid or duplicate static webhook declarations; names must be unique per direction |
| `AK_OUTBOX_CONFIGURATION` | Register the typed storage resource and destinations; keep worker/batch/deadline bounds valid and apply migrations explicitly |
| `AK_OUTBOX_NOT_CONFIGURED`, `AK_OUTBOX_STATUS_UNAVAILABLE` | Select the application's registered store and inspect storage/migration availability; status does not accept arbitrary DSNs or dispatch work |
| `AK_PLUGIN_IDENTITY`, `AK_PLUGIN_VERSION`, `AK_PLUGIN_INTERFACE` | Correct bounded public metadata and supported plugin/APIKit/interface versions |
| `AK_PLUGIN_DEPENDENCY`, `AK_PLUGIN_FEATURE` | Register compatible prerequisite plugins first and explicitly enable required facade features |
| `AK_PLUGIN_CAPABILITY`, `AK_PLUGIN_DUPLICATE`, `AK_PLUGIN_REGISTRATION`, `AK_PLUGIN_CAPACITY` | Correct contributions, ownership conflicts or registration bounds; reconstruct the application after a latched failure |
| `AK_HEALTH_UNPROBED` | Add a real adapter health probe; startup alone remains incomplete, exit 2 |
| `AK_RESOURCE_START`, `AK_HEALTH_UNHEALTHY`, `AK_HEALTH_TIMEOUT` | Investigate the owned dependency and redacted logs |
| `AK_CLEANUP_FAILED` | Confirm bounded cleanup before reusing disposable infrastructure; timeout is not rollback |

Use `check --fixtures FILE --json` to validate an added fixture file offline.
Use `doctor` only when starting and probing the configured resources is intended.
Failed startup and failed cleanup are reported together. A skipped test, unprobed
resource or partial execution never becomes business-rule proof.

Plugin-enabled `check` includes registered plugin metadata. `doctor`/`health`
report `plugin_health_basis: "resource_reports"` with that same metadata and
the existing resource probes. They do not start a separate plugin lifecycle
or turn registration into a healthy result. Plugin dependencies establish
registration compatibility; resource lifetime dependencies still need explicit
`ResourceSpec` edges. Static Rust callbacks and app factories must remain
free of I/O themselves.

## Typed inputs and generated clients

Implement `HeaderSpec` for a small application value, then use
`RequestHeader<H>` or `OptionalRequestHeader<H>`. `#[endpoint]` registers these
extractors; builder routes add `.request_header::<H>(method, path)` or
`.optional_request_header::<H>(method, path)` after the route. Registration lives
on the same private route entry as its policy, preserving the existing public
`Contract` and `Endpoint` struct shapes.

The parser is synchronous, bounded and side-effect free. Required absence and
invalid/repeated values are rejected after authorization and before cache/replay
lookup. `MAX_BYTES` bounds input before application parsing; header contents do
not enter framework error text. Authentication and transport-control headers
remain with their existing mechanisms. A schema describes the HTTP string and
the application parser must enforce its domain constraints.

Choose cache and replay identity explicitly: include a representation-dependent
header in `HttpCachePolicy::vary`, or an operation-dependent header in
`IdempotencyPolicy::fingerprint_headers`, before attaching the existing traffic
rule. Typed registration and pre-cache validation do not automatically add
headers to those lists; two valid values can still require different entries.
These are public policy fields, not fluent builder methods; see [TRAFFIC](TRAFFIC.md).

See the real [`ClientLabel`, `ViewMode` and `contract_echo`
example](../examples/quickstart/src/main.rs) and
[runtime regressions](../crates/apikit/tests/request_headers.rs). Both generated
SDK consumers call this operation with typed header arguments and referenced
`CursorToken`/`SortDirection` query definitions. Optional query absence is omitted
on the wire; it is not the string `null`. Compatible finite scalar/enum reference
shapes are exported inline by the existing OpenAPI exporter. Do not patch
snapshots or generated code manually.

```sh
target/debug/quickstart contract snapshot --output contracts/quickstart.openapi.json --check --json
target/debug/quickstart contract sdk --language rust --output generated/rust --json
target/debug/quickstart contract sdk --language typescript --output generated/typescript --json
```

The SDK output directories must be new and their parent must exist. Install the
pinned existing tools described in [CONTRACT-TOOLING](CONTRACT-TOOLING.md).
Generation is followed by compilation and actual API calls in CI; generation
success alone says neither occurred.

## Isolation and fast feedback

Use the existing `run_with_factory` entry point and a fresh disposable scope per
case. SQL fixture resources are described in [SQL-FIXTURES](SQL-FIXTURES.md).
They use native SQLx and ResourceGraph, with a cleanup owner registered before
setup. The PostgreSQL helper requires explicit ownership attestation and an
actual loopback pool, creates only generated scopes, and fences cleanup against
an uncertain setup COMMIT. It does not provide a SQL sandbox, dispose shared
services or delete uncertain production idempotency records.

```sh
apikit --bin quickstart watch -- test --all --allow-write --json
target/debug/quickstart test --all --changed examples/quickstart/src/main.rs --allow-write --json
apikit bench --help
```

The first watch cycle runs all cases. Later cycles pass accumulated content
changes to the same selector; narrowing needs an explicitly complete dependency
map. Deleted, shared, unknown and unsupported paths still select the full suite.
Edits during failed or superseded cycles are retained until successful coverage.
Unchanged-content saves do not cause reruns; changed Rust still uses a fresh
successful Cargo artifact. This is conservative mapping, not compiler dependency
analysis or a guarantee of faster builds.

`bench` delegates to the existing local Linux benchmark harness and its prebuilt
fixtures. See [PERFORMANCE](PERFORMANCE.md) for actual flags, bounded execution
and provenance. Keep benchmark evidence separate from functional tests and do
not infer roadmap performance targets from a successful smoke command.

## Background jobs

Enable `apikit/jobs` and `apikit-cli/jobs`. Start from `discover --json` or
`jobs list --json` to inspect the actual definitions and policies. Define one
typed `Job<Input, Output>`, register its handler with `Jobs`, and attach it using
`Api::jobs`. Submit through the owning running application's job handle. Use the
existing Registry and `JobContext::operation` for resource work; there is no
second scheduler owner to configure. Registration alone starts no business work.

The [jobs guide](JOBS.md) explains queue versus worker limits, same-definition
overlap, immediate/delayed/fixed-delay work, explicit repeatability and volatile
delivery. The [example](../examples/quickstart/examples/jobs.rs) supplies a fresh
in-memory resource and a real summary handler. Build it once:

```sh
cargo build --locked -p quickstart --example jobs --features jobs
target/debug/examples/jobs jobs list --json
target/debug/examples/jobs jobs test rebuild-summary --input job-input.json --allow-write --assert-json /total=10 --json
```

The input file for that assertion is `{"values":[2,3,5]}`. CLI tests require a
factory and genuinely disposable resources before isolation attestation; failed
jobs can still have effects. The same report v1 and nonzero failure conventions
apply. `jobs status --report FILE` reads saved metadata and explicitly reports
`live: false`. A new CLI invocation cannot read another process's volatile queue.
For a live in-process view, use `RunningApi::jobs()` and its bounded snapshot.

## Transactional outbox

Use `apikit/outbox-postgres` for the real PostgreSQL adapter and
`apikit-cli/outbox` for `outbox list` / `outbox status`. Start from
`discover --json`; persist business SQL and `OutboxRecord` using the same
native SQLx transaction. The [outbox guide](OUTBOX.md) documents retry,
deduplication, lease/fencing and unknown outcomes. Do not use a local queue
receipt as a durable delivery acknowledgement.

`Api::build` creates an inert outbox handle. A serving application explicitly
calls `RunningApi::start_outbox`; `doctor`, health and `outbox status` never do
so. `outbox status --limit 50 --json` reads a bounded persisted snapshot from
the registered resource, then shuts down. It accepts no arbitrary connection
string and applies no migration. The status path is an operator capability,
not an authenticated tenant API.

Use existing isolated fixture tests with `--allow-write` for actual business
transaction/receiver assertions. At-least-once conditions, finite exhaustion
and receiver-side durable idempotency must be part of the acceptance case.
The [PostgreSQL example](../examples/quickstart/examples/transactional_outbox.rs)
uses this same lifecycle. Current-candidate verification is separate from
source presence; no exactly-once guarantee is supplied.

## Evidence and limits

For event consumers use `Api::events` and the existing application task owner.
For webhooks use SecretProvider and the managed HTTP/resilience contracts;
`Api::webhook` only registers static discovery metadata. Build-time declarations
do not prove receiver availability or install an inbound route. Follow
[EVENTS-WEBHOOKS](EVENTS-WEBHOOKS.md) and the two executable quickstart examples.
Use the `orders.handled` fixture to verify actual local consumption after
admission. A publish receipt or HTTP 202 alone does not establish that result.
ADR 0025 supplies no native broker adapter or durable scheduler. Transactional
Outbox is the separate ADR 0026 feature described above; jobs retain ADR 0024's
volatile scheduling contract.

The [CI discovery smoke](../scripts/verify-discovery.py) discovers a case and
executes it through the original runner, checks schema provenance and verifies
diagnostic/report compatibility. Existing generated-project CI exercises real
watch cycles. Existing PostgreSQL, Contract/SDK, Orders reference and Performance
workflows exercise the respective code paths. Exact candidate results belong
in [VERIFICATION](../VERIFICATION.md), not inferred from source/test presence.
ADR [0021](adr/0021-developer-agent-discovery.md) records these boundaries.

## E1 managed handler context

For protected handlers that need all three managed extensions, use
`request: AuthenticatedRequest` instead of defining a local extractor.
Read `request.principal`, `request.operation` and `request.trace`; keep
the existing explicit route access and policy, and load/authorize domain
objects explicitly. The same extractor works with `Api::route` and
`#[endpoint]`; it does not infer authorization or renew the budget.
The enterprise consumer adopts it for eight existing protected handlers.
Endpoint macros diagnose a public route using this extractor at compile time.
An explicit builder should mark `Contract::requires_verified_principal()` so
`Api::check` can reject a public/legacy-authorizer-only registration before I/O.
The raw builder cannot inspect arbitrary Axum handler types; an unmarked misuse
continues to return a safe internal error rather than creating a principal.

If a session verifier already loaded application identity, opt in with
`Authenticator::provides_request_context` and return
`VerifiedAuthentication::new(principal).with_context(identity)` from
`authenticate_request`. Read it with `AuthenticatedContext<Identity>` and mark
`requires_authenticated_context()` on explicit builder contracts. The runtime
stores one sealed context and installs it only after authentication, declared
CSRF and authorization succeed. It cannot overwrite the managed deadline,
trace or principal. Ordinary verifiers keep their existing path.

Bind a verifier that needs managed resources with
`Api::authenticator_resource(&KEY, actual_scheme)`; the typed resource graph
and existing lifecycle own its pool and service. Cookie routes must declare
`SecurityScheme::Cookie` and unsafe routes must declare `csrf_header` with a
capable verifier. Authentication precedes CSRF; the runtime also validates the
single bounded header after verification. Merely documenting a header is not
verification.

For login/callback use explicit `redirect()` and `protocol_transition()` contracts.
They retain real 302/303 status and a bounded Location response header. Generic
live scanners reject those transitions; use the isolated real-provider driver.
Use `private_no_store()` for session/private responses including failures.
See the [runnable identity reference](../examples/identity-workflow/README.md),
[frozen acceptance contract](E1-IDENTITY-ACCEPTANCE.md) and
[execution results](E1-IDENTITY-EXECUTION.md).

### Composed verified context and browser OIDC

With `macros`, an endpoint parameter such as
`#[api_context] session: SessionRequest` explicitly declares an application
request-parts context. The custom type must implement
`FromRequestParts<AppState>`; protected access and a verifier-supplied context
are required. Keep body, path, query and header extractors explicit. The marker
performs no authentication/I/O and infers no object permission. Existing typed
JSON/native response tuples still generate their canonical schemas. See the
[identity handlers](../examples/identity-workflow/apikit-app/src/handlers.rs)
for a complete consumer.

Use `auth-oidc-client` for confidential code/refresh provider exchanges and
`auth-oidc` for the existing bearer-verification adapter. Local membership,
session persistence, browser-bound one-time challenges and refresh fencing
remain explicit application responsibilities. The reference's default `cli`
feature supplies discovery/check/SDK commands; `--no-default-features` builds
the same serving application without embedding those development commands.
