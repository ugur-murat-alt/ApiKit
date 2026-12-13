# E1 unpublished API change record

Authority: the product owner's existing E1 instruction and ADR 0035 permit
reasoned changes to inadequate unpublished APIs. Versions, licenses and
`publish = false` remain unchanged. The public API job still compares against
the **actual PR base**, at patch strictness; this record is not a blanket waiver.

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

The native pinned SemVer tool's raw result and any narrowly scoped disposition
must identify every detected item against the actual base. Unexpected lints,
items, tool errors and malformed/incomplete output must remain failures. The
source/CI record must not use a fabricated baseline, blanket lint suppression,
automatic version bump or empty check to accept this change. See
[execution evidence](E1-IDENTITY-EXECUTION.md) for the current gate state.
