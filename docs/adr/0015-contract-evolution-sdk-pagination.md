# ADR 0015: Contract evolution, generated SDKs and typed data helpers

Status: implemented increment; exact revision verification is recorded in `VERIFICATION.md`.

## Context

Merged PR #12 (`6c45df0`) provides one route registry, optional endpoint/model
macros and OpenAPI 3.1 export. It does not yet provide snapshot drift gates,
breaking-change analysis, generated client acceptance, cursor helpers or runtime
body-schema enforcement. Positional query schema names also change when an
unrelated route is added. The user requested this increment without a second
registry, an SDK compiler, an ORM or a general query language.

## Decisions

1. **Keep the registry canonical.** `Api::openapi` produces both committed
   snapshots and generator inputs. The CLI's `contract` command owns only its
   artifacts and external tools. No resources or API server start during export.
   Reachable local refs become direct components with stable, bounded names derived from source locations; raw schemas remain standalone. Query properties use normalized inline schemas, replacing positional component indexes.
2. **Use maintained contract tools.** Pin oasdiff 1.42.0 for breaking checks and
   OpenAPI Generator 7.20.0 for Rust and TypeScript fetch SDKs. Verify the actual
   tool version, invoke argument arrays without a shell, cap subprocess output,
   and own deadline/termination. Missing tools, unsupported references, invalid
   reports and failed generation remain failures. A successful generation report
   never claims compilation or live interoperability.
3. **Gate drift and compatibility separately.** The checked-in quickstart
   snapshot must match the candidate registry. Compatibility compares against
   the base branch's reviewed contract; accepting a changed candidate snapshot
   cannot hide a breaking change. For the first rollout, export the actual base
   application because it has no snapshot. Bootstrap artifacts are downloaded
   and committed, never reconstructed by hand. The CI exercises unchanged,
   additive and breaking fixtures with real oasdiff.
4. **Test generated clients against the real API.** Dedicated CI compiles both
   generated clients and runs typed GET/list/create/error assertions against an
   owned loopback quickstart with disposable state. Generators and clients are
   not published. Runtime validation and business/authorization tests remain
   separate from the generated-client compatibility check.
5. **Make URL versions explicit.** `ApiVersion` is a positive major number;
   declared versions must match the leading `/vN` segment. `Api::path_versioning`
   requires declarations on all application routes; built-in health routes stay
   unversioned. `Api::version` still identifies the document release. There is no
   header/content-negotiated version router and no implicit migration alias.
6. **Treat deprecation as an announcement.** A typed schedule emits RFC 9745
   `Deprecation`, optional RFC 8594 `Sunset`, and a documentation `Link`; matching
   metadata and response-header descriptions are exported. Validate date order,
   representable date bounds and the HTTPS documentation URL before I/O. Passing
   a date never changes access, return data or automatically removes a route.
7. **Keep schema validation optional.** `schema-validation` adds the existing
   jsonschema library with offline Draft 2020-12 compilation. Explicit
   `Api::schema_validation` checks registered JSON requests and declared
   JSON/UTF-8 text responses, with body/node/depth bounds and the existing
   OperationContext. Authorization comes first; origin responses are checked
   before cache/idempotency persistence, and returned cached/replayed bodies are
   checked again. Invalid responses become redacted, non-cacheable 500 problems.
   During PR #13–#15 integration, origin checking is installed only for routes
   with response persistence; ordinary responses are buffered/validated once.
   Stored cache entities are checked before conditional GET/HEAD discards their
   bodies, so an invalid old entity cannot produce a schema-approved 304.
   Error problem bodies have a bounded 4 KiB minimum allowance so a tiny payload
   limit cannot turn framework 413 responses into 500; schema/status checks remain.
   Typed extractors retain query/path decoding and application validation.
8. **Add typed data helpers without persistence semantics.** Bounded cursor
   envelopes bind application-supplied scope, order, version and typed key.
   StableSort requires an explicit unique final key; overfetch verifies strict
   ordering and progress. Typed filters are app enums with explicit validators,
   not strings interpreted as SQL. Cursors are unsigned, readable data; tenant
   authorization, keyset predicates, transaction snapshots and collation stay
   with the application. Existing offset helpers remain compatible.
9. **Resolve macro paths through Cargo.** proc-macro-crate locates the actual
   facade alias. A separate workspace package that only knows the facade as
   `api` exercises actual expansion and routing. Optional JSON, named path
   models, ordinary HTTP parts and additional text/header response shapes use
   the same Contract builders. Unsupported forms remain compile diagnostics.

## Consequences and boundaries

Public Contract builders remain source compatible. Exhaustive external struct
literals need the new optional fields in this pre-alpha version. Stable query
component naming changes exported internal references once; references remain
resolvable. Snapshot updates are deliberate review artifacts, not release
approval. A version bump alone does not silence the breaking gate: preserve the
old URL or obtain a separately reviewed compatibility-policy change.

SDK tool installation and network/package availability are CI prerequisites.
OpenAPI Generator's OpenAPI 3.1 support has limits; this increment establishes
tested quickstart shapes rather than a promise for every JSON Schema construct.
TypeScript JSON numbers cannot represent every u64 exactly; applications needing
that range should expose decimal-string identifiers and describe them as such.
No generated package is published or automatically installed into consumers.

Schema validation buffers only registered body formats; it does not validate
arbitrary streams, binary encodings, raw query coercion, domain rules, or external
schema references. Metadata validation is not a CPU sandbox for arbitrary
hostile schemas. Framework deadline/capacity failures still use the trusted
problem generator; no extra deadline or lifecycle is created. A failed response
validation never rolls back a handler's completed external effects.

The response-stream coordinator from ADR 0016 owns the admission lease outside
the schema buffers and cache/replay capture. Successful validation does not
signal request completion: the returned buffered body still retains global,
profile and endpoint capacity, the original OperationContext deadline, terminal
metrics and cancellation until EOF/error/drop. Untyped streams remain lazy and
retain frames/trailers. Forced drain also interrupts schema request/response
reads before resource shutdown; it never starts a new deadline or task owner.
Invalid idempotent origin responses leave the claim outcome unknown rather
than replaying a possibly committed write. Stored invalid entries are not
silently overwritten or retried; explicit application invalidation/reconciliation
remains required. `schema_stream_lifecycle` and `schema_traffic` exercise these
combined boundaries; run outcomes belong in VERIFICATION.md.

References: [OpenAPI 3.1](https://spec.openapis.org/oas/v3.1.0),
[oasdiff](https://github.com/oasdiff/oasdiff),
[OpenAPI Generator](https://openapi-generator.tech/docs/usage),
[jsonschema](https://docs.rs/jsonschema/0.65.0/jsonschema/),
[RFC 9745](https://www.rfc-editor.org/rfc/rfc9745.html),
[RFC 8594](https://www.rfc-editor.org/rfc/rfc8594.html),
[proc-macro-crate](https://docs.rs/proc-macro-crate/).
