# Native gRPC with shared APIKit ownership

The optional `grpc` feature connects generated Tonic/Prost services to the
existing APIKit application. Unary, server-streaming, client-streaming and
bidirectional RPCs use native protobuf messages and gRPC status/trailers. REST
and gRPC can call the same domain functions against the same managed resources.
[ADR 0023](adr/0023-grpc-transport.md) records the implementation boundary.

## Enable and generate

Enable `grpc` on the facade and, when needed, the embedded CLI:

```toml
[dependencies]
apikit = { path = "../ApiKit/crates/apikit", features = ["grpc"] }
apikit-cli = { path = "../ApiKit/crates/apikit-cli", features = ["grpc"] }
```

Use `.proto` files and upstream `tonic-prost-build` for Rust client/server
generation. Emit a `FileDescriptorSet` from the same build and include those
bytes with the generated service. The
[quickstart build script](../examples/quickstart/build.rs) is a complete example:
its generator and vendored protoc are optional build dependencies, activated
only with the example's `grpc` feature. Ordinary facade/CLI consumers do not need
protoc, a compiler service or a new code generator at runtime.

An application compiling generated source also needs the native `tonic`,
`tonic-prost` and `prost` dependencies referenced by that source. The complete
[quickstart manifest](../examples/quickstart/Cargo.toml) shows their matching
versions and feature-gated declarations; the two lines above only enable the
APIKit adapters.

The facade's native implementation uses Tonic 0.14 and Prost 0.14. Public native
types follow those upstream compatibility boundaries. Keep application codegen
and native types on the matching dependency line and retain Cargo's generated
lockfile. The existing MSRV, license/advisory and public API gates still apply.

## Register a native service once

`Api::grpc_service` accepts the `grpc_service!` registration and returns
`Result<Api, AppError>`. The registration contains the generated descriptor set,
a `GrpcServicePolicy`, and a factory from built `AppState` to the native
generated server. The macro applies native maximum decoding/encoding message
sizes to that server; merely documenting a size does not constrain its codec.

`GrpcServicePolicy::new(Access)` declares the service's default access;
`.message_limits(inbound, outbound)` sets protobuf message byte limits.
`.route_policy(RoutePolicy)` reuses the existing shared policy, and
`.method(name, Access, RoutePolicy)` makes explicit method overrides.
`.profile(name)` selects an existing named `PolicyProfile` for every method.
The same
application validation rejects missing protection, invalid bounds and malformed
or inconsistent registration before starting resources.

A method override supplies its complete access/route policy; include every
required authorization rule in that selection. Service defaults are copied to
each method, so an endpoint-concurrency limit is per method; application-wide
admission remains shared. A selected named profile additionally shares its
existing concurrency semaphore across all bound methods/routes. Every method's
Access must match that profile's Access, and method limits can only tighten the
profile's limits. The adapter does not create another service-total limiter.

The descriptor supplies service name, method name, input/output message names,
and client/server-streaming flags. Each method receives its canonical
`/package.Service/Method` POST registration. The `.proto` descriptor and the
generated service are not independent hand-maintained route lists. Existing
OpenAPI JSON endpoints remain their own transport contracts; protobuf methods
are discoverable without pretending to be JSON endpoints.

The default native input/output message limits are each 1 MiB; configured
limits must be nonzero and no greater than 64 MiB. The existing application,
selected profile and method request limits remain in force. `spawn_stream` requires an
explicit capacity in 1..=1024 messages, and capacity times the maximum encoded
message size must not exceed 64 MiB. This bounds the configured encoded queue
budget, not the memory occupied by arbitrary application message objects.

Use the complete [quote service](../examples/quickstart/examples/grpc.rs) and
its shared domain/resource implementation as the executable starting point.
The service factory receives the same resource registry as REST. Do not create
an additional database pool, TaskSupervisor or application lifecycle for gRPC.

## Context, authorization and lifetime

`GrpcContext::from_request` obtains the managed context in a generated service
method. `state()` provides the existing application state/resources;
`principal()` gives the verified immutable principal when present;
`operation()` and `cancellation()` retain the request's deadline and cancellation.
`run` bounds cooperative domain/dependency futures using the existing operation
contract. `spawn_stream` submits an output producer to the same TaskSupervisor
and returns its bounded stream, with an explicit queue capacity. The shared
OperationContext owns its deadline; the supervisor owns task admission and
shutdown, without a competing timer that could misclassify an ordinary RPC
timeout as a failed application background task.
The producer future also retains the calling tracing span; OperationContext
continues to carry the validated trace context for managed dependency calls.

| Boundary | Contract |
|---|---|
| Authentication | The configured APIKit Authenticator verifies metadata credentials under the request budget. Transport fields do not create a principal or tenant. |
| Authorization | Explicit `Access`, existing `AuthorizationPolicy`/`RoutePolicy` and any configured additional Authorizer remain authoritative. Object-level checks use application-loaded `ResourceContext`. |
| Deadline | A gRPC client timeout can only shorten the server's configured absolute operation budget; it cannot widen application/profile/method limits. |
| Cancellation | Body drop, deadline and application shutdown terminate cooperative work and release owned capacity; already committed external effects are not rolled back. |
| Streaming | The budget and admission lifetime include the terminal stream, not just response headers. Native flow control and a bounded producer queue preserve backpressure. |
| Resources/tasks | The existing application drain and TaskSupervisor complete or cancel owned work before Resource Lifecycle stops dependencies. |

A client-streaming request and a bidirectional request are not buffered into one
JSON document. Native Tonic decoding applies its configured message limits.
An outgoing streaming producer should use `GrpcContext::spawn_stream` rather
than detach work with `tokio::spawn`. Successful local queue admission is not a
remote-delivery receipt. Logical message/queue/concurrency bounds do not bound
all application allocation, CPU work, OS buffers or process RSS.

Principal/tenant checks do not replace domain authorization. A request field or
metadata field claiming a tenant is untrusted until compared with authoritative
domain state and the verified principal. The immutable principal is not online
revocation or automatic entitlement refresh.

## Preserve the transport contract

Native `tonic::Status` and trailers carry gRPC outcomes. APIKit does not rewrite
them into RFC 9457 JSON, run HTTP JSON-schema buffering on protobuf payloads or
apply HTTP response caching/idempotency automatically. HTTP status alone is
not a successful RPC assertion: native gRPC status and the typed response must
be checked. Stream failures after response headers remain gRPC transport/status
outcomes, never a second HTTP response.

Managed RPC requests require native HTTP/2 and `application/grpc` or
`application/grpc+proto`. Malformed or repeated `grpc-timeout` metadata fails
with `InvalidArgument`; a valid client timeout only tightens the server budget.

Application-created `Status` messages/details/metadata must already be safe for
the caller. Do not forward raw database/provider errors, credentials or request
payloads. Framework diagnostics and observations use finite registered method
identities and categorical outcomes. Request/trace IDs are correlation, not
identity; principal/tenant values and payloads are not metric labels.

| Shared condition | Native code |
|---|---|
| Cancelled operation | `Cancelled` |
| Elapsed operation deadline | `DeadlineExceeded` |
| Missing/expired verified credentials | `Unauthenticated` |
| Failed typed authorization | `PermissionDenied` |
| Supervisor capacity or outgoing message limit exceeded | `ResourceExhausted` |
| Native Tonic codec message limit exceeded | Native `OutOfRange` |
| Authentication-provider outage | `Unavailable` |
| Managed context absent or producer vanished without terminal completion | `Internal` |

The example maps its own invalid quantity, missing product and overflow errors
to `InvalidArgument`, `NotFound` and `OutOfRange`; these are explicit domain
choices, not inferred HTTP status translations.

The native codec/protocol implementation remains upstream Tonic/Prost and the
listener uses APIKit's existing Axum/Hyper/Tokio owner with HTTP/2 enabled only
for the optional feature. `serve_listener_with_shutdown` keeps a supplied
listener inside that existing shutdown contract. The built-in loopback example
uses plaintext HTTP/2. Production TLS termination, ingress trust and network
policy require the same explicit deployment validation as REST; this increment
does not claim native TLS/mTLS, gRPC-Web or arbitrary remote CLI targets.

## Discovery and descriptor export

`Api::grpc_contracts()` and `Api::protobuf_descriptor_sets()` expose registered
contracts without starting resources. `discover --json` includes this static
metadata and whether the feature was compiled. Compilation alone does not mean
a service was registered, a resource was healthy or a request succeeded.
Discovery resolves the actual authorization/security and policy metadata, marks
gRPC by method and path, and reports its native input/output message limits.
Its aggregate HTTP `max_body_bytes` is null because protobuf streams use the
native per-message contract.

```sh
# Build once, then reuse the executable; Windows uses the corresponding .exe.
cargo build --locked -p quickstart --example grpc --features grpc
target/debug/examples/grpc discover --json
target/debug/examples/grpc check --json
target/debug/examples/grpc contract protobuf --out quotes.pb --json
target/debug/examples/grpc contract protobuf --out quotes.pb --check --json
```

Export merges deterministic `FileDescriptorSet` data and rejects conflicting
definitions with the same file name. `--check` is read-only and fails on missing
or drifted output. Descriptors are public contract data; do not put secrets into
protobuf options or comments. No server reflection, external schema fetch or
new protobuf compiler is installed by exporting the set.

Generated Rust clients come from the same `.proto`/native generation build as
the server and are exercised against the real example in CI. Export/generation
success by itself is not compilation, compatibility or runtime evidence.
Additional languages and automated protobuf breaking-change analysis remain
separate work; preserve field numbers/types and reserve removed identifiers
when evolving an application contract.

## Real calls through the existing CLI

Bind a typed `GrpcExchange` to a fixture ID through
`RunnerServices::with_grpc_exchange`. The four constructors correspond to unary,
server-streaming, client-streaming and bidirectional methods. Request and
expected-response types implement Prost's native message contract. The exchange
checks decoded messages and native gRPC status; `.expect_code(...)` declares
negative expectations explicitly.

The typed exchange also requires generated `prost::Name` implementations to
check input/output names against the registered descriptor before resource I/O.
Enable `Config::enable_type_names()` in the native Prost build configuration,
as the quickstart does. CLI exchanges are bounded separately from server limits:
at most 16 request/expected-response messages per direction, 64 KiB per message
and 1 MiB for the prepared exchange. These are fixture-tool limits, not a change
to the service's native message policy.

```sh
# Local disposable example credential; never use this sample value in production.
export APIKIT_GRPC_KEY=isolated-grpc-example-key-at-least-32-bytes
target/debug/examples/grpc test --list --json
target/debug/examples/grpc doctor --json
target/debug/examples/grpc test --all --local --allow-write --json
target/debug/examples/grpc test --case grpc.tenant-denied --local --allow-write --json
```

The service is `apikit.examples.pricing.v1.Pricing`, generated from
[`pricing.proto`](../examples/quickstart/proto/pricing.proto). `GetQuote`,
`ListQuotes`, `SumQuotes` and `ExchangeQuotes` exercise the four RPC forms.
The fixture suite also requires unauthenticated, cross-tenant and invalid-input
failures. Both the REST handler and these methods call `PriceBook::quote`, so
quantity validation, authoritative tenant checks and price calculation share
one implementation. The source is in
[`grpc_example.rs`](../examples/quickstart/src/grpc_example.rs).

Fixtures use
the existing SecretProvider/environment-reference mechanism; never put raw
credentials on command lines or in descriptor/report metadata.

Calls require `--local`, explicit `--allow-write` and an isolated application
factory. Every RPC uses POST and may change domain state, even when its name
sounds read-only; no automatic safety inference is made. The existing runner
creates the owned loopback listener, resolves credentials, retains fixture
setup/teardown/resource cleanup and uses the existing version-1 envelope/exit
precedence. Empty, skipped, failed and cleanup-failed tests cannot become green.

Reports add a `grpc` result with the observed native code. The ordinary HTTP
`actual` field is null when native Tonic does not expose that status, rather
than inventing an observed HTTP 200. A fixture's existing expected-status slot
does not substitute for gRPC status or typed message equality. Payloads are not
copied into diagnostic output merely to compare them. Network failures and
assertion failures remain distinct outcomes.

Rust callers that need these native diagnostics use
`run_suite_with_services_detailed(factory, suite, options, services)` and the
returned `DetailedTestReport::grpc(case_id)` accessor. Serializing that owned
result produces the same `cases[].grpc` JSON as the CLI; `human_summary()` includes
the native expected/actual codes and response count. Diagnostics belong to the
individual run, including pending metadata for skipped or startup-failed cases.
There is no global report registry.

`CaseReport`, `TestReport` and the existing `run_suite` / `run_suite_with_services`
return types retain their original Rust source contracts, including complete
struct literals and exhaustive patterns. The legacy result still carries every
assertion outcome, failure and lifecycle error. `DetailedTestReport::report()`
borrows that view, and `into_report()` consumes the result while dropping the
additional transport diagnostics. With no gRPC exchange, serialization uses the
unchanged ordinary report path; the gRPC storage is compiled only with `grpc`.

## Acceptance profile and remaining work

This increment predeclares the distributed-services capability profile as one
shared quote domain/resource exposed through REST and all four generated gRPC
methods, with identity/tenant policy, finite message/queue/request budgets,
cancellation, ordered cleanup, descriptor discovery/export and actual generated
client/CLI calls. These are functionality and technical-quality requirements.

[PRODUCT-TARGETS](PRODUCT-TARGETS.md) still requires an independently reasonable,
behavior-matched native Tonic comparator before claiming infrastructure-code,
time, token/tool or correction-cycle reductions. No such percentage is claimed
by this example. Active gRPC throughput/latency/CPU/RAM/allocation comparisons
and production-duration load/soak remain unverified.

The existing CI checks default dependency isolation and independent `grpc`
combinations, generated-client/runtime tests and supported-platform/MSRV gates.
The existing performance workflow adds `grpc` to enabled-but-unused feature
costs; it measures ordinary matched REST workloads and is not an active gRPC
benchmark. Record observed results with exact revisions and uncertainty in
VERIFICATION/the PR. A clean dependency graph or a configured job alone is not
proof of literal zero cost or completion of P0/P1/P2.

## Upstream implementation references

- [Tonic 0.14.9 dependency features](https://docs.rs/crate/tonic/0.14.9/source/Cargo.toml.orig)
- [Tonic native server message limits](https://docs.rs/tonic/0.14.9/tonic/server/struct.Grpc.html)
- [Tonic and Prost generation](https://github.com/grpc/grpc-rust)
- [Prost](https://github.com/tokio-rs/prost)
