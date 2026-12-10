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

- Required literals: method (GET/POST/PUT/PATCH/DELETE), managed path, access, 2xx status, nonempty operation_id and summary. Optional policy, smoke (Smoke expression), deprecated and errors(4xx/5xx...). Access is public, authenticated, or permission plus permission = "name". Protected macro routes must explicitly document security = bearer or api_key = "X-Api-Key"; still configure a real Authorizer. Public routes must not declare credentials.
- Recognized arguments: State, Extension, Json/ValidatedJson (unique and last, not GET), Path/ValidatedPath (single scalar or tuple matching capture order), Query/ValidatedQuery (named object). Custom extractors, aliases and unsupported signatures use the manual builder. Query contracts currently document named properties; nested/custom query encodings and path struct mapping require the explicit builder. Use normal Axum-compatible types and keep the facade dependency named apikit.
- Recognized responses: Json<T>, String, StatusCode, (), optionally wrapped in ApiResult/Result<T, ApiError> and a StatusCode/body tuple. Plain JSON/String return 200; a status tuple is an explicit expectation, not a proof of every runtime value. 204/205 may not declare body schemas.
- ApiModel requires JsonSchema. Use both derives, or implement JsonSchema manually. The Schemars derive honors Serde attributes; use #[schemars(crate = "apikit::schemars")] when using the reexport. Use ordinary Validate manually or opt in to #[api_model(validate = path)] with a function taking &Self and returning ApiResult<()>. Do not use both implementations. Schema constraints and business validation are separate; neither derives business rules from the other.
- Contract::response(status, media, schema) can declare alternate success/error representations and Contract::problem(status) declares the managed problem body. Legacy response_json applies to the endpoint's success. Duplicate status/media entries, bodies on 204/205/304, invalid security metadata and operation-ID collisions fail Api::check. Unknown response statuses are not asserted automatically.
- Raw schemas remain standalone Draft 2020-12 documents for the CLI; OpenAPI export rebases local reference pointers, never fetches a schema. Only root/definition references and the supported offline subset are accepted. Generated known numeric width hints are translated to portable constraints where representable. Schema annotations/defaults/examples must not contain secrets.
- CLI validates declared JSON or UTF-8 text/plain response bodies according to expected status and actual media; other automatic body decoders fail explicitly. HEAD excludes automatic body checks. Error fixtures never inherit success schemas. Runtime request/response schema enforcement and compatibility linting remain separate roadmap work.

Quickstart example: cargo run -p quickstart -- openapi --pretty ; cargo run -p quickstart -- test GET /v1/products/1 --local --json.

Verification: source implementation, trybuild and runtime/CLI regressions; do not claim the new slice passes until its own CI completes.
