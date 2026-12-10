# ADR 0010: Typed endpoint declarations over the canonical registry

Status: accepted implementation slice; source PR #7 passed CI. Combined-revision evidence is tracked separately in VERIFICATION.

## Decision

Keep Api::route and Endpoint/Contract as the only runtime/metadata registry. An optional proc-macro crate performs syntactic diagnostics and emits ordinary builder calls. It does not alter authentication, resource ownership, request dispatch or middleware. Global cross-route collisions remain Api::check errors. Unsupported signatures use the explicit builder.

Utoipa supports OpenAPI 3.1 and its own operation/schema registration. Aide integrates Schemars with Axum's ApiRouter and operation traits. Both are viable for a new documentation-first router, but adopting either registry would duplicate or replace the current inventory and CLI contract. Use Schemars 1.2's Draft 2020-12 model generation instead, explicitly separating serialization and deserialization. ApiModel delegates schema interpretation to JsonSchema and offers an opt-in Validate adapter; it never guesses business rules.

Store raw standalone schemas for offline CLI use. OpenAPI export rebases local references to document locations; explicit external/dynamic references and identifier scopes are unsupported. Schemars numeric format annotations are translated into portable representable bounds so strict CLI format checking remains enabled. Keep legacy response_json semantics, add explicit status/media alternatives and error schemas. Public routes advertise no security; protected macro routes require bearer or header-key documentation and still need the existing Authorizer. The security declaration does not verify credentials.

No runtime schema coercion, second router, automated auth provider or external schema retrieval. New public Contract fields are additive for builder calls; external exhaustive struct literals need updating (pre-alpha).

## Consequences

Additional compile-time dependencies and opt-in Schemars model-generation code; no per-request schema generation. No-default facade remains usable. CLI validates expected status/media alternatives offline, and does not pre-reject intentionally invalid requests. Explicit fixture schemas keep the declared JSON/text media decoder; registered schema validation and Content-Type checks remain active. Dependency ApiError mappings are validated against registered problem schemas; HEAD keeps status/header checks without an inferred body assertion. Broad contract linting, compatibility gate, richer query/path encoding and all media decoders remain future work.

References: https://docs.rs/schemars/latest/schemars/ ; https://docs.rs/utoipa/latest/utoipa/ ; https://docs.rs/aide/latest/aide/
