# Endpoint macros and typed API contracts

Enable the optional facade feature: apikit = { path = "...", features = ["macros"] }.

    use apikit::prelude::*;
    use serde::{Deserialize, Serialize};

    #[derive(Deserialize, Serialize, ApiModel, JsonSchema)]
    #[schemars(crate = "apikit::schemars")]
    #[api_model(validate = validate_item)]
    struct Item { name: String }

    fn validate_item(item: &Item) -> ApiResult<()> {
        if item.name.trim().is_empty() {
            return Err(ApiError::invalid("name is required"));
        }
        Ok(())
    }

    #[endpoint(method = POST, path = "/items", access = public, status = 201,
        operation_id = "createItem", summary = "Create item", errors(422))]
    async fn create(ValidatedJson(item): ValidatedJson<Item>) -> ApiResult<(StatusCode, Json<Item>)> {
        Ok((StatusCode::CREATED, Json(item)))
    }

    fn application() -> Api {
        routes!(Api::new("Item API"), create)
    }

The macro produces a same-named registration module with metadata() and register(Api). The handler remains a normal async function; its registration uses the canonical Api::route. Builder and macro routes can coexist. Use the existing runtime/CLI to build, serve and test.

## Reusing one explicit route policy

With ADR 0030, every generated module also exposes
`register_with_policy(Api, &RoutePolicy)`. For several typed endpoints:

```rust
let policy = RoutePolicy::new()
    .limits(RequestLimits::new().concurrency(8).max_body_bytes(16 * 1024));
let api = routes_with_policy!(Api::new("Items"), &policy, create, read);
// For one endpoint: create::register_with_policy(api, &policy)
```

This calls the existing `Api::route_with_policy` and retains the macro-generated
request-header registrations, operation IDs, schemas and explicit access. Both
expressions are evaluated once. Empty or repeated endpoint lists are rejected
by the macro; ordinary route collisions and invalid policy combinations fail
the canonical `Api::check`. A protected endpoint still requires a verifier;
public access cannot be combined with a protected authorization policy. The
macro never widens an application's limits or infers permissions from a name.

This shares policy declarations, not a new capacity pool. Use a named existing
`PolicyProfile` when several endpoints must share admission capacity. Old
`routes!`, generated `register`, custom extractors through the manual builder
and renamed facade dependencies retain their supported behavior. Runtime and
renamed-dependency regressions cover the new path.

## Supported signatures and contracts

- Required literals: method (GET/POST/PUT/PATCH/DELETE), managed path, access, success status (2xx, or 302/303 with `Redirect`), nonempty operation_id and summary. Optional policy, smoke (Smoke expression), version (positive major integer), deprecated, errors(4xx/5xx...), `csrf = "X-CSRF-Token"`, `protocol_transition` and `private_no_store`. `version = 2` requires a leading `/v2` path segment and emits the same typed version declaration used by `Api::path_versioning()`. Access is public, authenticated, or permission plus permission = "name". Protected macro routes must declare exactly one of `security = bearer`, `api_key = "X-Api-Key"` or `cookie = "__Host-session"`; still configure a real `Authorizer` or `Authenticator` as required by the route. Public routes must not declare credentials. Verified handler context and CSRF require an `Authenticator`, not only an authorization callback.
- Recognized arguments: `State<T>`, `Extension<T>`, `Option<Extension<T>>`, `AuthenticatedRequest`, `AuthenticatedContext<T>` (managed protected-handler context; no wire input or inferred access), `HeaderMap`, `Method`, `Uri`, `Json<T>`/`ValidatedJson<T>` and `Option<Json<T>>` (unique and last, not GET), `Path<T>`/`ValidatedPath<T>` and `Query<T>`/`ValidatedQuery<T>`. Custom extractors and aliases still use the manual builder. HTTP request parts do not silently create header requirements.
- Path models accept a scalar or transparent scalar newtype for one capture, a tuple matching capture order, or a named object whose Serde property names exactly match the route captures. Object properties must be supported scalar schemas; enum/local definition references are preserved. Mismatched names and unsupported compound leaves fail `Api::check()` before resource I/O. Query contracts document named properties; nested/custom query encodings remain app-owned.
- `Option<Json<T>>` sets OpenAPI request-body `required: false`. Native Axum semantics remain: missing Content-Type yields `None`; JSON Content-Type requires a valid matching JSON body; a present non-JSON Content-Type is rejected. This differs from `Json<Option<T>>`, which still requires a body but permits JSON `null`. Unsupported `Option<Query<T>>` and `Option<ValidatedJson<T>>` are rejected by the macro because those extractors have no compatible optional implementation.
- Recognized responses: `Json<T>`, `String`, `&'static str`, `Html<String>`/`Html<&'static str>`, `StatusCode`, `()`, `Redirect`, optionally wrapped in `ApiResult<T>`/`Result<T, ApiError>`. Supported response tuples are `(StatusCode, body)`, `(HeaderMap, body)` and `(StatusCode, HeaderMap, body)`. JSON, text, HTML and unit responses require 200 unless a `StatusCode` tuple supplies the status; adding only `HeaderMap` does not change that rule. `StatusCode` and status tuples declare an expectation, not a proof of every runtime value. `Redirect` has the 302/303 rules below. Text and HTML retain their distinct media types. Header names/values are app-owned; header tuples do not infer a response-header schema. 204/205 may not declare body schemas. Arbitrary `Response`/`IntoResponse`, binary/stream bodies, nested response-part tuples and alternate error types use the builder.
- ApiModel requires JsonSchema. Use both derives, or implement JsonSchema manually. The Schemars derive honors Serde attributes; use #[schemars(crate = "apikit::schemars")] when using the reexport. Use ordinary Validate manually or opt in to #[api_model(validate = path)] with a function taking &Self and returning ApiResult<()>. Do not use both implementations. Schema constraints and business validation are separate; neither derives business rules from the other.
- Contract::response(status, media, schema) can declare alternate success/error representations and Contract::problem(status) declares the managed problem body. Legacy response_json applies to the endpoint's success. Duplicate status/media entries, bodies on 204/205/304, invalid security metadata and operation-ID collisions fail Api::check. Unknown response statuses are not asserted automatically.
- Raw schemas remain standalone Draft 2020-12 documents for the CLI; OpenAPI export hoists reachable local references into stable, collision-checked `components.schemas` entries and never fetches a schema. The standalone registry roots and annotation data remain unchanged; unused definitions are not copied into the exported schema. Only root/definition references and the supported offline subset are accepted. Generated known numeric width hints are translated to portable constraints where representable. Schema annotations/defaults/examples must not contain secrets.
- CLI validates declared JSON or UTF-8 text/plain/text/html/XML response bodies according to expected status and actual media; other automatic body decoders fail explicitly. HEAD excludes automatic body checks. Error fixtures never inherit success schemas. The optional `schema-validation` feature and `Api::schema_validation(SchemaValidation::new(max_body_bytes))` validate supported bounded request/response representations against this same registry. Contract snapshot/diff and external SDK generation use a separate CLI command area. See [contract workflow](CONTRACTS.md) for configuration, limits and CI evidence.

## Identity contract details

The [identity macro compile fixture](../crates/apikit/tests/ui/pass/identity_contracts.rs)
contains the supported syntax: `cookie = "__Host-session"`,
`csrf = "X-CSRF-Token"`, `protocol_transition`, `private_no_store`,
`AuthenticatedRequest` and `AuthenticatedContext<String>`. Its handler bodies
exercise registration syntax, not login or session revocation.

`Redirect` emits `Contract::redirect()`. A plain `Redirect` or
`(HeaderMap, Redirect)` requires `status = 303`; `Redirect::to` returns 303.
For 302, use a status tuple, as in the fixture's `(StatusCode, Redirect)` with
`StatusCode::FOUND`. A 302/303 declaration with a different response type is
rejected. The canonical runtime/CLI/OpenAPI contract requires a bounded, valid
`Location` and documents no redirect body schema; destination authorization
remains application-owned. Other redirect success statuses are unsupported by
the canonical endpoint contract, including through the builder.

`csrf` requires the explicit `cookie` option. `Api::check()` also requires a
protected route, a matching cookie authenticator and CSRF capability. Unsafe
protected cookie operations, including GET operations marked
`protocol_transition`, require explicit CSRF verification. The authenticator
performs session-bound verification; the macro does not issue or validate cookies.

Both authenticated extractors are rejected on public macro routes. The macro
adds `Contract::requires_verified_principal()` or
`Contract::requires_authenticated_context()` for early access/authenticator
diagnostics. The authenticator supplies context with
`VerifiedAuthentication::with_context`; extraction does not authenticate again.
Missing or wrongly typed context fails closed at request time. Manual builder
routes must declare the corresponding requirement explicitly for early checks.

`protocol_transition` excludes even GET operations from automatic smoke and
generic live tests; CLI execution needs an explicit isolated local fixture with
`--allow-write`. `private_no_store` applies `Cache-Control: private, no-store`
to all operation responses, including errors. Both use the canonical contract;
incompatible HTTP cache or idempotency replay policies fail `Api::check()`.
Explicit alternate response representations and arbitrary response-header
schemas remain builder declarations through `Contract::response` and
`Contract::response_header`. A returned `HeaderMap` does not infer a `Set-Cookie`
schema or cookie security attributes.

Quickstart example: cargo run -p quickstart -- openapi --pretty ; cargo run -p quickstart -- test GET /v1/products/1 --local --json.

Verification sources: [macro implementation](../crates/apikit-macros/src/lib.rs),
the compile fixture above, negative fixtures for
[public authenticated requests](../crates/apikit/tests/ui/fail/public_authenticated_request.rs),
[public authenticated context](../crates/apikit/tests/ui/fail/public_authenticated_context.rs),
[CSRF without cookie authentication](../crates/apikit/tests/ui/fail/csrf_bearer.rs)
and [a JSON redirect](../crates/apikit/tests/ui/fail/redirect_json.rs), plus
[runtime/OpenAPI contracts](../crates/apikit/tests/e1_contracts.rs) and the
[CLI runner](../crates/apikit-cli/src/runner.rs). Passing CI and execution results
belong to the tested commit.

## Renamed facade dependencies

The endpoint and ApiModel macros resolve the dependency key with
[`proc-macro-crate`](https://docs.rs/proc-macro-crate/latest/proc_macro_crate/).
A rename therefore does not require a manual facade-path option:

```toml
[dependencies]
api = { package = "apikit", path = "../../crates/apikit", features = ["macros"] }
```

```rust
use api::prelude::*;

#[derive(ApiModel, JsonSchema)]
#[schemars(crate = "api::schemars")]
struct Message { text: String }
```

Schemars remains a separate derive and needs its own `crate` attribute when used
through the facade reexport. A direct facade dependency is required; relying only
on a transitive dependency is unsupported. If an application aliases multiple
versions of the facade, follow proc-macro-crate's documented duplicate-package
resolution limits. The real `renamed-macro-fixture` manifest deliberately has no
`apikit` dependency key and covers model validation, nested macro registration,
local module shadowing, version declarations, named path schemas and router I/O.
Its test is part of the workspace, with an isolated macro feature gate in CI.

Upstream extractor/response semantics:
[Axum Json optional extraction](https://docs.rs/axum/0.8.9/axum/struct.Json.html),
[Axum response parts](https://docs.rs/axum/0.8.9/axum/response/index.html).
