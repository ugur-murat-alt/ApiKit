# Contract snapshots and generated clients

The `contract` command family consumes `Api::openapi()` from the same route
registry as the runtime. It does not start resources, read a second API inventory,
compile SDK source itself, or install/download tools. A snapshot is an exported
artifact of the registry, never an independent route definition.

## Protobuf contracts (optional gRPC)

With the `grpc` feature, `contract protobuf --out FILE --json` exports the
registered services' merged `FileDescriptorSet`; `--check` compares the existing
file without writing it. Duplicate file names with different definitions fail
instead of choosing an arbitrary schema. Export and discovery start no
resources and perform no remote reflection. This is a protobuf contract artifact,
not an OpenAPI document or a generated-client execution result.

Rust client/server source generation uses upstream `tonic-prost-build` from the
application's `.proto` files. The [quickstart build](../examples/quickstart/build.rs)
and [gRPC guide](GRPC.md) show optional build dependencies and real generated
client acceptance. APIKit does not translate gRPC into the existing OpenAPI
Generator adapter, infer protobuf compatibility from HTTP snapshots or add a
new compiler. Protobuf wire/schema evolution remains application-owned; reserve
removed field numbers/names and review service/signature changes explicitly.

## Snapshots and compatibility

```sh
# Build the application once, then reuse its executable.
cargo build --locked -p quickstart
mkdir -p contracts
target/debug/quickstart contract snapshot --output contracts/quickstart.openapi.json --json
target/debug/quickstart contract snapshot --output contracts/quickstart.openapi.json --check --json
target/debug/quickstart contract breaking --baseline path/to/base.openapi.json --json
```

Snapshot output sorts object keys recursively, preserves arrays, writes pretty
JSON with a final newline and contains no generation timestamp. `--check` is
strictly read only; missing, malformed or changed snapshots cannot pass. JSON
formatting and object-key order in the committed input are ignored. Normal writes
stage a complete sibling file before replacement; the parent directory must exist.

Breaking-change semantics belong to **oasdiff 1.42.0**. Install that exact version
on PATH, or use `--tool /absolute/path/to/oasdiff`. APIKit invokes
`breaking --fail-on ERR --format json --allow-external-refs=false`. Definite breaks
fail; warnings are visible findings and require review. A version-number change
alone never bypasses this gate. Intentional incompatible changes need a separately
reviewed baseline/release decision; keep existing major routes while introducing
new ones. Baseline input must be a local OpenAPI JSON file, not a URL or YAML.

The CLI adapter accepts only self-contained documents with resolvable local JSON
pointers; external references, identifier scopes and dynamic references are
rejected before tool invocation, conservatively including extension data. This
does not replace the external tool's OpenAPI/schema validation.

Operations of a WebSocket ([OPERATIONS](OPERATIONS.md)) are part of the snapshot
under `x-apikit-operations`. For the comparison each one is presented to oasdiff
as a POST below `/x-apikit-operations/`, so a removed operation or a changed
input is a finding like any other. The events of a [live operation](LIVE.md) are
presented as a GET below the same path.

## TypeScript for typed operations

`contract typescript --output FILE` writes the types of the registered
operations and a client for their WebSocket, without an external tool.
`--check` compares only and exits 1 when the file is outdated; `--types-only`
leaves the client out. See [OPERATIONS](OPERATIONS.md#typescript).

## Rust and TypeScript SDKs

**OpenAPI Generator 7.20.0** supplies `rust` (async reqwest) and
`typescript-fetch`. A trusted `openapi-generator-cli` executable is required on
PATH; `--tool` selects another executable. A Java wrapper is supplied in
`scripts/contract-tools/openapi-generator-cli`; set `APIKIT_GENERATOR_JAR` to the
locally installed 7.20.0 JAR. It uses `exec` so the bounded child is the JVM itself.
The CLI checks the reported generator version before generation.

```sh
target/debug/quickstart contract sdk --language rust --output generated/rust --json
target/debug/quickstart contract sdk --language typescript --output generated/typescript --json
```

Create the parent `generated` directory first. The output directory must not
exist; complete generation is staged in a private sibling directory and moved
into place only after success. Existing SDKs are never overwritten. Every route
needs a stable `operation_id`, and the registry must contain at least one route.
Language properties and the exact input document are retained in
`apikit-generation.json` and `apikit.openapi.json` inside the generated package.
The generated package uses the local placeholder version `0.0.0`; publishing,
package names and release versions remain an application decision.

Generation success is **not** compilation or behavioral proof. The manifest says
`compiled: false` and `runtime_tested: false`; only the corresponding CI job's
compile and live test steps provide that evidence. No package is published or
installed into an application by this command. Generated SDK dependency ranges
are upstream tool output; CI retains resolved Rust/npm lockfiles as artifacts.

## Process and report boundaries

All commands preserve report envelope version 1. Machine commands use
`contract.snapshot`, `contract.breaking` and `contract.sdk`. Exit status is 0 for
success, 1 for drift/breaking changes, 2 for invalid/missing input or a tool-version
mismatch, and 3 for process, deadline, malformed tool report or artifact failure.
Missing tools cannot become success. Tool stderr is bounded and not echoed into
machine output; tool errors use stable codes. Successful oasdiff reports retain
structured findings for inspection.

Documents are capped at 8 MiB and each captured child stream at 1 MiB. Document
preparation, durable temporary-file writes, version probing and tool work share
one absolute deadline (default 60 seconds for diff,
120 seconds for generation; `--timeout-ms` accepts 1..=600000). No shell command
string is built. An already expired budget is rejected before resolving or
starting another child, including after file preparation or the version probe.
Successful collected output must also be observed within that same deadline;
Tokio's ready-first timeout polling cannot turn a late result into success.
SDK manifest/specification finalization and publication use that original
deadline as well. Expiry during staging returns `tool_deadline_exceeded` and
cleans the private staging directory without publishing it. Synchronous file
writes, `sync_all` and `rename` cannot be interrupted, so this is not a hard
wall-clock bound on filesystem calls. If a successful rename is first observed
after expiry, the command returns exit 3 with `sdk_published_after_deadline`:
the complete output is retained at the requested path and must be inspected
before retrying. The CLI does not attempt an unsafe rollback of a published
directory that another process may already use.
Child stdin is closed; timeout/error triggers termination and
bounded reaping, and future cancellation uses Tokio's kill-on-drop. Arbitrary
descendant cleanup is not promised: choose direct binaries or process-replacing
wrappers. External generators are trusted developer tools; generated output size
and filesystem effects of a deliberately substituted executable are not sandboxed.

## CI acceptance

`.github/workflows/contracts.yml` independently performs:

1. Export the real quickstart registry and compare the committed snapshot.
2. Obtain the base branch's snapshot; for first adoption only, build and export
   the actual base application. Compare base to candidate with pinned oasdiff.
3. Run real-tool unchanged/additive/removed-route gate cases, plus native process
   fixtures requiring the exact empty-findings, native-tool-failure,
   malformed-report and wrong-version errors. These use the existing command
   budget; the synchronous classification tests do not race filesystem/process
   scheduling against an unrelated one-second test deadline. Separate native
   child tests retain the short deadline and output-limit assertions (ADR 0034).
4. Generate both clients directly from the candidate registry.
5. Compile both SDKs and typed client acceptance tests.
6. Start an owned, disposable quickstart on loopback, then exercise GET/list,
   create/read-back, integer IDs above `i32::MAX` and 404/409/422 problem responses
   through both clients.
7. Stop that server with a bounded cleanup path and upload snapshots, reports,
   generated sources and dependency lockfiles.

A missing committed snapshot fails CI even during first adoption; the genuine
export artifact is available for review and a follow-up commit. Tests do not
accept a remote API URL. Write checks require the harness's `--allow-write`, and
the selected quickstart uses only its disposable in-memory ProductResource.

The current acceptance example covers simple JSON objects/arrays, scalar path
parameters and problem responses. It does not certify every OpenAPI 3.1 keyword,
all media types, authentication methods or advanced generated language shapes.
TypeScript's upstream integer mapping uses JavaScript `number`: exact integer
round trips are limited to `Number.MAX_SAFE_INTEGER` even if a server schema
allows full-width `u64`. The demo checks IDs up to `2^32 + 1`; applications needing larger
IDs must design an explicit string representation and regenerate their clients.
Applications must add their own generated-client tests before relying on those
features. The reference server does not automatically execute pagination loops,
retry failed writes, or infer application business rules.

## Upstream references

- [oasdiff breaking-change rules and CLI](https://github.com/oasdiff/oasdiff/blob/v1.42.0/docs/BREAKING-CHANGES.md)
- [oasdiff 1.42.0 release](https://github.com/oasdiff/oasdiff/releases/tag/v1.42.0)
- [OpenAPI Generator command usage](https://openapi-generator.tech/docs/usage/)
- [Rust generator](https://openapi-generator.tech/docs/generators/rust/)
- [TypeScript Fetch generator](https://openapi-generator.tech/docs/generators/typescript-fetch/)

SDK acceptance dependencies are locked separately from the workspace: the Rust
harness uses its committed Cargo.lock with `--locked`; TypeScript compiler/type
dependencies use the committed npm lock with `npm ci --ignore-scripts`. These
locks originate from the successful generated-client acceptance artifact, not
from a reconstructed package list. Intentional tool/dependency updates must
regenerate and review these locks and run the same live acceptance gates.

## Typed headers and referenced query types (ADR 0021)

`HeaderSpec` defines a bounded string-wire schema and a synchronous typed parser.
`RequestHeader<H>` and `OptionalRequestHeader<H>` are inferred by the endpoint
macro, or explicitly registered after any builder route with
`Api::request_header::<H>(method, path)` / `optional_request_header`.
The same private route entry supplies runtime validation, `request_headers`,
`discover` and OpenAPI `in: header` parameters. Existing public Contract/Endpoint
struct shapes are preserved. Authorization runs first; validation runs before
cache/replay and handlers, so a cached response cannot bypass a required header.
Repeated values, over-limit values and invalid present optional headers fail.
Framework errors omit values; application rejection overrides must do so too.
Authentication, media/transport-control headers remain in their existing APIs.

Cache variation and idempotency fingerprints remain explicit policy choices.
For a header that affects the response representation, add its `HeaderName` to
`HttpCachePolicy::vary`; for one that affects the operation, add it to
`IdempotencyPolicy::fingerprint_headers` before attaching the existing traffic
policy. Header registration does not extend either list automatically. See
[TRAFFIC](TRAFFIC.md) for the scope and key contracts.

The exporter normalizes supported finite scalar/enum query aliases containing
local references, including their optional null unions, without changing the
runtime DTO. Bounded traversal preserves constraints and uses omission for
absent referenced optional parameters. Existing inline nullable schemas and
their annotations are preserved. Unsupported complex/recursive shapes remain explicit; this is
not a new schema compiler. The orders reference no longer needs field-level
`schema_with` workarounds. Shared SDK acceptance exercises the actual
`/v1/contract-echo` operation with required/optional headers and referenced
`CursorToken`/`SortDirection` query types through both unmodified generators.
The orders SDKs pass the already-required idempotency key as a generated method
argument instead of a global default header. Real base compatibility findings
for that formerly undocumented requirement remain reviewable.

The reference's pre-header snapshot omitted this runtime requirement, so pinned
oasdiff correctly reports `new-required-request-parameter`. The reference gate
retains the original incompatible `base-breaking.json` and writes a separate
review record only for that exact finding, exact old snapshot hash and exact
header shape. Additional findings, tool failures or changed contracts still
fail; the CLI's general breaking rules and removed-route checks are unchanged.
Consumers regenerating this unpublished reference SDK pass `idempotency_key`
through the generated method argument. No new server-side key requirement is
introduced. See ADR 0021 for the reviewed correction.

See [the executable quickstart](../examples/quickstart/src/main.rs),
[header/cache/replay regressions](../crates/apikit/tests/request_headers.rs),
[SDK consumers](../tests/sdk) and [ADR 0021](adr/0021-developer-agent-discovery.md).
