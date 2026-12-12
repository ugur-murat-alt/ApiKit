# ADR 0030: Consumer ergonomics and measurable developer workflows

Status: implemented bounded increment; executed candidate checks and remaining
gates are recorded in [VERIFICATION](../../VERIFICATION.md).
Date: 2026-12-12.
Baseline: `ee4dee40d00299459775b8f365f397d57842059f`, main after merged PR #34.

## Context

The current framework has reusable resource keys, route policies and a common
CLI runner, but consumers still repeat their connection and fixture wiring.
Typed endpoint registration could not apply the shared `RoutePolicy` while
retaining inferred headers and contracts. Discovery required an agent to read
all schemas even when only route and test metadata was needed. Generated
projects lacked a project-local public API workflow.

The objective is lower consumer development and maintenance cost across the
existing modules. Framework implementation line count is not a target. The
[product contract](../PRODUCT-TARGETS.md) retains the minimum 20% applicable
recurring-infrastructure reduction, separate advanced thresholds and mandatory
correctness, security, ownership and compatibility. Extra source in APIKit is
justified by reusable consumer benefit, not by a single reference's percentage.

## Decisions

1. Extend each `#[endpoint]` registration module with
   `register_with_policy(Api, &RoutePolicy)` and add `routes_with_policy!`.
   They delegate to the same builder and copy the same typed-header
   registrations. Access, named policy profiles, schema and operation metadata
   remain explicit. Shared declarations do not silently share endpoint permits.
   Existing macro entry points and manual/native registration stay available.
2. Extend the existing `Infrastructure` context with managed HTTP, PostgreSQL
   outbox and native S3 composition. Helpers share the existing provider/metrics
   and return ordinary typed `ResourceSpec` values. Required pool/resilience
   edges are declared once. Constructors do not open services, apply migrations,
   activate outbox dispatch or add another owner. Resource-specific native
   constructors and policy configuration remain accessible.
   `AppState::require(&ResourceKey<T>)` removes repeated handler-side registry
   error mapping while returning the same native `Arc<T>`. Missing or wrong-type
   handles retain categorical internal errors; optional access and custom error
   policies still use the original key/registry methods.
3. Add fluent methods to the existing request, response-check and fixture
   types without changing their public fields. All inputs still pass the same
   validator and runner. Conflicting bodies, credential-source rules, bounded
   phases, write/isolation opt-ins, dependency-map completeness, assertion
   failures and cleanup precedence remain unchanged. A builder does not turn
   an invalid request into a valid one or an HTTP status into business proof.
4. Add repeatable `discover --section` projection after full application and
   fixture validation. The no-argument inventory remains compatible. Selected
   output declares that it is incomplete; schemas retain their original OpenAPI
   root and references. Unknown sections fail. Add source-relative guide/feature
   pointers for the implemented modules; these are public documentation metadata,
   not enabled features, runtime configuration or executable instructions.
   Discovery and `check` share offline validation of fixture response assertions;
   malformed assertions cannot be hidden by selecting only guide metadata.
   The execution path still prepares and reuses its endpoint-bound checks.
5. Update the existing minimal/SQL/enterprise templates to consume these public
   APIs and emit a project-local `AGENTS.md` plus the supported Rust floor.
   The SQL path uses the already installed `OperationContext`. Keep generators,
   test selection, development process ownership and migration acknowledgements
   on their existing implementations. Advanced capabilities remain opt-in;
   templates do not install every optional service.
6. Audit all currently implemented module families in
   [ERGONOMICS-AUDIT](../ERGONOMICS-AUDIT.md). Improve repeated infrastructure
   where the contracts are genuinely common; keep tenant policy, repeatability,
   receiver acknowledgement, service isolation and domain validation explicit.
   Do not add a universal ORM, policy engine, context container or hidden default
   merely to shorten one example.
7. Add a versioned developer reference portfolio with a scope declared before
   source counting. Compare a minimal service-free API and a disposable SQLite
   CRUD API with direct mature-library implementations sharing the same domain
   code and executable acceptance. Retain the existing enterprise comparison
   separately, including its unequal capability scope and missed/unverified
   targets. Count authored configuration/glue, verification and shared business
   code separately; generated code and dependency source are excluded symmetrically.
8. Measure actual local execution where possible, with binary/source provenance
   and retained failed attempts. CLI report bytes are context size, not token
   consumption. Acceptance-command wall time is verification time, not development
   time. Without matched independent human/agent runs and reported usage,
   time/token/tool/correction savings remain unmeasured. A source arithmetic
   result does not establish whole-product equivalence or a productivity target.

## Compatibility and safety

No existing public struct gains a required field, no enum gains a variant, and
no supported public entry point is removed. CLI report and inventory versions
retain their meanings. The full inventory gains additive documentation metadata;
projection is explicitly opt-in. Existing full static checks, exit precedence,
secret redaction and owned runtime execution remain authoritative.

There are no new framework dependencies or default features, release/license
changes or relaxed gates. Optional helpers compile behind their existing facade
features. Only the native resource/task owners perform I/O. Tests distinguish
registration, client construction and real backend verification. SQL and S3
remain different consistency boundaries; no generic atomicity guarantee is added.

## Evidence and consequences

Meaningful regressions cover typed dependency mismatch before I/O, deferred
secret resolution, existing lifecycle cleanup, policy/header/tenant ordering,
per-endpoint capacity, alias-aware macro expansion, fixture write gates and
real response assertions. Discovery tests reject invalid contracts outside a
selected section. Existing generated-project acceptance exercises actual emitted
minimal, SQL and enterprise projects, including their build/test/dev/migrate flow.

The paired portfolio records positive and negative common behavior and each
application's extra capabilities. Results and reproduction commands live in
[DEVELOPER-PRODUCTIVITY](../DEVELOPER-PRODUCTIVITY.md). Unexecuted service,
platform, release and statistical productivity gates remain visible. Historical
reports are not overwritten or reclassified. The work is published on its own
branch/PR without merging; local verification is kept separate from any hosted
CI deliberately not requested to conserve the owner's budget.
