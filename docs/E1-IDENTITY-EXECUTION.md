# E1 identity reference: execution and remaining acceptance

Workstream: existing PR #43, `feat/e1-identity-workflow`.
Starting head: `c947fa4094b58e4ee1238bb7c8a4d44fad4207ce`.
Actual main base: `b95b3f4372f46bc644dabfaf5ce5ee7d75cf9163`.
The original head's 87 successful CI checks do not certify these new changes.
The [frozen contract](E1-IDENTITY-ACCEPTANCE.md) remains authoritative.

## Implemented scope

Both implementations in [the reference workspace](../examples/identity-workflow/README.md)
provide all 14 identity operations. They share domain rules, migrations, a mature
OAuth/OIDC client, protected local session storage, authoritative membership and
the same real-service acceptance. APIKit uses its existing typed resource graph,
request operation, native PostgreSQL pool, event bus, outbox and task supervisor.
Direct Axum explicitly owns the equivalent connections, request admission,
database pool and bounded worker/retention tasks.

No identity server, ORM, dependency container, second lifecycle system or E2
transport model is introduced. The provider is actual Keycloak 26.8.2 with a
confidential client, Authorization Code/S256 PKCE and RS256 ID tokens. Its
official distribution SHA-256 is
`dd124787283918bc597628887168333465ee2a811a389e0003569e52be7e487f`.
Actual local tools are Rust/Cargo 1.100.1, PostgreSQL 17.12 and Java 21.0.13.1.
The declared product compiler floor remains Rust 1.95.0.

Concrete framework changes follow the consumer's needs:

- The canonical registry describes real bodyless 302/303 redirects, cookie
  security, session-bound CSRF, required response headers and private/no-store
  finalization, including rejection and deadline paths.
- Login and callback are explicit protocol transitions. Generic live scanning
  rejects them even when a caller opts into writes. The isolated provider driver
  performs the exchange instead.
- `AuthenticatedRequest` and `AuthenticatedContext<T>` extract existing verified
  request data without a second SQL lookup. A sealed optional payload cannot
  replace the principal, trace or operation owner. It is attached only after
  the verifier and declared policy succeed.
- `Api::authenticator_resource` binds the existing typed managed resource after
  startup and checks the actual scheme/capabilities before serving. Incorrect
  type/key or policy is diagnosed offline where possible; failed runtime binding
  awaits ordinary resource cleanup.
- Macro use of an authenticated extractor on a public route is a compile error.
  Explicit contracts can request the same offline validation. An arbitrary,
  unmarked Axum handler cannot be inspected statically and fails closed at
  extraction instead.

These changes have intentional unpublished Rust contract differences; see
[the migration/disposition record](E1-API-CHANGES.md). The historical SQLite and
enterprise source/productivity records retain their original meanings.

## Local execution record

All service attempts use real disposable PostgreSQL and Keycloak, exact CA and
hostname validation, the existing TLS relay owner and separate application
processes. They never replace verification with a synthetic principal. Application
and provider processes must share one command supervisor in this host because
separate command cells have separate loopback/process namespaces.

| Attempt | Observed result | Disposition |
| --- | --- | --- |
| Service preflight 3 | Real PostgreSQL commit/rollback/restart, HTTPS provider discovery/JWKS and fixture setup passed | Environment evidence only |
| Protocol 1 | Actual `doctor` failed through the strict TLS relay | Client-local Rustls configuration lacked HTTP/1.1 ALPN; fixed without reducing TLS validation |
| Protocol 2 | 4/42 cases passed; remaining run failed | The test client tried to deep-copy a lock-bearing CookieJar; changed to independent cookie-by-cookie copies. Retention setup now waits for actual periodic cleanup before testing the quota |
| Protocol 3 | 42/44 passed: both arms passed all 21 service cases | Generated Rust SDK consumer constructed an additional unconfigured default HTTP client and panicked; neither SDK gate was accepted |
| Protocol 4, source-identified functional build | **44/44 passed**, APIKit 22/22 and native Axum 22/22; both SDK consumers exercised ten operations on each arm | 194.378 s; cleanup passed, no remaining relay workers/sockets, no input drift. Deliberate incomplete exit 2 because a protocol client does not establish the browser lane |
| Protocol 5, maintained OIDC/PrivateJar graph | **44/44 passed**, APIKit 22/22 and native Axum 22/22, including both generated SDK consumers | 170.211 s; source and binary hashes match the new build gate, cleanup passed with zero remaining relay workers/sockets and no input drift. Protocol-only exit 2 remains deliberate |
| Hosted browser candidate `15315ae` | Browser launch blocked before service tests | The downloaded Chromium shell could not start with the required sandbox. The next candidate selects the runner's packaged Chrome and retains launch diagnostics; sandbox and host policy stay enabled |
| Hosted browser candidate `6f57c9d` | **36/44 passed** with actual Chrome 158.0.8127.88, PostgreSQL 18.7 and Keycloak 26.8.2 | The four callback-negative/replay cases failed on each arm. `page.route` did not intercept redirected request hops, leaving the negative input unchanged and replay witness absent. A login-scoped CDP request interceptor now requires both real hops; a new hosted run must verify the fix |
| Hosted browser candidate `9de8f73` | SDK preparation stopped at the strict canonical snapshot check; browser cases did not run | Removing the old dependency graph removed a transitive `serde_json/preserve_order` feature. The callback parameter array changed order without changing any parameter contract. The producer now explicitly sorts query-property parameters, preserving URI path order and schema-array order; regression tests run with and without the map feature |

Failure reports are preserved. The third run retained binary hashes, test-input
hashes, original public test inputs and an empty end-of-run drift list. Its
observed `/proc` CPU/RSS/startup data is not a matched runtime benchmark.
The fourth build records framework and identity source hashes before/after the
real Cargo build, unchanged inputs and exact binary hashes in the
[local evidence directory](../examples/identity-workflow/measurements/evidence/local/).
Before the baseline commit, the staged whitespace check removed only redundant
final blank lines in four new manifests and the new session migration. The
before/after hashes are retained in `eof_normalization.json`; dependency and
SQL behavior are unchanged. A baseline rebuild and exact-head hosted acceptance
remain distinct from the immutable fourth-run report.
The SDK consumer now explicitly initializes every generated configuration field,
retaining one client with local TLS trust/provider selection. The pinned generated
SDK sources themselves are not patched.

### Maintained dependency transition

The first hosted dependency gate correctly rejected the `chrono` advisory in
the initial OAuth/OpenID/biscuit graph, Fernet's license under the existing
policy, and three duplicated workspace dependency declarations. The reference
now uses Huskarl 0.11.11, its native verifier 0.11.4 with RSA 0.10.0, and
Cookie 0.18.4 PrivateJar. Its explicit transport still permits only one real
send per code/refresh exchange, including library-level retry attempts.
The [session design](../examples/identity-workflow/session/README.md) records
the exact claim validation, credential format and stricter zero-leeway `iat`
behavior. Old Fernet records fail closed when consumed; there is no fallback
decoder or deletion of retained uncertain outcomes.

Real Cargo resolution, locked workspace check/build, formatting and Clippy
with warnings denied passed. The retained workspace test log contains **11
passing tests**: one canonical application contract, two domain tests and eight
session tests. The initial test-only signer-helper compile error is also
retained. Cargo-audit 0.23.0 reports no vulnerabilities or advisory warnings in
the 412-dependency lockfile; cargo-deny 0.22.3 passes the unchanged advisory,
license, dependency and source policy. Tool/archive hashes, the RustSec
database revision, commands and exact source/binary hashes are in the local
evidence directory. The earlier protocol/browser runs are historical evidence
for the earlier graph. Protocol attempt 5 independently passes all 44 real
provider and SDK cases on the maintained graph; its build binding and eleven
test-input snapshots are retained. Browser acceptance remains a separate gate.

The 21 common service cases exercise missing/invalid credentials, fixed redirect
targets, wrong state/nonce, challenge expiry/replay, cookies, exact-Origin CSRF,
tenant/object permissions, membership revocation, profile/outbox commit and forced
rollback, preferences/session restart persistence, owned/foreign/current/all
session revocation, expiry, concurrent refresh, actual provider session revocation,
provider outage/deadline, genuine upstream 200 held across logout or process death,
in-flight outbox receiver death/restart and bounded retention. The late-provider
test delays a real provider response; it does not invent one.

## Browser, SDK and platform boundaries

This host runs native PostgreSQL and Keycloak successfully. Podman is installed
but container startup is blocked by host socket/cgroup restrictions. Chromium
156.0.8078.79 with Playwright 1.62.0 cannot create its required Unix socket here;
the sandbox remains enabled and no local browser success is claimed. A protocol
client's cookie jar cannot prove browser SameSite or navigation behavior.

The identity CI workflow runs the actual Chromium-based Chrome flow on Ubuntu with a sandbox,
the pinned provider, PostgreSQL and both generated-client consumers. Its local
ephemeral certificate SPKI pin is scoped to this fixture; native HTTPS clients
still use explicit CA/hostname verification. Linux/Windows and stable/MSRV
compile, test and clippy jobs cover both references. Exact remote candidate
results must be recorded before declaring those gates passed.

Rust and TypeScript clients are generated from the registry with unmodified
OpenAPI Generator 7.20.0 output. Explicit 4XX/5XX error fallbacks on redirect
operations prevent the Rust generator from treating a bodyless 303 as a JSON
Problem success body; ordinary operations retain the previous default response.
Browser navigation and OIDC callback exchange remain browser responsibilities.
The v1 CLI still reports HTTP non-2xx with its original nonzero exit semantics;
declared success is separate metadata.

## Source, task and runtime measurements

[The reproducible source scope](../examples/identity-workflow/comparison.json)
counts session/provider/configuration infrastructure on **both** sides. Domain
business code, test/fixture code, generated clients and authored configuration
are separately identified. The existing repository counter is reused. The source
report does not assert functional or productivity acceptance. The current
[source report](../examples/identity-workflow/measurements/source-maintained-oidc.json) counts
2,678 APIKit versus 2,584 native infrastructure lines: **-3.64% reduction**
(APIKit is larger). Including authored configuration gives 2,770 versus 2,677,
or **-3.47%**. Both include the same 1,749 lines of authored shared infrastructure.
The applicable 20% and advanced 40% targets are **missed**. APIKit's additional
canonical tooling capabilities explain some extra work but do not change that
predeclared denominator or retroactively make the target inapplicable.
The earlier 2,475/2,381 report and its browser-harness revision remain in
`source.json` and `source-ci-browser.json`; the maintained dependency adapter
adds real shared authored work, which is counted on both sides.

The existing ADR 0033 experiment controller adds only the explicitly selected
`identity-preferences-summary-v1` task. It freezes an accepted 14-route source
baseline, public fixture artifacts and one consumer per clean run. The summary
route is absent in the baseline. Real checks provision fresh PostgreSQL/provider
state inside each trial and retain every attempt. The platform does not expose
an exact model version, effort or token/tool collector: these fields remain null
with reasons in the separate observational agent lane. That lane never qualifies
as the controlled productivity product target, regardless of successful tasks.
The initial observational cohort freezes local commit `0809dbd3`, whose exact
tree is public commit `a67dec8822c5781c8f0b103959c9ca0b30597946`; the original
commit object and transfer mapping are retained. That baseline predates the
dependency transition above, so its task times are not measurements of the
updated dependency graph's build/runtime cost.

[Observational cohort 01](../examples/identity-workflow/measurements/evidence/agent-cohort-01/README.md)
is complete: all six fresh sessions passed the frozen nine-check maintenance
task. Native Axum's median task-to-acceptance time is **269.611 s**, versus
**330.252 s** for APIKit; the median paired reduction is **-27.79%**. One APIKit
trial has a retained failed first required check and a passing second check.
This small cohort shows no time improvement and remains explicitly nonqualifying.
Tokens, tool/configuration counts, total correction work and cost remain null;
the complete required-check ledgers, source patches and raw output envelopes are
retained. No human trial or current-dependency build-cost result is inferred.

Matched runtime and disabled/enabled-unused/active feature acceptance remain
separate requirements. An acceptance case duration, debug-process RSS snapshot
or shared-host build time is not substituted for those measurements.

## Remaining limitations

- E1 remains open until the source target, qualified task/productivity evidence,
  matched runtime, real browser/SDK and exact compiler/platform gates have their
  required results. Passing functional cases does not silently close them.
- The selected reference's provider signing keys are a validated startup
  snapshot; a new key ID requires controlled resource/application restart. This
  profile does not claim transparent JWKS rotation or multiple issuers.
- Refresh uses durable ownership and fencing. A confirmed `invalid_grant`
  revokes locally; any other uncertain exchange clears credentials, retains an
  uncertain state and requires login. No retry can prove atomic HTTP+SQL commit.
- Local logout/revocation does not imply global provider SSO logout. Existing
  realtime streams are outside this REST session acceptance.
- Outbox delivery remains at least once. A transactionally unique receiver
  receipt makes this fixture's effect idempotent; it is not exactly-once delivery
  for arbitrary external consumers or proof of host/HA failure recovery.
