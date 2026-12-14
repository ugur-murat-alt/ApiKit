# E1 unpublished API change record

Authority: the product owner's existing E1 instruction and ADR 0035 permit
reasoned changes to inadequate unpublished APIs. Versions, licenses and
`publish = false` remain unchanged. The public API job still compares against
the **actual PR base**, at patch strictness; this record is not a blanket waiver.

## Consumer-efficiency follow-up from main `048c72e`

`ResponseContract.schema` changes from `serde_json::Value` to
`Arc<serde_json::Value>`. This is an intentional unpublished Rust API break:
direct field construction/assignment uses `value.into()`, and mutation uses
`Arc::make_mut(&mut response.schema)`. `Contract::response(..., Value)`,
`problem_schema() -> Value`, and the borrowed `response_schemas()` API retain
their signatures and wire schema contents.

The E1 reference previously allocated 168 complete standard error-schema trees
for only 12 distinct status-specific schemas. `Contract::problem` now shares
immutable standard schemas through 200 bounded lazy slots (400 through 599).
Custom response schemas remain independently supplied; copy-on-write changes
cannot affect another contract or a subsequent standard declaration. This
changes metadata ownership, not response validation or status constraints.
The two repository-owned direct CLI consumers are updated together.

The owner's current productivity/refactor instruction and ADR 0035 authorize
this specific change. The pinned native checker does not cover field-type
changes; a clean native result is not a claim that this known change is SemVer
compatible. Its existing actual-base, all-feature, three-crate comparison and
unexpected-finding failures remain required. See the
[checker coverage note](../scripts/security/README-public-api.md).

## Why the contract changes

A browser login cannot be represented as a JSON 200 bearer operation. The
reference needs a genuine 302/303 response, a cookie credential scheme,
session-bound CSRF, explicit state-transition behavior for nominal GET routes,
required response headers and a private cache policy. Keeping these outside the
canonical registry would make runtime, discovery, OpenAPI and CLI disagree.

The exhaustive `SecurityScheme` enum therefore gains `Cookie { name: String }`.
Consumers matching every variant must handle it; cookie names remain
case-sensitive. The public `Contract` struct gains the corresponding fields
and the verified-context requirements. A downstream full struct literal must
use the current fields or prefer the existing `Contract::default()` plus
builders. Repository-owned consumers use the canonical constructors/builders.
Adding `non_exhaustive` or a compatibility shadow registry would not solve the
consumer's actual problem.

New `Contract` builders are `redirect`, `protocol_transition`, `csrf`,
`requires_verified_principal`, `requires_authenticated_context`,
`private_no_store` and `response_header`. `Endpoint::read_only` includes the
protocol-transition exclusion. The macro validates the same metadata, accepts
declared 302/303 success and rejects incompatible response/auth/CSRF shapes.
Builder and macro failures have focused regression and trybuild coverage.

The authenticator's new opt-in methods have fail-closed defaults. Existing
bearer/API-key implementers keep their old method path. `VerifiedAuthentication`
and `AuthenticatedContext<T>` provide one sealed optional request payload;
there is no extension map that can overwrite an operation or principal.
`Api::authenticator_resource` uses a current typed resource handle, checks its
scheme/capabilities and preserves cleanup on mismatch. `ResourceGraph::check_key`
allows the same typed-key check before resource I/O.

## Behavioral and tool contracts

Unsafe cookie routes require explicit CSRF and a capable verifier. Credential
rejection remains 401 before CSRF; authenticated invalid CSRF is 403. The final
runtime check still rejects missing/ambiguous/oversized declared headers even
if a custom verifier incorrectly claims capability. Context attachment occurs
only after the declared authentication and authorization checks.

Generic live tools exclude protocol transitions even with write opt-in. The
ordinary v1 CLI HTTP non-2xx result/exit meaning is retained; declared redirect
success appears as additive metadata. Discovery and OpenAPI describe actual
cookie/CSRF/header contracts without credentials. Redirect error schemas use
4XX/5XX ranges so supported generated clients do not infer a JSON success body;
existing nonredirect default-response schemas are unchanged.

Persisted states, principal authority, tenant/object rules, original operation
deadlines, historical reports, benchmark definitions and pending/unknown side
effects retain their existing guarantees. No publication, default feature,
license or E2 transport change is implied.

## Actual-base disposition

The real pinned `cargo-semver-checks 0.52.0` with Rust 1.100.1 compared all
features of `apikit`, `apikit-cli` and `apikit-core` to actual main
`b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`, forcing patch-level strictness.
The 610.669-second run returned native **100**: APIKit had 233 passing and two
failing lint checks; CLI and core each had 235 passing checks and no failure.
Each crate also reported 44 inapplicable skips. Raw output and command receipt
are retained under the [execution evidence](E1-IDENTITY-EXECUTION.md).

The two intentional findings are `constructible_struct_adds_field` for the
seven named `Contract` fields and `enum_variant_added` for `SecurityScheme:Cookie`.
Both public export paths produce the same diagnostic, so each item appears
twice. The explicit [disposition manifest](../scripts/security/e1-api-dispositions.json)
records these exact crate, lint, item, source path, occurrence count, unchanged
0.3.0 versions and actual base. It applies only while the package is unpublished.
This disposition follows the existing product-owner authorization above; it
does not describe the change as backward compatible or authorize publication.

The CI wrapper still runs the original strict native comparison every time.
Its normal compatible result remains distinct from
`accepted_intentional_unpublished_change`; the latter retains native exit100.
Unexpected findings, different item multiplicity or base, tool errors, truncated
or malformed output and missing crate verdicts fail closed. Negative controls
exercise these boundaries. There is no blanket lint suppression, changed
baseline or version bump. A local recorded-evidence validation mode accepts only
the SHA-pinned original log/receipt pair, reports that it did not compile the
current head, and is forbidden in CI.
