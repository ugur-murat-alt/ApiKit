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

- Required literals: method (GET/POST/PUT/PATCH/DELETE), managed path, access, 2xx status, nonempty operation_id and summary. Optional policy, smoke (Smoke expression), version (positive major integer), deprecated and errors(4xx/5xx...). `version = 2` requires a leading `/v2` path segment and emits the same typed version declaration used by `Api::path_versioning()`. Access is public, authenticated, or permission plus permission = "name". Protected macro routes must explicitly document security = bearer or api_key = "X-Api-Key"; still configure a real Authorizer. Public routes must not declare credentials.
- Recognized arguments: `State<T>`, `Extension<T>`, `Option<Extension<T>>`, `AuthenticatedRequest` (managed protected-handler context; no wire input or inferred access), `HeaderMap`, `Method`, `Uri`, `Json<T>`/`ValidatedJson<T>` and `Option<Json<T>>` (unique and last, not GET), `Path<T>`/`ValidatedPath<T>` and `Query<T>`/`ValidatedQuery<T>`. Custom extractors and aliases still use the manual builder. HTTP request parts do not silently create header requirements.
- Path models accept a scalar or transparent scalar newtype for one capture, a tuple matching capture order, or a named object whose Serde property names exactly match the route captures. Object properties must be supported scalar schemas; enum/local definition references are preserved. Mismatched names and unsupported compound leaves fail `Api::check()` before resource I/O. Query contracts document named properties; nested/custom query encodings remain app-owned.
- `Option<Json<T>>` sets OpenAPI request-body `required: false`. Native Axum semantics remain: missing Content-Type yields `None`; JSON Content-Type requires a valid matching JSON body; a present non-JSON Content-Type is rejected. This differs from `Json<Option<T>>`, which still requires a body but permits JSON `null`. Unsupported `Option<Query<T>>` and `Option<ValidatedJson<T>>` are rejected by the macro because those extractors have no compatible optional implementation.
- Recognized responses: `Json<T>`, `String`, `&'static str`, `Html<String>`/`Html<&'static str>`, `StatusCode`, `()`, optionally wrapped in `ApiResult<T>`/`Result<T, ApiError>`. Supported response tuples are `(StatusCode, body)`, `(HeaderMap, body)` and `(StatusCode, HeaderMap, body)`. Plain bodies and header-only tuples return 200; status tuples declare an expectation, not a proof of every runtime value. Text and HTML retain their distinct media types. Header names/values are app-owned; header tuples do not infer a response-header schema. 204/205 may not declare body schemas. Arbitrary `IntoResponse`, binary/stream bodies, redirects, nested response-part tuples and alternate error types use the builder.
- ApiModel requires JsonSchema. Use both derives, or implement JsonSchema manually. The Schemars derive honors Serde attributes; use #[schemars(crate = "apikit::schemars")] when using the reexport. Use ordinary Validate manually or opt in to #[api_model(validate = path)] with a function taking &Self and returning ApiResult<()>. Do not use both implementations. Schema constraints and business validation are separate; neither derives business rules from the other.
- Contract::response(status, media, schema) can declare alternate success/error representations and Contract::problem(status) declares the managed problem body. Legacy response_json applies to the endpoint's success. Duplicate status/media entries, bodies on 204/205/304, invalid security metadata and operation-ID collisions fail Api::check. Unknown response statuses are not asserted automatically.
- Raw schemas remain standalone Draft 2020-12 documents for the CLI; OpenAPI export hoists reachable local references into stable, collision-checked `components.schemas` entries and never fetches a schema. The standalone registry roots and annotation data remain unchanged; unused definitions are not copied into the exported schema. Only root/definition references and the supported offline subset are accepted. Generated known numeric width hints are translated to portable constraints where representable. Schema annotations/defaults/examples must not contain secrets.
- CLI validates declared JSON or UTF-8 text/plain/text/html response bodies according to expected status and actual media; other automatic body decoders fail explicitly. HEAD excludes automatic body checks. Error fixtures never inherit success schemas. The optional `schema-validation` feature and `Api::schema_validation(SchemaValidation::new(max_body_bytes))` validate supported bounded request/response representations against this same registry. Contract snapshot/diff and external SDK generation use a separate CLI command area. See [contract workflow](CONTRACTS.md) for configuration, limits and CI evidence.

Quickstart example: cargo run -p quickstart -- openapi --pretty ; cargo run -p quickstart -- test GET /v1/products/1 --local --json.

Verification: source implementation, trybuild and runtime/CLI regressions; do not claim the new slice passes until its own CI completes.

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
